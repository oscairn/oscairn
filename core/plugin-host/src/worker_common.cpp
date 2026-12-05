// SPDX-License-Identifier: AGPL-3.0-or-later
// The engine's side of what it shares with the plugin worker (core/engine/rust/src/worker; Worker.h): the socket's framing
// and descriptors, the shared mappings, the cross-process wait, and realtime.h's audio-thread helpers.
#include "Worker.h"
#include "oscairn/plugin_host.h"
#include <algorithm>
#include <bit>
#include <cerrno>
#include <csignal>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <ctime>
#include <thread>
#ifdef _WIN32
#include "posix_win32.h"
#include <afunix.h>
#include <avrt.h>
#include <climits>
#else
#include <sys/socket.h>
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
#ifdef _WIN32
    double secondsPerCycle() noexcept
    {
        // The TSC against the performance counter over 5 ms, once. shortcut: Windows says not to turn cycle counts into
        // time; they are the invariant TSC's on the x86-64 machines Oscairn runs on. Check again for ARM64 Windows.
        static const double seconds = [] {
            LARGE_INTEGER frequency, from, to; QueryPerformanceFrequency(&frequency); QueryPerformanceCounter(&from);
            const auto start = __rdtsc();
            do QueryPerformanceCounter(&to); while(to.QuadPart - from.QuadPart < frequency.QuadPart / 200);
            return double(to.QuadPart - from.QuadPart) / double(frequency.QuadPart) / double(__rdtsc() - start);
        }();
        return seconds;
    }
#endif
    bool waitWhileEqual(std::atomic<uint32_t>& word, uint32_t value, std::chrono::nanoseconds timeout) noexcept
    {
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
            mach_timebase_info_data_t base; mach_timebase_info(&base);
            os_sync_wait_on_address_with_timeout(&word, value, sizeof(uint32_t), OS_SYNC_WAIT_ON_ADDRESS_SHARED, OS_CLOCK_MACH_ABSOLUTE_TIME, ns * base.denom / base.numer);
#else
            timespec t{time_t(ns / 1000000000u), long(ns % 1000000000u)};
            syscall(SYS_futex, reinterpret_cast<uint32_t*>(&word), FUTEX_WAIT, value, &t, nullptr, 0);
#endif
        }
        return true;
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

    bool waitShared(std::atomic<uint32_t>& word, uint32_t value, std::chrono::nanoseconds timeout, [[maybe_unused]] void* event) noexcept
    {
#ifdef _WIN32
        // The futex's contract over an auto-reset event: the word checked, then a wait for the time left. A wake that found
        // no one waiting leaves the event set, which costs the next wait a spurious pass, not a missed wake. The timeout is
        // whole milliseconds and runs up to one late even at 1 ms timer resolution: so the wait ends a millisecond early and
        // the rest is spun, or a wait to a block's deadline would overrun it.
        const auto until = std::chrono::steady_clock::now() + timeout;
        while(word.load(std::memory_order_acquire) == value)
        {
            const auto left = until - std::chrono::steady_clock::now();
            if(left <= std::chrono::nanoseconds::zero()) return false;
            const auto ms = uint64_t(std::chrono::duration_cast<std::chrono::milliseconds>(left).count());
            if(ms >= 2) WaitForSingleObject(event, DWORD(std::min<uint64_t>(ms - 1, INFINITE - 1)));
            else relax();
        }
        return true;
#else
        return waitWhileEqual(word, value, timeout);
#endif
    }
    void wakeShared(std::atomic<uint32_t>& word, [[maybe_unused]] void* event) noexcept
    {
#ifdef _WIN32
        (void)word; SetEvent(event);
#else
        wake(word);
#endif
    }
    int pollIn(int socket, int timeoutMs) noexcept
    {
        pollfd p{}; p.fd = decltype(p.fd)(socket); p.events = POLLIN;
#ifdef _WIN32
        return WSAPoll(&p, 1, timeoutMs);
#else
        return poll(&p, 1, timeoutMs);
#endif
    }
