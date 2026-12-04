// SPDX-License-Identifier: AGPL-3.0-or-later
//
// RFC 0010 steps 3-4 and 6: a plugin in a worker that crashes, hangs, is too slow or exceeds its
// memory limit (128 MB here) stops only its own node, is restarted, and is given up after repeated
// failures. A normal instrument plays next to
// it in the same graph, paced in real time; its sound must be identical to the same instrument
// playing alone, every block must finish within the block's time, and the failure must be
// detected and named. The healthy instrument's worker reports the CPU time it used.
//   oscairn-worker-failures-test WORKER NORMAL.clap CRASH.clap HANG.clap SLOW.clap LEAK.clap [--no-timing]
// --no-timing skips the overrun check, and the identity check when the normal instrument missed blocks.
#include <oscairn/graph.h>
#include <chrono>
#include <cmath>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <string>
#include <thread>
#include <vector>
#include "../../test-support/relaxed.h"
#ifndef _WIN32
#include <sys/resource.h>
#endif
#ifdef __APPLE__
#include <mach/mach.h>
#include <mach/mach_time.h>
#include <mach/thread_policy.h>
#elif !defined(_WIN32)
#include <pthread.h>
#include <sched.h>
#endif

namespace
{
    int failures = 0;
    // Involuntary context switches of this process so far: the machine taking the processor from a thread of it. Not counted
    // on Windows, where the timing checks run only off CI (relaxed.h).
#ifdef _WIN32
    long switched() { return 0; }
#else
    long switched() { rusage u{}; getrusage(RUSAGE_SELF, &u); return u.ru_nivcsw; }
#endif
    void check(bool ok, const std::string& what) { if(!ok) { std::fprintf(stderr, "FAIL: %s\n", what.c_str()); ++failures; } }

    // The test thread plays the audio thread, with its real-time scheduling.
    void makeRealtime(double periodUs)
    {
#ifdef __APPLE__
        mach_timebase_info_data_t base; mach_timebase_info(&base);
        const auto ticks = [&](double us) { return uint32_t(us * 1000.0 * base.denom / base.numer); };
        thread_time_constraint_policy_data_t policy{ticks(periodUs), ticks(periodUs * .5), ticks(periodUs * .9), 1};
        thread_policy_set(mach_thread_self(), THREAD_TIME_CONSTRAINT_POLICY, reinterpret_cast<thread_policy_t>(&policy), THREAD_TIME_CONSTRAINT_POLICY_COUNT);
#elif defined(_WIN32)
        (void)periodUs; // its timing checked only off CI (relaxed.h)
#else
        (void)periodUs; sched_param p{}; p.sched_priority = 70; pthread_setschedparam(pthread_self(), SCHED_FIFO, &p);
#endif
    }

