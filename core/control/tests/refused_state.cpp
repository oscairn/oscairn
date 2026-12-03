// SPDX-License-Identifier: AGPL-3.0-or-later
//
// A plugin that refuses its saved state (its state load returns false) is never left playing its
// default sound unseen (oscairn#18, part 1). The fixture refuses every load while a file exists.
//  - A Performance whose plugin refuses its state opens (oscairn#331): that part is failed and silent, named with the
//    reason in the session status and in a notice, the other parts play, a save writes the refused state back byte for
//    byte, and opening the saved copy once the plugin takes the state plays it. At a Performance change the same.
//  - A Sound loaded into a part likewise throws, and the part keeps what it had.
//  - A plugin that has no saved state is not refused anything.
//  - A worker killed while its plugin refuses the state it restarts with stays failed (a failure the
//    session status lists, with the reason), and plays again once the plugin takes the state.
//   oscairn-refused-state-test FIXTURE.clap [WORKER]
#include "oscairn/session.h"
#include "../../plugin-host/src/StateFiles.h"
#include <chrono>
#include <csignal>
#include <cstdio>
#include <cstdlib>
#include <fstream>
#include <map>
#include <set>
#include <string>
#include <vector>
#include <thread>
#include <unistd.h>

using namespace oscairn;
namespace fs = std::filesystem;

namespace
{
    int failures = 0;
    void check(bool ok, const std::string& what) { if(!ok) { std::fprintf(stderr, "FAIL: %s\n", what.c_str()); ++failures; } }
    constexpr double rate = 48000; constexpr uint32_t frames = 128;

    std::string refusal(const std::function<void()>& call)
    {
        try { call(); } catch(const std::exception& e) { return e.what(); }
        return {};
    }
    bool has(Session& s, const char* name) { try { return s.hasNode(s.nodeId(name)); } catch(const std::exception&) { return false; } }
    std::string failureOf(Session& s) { std::string all; for(const auto& f : s.sessionStatus().failures) all += f.name + ": " + f.reason + "; "; return all; }
    // Every file under a folder, by path, with its bytes.
    std::map<std::string, std::vector<uint8_t>> filesOf(const fs::path& folder)
    {
        std::map<std::string, std::vector<uint8_t>> out;
        for(const auto& f : fs::recursive_directory_iterator(folder))
            if(f.is_regular_file()) out[fs::relative(f.path(), folder).string()] = state_files::read(f.path(), 1 << 20);
        return out;
    }
    // The saved state of each node, as the bytes alone (the nodes' keys may differ between saves).
    std::multiset<std::vector<uint8_t>> nodeStates(const fs::path& performance)
    {
        std::multiset<std::vector<uint8_t>> out;
        for(const auto& [path, bytes] : filesOf(performance / "nodes")) out.insert(bytes);
        return out;
    }
    // Kills the engine's own worker processes, no one else's.
    void killChildren()
    {
        FILE* p = popen(("pgrep -P " + std::to_string(::getpid())).c_str(), "r");
        int pid = 0; while(p && std::fscanf(p, "%d", &pid) == 1) ::kill(pid, SIGKILL);
        if(p) pclose(p);
    }
}