#ifdef _WIN32
    void closeSocket(int socket) noexcept { closesocket(SOCKET(socket)); }
    int newMapping(size_t bytes) noexcept
    {
        // Committed now (SEC_COMMIT), so a full page file refuses the plugin here rather than faulting at a first write, as
        // posix_fallocate guards on Linux. Not inherited: another worker started meanwhile must not hold it.
        const HANDLE h = CreateFileMappingW(INVALID_HANDLE_VALUE, nullptr, PAGE_READWRITE | SEC_COMMIT, DWORD(uint64_t(bytes) >> 32), DWORD(bytes), nullptr);
        return h ? int(intptr_t(h)) : -1;
    }
    void* mapView(int mapping, size_t& bytes) noexcept
    {
        void* view = MapViewOfFile(handleOf(mapping), FILE_MAP_ALL_ACCESS, 0, 0, bytes);
        if(view && !bytes) { MEMORY_BASIC_INFORMATION about{}; bytes = VirtualQuery(view, &about, sizeof about) ? about.RegionSize : 0; }
        return view;
    }
    void unmapView(void* view) noexcept { if(view) UnmapViewOfFile(view); }
    void* newEvent() noexcept { return CreateEventW(nullptr, FALSE, FALSE, nullptr); }
    void closeHandle(int handle) noexcept { if(handle >= 0) CloseHandle(handleOf(handle)); }
    int crashSignal(unsigned long status) noexcept
    {
        if(!(status & 0x80000000)) return 0; // an exit code, or our own TerminateProcess (posix_win32.h's kill)
        switch(status)
        {
        case 0xC0000005: case 0xC0000006: case 0xC00000FD: case 0xC000008C: return SIGSEGV; // access, in-page, stack, bounds
        case 0xC000001D: case 0xC0000096: return SIGILL;
        case 0xC000008D: case 0xC000008E: case 0xC000008F: case 0xC0000090: case 0xC0000091: case 0xC0000092: case 0xC0000093:
        case 0xC0000094: case 0xC0000095: return SIGFPE;
        default: return SIGABRT;
        }
    }
#else
    void closeSocket(int socket) noexcept { ::close(socket); }
#endif

    namespace
    {
        void writeAll(int socket, const char* data, size_t size)
        {
            while(size)
            {
#ifdef _WIN32
                const auto n = ::send(SOCKET(socket), data, int(std::min<size_t>(size, INT_MAX)), 0);
#elif defined(MSG_NOSIGNAL)
                const auto n = ::send(socket, data, size, MSG_NOSIGNAL);
#else
                const auto n = ::send(socket, data, size, 0); // SO_NOSIGPIPE is set on the socket
#endif
                if(n < 0 && errno == EINTR) continue;
                if(n <= 0) throw std::runtime_error("Plugin worker connection lost");
                data += n; size -= size_t(n);
            }
        }
        void readAll(int socket, char* data, size_t size)
        {
            while(size)
            {
#ifdef _WIN32
                const auto n = ::recv(SOCKET(socket), data, int(std::min<size_t>(size, INT_MAX)), 0);
                if(n < 0 && WSAGetLastError() == WSAETIMEDOUT) throw WorkerTimeout(); // SO_RCVTIMEO's
#else
                const auto n = ::recv(socket, data, size, 0);
                if(n < 0 && errno == EINTR) continue;
                if(n < 0 && (errno == EAGAIN || errno == EWOULDBLOCK)) throw WorkerTimeout();
#endif
                if(n <= 0) throw std::runtime_error(n == 0 ? "Plugin worker connection closed" : "Plugin worker connection lost");
                data += n; size -= size_t(n);
            }
        }
    }

    void send(int socket, const std::string& message)
    {
        const auto n = uint32_t(message.size());
        writeAll(socket, reinterpret_cast<const char*>(&n), 4);
        writeAll(socket, message.data(), message.size());
    }

    std::string receive(int socket, size_t maxBytes)
    {
        uint32_t n = 0; readAll(socket, reinterpret_cast<char*>(&n), 4);
        if(n > maxBytes) throw std::runtime_error("Plugin worker message too large");
        std::string data(n, '\0'); readAll(socket, data.data(), n);
        return data;
    }

#ifdef _WIN32
    // The handle's value in the engine, which the worker duplicates from the engine's process (its socket's peer).
    void sendDescriptor(int socket, int fd)
    {
        const int64_t value = fd;
        writeAll(socket, reinterpret_cast<const char*>(&value), sizeof value);
    }
#else
    void sendDescriptor(int socket, int fd)
    {
        char byte = 0; iovec io{&byte, 1};
        alignas(cmsghdr) char control[CMSG_SPACE(sizeof(int))]{};
        msghdr m{}; m.msg_iov = &io; m.msg_iovlen = 1; m.msg_control = control; m.msg_controllen = sizeof(control);
        auto* c = CMSG_FIRSTHDR(&m); c->cmsg_level = SOL_SOCKET; c->cmsg_type = SCM_RIGHTS; c->cmsg_len = CMSG_LEN(sizeof(int));
        std::memcpy(CMSG_DATA(c), &fd, sizeof(int));
        if(sendmsg(socket, &m, 0) != 1) throw std::runtime_error("Cannot pass shared memory to the plugin worker");
    }
#endif
}