    void run(const char* normal, const char* failing, const char* expected, bool timing)
    {
        constexpr double rate = 48000; constexpr uint32_t frames = 128;
        const double period = frames / rate;
        oscairn::Graph graph(rate, frames), alone(rate, frames);
        const auto a = graph.add(normal), b = graph.add(failing), r = alone.add(normal);
        // The failing plugin gets no notes, so it is silent even in a block it does finish.
        for(auto [g, n] : {std::pair{&graph, a}, std::pair{&graph, b}, std::pair{&alone, r}})
        {
            if(n != b) g->connectNotes(oscairn::graphInput, n);
            g->connectAudio(n, oscairn::graphOutput);
        }
        graph.commit(); alone.commit();

        std::vector<float> l(frames), rr(frames), el(frames), er(frames);
        float* out[]{l.data(), rr.data()}; float* ref[]{el.data(), er.data()};
        uint32_t overruns = 0, preempted = 0, block = 0; double worst = 0, energy = 0; bool same = true;
        const auto start = std::chrono::steady_clock::now();
        auto next = start;
        // Real time until the failing plugin has failed through its restarts (each failure takes up
        // to the 250 ms hang and slowness limits), at most 3 s; too slow, the load's and the first restart's
        // first 2 s of late blocks are their start's, later restarts have no such grace: about 5 s, at most 8 s; the baseline plays for a second.
        const auto length = std::chrono::seconds(!expected ? 1 : std::string(expected) == "too slow" ? 8 : 3);
        bool givenUp = false;
        for(; !givenUp && std::chrono::steady_clock::now() - start < length; ++block)
        {
            if(expected && block % 40 == 0) givenUp = graph.host(b).failure().find("not restarted") != std::string::npos;
            std::this_thread::sleep_until(next);
            next += std::chrono::duration_cast<std::chrono::steady_clock::duration>(std::chrono::duration<double>(period));
            std::vector<kick::clap::Event> notes;
            if(block % 40 == 0) notes.push_back(kick::clap::Event::note(true, 60 + int(block / 40 % 12), .8, 5));
            if(block % 40 == 30) notes.push_back(kick::clap::Event::note(false, 60 + int(block / 40 % 12), 0, 7));
            const auto switches = switched();
            const auto t0 = std::chrono::steady_clock::now();
            graph.process(out, frames, nullptr, notes.data(), uint32_t(notes.size()));
            const double took = std::chrono::duration<double>(std::chrono::steady_clock::now() - t0).count();
            alone.process(ref, frames, nullptr, notes.data(), uint32_t(notes.size()));
            worst = std::max(worst, took);
            // A block past the period while the machine took the processor from this process is the machine's, not the engine's wait
            // (a slow plugin's block is waited for up to 2.4 ms of the 2.67): counted apart, and the claim stands for the blocks it did not touch.
            if(took > period) ++(switched() != switches ? preempted : overruns);
            same = same && l == el && rr == er;
            for(float x : el) energy += double(x) * x;
        }
        const auto reason = expected ? graph.host(b).failure() : std::string();
        const auto name = std::string(std::strrchr(failing, '/') ? std::strrchr(failing, '/') + 1 : failing);
        // Without real time (sanitizers, CI's virtual machines) the healthy instrument may itself miss
        // blocks; its sound must then match only if it, and the copy playing alone (also in a
        // worker), met every deadline.
        const auto misses = graph.host(a).statistics().deadlineMisses + alone.host(r).statistics().deadlineMisses;
        if(timing || !misses) check(same, name + ": the other instrument sounds exactly as when playing alone");
        // Blocks past the allowance are told apart: played late or silenced, both among the deadline misses.
        const auto healthy = graph.host(a).statistics(), failed = graph.host(b).statistics();
        check(std::abs(healthy.allowanceMicroseconds - 1e6 * period / 2) < 1, name + ": a worker reports its allowance, half the block's period: " + std::to_string(healthy.allowanceMicroseconds));
        check(healthy.lateBlocks + healthy.silentBlocks <= healthy.deadlineMisses && failed.lateBlocks + failed.silentBlocks <= failed.deadlineMisses, name + ": late and silent blocks are deadline misses");
        if(expected && std::string(expected) == "too slow") check(failed.silentBlocks > 0, name + ": a plugin taking 2 ms of a 2.67 ms block with a 1.33 ms allowance is silenced: " + std::to_string(failed.silentBlocks));
        check(energy > 0, name + ": the other instrument made sound");
        if(expected) check(reason.find(expected) != std::string::npos && reason.find("not restarted") != std::string::npos,
                           name + ": failure reported as \"" + expected + "\" and given up, got \"" + reason + "\"");
        if(timing) check(overruns == 0, name + ": " + std::to_string(overruns) + " blocks took longer than the block's time (and " + std::to_string(preempted) + " more while the machine had taken the processor from the process)");
        // The supervisor reads CPU time every 10 ms; a second of playing has been read many times.
        const double cpu = graph.host(a).cpuSeconds();
        check(cpu > 0 && cpu < 10, name + ": the other instrument's worker reports its CPU time: " + std::to_string(cpu) + " s");
        std::printf("%s: %u blocks, worst %.0f us of %.0f us, overruns %u (%u with the machine taking the processor), other instrument's missed blocks %llu, its CPU time %.3f s, failure: %s\n",
                    name.c_str(), block, worst * 1e6, period * 1e6, overruns, preempted, (unsigned long long)misses, cpu, reason.c_str());
    }
}

int main(int argc, char** argv)
{
    if(argc < 7) { std::fprintf(stderr, "usage: %s WORKER NORMAL CRASH HANG SLOW LEAK [--no-timing]\n", argv[0]); return 2; }
    const bool timing = !(argc > 7 && std::strcmp(argv[7], "--no-timing") == 0) && !oscairn::test::relaxed();
    setenv("OSCAIRN_PLUGIN_WORKER", argv[1], 1);
    setenv("OSCAIRN_WORKER_MEMORY_MB", "128", 1);
    makeRealtime(1e6 * 128 / 48000);
    try
    {
        run(argv[2], argv[2], nullptr, timing); // baseline: two healthy instruments
        run(argv[2], argv[3], "crashed", timing);
        run(argv[2], argv[4], "hung", timing);
        run(argv[2], argv[5], "too slow", timing);
        run(argv[2], argv[6], "too much memory", timing);
    }
    catch(const std::exception& e) { std::fprintf(stderr, "FAIL: %s\n", e.what()); return 1; }
    return failures ? 1 : 0;
}
