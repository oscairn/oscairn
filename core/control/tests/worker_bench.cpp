// SPDX-License-Identifier: AGPL-3.0-or-later
//
// A Performance of ST Final's shape, every plugin in its own worker, played in real time for a
// while and timed as engine.timing sees it (RFC 0045): six instrument parts (the fixture's effect in
// the instrument's place: an instrument without sound contexts of its own renders through the
// graph's prepared-instance pool, which takes its block whole rather than handed over and collected
// as the Sampler's and Analog's are),
// the sixth through an insert effect, and three effect buses every part sends to, so the longest
// chain is three workers one after another (instrument, insert, bus effect) and the widest wave six.
// Each plugin computes KICK_FIXTURE_WORK_US a block (150 unless set). For comparing the scheduling
// settings (OSCAIRN_WORKER_SPIN_US, OSCAIRN_PLUGIN_HOSTS, OSCAIRN_WORKER_DEADLINE, ...) on one
// machine; absolute times on another machine, or in a container, do not transfer. The Session's service
// runs on a thread of its own every 5 ms, as the engine's main thread runs it (AudioEngine's timer),
// and the CPU time of both threads is printed: the engine's own cost beside its workers'.
// SHAPE small is Rd 73 Chill's instead: one instrument through an insert, no buses. SHAPE outputs is one part of an
// instrument with nine stereo outputs (INSTRUMENT.clap: the Basic Synth's), its main output alone wired. Each worker's
// process CPU time over the measured blocks is printed per block (WORKERCPU), finer than engine.timing's buckets.
//   oscairn-worker-bench WORKER FIXTURE.clap [SECONDS [SHAPE [INSTRUMENT.clap]]]
#include <oscairn/session.h>
#include <oscairn/realtime.h>
#include <oscairn/plugin_host.h>
#include "../../plugin-host/src/StateFiles.h"
#include <atomic>
#include <chrono>
#include <ctime>
#include <cstdio>
#include <cstdlib>
#include <fstream>
#include <string>
#include <thread>
#include <vector>
#ifdef _WIN32
#ifndef NOMINMAX
#define NOMINMAX
#endif
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <windows.h> // GetThreadTimes
#endif

