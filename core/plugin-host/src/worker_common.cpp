// SPDX-License-Identifier: AGPL-3.0-or-later
// realtime.h's audio-thread helpers: the wait on a word, the cores, the allowances, real-time scheduling.
#include "oscairn/realtime.h"
#include <algorithm>
#include <bit>
#include <cerrno>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <ctime>
#include <string>
#include <thread>
#ifdef _WIN32
#include "posix_win32.h"
#include <avrt.h>
#include <climits>
#else
#include <unistd.h>
#endif
#ifdef __APPLE__
#include <mach/mach.h>
#include <mach/mach_time.h>
#include <mach/thread_policy.h>
#include <os/os_sync_wait_on_address.h>
#elif !defined(_WIN32)
#include <climits>
#include <linux/futex.h>
#include <pthread.h>
#include <sched.h>
#include <sys/syscall.h>
#endif

namespace oscairn::worker
{
    constexpr uint64_t controlWaitBoundNs = 50'000'000; // replay.rs:522's existing 50 ms control-wait quantum
    constexpr uint64_t realtimeWaitBoundNs = 200'000; // RFC 0045's default 200 us spin quantum
    static bool waitWhileEqualBounded(std::atomic<uint32_t>& word, uint32_t value, std::chrono::nanoseconds timeout, uint64_t bound) noexcept
    {
        (void)bound;
        const auto until = std::chrono::steady_clock::now() + timeout;
        while(word.load(std::memory_order_acquire) == value)
        {
            const auto left = until - std::chrono::steady_clock::now();
            if(left <= std::chrono::nanoseconds::zero()) return false;
            const auto ns = uint64_t(std::chrono::duration_cast<std::chrono::nanoseconds>(left).count());
#ifdef _WIN32
            // Within this process only: Windows has no wait on an address shared between processes, so the plugin worker's
            // port (RFC 0041 step 7) needs events. Whole milliseconds, rounded up, so a short wait is not a busy loop.
            WaitOnAddress(&word, &value, sizeof(uint32_t), DWORD(std::min<uint64_t>((ns + 999'999) / 1'000'000, INFINITE - 1)));
#elif defined(__APPLE__)
            // Both bounds make the Mach-absolute kernel wait sleep-aware: the continuous user clock advances during
            // sleep, and every wake returns to this clock check. The long bound avoids a syscall storm on idle sleeps.
            const uint64_t timeout = std::max<uint64_t>(std::min<uint64_t>(ns, bound), 1);
            os_sync_wait_on_address_with_timeout(&word, value, sizeof(uint32_t), OS_SYNC_WAIT_ON_ADDRESS_SHARED, OS_CLOCK_MACH_ABSOLUTE_TIME, timeout);
#else
            timespec t{time_t(ns / 1000000000u), long(ns % 1000000000u)};
            syscall(SYS_futex, reinterpret_cast<uint32_t*>(&word), FUTEX_WAIT, value, &t, nullptr, 0);
#endif
        }
        return true;
    }
    bool waitWhileEqual(std::atomic<uint32_t>& word, uint32_t value, std::chrono::nanoseconds timeout) noexcept
    {
        return waitWhileEqualBounded(word, value, timeout, controlWaitBoundNs);
    }
    bool waitWhileEqualRealtime(std::atomic<uint32_t>& word, uint32_t value, std::chrono::nanoseconds timeout) noexcept
    {
        return waitWhileEqualBounded(word, value, timeout, realtimeWaitBoundNs);
    }

    void wake(std::atomic<uint32_t>& word, int waiters) noexcept
    {
#ifdef _WIN32
        if(waiters == INT_MAX) { WakeByAddressAll(&word); return; }
        for(int i = 0; i < waiters; ++i) WakeByAddressSingle(&word);
#elif defined(__APPLE__)
        if(waiters == INT_MAX) { os_sync_wake_by_address_all(&word, sizeof(uint32_t), OS_SYNC_WAKE_BY_ADDRESS_SHARED); return; }
        for(int i = 0; i < waiters; ++i)
            if(os_sync_wake_by_address_any(&word, sizeof(uint32_t), OS_SYNC_WAKE_BY_ADDRESS_SHARED) != 0) break; // none left waiting
#else
        syscall(SYS_futex, reinterpret_cast<uint32_t*>(&word), FUTEX_WAKE, waiters, nullptr, nullptr, 0);
#endif
    }

    uint64_t cpuMask(const char* list) noexcept
    {
        if(!list || !*list) return 0;
        uint64_t mask = 0;
        for(const char* p = list;;)
        {
            char* end = nullptr;
            const long first = std::strtol(p, &end, 10);
            if(end == p || first < 0 || first > 63) return 0;
            long last = first;
            if(*end == '-') { p = end + 1; last = std::strtol(p, &end, 10); if(end == p || last < first || last > 63) return 0; }
            for(long c = first; c <= last; ++c) mask |= uint64_t(1) << c;
            if(!*end) return mask;
            if(*end != ',') return 0;
            p = end + 1;
        }
    }

    uint64_t audioThreadMask(const char* shared, const char* own, int slot) noexcept
    {
        if(!own || !*own) return cpuMask(shared);
        const uint64_t mask = cpuMask(own);
        if(slot < 0 || !mask) return mask;
        const int n = std::popcount(mask);
        for(int c = 0, k = slot % n; c < 64; ++c) if(mask >> c & 1 && k-- == 0) return uint64_t(1) << c;
        return mask;
    }

    std::chrono::nanoseconds workerAllowance(uint32_t frames, double rate, const char* overrideMicroseconds) noexcept
    {
        if(overrideMicroseconds && *overrideMicroseconds)
        {
            char* end = nullptr; errno = 0;
            const long long us = std::strtoll(overrideMicroseconds, &end, 10);
            if(!*end && errno == 0 && us > 0 && us <= 60'000'000) return std::chrono::microseconds(us);
        }
        return std::chrono::nanoseconds(int64_t(0.5e9 * double(frames) / rate));
    }

    std::chrono::nanoseconds spinWindow(const char* microseconds, std::chrono::nanoseconds allowance, uint32_t threads, uint32_t cores) noexcept
    {
        if(!microseconds || !*microseconds || threads > cores) return {};
        char* end = nullptr; errno = 0;
        const long long us = std::strtoll(microseconds, &end, 10);
        if(*end || errno || us <= 0 || us > 1'000'000) return {};
        return std::min<std::chrono::nanoseconds>(std::chrono::microseconds(us), allowance / 2);
    }

    WorkerRest workerRest() noexcept
    {
        static const WorkerRest mode = [] {
            const char* v = std::getenv("OSCAIRN_WORKER_REST");
            const std::string s = v ? v : "";
            return s == "0" ? WorkerRest::never : s == "disabled" ? WorkerRest::disabled : WorkerRest::all;
        }();
        return mode;
    }

    bool workerGroups() noexcept
    {
        const char* v = std::getenv("OSCAIRN_WORKER_GROUPS");
        return !v || std::string(v) != "0";
    }

    bool deadlineAllowance() noexcept
    {
        const char* v = std::getenv("OSCAIRN_WORKER_DEADLINE");
        return v && *v && std::string(v) != "0";
    }

    uint32_t usableCores() noexcept
    {
#ifdef __linux__
        if(cpu_set_t set; sched_getaffinity(0, sizeof(set), &set) == 0) return std::max(1, CPU_COUNT(&set));
#endif
        return std::max(1u, std::thread::hardware_concurrency());
    }

    bool makeRealtime(double periodUs, int linuxPriority) noexcept
    {
#ifdef _WIN32
        // MMCSS's Pro Audio task at critical priority: the thread joins the multimedia scheduler's real-time class for as long
        // as it lives (its exit reverts it). The period is the scheduler's to know from the task, the priority table Linux's.
        (void)periodUs; (void)linuxPriority;
        DWORD task = 0;
        const HANDLE joined = AvSetMmThreadCharacteristicsW(L"Pro Audio", &task);
        return joined && AvSetMmThreadPriority(joined, AVRT_PRIORITY_CRITICAL);
#elif defined(__APPLE__)
        (void)linuxPriority;
        mach_timebase_info_data_t base; mach_timebase_info(&base);
        const auto ticks = [&](double us) { return uint32_t(us * 1000.0 * base.denom / base.numer); };
        thread_time_constraint_policy_data_t policy{ticks(periodUs), ticks(periodUs * .5), ticks(periodUs * .9), 1};
        return thread_policy_set(mach_thread_self(), THREAD_TIME_CONSTRAINT_POLICY, reinterpret_cast<thread_policy_t>(&policy), THREAD_TIME_CONSTRAINT_POLICY_COUNT) == KERN_SUCCESS;
#else
        (void)periodUs; sched_param p{}; p.sched_priority = linuxPriority;
        const char* shared = std::getenv("OSCAIRN_AUDIO_THREAD_CORES");
        const char* own = std::getenv("OSCAIRN_ENGINE_AUDIO_CORES");
        if((shared && *shared) || (own && *own))
        {
            cpu_set_t cpus; CPU_ZERO(&cpus);
            const auto mask = audioThreadMask(shared, own, -1);
            for(int c = 0; c < 64; ++c) if(mask >> c & 1) CPU_SET(c, &cpus);
            // Once per audio thread, at its start; said, not fatal: the thread runs anywhere then.
            if(const int e = mask ? pthread_setaffinity_np(pthread_self(), sizeof cpus, &cpus) : EINVAL; e != 0)
                std::fprintf(stderr, "oscairn: audio cores %s not applied to an audio thread: %s\n", own && *own ? own : shared, std::strerror(e));
        }
        return pthread_setschedparam(pthread_self(), SCHED_FIFO, &p) == 0;
#endif
    }
}
