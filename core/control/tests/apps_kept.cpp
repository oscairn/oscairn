// SPDX-License-Identifier: AGPL-3.0-or-later
//
// Issue 360: apps kept in memory. An app reserves itself while it works and the player locks one; at a Performance switch
// unreserved, unlocked apps go first (told before they do), reserved and locked ones never, and a switch that cannot fit
// beside them even with the outgoing Performance gone is refused, naming them, the old one staying. The memory effect of the
// fixture stands in for plugins (1 MiB shared and its gain times 16 MiB): A two at .5 (18 MiB), C four at .9 (61.6 MiB).
//   oscairn-apps-kept-test FIXTURE.clap
#include "oscairn/session.h"
#include "oscairn/package.h"
#include "../../plugin-host/src/StateFiles.h"
#include <cstdio>
#include <cstdlib>
#include <fstream>
#include <string>
#include <vector>

using namespace oscairn;
namespace fs = std::filesystem;

namespace
{
    int failures = 0;
    void check(bool ok, const std::string& what) { if(!ok) { std::fprintf(stderr, "FAIL: %s\n", what.c_str()); ++failures; } }
    constexpr uint64_t MiB = 1ull << 20;
    constexpr uint32_t frames = 64;

    bool running(Session& s, const std::string& app) { for(const auto& a : s.memoryState().running) if(a.app == app) return true; return false; }
    std::string refusal(const std::function<void()>& f) { try { f(); } catch(const std::exception& e) { return e.what(); } return {}; }