int main(int argc, char** argv)
{
    if(argc < 2) return 2;
    const char* fixture = argv[1];
    const bool workers = argc > 2;
    if(workers) ::setenv("OSCAIRN_PLUGIN_WORKER", argv[2], 1);
    state_files::TemporaryDirectory temp;
    fs::create_directories(temp.path / "home");
    ::setenv("OSCAIRN_DATA_HOME", (temp.path / "home").c_str(), 1);
    const auto refuse = temp.path / "refuse";
    ::setenv("KICK_FIXTURE_REFUSE_STATE", refuse.c_str(), 1);
    const auto perf = temp.path / "perf", plain = temp.path / "plain";
    std::string sound;
    {
        Session s(rate, frames);
        const auto n = s.add("synth", fixture, "org.kick.test.synth");
        const auto p = s.addPart("Lead"); s.insertIntoPart(p, 0, n); s.commit();
        s.setParameter(n, 7, .8); s.service();
        s.savePerformance(perf.string());
        sound = s.savePartAsSound(p, "Lead").id;
    }
    {
        Session s(rate, frames);
        const auto n = s.add("bare", fixture, "org.kick.test.no-state");
        const auto p = s.addPart("Bare"); s.insertIntoPart(p, 0, n); s.commit();
        s.savePerformance(plain.string());
    }
    const auto both = temp.path / "both", resaved = temp.path / "resaved";
    {
        Session s(rate, frames);
        const auto n = s.add("synth", fixture, "org.kick.test.synth");
        const auto m = s.add("bare", fixture, "org.kick.test.no-state");
        const auto p = s.addPart("Lead"); s.insertIntoPart(p, 0, n);
        const auto q = s.addPart("Bare"); s.insertIntoPart(q, 0, m); s.commit();
        s.setParameter(n, 7, .8); s.service();
        s.savePerformance(both.string());
    }
    std::ofstream(refuse) << "x";
    // Opening: it opens, the part whose plugin refuses is failed and named, the other plays, a save keeps the state, a reload works.
    {
        Session s(rate, frames);
        const auto before = s.sessionStatus().refusedLoads;
        const auto why = refusal([&] { s.loadPerformance(both.string()); });
        check(why.empty(), "a Performance whose plugin refuses its state opens: " + why);
        check(s.sessionStatus().refusedLoads == before, "and is not counted a refused load");
        const auto failed = failureOf(s);
        check(failed.find("synth") != std::string::npos && failed.find("org.kick.test.synth") != std::string::npos && failed.find("Plugin rejected state") != std::string::npos
              && failed.find("bare") == std::string::npos, "the part is failed, named with the reason, and only it: " + failed);
        const auto notices = s.sessionStatus().notices;
        check(notices.size() == 1 && notices[0].find("synth") != std::string::npos && notices[0].find("silent") != std::string::npos, "one notice names it: " + (notices.empty() ? std::string() : notices[0]));
        check(has(s, "synth") && has(s, "bare"), "both nodes are in the Performance");
        float l[frames]{}, r[frames]{}; float* out[]{l, r};
        s.service(); s.process(out, frames);
        check(failureOf(s) == failed, "the other part plays on and the failed one stays as it was: " + failureOf(s));
        s.savePerformance(resaved.string());
        check(nodeStates(resaved) == nodeStates(both), "a save writes the refused state back byte for byte");
        check(refusal([&] { s.loadPerformance(plain.string()); }).empty(), "a plugin with no saved state is not refused anything");
        std::filesystem::remove(refuse);
        check(refusal([&] { s.loadPerformance(resaved.string()); }).empty() && failureOf(s).empty() && s.sessionStatus().notices.empty(), "the saved copy opens with nothing failed once the plugin takes the state: " + failureOf(s));
        check(std::abs(s.parameter(s.nodeId("synth"), 7) - .8) < 1e-6, "with the state it was saved with");
        std::ofstream(refuse) << "x";
    }
    // A state FILE that fails to reach the plugin at all (deleted: nothing to read; truncated or garbage: bytes the plugin
    // cannot take) opens the same as a plugin that refuses its state (oscairn#331): that part is failed and named, the other
    // plays, one notice, nothing saved is changed by the open, and a save writes nothing over a missing file and keeps the
    // damaged bytes as they were.
    const auto synthStateOf = [](const fs::path& perf, fs::path& out) {
        for(const auto& e : fs::directory_iterator(perf / "nodes")) if(e.is_directory())
            for(const auto& d : fs::recursive_directory_iterator(e.path()))
                if(d.is_regular_file() && d.path().filename() == "plugin.id") { out = d.path().parent_path(); return true; }
        return false;
    };
    struct Broken { const char* name; bool missing; std::function<void(const fs::path&)> damage; };
    const std::vector<Broken> broken = {
        {"deleted", true, [](const fs::path& p){ std::filesystem::remove(p / "state.clap"); }},
        {"truncated", false, [](const fs::path& p){ std::ofstream f(p / "state.clap", std::ios::trunc); f << "tiny"; }},
        {"garbage", false, [](const fs::path& p){ std::ofstream f(p / "state.clap", std::ios::trunc); f << "not a state, not one"; }},
    };
    for(const auto& b : broken)
    {
        const auto box = temp.path / (std::string("silent-") + b.name);
        std::filesystem::remove_all(box); std::filesystem::copy(both, box, fs::copy_options::recursive);
        fs::path boxState; check(synthStateOf(box, boxState), "the synth node's state is saved"); b.damage(boxState);
        const auto before = filesOf(box);
        const auto slurp = [](const fs::path& f) { std::ifstream in(f, std::ios::binary); return std::string(std::istreambuf_iterator<char>(in), {}); };
        const auto damaged = b.missing ? std::string() : slurp(boxState / "state.clap");
        Session s(rate, frames);
        const auto why = refusal([&] { s.loadPerformance(box.string()); });
        check(why.empty(), "a Performance whose plugin's " + std::string(b.name) + " state file opens: " + why);
        const auto failed = failureOf(s);
        check(failed.find("synth") != std::string::npos && failed.find("org.kick.test.synth") != std::string::npos && failed.find("bare") == std::string::npos,
              "the " + std::string(b.name) + " state leaves that part failed and named, and only it: " + failed);
        const auto notices = s.sessionStatus().notices;
        const bool missingPhrase = !b.missing || (!notices.empty() && notices[0].find("missing") != std::string::npos);
        check(notices.size() == 1 && !notices[0].empty() && notices[0].find("synth") != std::string::npos && missingPhrase,
              "one notice names it" + (b.missing ? std::string(" and its state missing") : std::string()) + ": " + (notices.empty() ? std::string() : notices[0]));
        float l[frames]{}, r[frames]{}; float* out[]{l, r};
        s.service(); s.process(out, frames);
        check(failureOf(s) == failed, "the other part plays on and the failed one stays: " + failureOf(s));
        check(filesOf(box) == before, "the open changes nothing saved (the Performance in the library is untouched)");
        const auto kept = temp.path / (std::string("kept-") + b.name);
        s.savePerformance(kept.string());
        fs::path after;
        if(synthStateOf(kept, after))
            check(b.missing ? !std::filesystem::exists(after / "state.clap") : slurp(after / "state.clap") == damaged,
                  "a save writes nothing over the missing state" + (b.missing ? std::string() : std::string(" and keeps the damaged bytes")));
    }
    // A Performance whose every plugin refuses opens with all its parts failed: nothing is lost, the player is told.
    {
        Session s(rate, frames);
        check(refusal([&] { s.loadPerformance(perf.string()); }).empty() && !failureOf(s).empty(), "a Performance of one refusing plugin opens, failed: " + failureOf(s));
    }
    // A Sound into a part.
    {
        Session s(rate, frames);
        const auto n = s.add("keep", fixture, "org.kick.test.effect");
        const auto p = s.addPart("Other"); s.insertIntoPart(p, 0, n); s.commit();
        const auto why = refusal([&] { s.loadSound(p, sound); });
        check(why.find("Plugin rejected state") != std::string::npos, "a Sound whose plugin refuses its state is not loaded: " + why);
        check(has(s, "keep") && !has(s, "synth"), "and the part keeps its plugin");
        std::filesystem::remove(refuse);
        check(refusal([&] { s.loadSound(p, sound); }).empty() && has(s, "synth"), "the same Sound loads once the plugin takes its state");
        std::ofstream(refuse) << "x";
    }
    // A Performance change: the instance the open one frees is offered to the next, whose state it refuses,
    // and a fresh one refuses too: the change opens, that part failed and named.
    {
        const auto second = temp.path / "second";
        std::filesystem::remove(refuse);
        Session s(rate, frames);
        s.loadPerformance(perf.string());
        s.setParameter(s.nodeId("synth"), 7, .3); s.service();
        s.savePerformance(second.string());
        s.loadPerformance(plain.string()); // the synth is free now, for the next to take over
        std::ofstream(refuse) << "x";
        const auto why = refusal([&] { s.loadPerformance(second.string()); });
        check(why.empty(), "a change to a Performance whose plugin refuses its state opens it: " + why);
        check(failureOf(s).find("synth") != std::string::npos && failureOf(s).find("Plugin rejected state") != std::string::npos && has(s, "synth") && !has(s, "bare"),
              "with that part failed and named: " + failureOf(s));
        const auto again = temp.path / "again";
        s.savePerformance(again.string());
        check(nodeStates(again) == nodeStates(second), "and a save keeps its state byte for byte");
    }
    // A playing instance taken over at the cue whose saved state the plugin refuses on a fresh load (oscairn#331):
    // the change opens, that part is a failed stand-in named in the failures with one notice, the rest plays.
    {
        const auto change = temp.path / "change";
        std::filesystem::remove(refuse);
        Session s(rate, frames);
        check(refusal([&] { s.loadPerformance(both.string()); }).empty(), "the Performance that plays opens");
        s.setParameter(s.nodeId("synth"), 7, .3); s.service();
        // Three seconds of silence: a playing instance nothing sounds through is free to be taken over (RFC 0021).
        float silentL[frames]{}, silentR[frames]{}; float* silentOut[]{silentL, silentR};
        for(int i = 0; i < 3 * rate / frames + 1; ++i) s.process(silentOut, frames);
        s.savePerformance(change.string());
        std::ofstream(refuse) << "x";
        const auto why = refusal([&] { s.loadPerformance(change.string()); });
        check(why.empty(), "a change taking over a playing instance whose saved state is refused opens: " + why);
        const auto failed = failureOf(s);
        check(failed.find("synth") != std::string::npos && failed.find("org.kick.test.synth") != std::string::npos && failed.find("Plugin rejected state") != std::string::npos && failed.find("bare") == std::string::npos,
              "that part is failed and named with the reason, and only it: " + failed);
        const auto notices = s.sessionStatus().notices;
        check(notices.size() == 1 && notices[0].find("synth") != std::string::npos && notices[0].find("silent") != std::string::npos,
              "one notice names it: " + (notices.empty() ? std::string() : notices[0]));
        check(has(s, "synth") && has(s, "bare"), "both nodes are in the change");
        float l[frames]{}, r[frames]{}; float* out[]{l, r};
        s.service(); s.process(out, frames);
        check(failureOf(s) == failed, "the rest plays on and the failed part stays as it was: " + failureOf(s));
    }
    // A worker restarted with a state its plugin refuses.
    if(workers)
    {
        std::filesystem::remove(refuse);
        Session s(rate, frames);
        s.loadPerformance(perf.string());
        check(failureOf(s).empty(), "opened with no refusal");
        // Two refusals, then the plugin takes the state: a worker is restarted at most three times in a minute, and the
        // supervisor retries at once, so a test removing the file on seeing the first refusal races the third try.
        std::ofstream(refuse) << "2";
        killChildren();
        std::string why;
        float l[frames]{}, r[frames]{}; float* out[]{l, r};
        for(int i = 0; i < 10000 && why.find("Plugin rejected state") == std::string::npos; ++i) { s.service(); s.process(out, frames); why = failureOf(s); std::this_thread::sleep_for(std::chrono::milliseconds(1)); }
        check(why.find("synth") != std::string::npos && why.find("Plugin rejected state") != std::string::npos, "a restarted worker whose plugin refuses its state stays failed, saying why: " + why);
        for(int i = 0; i < 1500 && !failureOf(s).empty(); ++i) { s.service(); s.process(out, frames); std::this_thread::sleep_for(std::chrono::milliseconds(10)); }
        check(failureOf(s).empty() && !std::filesystem::exists(refuse), "and plays again once it takes the state: " + failureOf(s));
    }
    return failures ? 1 : 0;
}