int main(int argc, char** argv)
{
    if(argc < 3) return 2;
    const double seconds = argc > 3 ? std::atof(argv[3]) : 5;
    const bool small = argc > 4 && std::string(argv[4]) == "small", outputs = argc > 5 && std::string(argv[4]) == "outputs";
    setenv("OSCAIRN_PLUGIN_WORKER", argv[1], 0);
    setenv("KICK_FIXTURE_WORK_US", "150", 0);
    constexpr double rate = 48000; constexpr uint32_t frames = 128;
    const auto period = std::chrono::nanoseconds(int64_t(1e9 * frames / rate));
    oscairn::state_files::TemporaryDirectory home; setenv("OSCAIRN_DATA_HOME", home.path.c_str(), 1); // its measurements, apart
    oscairn::Session session(rate, frames);
    session.setBudget({.75}); // as a device's profile sets it: the Session then measures every plugin each tick
    std::vector<uint32_t> buses;
    for(int b = 0; b < (small || outputs ? 0 : 3); ++b)
    {
        buses.push_back(session.addPart("Bus " + std::to_string(b + 1), {oscairn::PartInput::Kind::Bus}));
        session.insertIntoPart(buses.back(), 0, session.add("Send effect " + std::to_string(b + 1), argv[2], "org.kick.test.effect"));
    }
    const int parts = small ? 1 : outputs ? 0 : 6;
    if(outputs) session.insertIntoPart(session.addPart("Part 1"), 0, session.add("Instrument 1", argv[5]));
    for(int p = 0; p < parts; ++p)
    {
        const auto part = session.addPart("Part " + std::to_string(p + 1));
        session.insertIntoPart(part, 0, session.add("Instrument " + std::to_string(p + 1), argv[2], "org.kick.test.effect"));
        if(p == parts - 1) session.insertIntoPart(part, 1, session.add("Insert", argv[2], "org.kick.test.effect"));
        for(const auto bus : buses) session.setSend(part, bus, .2);
    }
    session.commit();
    float l[frames], r[frames]; float* out[]{l, r};
#ifdef _WIN32
    auto cpuNow = [] {
        FILETIME created, exited, kernel, user; // 100 ns units
        if(!GetThreadTimes(GetCurrentThread(), &created, &exited, &kernel, &user)) return 0.0;
        const auto ticks = [](const FILETIME& t) { return double(uint64_t(t.dwHighDateTime) << 32 | t.dwLowDateTime); };
        return (ticks(kernel) + ticks(user)) * 1e-7;
    };
#else
    auto cpuNow = [] { timespec t{}; clock_gettime(CLOCK_THREAD_CPUTIME_ID, &t); return double(t.tv_sec) + t.tv_nsec * 1e-9; };
#endif
    // The main thread's work, every 5 ms; made before this thread turns real-time, so it does not inherit that.
    std::atomic<bool> stop{false}, measuring{false};
    std::atomic<double> serviceCpu{0}; std::atomic<uint64_t> services{0};
    std::thread main([&] {
        for(double from = 0; !stop.load();)
        {
            if(measuring.load() && !from) from = cpuNow();
            session.service();
            if(from) { services.fetch_add(1); serviceCpu.store(cpuNow() - from); }
            std::this_thread::sleep_for(std::chrono::milliseconds(5));
        }
    });
    oscairn::worker::makeRealtime(1e6 * frames / rate, oscairn::worker::priority::engineAudio); // as the device's thread; may be refused off a device
    auto next = std::chrono::steady_clock::now();
    auto play = [&](double s, bool notes) {
        const auto blocks = int64_t(s * rate / frames);
        for(int64_t i = 0; i < blocks; ++i)
        {
            std::this_thread::sleep_until(next);
            const auto start = std::chrono::steady_clock::now();
            std::vector<kick::clap::Event> e;
            if(notes && i == 0) e.push_back(kick::clap::Event::note(true, 60, .8));
            oscairn::worker::callbackDeadline = start + std::chrono::nanoseconds(int64_t(double(period.count()) * (1 - oscairn::worker::mixingReserve))); // as the device's callback sets it
            session.process(out, frames, e);
            oscairn::worker::callbackDeadline = {};
            const auto end = std::chrono::steady_clock::now();
            session.blockTimes(start.time_since_epoch().count(), end.time_since_epoch().count(), period.count());
            next += period;
            if(end > next) next = end; // behind: start again from now, as a device would after an underrun
        }
    };
    play(1, true); // the warm-up: workers' first blocks, a note on every part
    session.engineTiming(true);
    measuring = true;
    const double audioFrom = cpuNow();
    const auto wallFrom = std::chrono::steady_clock::now();
    const auto before = session.sessionStatus().workers; // their CPU time as the supervisors read it, each 100 ms
    play(seconds, false);
    const double audioCpu = cpuNow() - audioFrom, wall = std::chrono::duration<double>(std::chrono::steady_clock::now() - wallFrom).count();
    stop = true; main.join();
    for(const auto& w : session.sessionStatus().workers)
        for(const auto& b : before) if(b.node == w.node) std::printf("WORKERCPU %s %.2f us a block\n", w.name.c_str(), 1e6 * (w.cpu - b.cpu) / (seconds * rate / frames));
    const auto t = session.engineTiming(false);
    auto us = [](const oscairn::Histogram& h, double q) { return h.percentileMicroseconds(q); };
    std::printf("%-16s %8s %8s %8s %8s %8s %8s %8s %6s %6s %6s\n", "worker", "rt p50", "rt p99", "rt max", "wake p50", "wake p99", "run p50", "cpu p50", "late", "silent", "busy");
    uint64_t late = 0, silent = 0;
    for(const auto& w : t.workers)
    {
        const auto& h = w.roundTrip.steady;
        std::printf("%-16s %8.0f %8.0f %8.0f %8.0f %8.0f %8.0f %8.0f %6llu %6llu %6llu\n", w.name.c_str(), us(h, .5), us(h, .99), h.maxNs / 1e3, us(w.wake.steady, .5), us(w.wake.steady, .99),
                    us(w.run.steady, .5), us(w.cpu.steady, .5), (unsigned long long)w.late, (unsigned long long)w.silent, (unsigned long long)w.busy);
        late += w.late; silent += w.silent;
    }
    const auto& c = t.callback.steady;
    std::printf("callback p50 %.0f p99 %.0f max %.0f us over %llu blocks; workers %zu; blocks late %llu, silent %llu\n", us(c, .5), us(c, .99), c.maxNs / 1e3,
                (unsigned long long)c.count(), t.workers.size(), (unsigned long long)late, (unsigned long long)silent);
    // The buckets are powers of two: the share of callbacks past 1024 us says more than a percentile's bucket top.
    uint64_t over = 0; for(size_t i = 7; i < c.buckets; ++i) over += c.counts[i];
    std::printf("SUMMARY workers=%zu callback_p50=%.0f callback_p99=%.0f callback_max=%.0f callback_over_1024us=%.2f%% late=%llu silent=%llu\n", t.workers.size(), us(c, .5), us(c, .99), c.maxNs / 1e3,
                c.count() ? 100.0 * double(over) / double(c.count()) : 0.0, (unsigned long long)late, (unsigned long long)silent);
    std::printf("ENGINE audio thread %.1f%% of a core, main thread (service, %llu ticks) %.1f%% of a core, %.0f us a tick\n", 100 * audioCpu / wall,
                (unsigned long long)services.load(), 100 * serviceCpu.load() / wall, services.load() ? 1e6 * serviceCpu.load() / double(services.load()) : 0.0);
    // The worker processes (RFC 0045: one per plugin instance, or the plugin hosts) and their resident memory beside the engine's.
    const auto processes = oscairn::pluginHosts();
    uint64_t memory = 0; size_t live = 0;
    for(const auto& h : processes) if(h.pid > 0 && !h.plugins.empty()) { memory += oscairn::residentBytes(h.pid); ++live; }
    std::printf("PROCESSES workers=%zu resident_mb=%.1f engine_mb=%.1f\n", live, double(memory) / (1 << 20), double(oscairn::residentBytes()) / (1 << 20));
    // RFC 0025: their memory as the budget counts it (each plugin's share of its worker's own, and the worker binary's code
    // once) beside what the kernel holds for them (Linux: the sum of their Pss, which shares the pages they map in common).
    // The engine's own resident memory holds the libraries the workers share with it (RFC 0025: in the system's share).
    auto pssOf = [](const std::string& pid) {
        uint64_t n = 0; std::ifstream rollup("/proc/" + pid + "/smaps_rollup");
        for(std::string line; std::getline(rollup, line);) if(line.starts_with("Pss:")) n += std::strtoull(line.c_str() + 4, nullptr, 10) << 10;
        return n;
    };
    uint64_t own = 0, pss = 0;
    for(const auto& w : session.sessionStatus().workers) own += w.memory;
    for(const auto& h : processes) if(h.pid > 0 && !h.plugins.empty()) pss += pssOf(std::to_string(h.pid));
    const auto code = oscairn::workerCodeBytes(argv[1]), engine = oscairn::residentBytes();
    auto mb = [](uint64_t b) { return double(b) / (1 << 20); };
    std::printf("MEMORY own_mb=%.1f code_mb=%.1f workers_pss_mb=%.1f engine_mb=%.1f engine_pss_mb=%.1f all_counted_mb=%.1f all_pss_mb=%.1f\n", mb(own), mb(code), mb(pss),
                mb(engine), mb(pssOf("self")), mb(engine + own + code), mb(pss + pssOf("self")));
    // A run, not a judgment: only that every plugin played in a worker and was timed.
    return t.workers.size() == (small ? 2u : outputs ? 1u : 10u) && c.count() > 0 ? 0 : 1;
}