    void run(const char* fixture, const fs::path& root)
    {
        auto save = [&](const std::string& name, int count, double gain) {
            Session s(48000, frames);
            for(int i = 0; i < count; ++i) s.setParameter(s.add(name + std::to_string(i), fixture, "org.kick.test.memory"), 7, gain);
            s.commit();
            for(int i = 0; i < 4; ++i) s.service();
            s.savePerformance((root / name).string());
            return (root / name).string();
        };
        const auto a = save("a", 2, .5), c = save("c", 4, .9);
        const auto home = root / "home";
        fs::create_directories(home);
        ::setenv("OSCAIRN_DATA_HOME", home.c_str(), 1);
        const uint64_t half = MiB + uint64_t(.5 * (16 * MiB)), most = MiB + uint64_t(.9 * (16 * MiB));
        const auto build = "org.kick.test.memory@1 " + bundleDigest(fixture) + "#";
        std::ofstream(home / "measurements.json") << "{\"version\":6,\"plugins\":{"
            "\"" << build << half << "\":{\"cpu\":0.001,\"rest\":0.001,\"voice\":0,\"voices\":0,\"memory\":" << half << "},"
            "\"" << build << most << "\":{\"cpu\":0.001,\"rest\":0.001,\"voice\":0,\"voices\":0,\"memory\":" << most << "}}}";

        // A 110 MiB device: 20 for the system and a margin of 5, so the share is 85 less what apps reserve; A open (18 MiB).
        auto start = [&](Session& s, std::vector<std::pair<std::string, uint64_t>> apps, std::vector<std::string>& told, bool& stillRunning, uint64_t cap = 25 * MiB) {
            Control::Budget b; b.cpu = .9; b.device = 110 * MiB; b.system = 20 * MiB; b.margin = 5 * MiB; b.appCap = cap;
            s.setBudget(b);
            s.loadPerformance(a);
            for(const auto& [app, mib] : apps) check(s.launchApp({app, mib * MiB}).admitted, app + " launches");
            const auto held = s.memoryState().reserved;
            // The transport's notice and wait, before it goes: the app still runs and its memory is still counted while it ends.
            s.onAppLetGo([&, held](const std::string& app) { told.push_back(app); stillRunning = running(s, app) && s.memoryState().reserved == held; });
        };

        // C (61.6 MiB) beside 40 MiB of apps has 45 MiB: it needs the 30 MiB of the unreserved app. That one goes, told first, and
        // the app reserved by itself stays; so does a locked one.
        for(const bool lock : {false, true})
        {
            Session s(48000, frames); std::vector<std::string> told; bool still = false;
            start(s, {{"free", 30}, {"keep", 10}}, told, still);
            if(lock) s.lockApp("keep", true); else s.reserveApp("keep", "playing");
            s.loadPerformance(c);
            const std::string how = lock ? "a locked app" : "a reserved app";
            check(told == std::vector<std::string>{"free"} && still, "the unreserved app is told before it is let go, and its memory counted until then: " + std::to_string(told.size()));
            check(!running(s, "free") && running(s, "keep"), how + " stays through a switch that lets an unreserved one go");
            check(s.graphState().names.size() == 4, "and the new Performance loads");
        }

        // Reserved and locked apps leave no room even with A gone: refused, naming them, A stays, nothing is let go.
        for(const bool lock : {false, true})
        {
            Session s(48000, frames); std::vector<std::string> told; bool still = false;
            start(s, {{"small", 5}, {"keep", 20}, {"big", 20}}, told, still, 60 * MiB);
            if(lock) { s.lockApp("keep", true); s.lockApp("big", true); } else { s.reserveApp("keep", "playing"); s.reserveApp("big", "recording"); }
            const auto why = refusal([&] { s.loadPerformance(c); });
            const std::string kept = lock ? "keep (locked, 20 MiB), big (locked, 20 MiB)" : "keep (playing, 20 MiB), big (recording, 20 MiB)";
            check(why.find(kept) != std::string::npos && why.find("the last one stays") != std::string::npos, "the refusal names the apps: " + why);
            check(told.empty() && running(s, "small") && running(s, "keep"), "nothing was let go for a switch that cannot happen");
            check(s.graphState().names.size() == 2, "the old Performance stays");
        }

        // A switch the CPU refuses after apps would have been let go for its memory lets nothing go.
        {
            Session s(48000, frames); std::vector<std::string> told; bool still = false;
            start(s, {{"free", 30}, {"keep", 10}}, told, still);
            Control::Budget b; b.cpu = .0001; b.device = 110 * MiB; b.system = 20 * MiB; b.margin = 5 * MiB; b.appCap = 25 * MiB;
            s.setBudget(b);
            const auto why = refusal([&] { s.loadPerformance(c); });
            check(why.find("audio time") != std::string::npos, "the switch is refused for the CPU: " + why);
            check(told.empty() && running(s, "free") && running(s, "keep") && s.graphState().names.size() == 2, "and no app was let go, the old Performance stays");
        }

        // The device's cap on what apps reserve in all.
        {
            Session s(48000, frames); std::vector<std::string> told; bool still = false;
            start(s, {{"one", 20}, {"two", 10}}, told, still);
            s.reserveApp("one", "playing");
            const auto why = refusal([&] { s.reserveApp("two", "recording"); });
            check(why.find("allows 25 MiB") != std::string::npos && !why.empty(), "a reservation past the cap is refused with the reason: " + why);
            check(!refusal([&] { s.reserveApp("one", ""); s.reserveApp("two", "recording"); }).size(), "ending one makes room");
            check(!refusal([&] { s.reserveApp("nobody", "playing"); }).empty(), "only a running app reserves");
            check(!refusal([&] { s.letGoApp("two"); }).empty() && running(s, "two"), "a reserved app is not let go but by the player's override");
            s.letGoApp("two", true);
            check(!running(s, "two") && told == std::vector<std::string>{"two"}, "which tells it first");
        }

        // A reservation and a lock end with the app.
        {
            Session s(48000, frames); std::vector<std::string> told; bool still = false;
            start(s, {{"seq", 10}}, told, still);
            s.reserveApp("seq", "playing"); s.lockApp("seq", true);
            auto state = s.memoryState();
            check(state.running.size() == 1 && state.running[0].reason == "playing" && state.running[0].locked, "the state reports both per app");
            s.appClosed("seq");
            check(s.launchApp({"seq", 10 * MiB}).admitted && s.memoryState().running[0].reason.empty() && !s.memoryState().running[0].locked, "an app that ends keeps neither");
        }
    }
}

int main(int argc, char** argv)
{
    if(argc < 2) { std::fprintf(stderr, "usage: %s FIXTURE\n", argv[0]); return 2; }
    ::setenv("OSCAIRN_LOAD_GUARD", "off", 1);
    try
    {
        state_files::TemporaryDirectory temp;
        run(argv[1], temp.path);
    }
    catch(const std::exception& e) { std::fprintf(stderr, "FAIL: %s\n", e.what()); return 1; }
    if(failures) return 1;
    std::puts("apps kept: ok");
    return 0;
}
