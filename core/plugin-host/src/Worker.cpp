// SPDX-License-Identifier: AGPL-3.0-or-later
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
#include "local_transport.h"
#include <afunix.h>
#include <avrt.h>
#include <climits>
#else
#include <poll.h>
#include <sys/mman.h>
#include <sys/resource.h>
#include <sys/socket.h>
#include <sys/stat.h>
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
    // The calling thread's CPU time in nanoseconds (0 if the clock fails).
    static int64_t threadCpuNanoseconds() noexcept
    {
#ifdef _WIN32
        // GetThreadTimes moves only at the clock tick (15.6 ms): a block's time is the thread's cycles.
        ULONG64 cycles = 0;
        return QueryThreadCycleTime(GetCurrentThread(), &cycles) ? int64_t(double(cycles) * secondsPerCycle() * 1e9) : 0;
#else
        timespec t{};
        return clock_gettime(CLOCK_THREAD_CPUTIME_ID, &t) == 0 ? int64_t(t.tv_sec) * 1'000'000'000 + t.tv_nsec : 0;
#endif
    }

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

    namespace { int workerSlot = -2; }
    void setWorkerSlot(int slot) noexcept { workerSlot = slot; }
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
        const char* own = std::getenv(workerSlot >= -1 ? "OSCAIRN_WORKER_AUDIO_CORES" : "OSCAIRN_ENGINE_AUDIO_CORES");
        if((shared && *shared) || (own && *own))
        {
            cpu_set_t cpus; CPU_ZERO(&cpus);
            const auto mask = audioThreadMask(shared, own, workerSlot);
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
    unsigned long crashStatus(int signal) noexcept
    {
        switch(signal)
        {
        case SIGSEGV: return 0xC0000005; // STATUS_ACCESS_VIOLATION
        case SIGILL: return 0xC000001D;  // STATUS_ILLEGAL_INSTRUCTION
        case SIGFPE: return 0xC0000090;  // STATUS_FLOAT_INVALID_OPERATION
        default: return 0xC0000409;      // STATUS_STACK_BUFFER_OVERRUN: abort's, and a fast fail's
        }
    }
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
    int connectEngine(const char* path)
    {
        const auto socket = local::connect(path, 10'000);
        u_long blocking = 0; ioctlsocket(socket, FIONBIO, &blocking); // a blocking socket, as the socketpair end on POSIX
        return int(socket);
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

    int receiveDescriptor(int socket)
    {
        static const HANDLE engine = [&] {
            ULONG peer = 0; DWORD bytes = 0;
            if(WSAIoctl(SOCKET(socket), SIO_AF_UNIX_GETPEERPID, nullptr, 0, &peer, sizeof peer, &bytes, nullptr, nullptr) != 0) return HANDLE(nullptr);
            return OpenProcess(PROCESS_DUP_HANDLE, FALSE, peer);
        }();
        int64_t value = 0;
        readAll(socket, reinterpret_cast<char*>(&value), sizeof value);
        HANDLE own = nullptr;
        if(!engine || !DuplicateHandle(engine, handleOf(int(value)), GetCurrentProcess(), &own, 0, FALSE, DUPLICATE_SAME_ACCESS))
            throw std::runtime_error("No shared memory from the engine");
        return int(intptr_t(own));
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

    int receiveDescriptor(int socket)
    {
        char byte = 0; iovec io{&byte, 1};
        alignas(cmsghdr) char control[CMSG_SPACE(sizeof(int))]{};
        msghdr m{}; m.msg_iov = &io; m.msg_iovlen = 1; m.msg_control = control; m.msg_controllen = sizeof(control);
        if(recvmsg(socket, &m, 0) != 1) throw std::runtime_error("No shared memory from the engine");
        auto* c = CMSG_FIRSTHDR(&m);
        if(!c || c->cmsg_type != SCM_RIGHTS) throw std::runtime_error("No shared memory from the engine");
        int fd; std::memcpy(&fd, CMSG_DATA(c), sizeof(int));
        return fd;
    }
#endif

#ifdef OSCAIRN_HOSTILE_WORKER
    void hostileReport(Shared& s) noexcept; // a test's worker only: overwrites what the plugin reported
#endif
#ifdef OSCAIRN_HOSTILE_SIZES
    void hostileSizes(Shared& s, uint32_t frames, uint32_t inputs, uint32_t outputs, bool wreck) noexcept; // a test's worker only: writes lies into the block's sizes, and takes them back
#endif
#ifdef OSCAIRN_STALLING_WORKER
    void stall() noexcept; // a test's worker only: one block taking long, whatever the plugin
#endif

    namespace
    {
        uint32_t channels(const std::vector<kick::clap::Port>& ports) { uint32_t n = 0; for(const auto& p : ports) n += p.channels; return n; }

        void reply(int socket, const Writer& w) { send(socket, std::string(1, Done) + w.data); }
        void fail(int socket, char kind, const std::string& error) { send(socket, std::string(1, kind) + error); }

        void putPorts(Writer& w, const std::vector<kick::clap::Port>& ports)
        {
            w.u32(uint32_t(ports.size()));
            for(const auto& p : ports) w.u32(p.id).str(p.name).u32(p.channels).u32(p.flags);
        }

        void putParameters(Writer& w, const std::vector<kick::clap::Parameter>& params)
        {
            if(params.size() > maxParameters) throw std::runtime_error("Plugin has too many parameters for a worker");
            w.u32(uint32_t(params.size()));
            for(const auto& q : params)
            {
                w.u32(q.id).str(q.name).str(q.module).f64(q.minimum).f64(q.maximum).f64(q.defaultValue).u32(q.flags).u32(q.widget).u32(q.priority).u32(q.rangeHigh).u32(q.group).u32(q.role).u32(q.view).u32(q.field).u32(q.index);
                w.u32(uint32_t(q.algorithms.size()));
                for(const auto& a : q.algorithms) for(const auto b : a) w.u8(b);
                w.u32(uint32_t(q.seconds.size()));
                for(const auto s : q.seconds) w.f64(s);
            }
        }

        // What the engine needs to know about a plugin node; WorkerHost reads it in this order.
        void describe(Writer& w, const PluginHost& host)
        {
            const auto& d = host.descriptor();
            w.str(d.path).str(d.id).str(d.name).str(d.vendor).str(d.version).str(d.description).u32(uint32_t(d.features.size()));
            for(const auto& f : d.features) w.str(f);
            w.u32(uint32_t(d.lanes.size()));
            for(const auto& [lane, name] : d.lanes) w.u32(lane).str(name);
            putParameters(w, host.parameters());
            putPorts(w, host.inputPorts()); putPorts(w, host.outputPorts());
            w.u32(host.noteInputPorts()).u32(host.noteOutputPorts());
            for(uint32_t i = 0; i < host.noteInputPorts(); ++i) w.u8(host.usesClapNotes(i));
            w.u8(host.supportsState()).u32(host.soundContextCapacity()).u8(host.effectResources().has_value());
            w.u8(host.hasWindow());
            w.u8(host.preparesSnapshots()); w.u8(host.ringsOut()); w.u8(host.savesSounds());
            w.u8(host.voiceBudget()); w.u8(host.honorsVolume());
            w.u8(host.takesSysex()); w.u8(host.emitsSysex());
            w.u8(uint8_t(host.wantsEvents()));
        }

        // A crashing worker may take longer to exit than the hang limit (sanitizers report first), so
        // its signal handler marks every shared block: the engine then names a crash, not a hang.
        constexpr size_t maxNodes = 256;
        std::atomic<Shared*> mapped[maxNodes];
        // It also says which node the crashing thread was in (Doorbell::faulted): the audio thread's or the
        // control thread's, by the thread; none for a thread of a plugin's own, which could be any plugin's.
        enum class Role : uint8_t { Other, Audio, Control };
        thread_local Role role = Role::Other;
        std::atomic<Doorbell*> faultBell{nullptr};
        extern "C" void crashed(int signal)
        {
            if(auto* b = faultBell.load())
                b->faulted.store(role == Role::Audio ? b->rendering.load(std::memory_order_relaxed) : role == Role::Control ? b->serving.load(std::memory_order_relaxed) : UINT32_MAX);
            for(auto& m : mapped) if(auto* s = m.load()) s->crashed.store(uint32_t(signal));
#ifdef _WIN32
            // Ended with the status Windows gives the exception (the engine reads the signal back from it): a CRT signal
            // left to its default would exit with 3, an exit, not a crash.
            TerminateProcess(GetCurrentProcess(), UINT(crashStatus(signal)));
#endif
            std::signal(signal, SIG_DFL);
            std::raise(signal);
        }
#ifdef _WIN32
        // An exception no one handled, on any thread (the CRT's signals reach only the threads it started).
        LONG WINAPI unhandled(EXCEPTION_POINTERS* e)
        {
            const auto status = e && e->ExceptionRecord ? e->ExceptionRecord->ExceptionCode : 0xC0000005;
            if(auto* b = faultBell.load())
                b->faulted.store(role == Role::Audio ? b->rendering.load(std::memory_order_relaxed) : role == Role::Control ? b->serving.load(std::memory_order_relaxed) : UINT32_MAX);
            for(auto& m : mapped) if(auto* s = m.load()) s->crashed.store(uint32_t(crashSignal(status) ? crashSignal(status) : SIGSEGV));
            TerminateProcess(GetCurrentProcess(), UINT(status));
            return EXCEPTION_CONTINUE_SEARCH;
        }
#endif

        // The plugin's sound assets resolve through the engine's store: a request to the engine,
        // answered before the worker's reply to the request it is serving.
        struct EngineAssets final : kick::clap::AssetResolver
        {
            int socket = -1;
            std::string resolve(const std::string& library, const std::string& path, std::string& sha256) override
            {
                send(socket, std::string(1, ResolveAsset) + Writer().str(library).str(path).str(sha256).data);
                Reader r; r.data = receive(socket);
                if(r.data.empty() || r.data[0] != Done) throw std::runtime_error(r.data.empty() ? "No answer from the engine" : r.data.substr(1));
                r.at = 1; auto local = r.str(); sha256 = r.str(); return local;
            }
            kick::clap::AssetReference create(const std::string& file) override
            {
                send(socket, std::string(1, CreateAsset) + Writer().str(file).data);
                Reader r; r.data = receive(socket);
                if(r.data.empty() || r.data[0] != Done) throw std::runtime_error(r.data.empty() ? "No answer from the engine" : r.data.substr(1));
                r.at = 1; kick::clap::AssetReference ref; ref.library = r.str(); ref.path = r.str(); ref.sha256 = r.str(); return ref;
            }
            SampleLocation resolveSample(const std::string& id) override
            {
                send(socket, std::string(1, ResolveSample) + Writer().str(id).data);
                Reader r; r.data = receive(socket);
                if(r.data.empty() || r.data[0] != Done) throw std::runtime_error(r.data.empty() ? "No answer from the engine" : r.data.substr(1));
                r.at = 1; SampleLocation at; at.pack = r.str(); at.offset = r.u64(); at.length = r.u64(); at.preload = r.u64(); return at;
            }
            std::string libraryRoot(const std::string& library, const std::string& minVersion) const override
            {
                send(socket, std::string(1, LibraryRoot) + Writer().str(library).str(minVersion).data);
                Reader r; r.data = receive(socket);
                if(r.data.empty() || r.data[0] != Done) return {};
                r.at = 1; return r.str();
            }
        };

        // Before a node activates (RFC 0025), what it declares goes to the engine, which refits the
        // worker's memory limit (its cgroup's memory.max included) and answers before the plugin
        // allocates. Activations happen only while a request is served, within its exchange; the
        // node is the request's, or the next index for one being made (Init, an effect context).
        struct Reservations
        {
            int socket = -1;
            uint32_t node = UINT32_MAX; // the node the request being served activates; UINT32_MAX: none
            static void activating(void* context, const oscairn_memory_t* declared)
            {
                auto& self = *static_cast<Reservations*>(context);
                if(self.node == UINT32_MAX) return;
                Writer w; w.u32(self.node).u8(declared != nullptr);
                if(declared) w.bytes(declared, sizeof *declared);
                send(self.socket, std::string(1, Reserve) + w.data);
                const auto answer = receive(self.socket);
                if(answer.empty() || answer[0] != Done) throw std::runtime_error(answer.empty() ? "No answer from the engine" : answer.substr(1));
            }
        };

        // A plugin node of the worker. The audio fields are set before the node is published to the
        // audio thread (Audio::live) and are the audio thread's alone from then on; the parameter IDs
        // are read before, as the main thread may re-read the plugin's parameters meanwhile.
        struct Node
        {
            std::shared_ptr<PluginHost> host;
            Shared* shared = nullptr; size_t bytes = 0;
            void* done = nullptr; // Windows: the event the engine waits on for done (waitShared)
            uint64_t revision = 0; // the parameter info the engine has
            std::vector<const float*> in; std::vector<float*> out; std::vector<clap_id> ids;
            uint64_t reported = 0; uint32_t seen = 0;
            uint64_t reread = 0; // the host's valueRevision the engine was told of (Service)
            // RFC 0045's plugin groups: the engine's output guard mirrored (each channel's last good sample, frames faded
            // since), its output as the guard leaves it when that differs (guarded), the engine's last write seen, and
            // whether a block it rendered has not been guarded yet (the guard runs once a node of the worker mixes from it).
            std::vector<float> lastOut, guardedOut; uint32_t fadedFor = 0, published = 0; bool guarded = false, unguarded = false;
#ifdef OSCAIRN_HOSTILE_SIZES
            uint32_t trueFrames = 0, trueInputs = 0, trueOutputs = 0; // the engine's, true until the first wreck
#endif
            void publish() const
            {
                if(!shared) return;
                const auto& params = host->parameters();
                for(uint32_t i = 0; i < shared->parameterCount; ++i) shared->parameterValues[i].store(host->parameterValue(params[i].id), std::memory_order_relaxed);
            }
#ifdef _WIN32
            ~Node() { if(done) CloseHandle(done); }
#endif
        };

        // The worker's one audio thread and what the control thread shares with it: the nodes with a
        // shared block, by index (null: none there), and a count of its passes over them, odd while
        // it is in one, so a node taken out is let go only once no pass can still be using it.
        struct Audio
        {
            Doorbell* bell = nullptr;
            void* ring = nullptr; // Windows: the doorbell's event (waitShared)
            std::atomic<Node*> live[maxNodes]{};
            std::atomic<uint32_t> count{0}, passes{0};
            std::atomic<uint32_t> rendered{0}; // passes that rendered a block: whether the control thread has values to refresh
            std::atomic<bool> stop{false};
            double rate = 48000; uint32_t frames = 0;
        };

        // RFC 0045's plugin groups: the engine's output guard (audio_cpp.cpp's audio_finish, Graph::outputBound) on a
        // node's last block, as the engine will run it on the same output, so a node mixed from it here hears what it
        // would in the engine: a block with a sample not finite or past the bound fades from the last good samples.
        // Only for a node another of the worker mixes from (mix): the engine guards what it reads from a worker itself.
        constexpr float outputBound = 1e6f;
        // The largest magnitude in the channels, as bits (the Rust core's magnitude): past outputBound's for a sample
        // past it, infinite or NaN. Four lanes at a time in two running maxima: GCC at -O2 (the device build) leaves a
        // loop of one running value scalar, which on the A53 cost about 14 us a block over an instrument's 18 channels.
        uint32_t magnitude(const std::vector<float*>& out, uint32_t channels, uint32_t frames)
        {
#ifdef _MSC_VER // no vector extensions: the plain loop, which MSVC vectorizes itself
            uint32_t most = 0;
            for(uint32_t c = 0; c < channels; ++c)
                for(uint32_t i = 0; i < frames; ++i) most = std::max(most, std::bit_cast<uint32_t>(out[c][i]) & 0x7fffffffu);
            return most;
#else
            using Lanes = uint32_t __attribute__((vector_size(16)));
            Lanes a{}, b{};
            uint32_t most = 0;
            auto take = [](Lanes& m, const float* x) { Lanes v; std::memcpy(&v, x, sizeof v); v &= 0x7fffffffu; m = m > v ? m : v; };
            for(uint32_t c = 0; c < channels; ++c)
            {
                const float* x = out[c]; uint32_t i = 0;
                for(; i + 8 <= frames; i += 8) { take(a, x + i); take(b, x + i + 4); }
                for(; i < frames; ++i) most = std::max(most, std::bit_cast<uint32_t>(x[i]) & 0x7fffffffu);
            }
            for(int l = 0; l < 4; ++l) most = std::max({most, a[l], b[l]});
            return most;
#endif
        }
        void guard(Node& n)
        {
            auto& s = *n.shared;
            const uint32_t channels = std::min<uint32_t>(s.outputChannels - (s.ringOut ? 0 : s.ringOutChannels), uint32_t(n.lastOut.size()));
            const uint32_t frames = std::min(s.frames, s.maxFrames), fade = std::max(1u, uint32_t(s.sampleRate * .001));
            const bool bad = magnitude(n.out, channels, frames) > std::bit_cast<uint32_t>(outputBound);
            n.guarded = bad;
            if(!bad) { for(uint32_t c = 0; c < channels; ++c) n.lastOut[c] = frames ? n.out[c][frames - 1] : n.lastOut[c]; n.fadedFor = 0; return; }
            for(uint32_t c = 0; c < channels; ++c)
                for(uint32_t f = 0; f < frames; ++f)
                    n.guardedOut[size_t(c) * s.maxFrames + f] = n.fadedFor + f < fade ? n.lastOut[c] * float(fade - 1 - n.fadedFor - f) / float(fade) : 0.f;
            n.fadedFor = std::min(fade, n.fadedFor + frames);
        }
        // A node's input mixed from the other nodes of its group as the engine's audio core mixes a step's (audio_mix):
        // in route order, the first route into a channel writing it, a channel without one silent. Compiled with
        // -ffp-contract=off, as the engine core is, so every sample is the same.
        void mix(Node& n, const std::atomic<Node*>* live, uint32_t count)
        {
            auto& s = *n.shared;
            const uint32_t frames = std::min(s.frames, s.maxFrames), routes = std::min<uint32_t>(s.fusedCount, OSCAIRN_WORKER_MAX_FUSED);
            bool written[64]{};
            for(uint32_t k = 0; k < routes; ++k) if(s.fused[k].to < std::min<uint32_t>(s.inputChannels, 64)) written[s.fused[k].to] = true;
            for(uint32_t c = 0; c < s.inputChannels; ++c) if(c >= 64 || !written[c]) std::fill_n(s.input(c), frames, 0.f);
            for(uint32_t k = 0; k < routes; ++k)
            {
                const auto& r = s.fused[k];
                Node* source = r.node < count ? live[r.node].load(std::memory_order_acquire) : nullptr;
                if(r.to >= s.inputChannels || !source || !source->shared || r.from >= source->lastOut.size()) continue;
                // Guarded once a block, at the first route from it: a block the engine wrote (published), or one it rendered.
                if(r.published ? source->published != source->shared->published : source->unguarded) { source->published = source->shared->published; source->unguarded = false; guard(*source); }
                const float* from = source->guarded ? source->guardedOut.data() + size_t(r.from) * source->shared->maxFrames : source->out[r.from];
                float* dest = s.input(r.to);
                if(r.live)
                {
                    const float start = r.start, end = r.end;
                    if(start != end)
                    {
                        const float step = (end - start) / float(frames);
                        for(uint32_t i = 0; i < frames; ++i) { const float g = r.gain * (start + step * float(i + 1)); dest[i] = r.first ? from[i] * g : dest[i] + from[i] * g; }
                        continue;
                    }
                    const float g = r.gain * end;
                    if(r.first) for(uint32_t i = 0; i < frames; ++i) dest[i] = from[i] * g;
                    else for(uint32_t i = 0; i < frames; ++i) dest[i] += from[i] * g;
                    continue;
                }
                if(r.first)
                {
                    if(r.gain == 1.f) std::copy_n(from, frames, dest);
                    else for(uint32_t i = 0; i < frames; ++i) dest[i] = from[i] * r.gain;
                }
                else if(r.gain == 1.f) for(uint32_t i = 0; i < frames; ++i) dest[i] += from[i];
                else for(uint32_t i = 0; i < frames; ++i) dest[i] += from[i] * r.gain;
            }
        }

        // One node's block, as the engine handed it.
        void render(Node& n, uint32_t index, Doorbell& bell, const std::atomic<Node*>* live, uint32_t nodes)
        {
            auto& s = *n.shared; auto& host = *n.host;
            const auto woke = std::chrono::steady_clock::now();
            const auto cpuAtWake = threadCpuNanoseconds();
            if(s.fusedCount) mix(n, live, nodes);
            if(s.panic.exchange(0, std::memory_order_acq_rel)) host.panic();
            if(s.restedBlocks) { host.rested(s.restedFrames, s.restedBlocks); std::fill(n.lastOut.begin(), n.lastOut.end(), 0.f); n.fadedFor = 0; } // its steady time and idle blocks go on by them; the guard saw silence
            // oscairn.voice-budget: the engine's new limits, before the block, as kick::clap::Host takes them.
            if(s.setLimits) host.setVoiceLimits(s.voiceLimit, s.voiceContexts, std::min(s.voiceContextCount, OSCAIRN_VOICE_BUDGET_MAX_CONTEXTS));
            uint32_t events = 0; // SysEx pointed at this process's mapping of the pool
            for(uint32_t i = 0; i < std::min(s.eventCount, maxEvents); ++i) if(unshare(s.events[i], s.inputBytes())) s.events[events++] = s.events[i];
#ifdef OSCAIRN_HOSTILE_SIZES
            hostileSizes(s, n.trueFrames, n.trueInputs, n.trueOutputs, false); // the plugin's host reads them
#endif
#ifdef OSCAIRN_STALLING_WORKER
            stall();
#endif
            bell.rendering.store(index, std::memory_order_relaxed);
            const bool ok = host.process(n.in.data(), s.inputChannels, n.out.data(), s.outputChannels - (s.ringOut ? 0 : s.ringOutChannels), s.frames,
                                         events ? s.events : nullptr, events, s.hasTransport ? &s.transport : nullptr);
            bell.rendering.store(UINT32_MAX, std::memory_order_relaxed);
            // Values the plugin reported while processing are published with the block, so the
            // engine reads them right after it, as from a plugin in the engine.
            if(const auto reports = host.parameterReports(); reports != n.reported)
            {
                n.reported = reports;
                for(uint32_t i = 0; i < s.parameterCount; ++i) s.parameterValues[i].store(host.parameterValue(n.ids[i]), std::memory_order_relaxed);
            }
            uint32_t count = 0; const auto* emitted = host.outputEvents(count);
            uint32_t kept = 0;
            if(auto* pool = s.outputBytes()) pool->used = 0;
            for(uint32_t i = 0; i < count && kept < maxOutputEvents; ++i)
            {
                s.outputs[kept] = emitted[i];
                if(share(s.outputs[kept], s.outputBytes())) ++kept;
            }
            s.outputCount = kept; s.ok = ok;
            s.outputDrops.store(host.outputEventDrops() + (count - kept), std::memory_order_relaxed);
            const auto st = host.statistics();
            s.blocks.store(st.blocks); s.droppedEvents.store(st.droppedEvents); s.processErrors.store(st.processErrors);
            s.deadlineMisses.store(st.deadlineMisses); s.controlSilences.store(st.controlSilences); s.idleBlocks.store(st.idleBlocks);
            s.lastMicroseconds.store(st.lastMicroseconds); s.maximumMicroseconds.store(st.maximumMicroseconds);
            s.asleep.store(host.asleep() ? 1 : 0, std::memory_order_relaxed);
            s.restful.store(host.restful() ? 1 : 0, std::memory_order_relaxed);
            s.reset = host.wasReset();
            n.unguarded = true; // guarded when a node of this worker first mixes from this block (mix), not before
            {
                double cost = 0; const oscairn_voice_budget_note_t* notes = nullptr; uint32_t noteCount = 0;
                s.activeVoices = host.voiceReport(cost, notes, noteCount); s.voiceCost = cost;
                s.voiceNoteCount = notes ? std::min(noteCount, maxVoiceNotes) : 0;
                std::copy_n(notes, s.voiceNoteCount, s.voiceNotes);
                const oscairn_voice_budget_importance_t* lists = nullptr;
                const uint32_t contexts = host.importanceReport(lists);
                s.importanceCount = lists ? std::min<uint32_t>(contexts, OSCAIRN_VOICE_BUDGET_MAX_CONTEXTS) : 0;
                for(uint32_t i = 0; i < s.importanceCount; ++i) // each list and the entries it counts: the engine reads no further
                {
                    auto& to = s.importance[i]; const auto& from = lists[i];
                    to.context = from.context; to.voices = from.voices; to.count = from.count; to.weight = from.weight;
                    std::copy_n(from.least, std::min<uint32_t>(from.count, OSCAIRN_VOICE_BUDGET_LEAST), to.least);
                }
            }
#ifdef OSCAIRN_HOSTILE_WORKER
            hostileReport(s);
#endif
#ifdef OSCAIRN_HOSTILE_SIZES
            hostileSizes(s, n.trueFrames, n.trueInputs, n.trueOutputs, true); // lies, for the engine's audio thread
#endif
            s.wokeAt = std::chrono::nanoseconds(woke.time_since_epoch()).count();
            s.doneAt = std::chrono::nanoseconds(std::chrono::steady_clock::now().time_since_epoch()).count();
            s.cpuNs = threadCpuNanoseconds() - cpuAtWake;
            s.cpuMicroseconds.store(s.cpuMicroseconds.load(std::memory_order_relaxed) + double(s.cpuNs) / 1e3, std::memory_order_relaxed);
            s.done.store(n.seen, std::memory_order_release);
            // The engine's thread is woken only when it said it sleeps on done (Shared::waiting): the
            // fence orders the store above before that read, as the engine's orders its flag before its read of done.
            std::atomic_thread_fence(std::memory_order_seq_cst);
            if(s.waiting.load(std::memory_order_relaxed)) wakeShared(s.done, n.done);
        }

        // The worker's audio thread: every node with a block pending, in node order, behind the one
        // doorbell. RFC 0045's spin: asleep until shortly before the next period's first block is due
        // (a period after the last period's came), then polling until one comes or as long again
        // after; only while blocks keep coming.
        void audio(Audio& a)
        {
            auto& bell = *a.bell;
            role = Role::Audio;
            makeRealtime(1e6 * a.frames / a.rate); // the block period, not the larger shared buffer
#ifdef RUSAGE_THREAD
            // Faults counted from here, rendering: the thread's own start (its stack, its scheduling) is not the audio path.
            rusage started{}; getrusage(RUSAGE_THREAD, &started);
#endif

            std::chrono::steady_clock::time_point periodStart{};
            std::chrono::nanoseconds period{};
            uint32_t spin = 0; // the spinNs of the last pass's requests
            Node* rendered[maxNodes];
            auto sleep = [&](uint32_t rung, std::chrono::nanoseconds timeout) {
                bell.sleeping.store(1, std::memory_order_seq_cst);
                if(bell.ring.load(std::memory_order_seq_cst) == rung) waitShared(bell.ring, rung, timeout, a.ring);
                bell.sleeping.store(0, std::memory_order_relaxed);
            };
            for(;;)
            {
                // Read before the pass: a block handed after it moves the ring, so it is never slept through.
                const uint32_t rung = bell.ring.load(std::memory_order_seq_cst);
                uint32_t n = 0;
                a.passes.fetch_add(1, std::memory_order_seq_cst); // seq_cst with the live loads: detach's wait relies on it
                const uint32_t count = std::min<uint32_t>(a.count.load(std::memory_order_acquire), maxNodes);
                for(uint32_t i = 0; i < count; ++i)
                {
                    Node* node = a.live[i].load(std::memory_order_seq_cst);
                    if(!node) continue;
                    const auto next = node->shared->request.load(std::memory_order_acquire);
                    if(next == node->seen) continue;
                    // A node of a group's block waits in the pass for the sources rendered with it (RFC 0045's plugin groups).
                    if(const auto& f = *node->shared; f.fusedCount && std::any_of(f.fused, f.fused + std::min<uint32_t>(f.fusedCount, OSCAIRN_WORKER_MAX_FUSED), [&](const oscairn_worker_fused& r) {
                           Node* source = !r.published && r.node < count ? a.live[r.node].load(std::memory_order_acquire) : nullptr;
                           return source && source != node && source->shared->request.load(std::memory_order_acquire) != source->seen; }))
                        continue; // its sources render later in this pass, it in the next
                    node->seen = next;
                    const auto& s = *node->shared;
                    period = std::chrono::nanoseconds(int64_t(1e9 * std::min(s.frames, a.frames) / (s.sampleRate > 0 ? s.sampleRate : a.rate)));
                    // A later wave of the same period does not move its start.
                    if(const auto now = std::chrono::steady_clock::now(); now - periodStart > period / 2) periodStart = now;
                    spin = std::max(n ? spin : 0u, std::min<uint32_t>(s.spinNs, 2'000'000));
                    render(*node, i, bell, a.live, count);
                    rendered[n++] = node;
                }
#ifdef RUSAGE_THREAD
                // After the blocks are handed back, so the system call is not in their round trips; once a pass.
                if(rusage u{}; n && getrusage(RUSAGE_THREAD, &u) == 0)
                    for(uint32_t i = 0; i < n; ++i)
                    {
                        auto& s = *rendered[i]->shared;
                        s.minorFaults.store(uint64_t(u.ru_minflt - started.ru_minflt), std::memory_order_relaxed);
                        s.majorFaults.store(uint64_t(u.ru_majflt - started.ru_majflt), std::memory_order_relaxed);
                        s.involuntarySwitches.store(uint64_t(u.ru_nivcsw), std::memory_order_relaxed);
                    }
#else
                (void)rendered;
#endif
                a.passes.fetch_add(1, std::memory_order_acq_rel);
                if(n) a.rendered.fetch_add(1, std::memory_order_relaxed);
                if(n) continue; // another node's block may have come meanwhile
                if(a.stop.load(std::memory_order_acquire)) return;
                if(spin && periodStart.time_since_epoch().count())
                {
                    const auto due = periodStart + period;
                    if(const auto early = due - std::chrono::nanoseconds(spin) - std::chrono::steady_clock::now(); early > std::chrono::nanoseconds::zero())
                        sleep(rung, early);
                    for(const auto until = due + std::chrono::nanoseconds(spin); bell.ring.load(std::memory_order_acquire) == rung && std::chrono::steady_clock::now() < until;) relax();
                    if(bell.ring.load(std::memory_order_acquire) != rung) continue;
                    spin = 0; // blocks stopped coming: no more spinning until they come again
                }
                sleep(rung, std::chrono::seconds(1));
            }
        }
    }

    int run(int socket)
    {
        setPlacementPolicy({}); // the worker hosts the plugin itself
        role = Role::Control;
#ifdef _WIN32
        for(const int signal : {SIGABRT, SIGSEGV, SIGILL, SIGFPE}) std::signal(signal, crashed);
        SetUnhandledExceptionFilter(unhandled);
        secondsPerCycle(); // measured here, not in the audio thread's first block
#else
        for(const int signal : {SIGABRT, SIGSEGV, SIGBUS, SIGILL, SIGFPE}) std::signal(signal, crashed);
#endif
        std::vector<std::unique_ptr<Node>> nodes; // by index; null once destroyed, and the index then given to the next node
        Audio sound; std::thread audioThread;
        EngineAssets assets; assets.socket = socket;
        Reservations reservations; reservations.socket = socket;
        kick::clap::Host::observeActivations(&Reservations::activating, &reservations);
        double rate = 48000; uint32_t frames = 0; auto mode = ProcessingMode::Realtime;
        auto node = [&](uint32_t i) -> Node& { if(i >= nodes.size() || !nodes[i]) throw std::runtime_error("No such plugin node"); return *nodes[i]; };
        auto vacant = [&] { uint32_t i = 0; while(i < nodes.size() && nodes[i]) ++i; return i; }; // the index the next node gets
        // Replies with the node's index and description, then maps the shared block the engine
        // sends for it, if any (a node kept only to create contexts from has none), and hands it to
        // the audio thread.
        auto attach = [&](std::shared_ptr<PluginHost> host) {
            const uint32_t index = vacant();
            if(index >= maxNodes) throw std::runtime_error("Too many plugins in one worker");
            host->setAssets(&assets);
            auto n = std::make_unique<Node>(); n->host = std::move(host);
            Writer w; w.u32(index); describe(w, *n->host); reply(socket, w);
            n->revision = n->host->parameterRevision();
            Reader r; r.data = receive(socket);
            if(r.u8())
            {
                const int fd = receiveDescriptor(socket);
#ifdef _WIN32
                n->done = handleOf(receiveDescriptor(socket)); // its done's event, which the engine sends after the block
                size_t bytes = 0;
                void* memory = mapView(fd, bytes);
                closeHandle(fd);
                if(!memory) throw std::runtime_error("Cannot map shared memory");
                if(bytes < Shared::bytes(channels(n->host->inputPorts()), channels(n->host->outputPorts()), frames))
                    { unmapView(memory); throw std::runtime_error("Shared memory is too small"); }
                n->bytes = bytes;
#else
                struct stat info{};
                if(fstat(fd, &info) != 0 || size_t(info.st_size) < Shared::bytes(channels(n->host->inputPorts()), channels(n->host->outputPorts()), frames))
                    { close(fd); throw std::runtime_error("Shared memory is too small"); }
                n->bytes = size_t(info.st_size);
                void* memory = mmap(nullptr, n->bytes, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
                close(fd);
                if(memory == MAP_FAILED) throw std::runtime_error("Cannot map shared memory");
#endif
                dirtyPages(memory, n->bytes); // before the audio thread writes it (the engine waits for this reply)
                auto& s = *(n->shared = static_cast<Shared*>(memory));
                // Its SysEx pools where the engine put them: inside the block, after its audio.
                for(const auto at : {s.inputPool, s.outputPool})
                    if(at && (at < Shared::audioEnd(s.inputChannels, s.outputChannels, s.maxFrames) || at % 8 || size_t(at) + sizeof(kick::clap::SysexPool) > n->bytes))
                    { mapped[index].store(nullptr); munmap(memory, n->bytes); n->shared = nullptr; throw std::runtime_error("Shared memory's SysEx pools are out of place"); }
                mapped[index].store(n->shared);
                n->host->mirrorWake(&s.wake);
                n->publish();
                n->ids.resize(s.parameterCount);
                for(uint32_t i = 0; i < s.parameterCount; ++i) n->ids[i] = n->host->parameters()[i].id;
                for(uint32_t c = 0; c < s.inputChannels; ++c) n->in.push_back(s.input(c));
                for(uint32_t c = 0; c < s.outputChannels; ++c) n->out.push_back(s.output(c));
                n->lastOut.assign(s.outputChannels, 0.f); n->guardedOut.assign(size_t(s.outputChannels) * s.maxFrames, 0.f); n->published = s.published;
                n->reported = n->host->parameterReports();
                n->reread = n->host->valueRevision();
                n->seen = s.done.load(std::memory_order_acquire); // a request may already be waiting
#ifdef OSCAIRN_HOSTILE_SIZES
                n->trueFrames = s.maxFrames; n->trueInputs = s.inputChannels; n->trueOutputs = s.outputChannels;
#endif
            }
            if(index == nodes.size()) nodes.emplace_back();
            nodes[index] = std::move(n);
            // Published at a block boundary: the audio thread takes it at its next pass.
            if(nodes[index]->shared)
            {
                sound.live[index].store(nodes[index].get(), std::memory_order_release);
                if(sound.count.load(std::memory_order_relaxed) <= index) sound.count.store(index + 1, std::memory_order_release);
            }
            reply(socket, Writer{});
        };
        // Takes a node from the audio thread, waiting out any pass that may still be using it (at most
        // the blocks of one pass), then unloads it: the other nodes' audio goes on throughout.
        auto detach = [&](uint32_t index) {
            auto& n = *nodes[index];
            void* memory = n.shared; const size_t bytes = n.bytes;
            if(n.shared)
            {
                sound.live[index].store(nullptr, std::memory_order_seq_cst);
                if(const auto pass = sound.passes.load(std::memory_order_seq_cst); pass & 1)
                    while(sound.passes.load(std::memory_order_acquire) == pass) std::this_thread::yield();
                mapped[index].store(nullptr);
                n.host->mirrorWake(nullptr); n.shared = nullptr;
            }
            nodes[index].reset(); // the plugin unloaded first: none of its threads can set the wake word once unmapped
            if(memory) munmap(memory, bytes);
        };
        auto stopAll = [&] {
            if(audioThread.joinable())
            {
                sound.stop.store(true, std::memory_order_release);
                sound.bell->ring.fetch_add(1, std::memory_order_seq_cst); wakeShared(sound.bell->ring, sound.ring);
                audioThread.join();
            }
            for(uint32_t i = 0; i < nodes.size(); ++i) if(nodes[i]) detach(i);
            nodes.clear();
        };
        bool windows = false; // a plugin window opened here: from then on the platform's window events run between requests
        uint32_t refreshed = 0; // sound.rendered when the values were last refreshed
        for(;;)
        {
            // A plugin's values change in its blocks and in requests (each refreshes them after it). While its
            // audio thread renders, they are copied every 10 ms; with no block rendered since the last copy (an
            // instance kept warm, a Performance not playing) this thread sleeps until the engine asks: nothing
            // the audio thread does depends on it (it serves the socket; the audio thread its doorbell).
            const uint32_t rendered = sound.rendered.load(std::memory_order_relaxed);
            int ready = pollIn(socket, windows ? 0 : rendered != refreshed ? 10 : -1);
            if(ready == 0 && windows && kick::clap::runWindowEvents(socket, 10)) ready = pollIn(socket, 0);
            else if(ready == 0 && windows) ready = pollIn(socket, 10); // a platform whose plugins run their windows themselves
            // The plugin is serviced only when the engine asks, as in the engine; values are refreshed meanwhile.
            if(ready == 0) { if(rendered != refreshed) { refreshed = rendered; for(const auto& n : nodes) if(n) n->publish(); } continue; }
            if(ready < 0) { if(errno == EINTR) continue; break; }
            Reader r;
            try { r.data = receive(socket); } catch(const std::exception&) { break; }
            struct Served { uint32_t& node; Doorbell* bell; ~Served() { node = UINT32_MAX; if(bell) bell->serving.store(UINT32_MAX, std::memory_order_relaxed); } } served{reservations.node, sound.bell}; // this request only
            try
            {
                const auto op = Op(r.u8());
                // The worker's rate, block and mode, then its doorbell (a descriptor); its audio thread starts.
                if(op == Op::Init)
                {
                    const int fd = receiveDescriptor(socket);
#ifdef _WIN32
                    const int ring = receiveDescriptor(socket); // the doorbell's event
                    size_t bytes = sizeof(Doorbell); // a view past the mapping's end fails
                    void* memory = mapView(fd, bytes);
                    closeHandle(fd);
                    if(!memory) { closeHandle(ring); throw std::runtime_error("Cannot map the worker's doorbell"); }
                    if(audioThread.joinable()) closeHandle(ring);
                    else sound.ring = handleOf(ring);
#else
                    void* memory = MAP_FAILED;
                    if(struct stat info{}; fstat(fd, &info) == 0 && size_t(info.st_size) >= sizeof(Doorbell))
                        memory = mmap(nullptr, sizeof(Doorbell), PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
                    close(fd);
                    if(memory == MAP_FAILED) throw std::runtime_error("Cannot map the worker's doorbell");
#endif
                    if(audioThread.joinable()) { munmap(memory, sizeof(Doorbell)); throw std::runtime_error("Worker already started"); }
                    dirtyPages(memory, sizeof(Doorbell));
                    rate = r.f64(); frames = r.u32(); mode = r.u8() ? ProcessingMode::Offline : ProcessingMode::Realtime;
                    sound.bell = static_cast<Doorbell*>(memory); sound.rate = rate; sound.frames = frames;
                    served.bell = sound.bell; faultBell.store(sound.bell);
                    audioThread = std::thread(audio, std::ref(sound));
                    reply(socket, Writer{});
                    continue;
                }
                if(op == Op::Load)
                {
                    if(!sound.bell) throw std::runtime_error("Worker not started");
                    const auto path = r.str(), id = r.str(); const auto room = r.u64();
                    reservations.node = vacant(); sound.bell->serving.store(reservations.node, std::memory_order_relaxed);
                    attach(loadPlugin(path, id, rate, frames, mode, {}, room));
                    continue;
                }
                if(op == Op::Shutdown) { stopAll(); reply(socket, Writer{}); return 0; }
                const auto index = r.u32();
                auto& n = node(index);
                auto& host = *n.host;
                reservations.node = op == Op::CreateEffectContext ? vacant() : index;
                if(sound.bell) sound.bell->serving.store(reservations.node, std::memory_order_relaxed);
                Writer w;
                switch(op)
                {
                case Op::Service:
                {
                    host.service(); n.publish();
                    kick::clap::Event e; std::vector<kick::clap::Event> events;
                    while(events.size() < 4096 && host.popOutput(e)) events.push_back(e);
                    w.u32(uint32_t(events.size()));
                    for(const auto& x : events) w.bytes(x.bytes.data(), x.bytes.size());
                    // Values read again with no events (a values rescan), 1, which the engine then compares
                    // (Session::service); 2: a host that cannot tell (PluginHost::unreportedValues), compared always.
                    const auto reread = host.valueRevision();
                    w.u8(reread == PluginHost::unreportedValues ? 2 : reread != n.reread); n.reread = reread;
                    // An info rescan, which the plugin's host takes in service: the new info follows.
                    const auto revision = host.parameterRevision();
                    w.u8(revision != n.revision);
                    if(revision != n.revision) { putParameters(w, host.parameters()); n.revision = revision; }
                    break;
                }
                // Published at once, so the engine reads the new value right after setting it, as in the engine.
                case Op::SetParameter: { const auto id = r.u32(); const auto v = r.f64(); w.u8(host.setParameter(id, v)); n.publish(); break; }
                case Op::Gesture: { const auto id = r.u32(); const bool begin = r.u8(); w.u8(host.parameterGesture(id, begin)); break; }
                case Op::Event: { kick::clap::Event e; r.bytes(e.bytes.data(), e.bytes.size()); w.u8(host.sendEvent(e)); break; }
                case Op::ParameterText: { const auto id = r.u32(); w.str(host.parameterText(id, r.f64())); break; }
                case Op::SaveState: host.saveState(r.str()); break;
                case Op::LoadState: host.loadState(r.str()); n.publish(); break;
                case Op::SaveSnapshot: host.saveSnapshot(r.str()); break;
                case Op::LoadSnapshot: host.loadSnapshot(r.str()); n.publish(); break;
                case Op::CreateEffectContext: attach(host.createEffectContext()); continue;
                case Op::DestroyNode: detach(index); break;
                case Op::EffectResources:
                {
                    const auto res = host.effectResources();
                    w.u8(res.has_value());
                    if(res) w.bytes(&*res, sizeof *res);
                    break;
                }
                case Op::SoundContexts:
                {
                    const auto contexts = host.soundContexts();
                    w.u32(uint32_t(contexts.size()));
                    for(const auto& c : contexts) w.bytes(&c, sizeof c);
                    break;
                }
                case Op::PrepareSound:
                {
                    const auto name = r.str();
                    std::vector<oscairn_sound_parameter_t> values(r.u32());
                    for(auto& v : values) { v.id = r.u32(); v.value = r.f64(); }
                    const auto state = r.str(), preset = r.str(), sfz = r.str(), library = r.str(), directory = r.str();
                    w.u32(host.prepareSound(name, values, state, preset, sfz, library, directory));
                    n.publish();
                    break;
                }
                case Op::SelectSound: { const auto id = r.u32(); const auto channel = int16_t(r.u32()); w.u8(host.selectSound(id, channel)); break; }
                case Op::DiscardSound: { const auto id = r.u32(); const bool cut = r.u8(); w.u8(host.discardSound(id, cut)); break; }
                case Op::ChokeRetiring: w.u8(host.chokeRetiring()); break;
                case Op::PrepareSnapshot: { for(const auto id : host.prepareSnapshot(r.str())) w.u32(id); n.publish(); break; }
                case Op::SaveSound: { const auto id = r.u32(); host.saveSound(id, r.str()); break; }
                case Op::SoundValues:
                {
                    const auto values = host.soundValues(r.u32());
                    w.u32(uint32_t(values.size()));
                    for(const auto& v : values) w.u32(v.id).f64(v.value);
                    break;
                }
                // Presets are not listed here: the engine's side lists them through the isolated
                // scan helper, so this worker's control thread never runs a preset provider.
                case Op::LoadPreset: host.loadPreset(r.str()); n.publish(); break;
                case Op::AssetDependencies:
                {
                    const auto refs = host.assetDependencies();
                    w.u32(uint32_t(refs.size()));
                    for(const auto& a : refs) w.str(a.library).str(a.path).str(a.sha256).u8(a.optional);
                    break;
                }
                case Op::Memory:
                {
                    const auto declared = host.declaredMemory();
                    w.u8(declared.has_value());
                    if(declared) w.bytes(&*declared, sizeof *declared);
                    break;
                }
                case Op::SetMemoryRoom: host.setMemoryRoom(r.u64()); break;
                case Op::ActiveOutputs: host.setActiveOutputs(r.u64()); break;
                case Op::Window: { const bool show = r.u8(); host.showWindow(show, r.str()); windows = windows || show; break; }
                case Op::Reset: w.u8(host.reset()); break;
                case Op::Reconfigure: rate = r.f64(); host.reconfigure(rate, frames); break; // and the plugins loaded later load at it
                default: throw std::runtime_error("Unknown worker request");
                }
                reply(socket, w);
            }
            catch(const std::invalid_argument& e) { try { fail(socket, Invalid, e.what()); } catch(const std::exception&) { break; } }
            catch(const std::exception& e) { try { fail(socket, Failed, e.what()); } catch(const std::exception&) { break; } }
        }
        stopAll();
        kick::clap::Host::observeActivations(nullptr, nullptr);
        return 0;
    }
}
