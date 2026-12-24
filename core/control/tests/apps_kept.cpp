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
#include <array>
#include <chrono>
#include <cstdio>
#include <cstdlib>
#include <fstream>
#include <string>
#include <thread>
#include <vector>

using namespace oscairn;
namespace fs = std::filesystem;

namespace
{
    int failures = 0;
    void check(bool ok, const std::string& what) { if(!ok) { std::fprintf(stderr, "FAIL: %s\n", what.c_str()); ++failures; } }
    constexpr uint64_t MiB = 1ull << 20;
    constexpr uint32_t frames = 64;
    const AudioLayout stereoIn{{{0, "In", 2, 0}}, {{0, "Main", 2, 0}}};

    bool running(Session& s, const std::string& app) { for(const auto& a : s.memoryState().running) if(a.app == app) return true; return false; }
    // The recent apps, the most recent first, one let go marked: "keep free*".
    std::string recent(Session& s) { std::string out; for(const auto& a : s.memoryState().recent) out += (out.empty() ? "" : " ") + a.app + (a.letGo ? "*" : ""); return out; }
    std::string refusal(const std::function<void()>& f) { try { f(); } catch(const std::exception& e) { return e.what(); } return {}; }

    void run(const char* fixture, const fs::path& root)
    {
        auto save = [&](const std::string& name, int count, double gain, bool through = false) {
            Session s(48000, frames, {}, stereoIn);
            for(int i = 0; i < count; ++i)
            {
                const auto n = s.add(name + std::to_string(i), fixture, "org.kick.test.memory");
                s.setParameter(n, 7, gain);
                if(through) { s.connectAudio(graphInput, n); s.connectAudio(n, graphOutput); } // what is played in goes through it
            }
            s.commit();
            for(int i = 0; i < 4; ++i) s.service();
            s.savePerformance((root / name).string());
            return (root / name).string();
        };
        const auto a = save("a", 2, .5), c = save("c", 4, .9), m = save("m", 2, .9), a2 = save("a2", 2, .5, true);
        // The system's available memory, as OSCAIRN_MEMINFO says it (set by rename, so a read never sees half a file).
        const auto meminfo = root / "meminfo";
        auto available = [&](uint64_t mib) { std::ofstream(root / "meminfo.new") << "MemAvailable: " << (mib << 10) << " kB\n"; fs::rename(root / "meminfo.new", meminfo); };
        available(500);
        ::setenv("OSCAIRN_MEMINFO", meminfo.c_str(), 1);
        const auto home = root / "home";
        fs::create_directories(home);
        ::setenv("OSCAIRN_DATA_HOME", home.c_str(), 1);
        const uint64_t half = MiB + uint64_t(.5 * (16 * MiB)), most = MiB + uint64_t(.9 * (16 * MiB));
        const auto build = "org.kick.test.memory@1 " + bundleDigest(fixture) + "#";
        std::ofstream(home / "measurements.json") << "{\"version\":6,\"plugins\":{"
            "\"" << build << half << "\":{\"cpu\":0.001,\"rest\":0.001,\"voice\":0,\"voices\":0,\"memory\":" << half << "},"
            "\"" << build << most << "\":{\"cpu\":0.001,\"rest\":0.001,\"voice\":0,\"voices\":0,\"memory\":" << most << "}}}";

        // A 110 MiB device: 20 for the system and a margin of 5, so the share is 85 less what apps reserve; A open (18 MiB).
        auto start = [&](Session& s, std::vector<std::pair<std::string, uint64_t>> apps, std::vector<std::string>& told, bool& stillRunning, uint64_t cap = 25 * MiB, const std::string& first = {}) {
            Control::Budget b; b.cpu = .9; b.device = 110 * MiB; b.system = 20 * MiB; b.margin = 5 * MiB; b.appCap = cap; b.available = 10 * MiB;
            s.setBudget(b);
            s.loadPerformance(first.empty() ? a : first);
            for(const auto& [app, mib] : apps) check(s.launchApp({app, mib * MiB}).admitted, app + " launches");
            const auto held = s.memoryState().reserved;
            // The transport's notice and wait, before it goes: the app still runs and its memory is still counted while it ends.
            s.onAppLetGo([&, held](const std::string& app) { told.push_back(app); stillRunning = running(s, app) && s.memoryState().reserved == held; });
        };

        // C (61.6 MiB) beside 40 MiB of apps has 45 MiB: it needs the 30 MiB of the unreserved app. That one goes, told first, and
        // the app reserved by itself stays; so does a locked one.
        for(const bool lock : {false, true})
        {
            Session s(48000, frames, {}, stereoIn); std::vector<std::string> told; bool still = false;
            start(s, {{"free", 30}, {"keep", 10}}, told, still);
            if(lock) s.lockApp("keep", true); else s.reserveApp("keep", "playing");
            s.loadPerformance(c);
            const std::string how = lock ? "a locked app" : "a reserved app";
            check(told == std::vector<std::string>{"free"} && still, "the unreserved app is told before it is let go, and its memory counted until then: " + std::to_string(told.size()));
            check(!running(s, "free") && running(s, "keep"), how + " stays through a switch that lets an unreserved one go");
            check(s.graphState().names.size() == 4, "and the new Performance loads");
            // The app switcher's list (issue 274): the app let go for room stays listed, marked, its process ended or not.
            check(recent(s) == "keep free*", "the app let go stays in the recent apps, marked: " + recent(s));
            s.appEnded("free"); s.appClosed("free");
            check(recent(s) == "keep free*", "and still once its process has ended: " + recent(s));
            check(refusal([&] { s.letGoApp("keep"); }).size() && recent(s) == "keep free*", "a refused close leaves the list alone");
            s.letGoApp("free");
            check(recent(s) == "keep", "the player's close takes it off: " + recent(s));
        }

        // Reserved and locked apps leave no room even with A gone: refused, naming them, A stays, nothing is let go.
        for(const bool lock : {false, true})
        {
            Session s(48000, frames, {}, stereoIn); std::vector<std::string> told; bool still = false;
            start(s, {{"small", 5}, {"keep", 20}, {"big", 20}}, told, still, 60 * MiB);
            if(lock) { s.lockApp("keep", true); s.lockApp("big", true); } else { s.reserveApp("keep", "playing"); s.reserveApp("big", "recording"); }
            const auto why = refusal([&] { s.loadPerformance(c); });
            const std::string kept = lock ? "keep (locked, 20 MiB), big (locked, 20 MiB)" : "keep (playing, 20 MiB), big (recording, 20 MiB)";
            check(why.find(kept) != std::string::npos && why.find("the last one stays") != std::string::npos, "the refusal names the apps: " + why);
            check(told.empty() && running(s, "small") && running(s, "keep"), "nothing was let go for a switch that cannot happen");
            check(s.graphState().names.size() == 2, "the old Performance stays");
        }

        // Three seconds of silence, so the open Performance's plugins count as silent (Graph::silent).
        auto silence = [&](Session& s) {
            std::array<float, frames> in{}, l{}, r{}; const float* ip[2]{in.data(), in.data()}; float* op[2]{l.data(), r.data()};
            for(int i = 0; i < 2400; ++i) { s.service(); s.process(ip, 2, op, 2, frames); }
        };
        // The order (2026-11-29): when the outgoing Performance's silent plugins are enough to make room, no app is let go; when
        // only giving up sounding notes would be, an app goes first and no note is cut.
        {
            Session s(48000, frames, {}, stereoIn); std::vector<std::string> told; bool still = false;
            start(s, {{"free", 30}, {"keep", 10}}, told, still);
            silence(s);
            s.loadPerformance(m); // 30.8 MiB fits the 45 MiB the apps leave, not beside A's 18: A's silent plugins go
            check(told.empty() && running(s, "free"), "giving up the outgoing silent plugins is enough: no app is let go");
        }
        {
            Session s(48000, frames, {}, stereoIn); std::vector<std::string> told; bool still = false;
            start(s, {{"free", 30}, {"keep", 10}}, told, still, 25 * MiB, a2);
            std::array<float, frames> in, l{}, r{}; in.fill(.5f);
            const float* ip[2]{in.data(), in.data()}; float* op[2]{l.data(), r.data()};
            for(int i = 0; i < 8; ++i) { s.service(); s.process(ip, 2, op, 2, frames); }
            s.loadPerformance(m); // the same, but A sounds: the unreserved app goes before any sounding note is cut
            const auto ring = s.sessionStatus().ringOut;
            check(told == std::vector<std::string>{"free"} && running(s, "keep"), "A sounding, an unreserved app is let go first");
            check(ring.cut == 0 && ring.faded == 0, "and no sounding note is cut or faded for it");
        }

        // Least recently used first, and only as many as needed: with nothing fronted, the one started first (10) goes, not the larger,
        // later one (30); an app started first but fronted last is kept over one started later and not used since.
        for(const bool fronted : {false, true})
        {
            Session s(48000, frames, {}, stereoIn); std::vector<std::string> told; bool still = false;
            start(s, {{"old", 10}, {"big", 30}, {"keep", 5}}, told, still, 25 * MiB, a2);
            std::array<float, frames> in, l{}, r{}; in.fill(.5f);
            const float* ip[2]{in.data(), in.data()}; float* op[2]{l.data(), r.data()};
            for(int i = 0; i < 8; ++i) { s.service(); s.process(ip, 2, op, 2, frames); }
            s.reserveApp("keep", "playing");
            s.appFront("nobody"); // not running: ignored
            if(fronted) s.appFront("old");
            s.loadPerformance(m);
            // old (10 MiB) alone makes room (50 of 48.8 needed); big (30) would too.
            check(told == std::vector<std::string>{fronted ? "big" : "old"} && running(s, fronted ? "old" : "big"), fronted ? "the app used last is kept over one started later and not used since" : "with none used, the one started first goes first, only as many as needed");
        }

        // The device's real memory (issue 360): the load does not wait for a let-go app to exit, except that, with the system's
        // available memory below the floor plus what it needs, it waits for that alone, bounded, and says so.
        for(const bool low : {false, true})
        {
            Session s(48000, frames, {}, stereoIn); std::vector<std::string> told; bool still = false;
            start(s, {{"free", 30}, {"keep", 10}}, told, still);
            s.reserveApp("keep", "playing");
            available(low ? 5 : 500);
            std::thread frees([&] { std::this_thread::sleep_for(std::chrono::milliseconds(700)); available(500); }); // the old process ends
            const auto began = std::chrono::steady_clock::now();
            s.loadPerformance(c);
            const auto took = std::chrono::duration_cast<std::chrono::milliseconds>(std::chrono::steady_clock::now() - began).count();
            frees.join(); available(500);
            std::string said;
            for(const auto& n : s.sessionStatus().notices) if(n.find("waited") != std::string::npos) said = n;
            check(told == std::vector<std::string>{"free"} && !running(s, "free"), "the app is let go either way: " + std::to_string(told.size()) + (told.empty() ? "" : told[0]) + (running(s, "free") ? " still running" : ""));
            if(low) check(took >= 600 && took < 5000 && !said.empty(), "below the floor the load waits for the exit alone and says so: " + std::to_string(took) + " ms, " + said);
            else check(said.empty(), "with room to spare the load does not wait: " + std::to_string(took) + " ms");
        }

        // A switch the CPU refuses after apps would have been let go for its memory lets nothing go.
        {
            Session s(48000, frames, {}, stereoIn); std::vector<std::string> told; bool still = false;
            start(s, {{"free", 30}, {"keep", 10}}, told, still);
            Control::Budget b; b.cpu = .0001; b.device = 110 * MiB; b.system = 20 * MiB; b.margin = 5 * MiB; b.appCap = 25 * MiB;
            s.setBudget(b);
            const auto why = refusal([&] { s.loadPerformance(c); });
            check(why.find("audio time") != std::string::npos, "the switch is refused for the CPU: " + why);
            check(told.empty() && running(s, "free") && running(s, "keep") && s.graphState().names.size() == 2, "and no app was let go, the old Performance stays");
        }

        // The device's cap on what apps reserve in all.
        {
            Session s(48000, frames, {}, stereoIn); std::vector<std::string> told; bool still = false;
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

        // The recent apps: the most recent first, the shell's own too (never running here), each once; closed is gone from it; at most 32.
        {
            Session s(48000, frames, {}, stereoIn); std::vector<std::string> told; bool still = false;
            start(s, {{"one", 5}, {"two", 5}}, told, still);
            s.appFront("shell.library"); s.appFront("one"); s.appFront("one");
            check(recent(s) == "one shell.library two", "in the order they were last in front: " + recent(s));
            s.letGoApp("shell.library");
            check(recent(s) == "one two" && told.empty(), "the shell's own app is only taken off the list: " + recent(s));
            check(!refusal([&] { s.letGoApp("shell.library"); }).empty(), "an app neither running nor listed is refused");
            s.letGoApp("one"); s.appClosed("two");
            check(recent(s).empty() && told == std::vector<std::string>{"one"}, "a closed app is not listed: " + recent(s));
            for(int i = 0; i < 100; ++i) s.appFront("app" + std::to_string(i));
            check(s.memoryState().recent.size() == 32 && s.memoryState().recent.front().app == "app99", "bounded, the oldest dropped");
        }

        // A reservation and a lock end with the app.
        {
            Session s(48000, frames, {}, stereoIn); std::vector<std::string> told; bool still = false;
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
