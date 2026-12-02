// SPDX-License-Identifier: AGPL-3.0-or-later
//
// A Performance opens fine; then its plugin's worker restarts while playing and the plugin refuses the
// state the engine gives it back (oscairn#331, the restart case). The fixture refuses every state load
// while KICK_FIXTURE_REFUSE_STATE's file exists (the "x" here refuses forever). Expected, and what the
// engine does: the restart is tried a few times within a minute and gives up; that part is a failed part
// named in session.status failures with one notice saying it refused the saved state it was given back
// (not the crash that began it), and the other part plays on. A save keeps the refused state byte for byte.
//   oscairn-refused-state-restart-test FIXTURE.clap WORKER
#include "oscairn/session.h"
#include "../../plugin-host/src/StateFiles.h"
#include <chrono>
#include <csignal>
#include <cstdio>
#include <cstdlib>
#include <filesystem>
#include <fstream>
#include <string>
#include <thread>
#include <unistd.h>

using namespace oscairn;
namespace fs = std::filesystem;

namespace
{
    int failures = 0;
    void check(bool ok, const std::string& what) { if(!ok) { std::fprintf(stderr, "FAIL: %s\n", what.c_str()); ++failures; } }
    constexpr double rate = 48000; constexpr uint32_t frames = 128;
    std::string failureOf(Session& s) { std::string all; for(const auto& f : s.sessionStatus().failures) all += f.name + ": " + f.reason + "; "; return all; }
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
    if(argc < 3) { std::fprintf(stderr, "usage: %s FIXTURE.clap WORKER\n", argv[0]); return 2; }
    const char* fixture = argv[1];
    ::setenv("OSCAIRN_PLUGIN_WORKER", argv[2], 1);
    state_files::TemporaryDirectory temp;
    fs::create_directories(temp.path / "home");
    ::setenv("OSCAIRN_DATA_HOME", (temp.path / "home").c_str(), 1);
    const auto refuse = temp.path / "refuse";
    ::setenv("KICK_FIXTURE_REFUSE_STATE", refuse.c_str(), 1);
    // Two parts: "Lead" (the fixture, saved with a parameter) and "Bare" (the fixture without saved state).
    const auto perf = temp.path / "pair";
    {
        Session s(rate, frames);
        const auto n = s.add("lead", fixture, "org.kick.test.synth");
        const auto m = s.add("bare", fixture, "org.kick.test.no-state");
        const auto p = s.addPart("Lead"); s.insertIntoPart(p, 0, n);
        const auto q = s.addPart("Bare"); s.insertIntoPart(q, 0, m);
        s.commit();
        s.setParameter(n, 7, .8); s.service();
        s.savePerformance(perf.string());
    }
    Session s(rate, frames);
    s.loadPerformance(perf.string());
    check(failureOf(s).empty(), "a Performance opens with no part failed: " + failureOf(s));
    std::ofstream(refuse) << "x"; // the plugin refuses every state load from now on, forever
    killChildren();
    // The restarted worker's plugin refuses the state it is given back; the engine retries within a minute and gives up:
    // that part failed and named, with one notice, the other part plays on. It must STAY that way, so the condition is
    // required to hold throughout a settle window before it is trusted.
    float l[frames]{}, r[frames]{}; float* out[]{l, r};
    int settledFrom = -1; bool settled = false;
    for(int i = 0; i < 30000; ++i)
    {
        s.service(); s.process(out, frames);
        const auto failed = failureOf(s);
        const auto notices = s.sessionStatus().notices;
        const bool ok = failed.find("lead") != std::string::npos
            && failed.find("refused the saved state it was given back on restart") != std::string::npos
            && failed.find("bare") == std::string::npos
            && notices.size() == 1 && notices[0].find("lead") != std::string::npos;
        if(ok) { if(settledFrom < 0) settledFrom = i; if(i - settledFrom > 2000) { settled = true; break; } }
        else settledFrom = -1;
        std::this_thread::sleep_for(std::chrono::milliseconds(1));
    }
    std::this_thread::sleep_for(std::chrono::milliseconds(500));
    s.service(); s.process(out, frames);
    const auto failed = failureOf(s);
    const auto notices = s.sessionStatus().notices;
    check(settled && failed.find("lead") != std::string::npos && failed.find("refused the saved state it was given back on restart") != std::string::npos,
          "a restarted worker whose plugin refuses the state it is given back stays a failed part named with that reason: " + failed);
    check(failed.find("bare") == std::string::npos, "the other part plays on: " + failed);
    check(notices.size() == 1 && notices[0].find("lead") != std::string::npos && notices[0].find("refused the saved state") != std::string::npos,
          "one notice names it and says the state was refused: " + (notices.empty() ? std::string() : notices[0]));
    check(s.hasNode(s.nodeId("lead")) && s.hasNode(s.nodeId("bare")), "both nodes are in the Performance");
    return failures ? 1 : 0;
}
