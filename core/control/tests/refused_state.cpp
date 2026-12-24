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
    fs::permissions(temp.path, fs::perms::all); // a root engine's plugins are other users (#648)
    fs::create_directories(temp.path / "home");
    ::setenv("OSCAIRN_DATA_HOME", (temp.path / "home").c_str(), 1);
    const auto refuse = temp.path / "refuse";
    ::setenv("KICK_FIXTURE_REFUSE_STATE", refuse.c_str(), 1);
    const auto crash = temp.path / "crash"; // set before any worker starts: a plugin host keeps the environment it started with
    ::setenv("KICK_FIXTURE_CRASH_STATE", crash.c_str(), 1);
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
    // A state FILE that fails to reach the plugin at all (deleted: nothing to read; truncated or garbage, in any file of the
    // node's saved state: bytes the host or the plugin cannot take) opens the same as a plugin that refuses its state
    // (oscairn#331): that part is failed and named, the other plays, one notice, nothing saved is changed by the open, and a
    // save writes back what was there, byte for byte.
    std::filesystem::remove(refuse); // the files' own damage alone: the plugin takes a good state here
    const auto synthStateOf = [](const fs::path& perf, fs::path& out) {
        for(const auto& e : fs::directory_iterator(perf / "nodes")) if(e.is_directory())
            for(const auto& d : fs::recursive_directory_iterator(e.path()))
                if(d.is_regular_file() && d.path().filename() == "plugin.id") { out = d.path().parent_path(); return true; }
        return false;
    };
    struct Broken { const char* name; const char* said; std::function<void(const fs::path&)> damage; }; // said: what the notice calls it
    const auto put = [](const fs::path& f, const std::string& bytes) { std::ofstream(f, std::ios::binary | std::ios::trunc) << bytes; };
    const std::vector<Broken> broken = {
        {"deleted", "missing", [&](const fs::path& p){ std::filesystem::remove(p / "state.clap"); }},
        {"truncated", "refused", [&](const fs::path& p){ put(p / "state.clap", "tiny"); }},
        {"garbage", "refused", [&](const fs::path& p){ put(p / "state.clap", std::string(64, '\xff')); }}, // read as a NaN
        {"empty", "refused", [&](const fs::path& p){ put(p / "state.clap", ""); }},
        {"folder-for-a-file", "damaged", [&](const fs::path& p){ std::filesystem::remove(p / "state.clap"); std::filesystem::create_directory(p / "state.clap"); }},
        {"id-damaged", "damaged", [&](const fs::path& p){ put(p / "plugin.id", std::string("org\0kick\xff", 9)); }},
        {"id-oversized", "damaged", [&](const fs::path& p){ put(p / "plugin.id", std::string(65537, 'x')); }},
        {"snapshot-empty", "damaged", [&](const fs::path& p){ put(p.parent_path() / "snapshot", ""); }},
        {"snapshot-truncated", "damaged", [&](const fs::path& p){ put(p.parent_path() / "snapshot", "sta"); }},
        {"snapshot-trailing", "damaged", [&](const fs::path& p){ put(p.parent_path() / "snapshot", "state 1\nstate 1\n"); }},
        {"snapshot-binary", "damaged", [&](const fs::path& p){ put(p.parent_path() / "snapshot", std::string("\0\xff\xfe 99999999999999999999 \0", 26)); }},
        {"snapshot-of-parameters", "damaged", [&](const fs::path& p){ put(p.parent_path() / "snapshot", "parameters 1\n7 nan\n4294967296 1e999\n"); }},
        {"snapshot-deleted", "missing", [&](const fs::path& p){ std::filesystem::remove(p.parent_path() / "snapshot"); }},
        {"node-deleted", "missing", [&](const fs::path& p){ std::filesystem::remove_all(p.parent_path()); }},
    };
    for(const auto& b : broken)
    {
        const auto box = temp.path / (std::string("silent-") + b.name);
        std::filesystem::remove_all(box); std::filesystem::copy(both, box, fs::copy_options::recursive);
        fs::path boxState; check(synthStateOf(box, boxState), "the synth node's state is saved"); b.damage(boxState);
        const auto before = filesOf(box);
        Session s(rate, frames);
        const auto why = refusal([&] { s.loadPerformance(box.string()); });
        check(why.empty(), "a Performance whose plugin's " + std::string(b.name) + " state file opens: " + why);
        const auto failed = failureOf(s);
        check(failed.find("synth") != std::string::npos && failed.find("org.kick.test.synth") != std::string::npos && failed.find("bare") == std::string::npos,
              "the " + std::string(b.name) + " state leaves that part failed and named, and only it: " + failed);
        const auto notices = s.sessionStatus().notices;
        check(notices.size() == 1 && notices[0].find("synth") != std::string::npos && notices[0].find("silent") != std::string::npos && notices[0].find(b.said) != std::string::npos,
              "one notice names it (" + std::string(b.name) + "), its state " + b.said + ": " + (notices.empty() ? std::string() : notices[0]));
        float l[frames]{}, r[frames]{}; float* out[]{l, r};
        s.service(); s.process(out, frames);
        check(failureOf(s) == failed, "the other part plays on and the failed one stays: " + failureOf(s));
        check(filesOf(box) == before, "the open changes nothing saved (the Performance in the library is untouched)");
        const auto kept = temp.path / (std::string("kept-") + b.name);
        s.savePerformance(kept.string());
        check(nodeStates(kept) == nodeStates(box), "a save keeps the " + std::string(b.name) + " state's bytes as they were");
        check(refusal([&] { s.loadPerformance(kept.string()); }).empty() && failureOf(s).find("synth") != std::string::npos, "and what it saved opens the same: " + failureOf(s));
    }
    // A state file that is there and cannot be read (a failing disk) opens the same; the part's state is not held here, so a
    // save says so instead of writing a Performance without it.
    if(::geteuid() != 0) // root reads any file
    {
        const auto box = temp.path / "unreadable";
        std::filesystem::copy(both, box, fs::copy_options::recursive);
        fs::path boxState; check(synthStateOf(box, boxState), "the synth node's state is saved");
        std::filesystem::permissions(boxState / "state.clap", fs::perms::none);
        Session s(rate, frames);
        const auto why = refusal([&] { s.loadPerformance(box.string()); });
        check(why.empty() && failureOf(s).find("synth") != std::string::npos && failureOf(s).find("bare") == std::string::npos, "a state file that cannot be read fails its part alone: " + why + failureOf(s));
        const auto unsaved = refusal([&] { s.savePerformance((temp.path / "unreadable-kept").string()); });
        check(unsaved.find("synth") != std::string::npos && unsaved.find("could not be read") != std::string::npos, "and a save that would lose it is refused, saying why: " + unsaved);
        std::filesystem::permissions(boxState / "state.clap", fs::perms::owner_all);
    }
    // In a worker: a state its plugin crashes on ends that worker, not the open: tried once more in a new one, then failed.
    if(workers)
    {
        std::ofstream(crash) << "x";
        Session s(rate, frames);
        const auto why = refusal([&] { s.loadPerformance(both.string()); });
        check(why.empty(), "a Performance with a state its plugin crashes on opens: " + why);
        const auto failed = failureOf(s);
        check(failed.find("synth") != std::string::npos && failed.find("bare") == std::string::npos && has(s, "bare"), "that part alone is failed: " + failed);
        check(s.sessionStatus().notices.size() == 1 && s.sessionStatus().notices[0].find("silent") != std::string::npos, "with one notice");
        const auto kept = temp.path / "crash-kept";
        s.savePerformance(kept.string());
        check(nodeStates(kept) == nodeStates(both), "and its state is kept byte for byte");
        std::filesystem::remove(crash);
        check(refusal([&] { s.loadPerformance(kept.string()); }).empty() && failureOf(s).empty(), "it plays once the plugin takes the state: " + failureOf(s));
    }
    std::ofstream(refuse) << "x";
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
        std::ofstream(refuse) << "2"; fs::permissions(refuse, fs::perms(0666)); // the fixture counts it down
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
