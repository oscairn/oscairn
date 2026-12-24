// SPDX-License-Identifier: AGPL-3.0-or-later
//
// RFC 0038 steps 1 and 4, #143 and #147: with OSCAIRN_LOG_DIR set, a worker's output is kept in its plugin's own ring.
//   noisy: a plugin whose worker prints as fast as it can fills only its own ring, within its size; the instrument beside
//          it misses no block, and sounds the same as alone;
//   slow:  a plugin that misses its blocks is named with how many, as the engine's warning, in the minute it happened;
//   crash: a plugin that crashes is named, as the engine's error, with its last words in its ring.
//   oscairn-worker-logs-test WORKER NORMAL.clap NOISY.clap SLOW.clap CRASH.clap [--no-timing]
#include <oscairn/graph.h>
#include <chrono>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <filesystem>
#include <fstream>
#include <regex>
#include <sstream>
#include <string>
#include <thread>
#include <unistd.h>
#include <vector>
#include "../../test-support/relaxed.h"

namespace
{
    int failures = 0;
    FILE* console = nullptr; // the test's own stderr; descriptor 2 is a file, as it is a pipe where an engine's logs are kept
    void check(bool ok, const std::string& what) { if(!ok) { std::fprintf(console, "FAIL: %s\n", what.c_str()); ++failures; } }
    std::string text(const std::filesystem::path& file)
    {
        std::ifstream in(file, std::ios::binary); std::stringstream all; all << in.rdbuf(); return all.str();
    }
    // A ring's lines, the oldest first: it is two files, and a flood soon moves what came first to the older one.
    std::string lines(const std::filesystem::path& file) { return text(file.string() + ".1") + text(file); }
    uintmax_t ring(const std::filesystem::path& file)
    {
        std::error_code ec; uintmax_t all = 0;
        for(const auto& f : {file, std::filesystem::path(file.string() + ".1")}) if(const auto n = std::filesystem::file_size(f, ec); !ec) all += n;
        return all;
    }
    // The instrument beside `other` for `seconds`, in real time: the blocks it missed; whether it sounded as alone.
    uint64_t play(const char* normal, const char* other, double seconds, bool& same)
    {
        constexpr double rate = 48000; constexpr uint32_t frames = 128;
        oscairn::Graph graph(rate, frames), alone(rate, frames);
        const auto a = graph.add(normal), b = graph.add(other), r = alone.add(normal);
        graph.connectNotes(oscairn::graphInput, a); alone.connectNotes(oscairn::graphInput, r);
        graph.connectAudio(a, oscairn::graphOutput); graph.connectAudio(b, oscairn::graphOutput); alone.connectAudio(r, oscairn::graphOutput);
        graph.commit(); alone.commit();
        std::vector<float> l(frames), rr(frames), el(frames), er(frames);
        float* out[]{l.data(), rr.data()}; float* ref[]{el.data(), er.data()};
        same = true;
        auto next = std::chrono::steady_clock::now();
        for(int block = 0; block < int(seconds * rate / frames); ++block)
        {
            std::this_thread::sleep_until(next);
            next += std::chrono::duration_cast<std::chrono::steady_clock::duration>(std::chrono::duration<double>(frames / rate));
            std::vector<kick::clap::Event> notes;
            if(block % 40 == 0) notes.push_back(kick::clap::Event::note(true, 60, .8, 5));
            if(block % 40 == 30) notes.push_back(kick::clap::Event::note(false, 60, 0, 7));
            graph.process(out, frames, nullptr, notes.data(), uint32_t(notes.size()));
            alone.process(ref, frames, nullptr, notes.data(), uint32_t(notes.size()));
            same = same && l == el && rr == er;
        }
        return graph.host(a).statistics().deadlineMisses + alone.host(r).statistics().deadlineMisses;
    }
}

int main(int argc, char** argv)
{
    if(argc < 6) { std::fprintf(stderr, "usage: %s WORKER NORMAL NOISY SLOW CRASH [--no-timing]\n", argv[0]); return 2; }
    const bool timing = !(argc > 6 && std::strcmp(argv[6], "--no-timing") == 0) && !oscairn::test::relaxed();
    const auto dir = std::filesystem::temp_directory_path() / ("oscairn-worker-logs-" + std::to_string(getpid()));
    std::filesystem::create_directories(dir);
    const auto said = dir / "stderr";
    console = fdopen(dup(2), "w");
    if(!console || !std::freopen(said.c_str(), "a", stderr)) return 2;
    setenv("OSCAIRN_PLUGIN_WORKER", argv[1], 1);
    setenv("OSCAIRN_LOG_DIR", (dir / "log").c_str(), 1);
    const auto worker = dir / "log" / "worker-org.kick.test.synth.log"; // every fixture's first plugin has this ID
    try
    {
        bool same = false;
        const auto missed = play(argv[2], argv[3], 3, same);
        if(timing) check(missed == 0, "noisy: the other instrument missed " + std::to_string(missed) + " blocks");
        if(timing || !missed) check(same, "noisy: the other instrument sounds exactly as alone");
        const auto noise = lines(worker);
        check(noise.find("noise noise") != std::string::npos, "noisy: its prints are in its plugin's ring");
        check(std::regex_search(noise, std::regex("[0-9]+ more lines in a second were dropped")), "noisy: how many lines were dropped is said");
        check(ring(worker) <= 64 << 10, "noisy: its ring keeps its size: " + std::to_string(ring(worker)));
        check(text(said).find("noise") == std::string::npos, "noisy: none of it is in the engine's own output");

        // Asked for by its ID, even what it says as it loads is in its ring, not in the unnamed worker's.
        std::filesystem::remove_all(dir / "log");
        { oscairn::Graph graph(48000, 128); graph.add(argv[3], "org.kick.test.synth"); }
        check(lines(worker).find("noisy loads") != std::string::npos, "load: what it says as it loads is in its plugin's ring");

        play(argv[2], argv[4], 2, same);
        const auto slow = text(said);
        check(std::regex_search(slow, std::regex("(^|\n)<4>plugin org\\.kick\\.test\\.synth missed [1-9][0-9]* blocks\n")), "slow: its missed blocks are the engine's warning:\n" + slow);

        play(argv[2], argv[5], 1, same);
        const auto crash = text(said);
        check(std::regex_search(crash, std::regex("(^|\n)<3>plugin org\\.kick\\.test\\.synth failed: Plugin worker crashed \\(signal [0-9]+\\)\n")), "crash: it is the engine's error:\n" + crash);
        check(crash.find("not restarted") != std::string::npos, "crash: and so is that it was given up");
    }
    catch(const std::exception& e) { check(false, e.what()); }
    std::error_code ec; std::filesystem::remove_all(dir, ec);
    if(!failures) std::printf("worker logs: ok\n");
    return failures ? 1 : 0;
}
