// SPDX-License-Identifier: AGPL-3.0-or-later
// oscairn-plugin-worker FD [MEMORY_LIMIT]: hosts one plugin for an engine connected on socket FD (RFC 0010). On Windows
// (RFC 0041) the first argument is the path the engine listens at for this worker instead (local::acceptChild).
#include "Worker.h"
#include "oscairn/plugin_host.h"
#include "oscairn/realtime.h"
#include <algorithm>
#include <cstdio>
#include <csignal>
#include <cstdlib>
#ifdef _WIN32
#include <timeapi.h>
#else
#include <sys/resource.h>
#endif
#if defined(__SANITIZE_ADDRESS__) || defined(__SANITIZE_THREAD__)
#define OSCAIRN_SANITIZED 1
#elif defined(__has_feature)
#if __has_feature(address_sanitizer) || __has_feature(thread_sanitizer)
#define OSCAIRN_SANITIZED 1
#endif
#endif

int main(int argc, char** argv)
{
    oscairn::ignoreTickSignal();
    if(argc < 2 || argc > 4) return 2;
    oscairn::worker::setWorkerSlot(argc == 4 ? std::atoi(argv[3]) : -1); // RFC 0045: its slot over the workers' audio cores
#ifdef _WIN32
    // No error dialog for a crash or a missing file: the engine sees the exit and restarts the worker.
    SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX | SEM_NOOPENFILEERRORBOX);
    // The system timer at 1 ms for this process's life (Windows 10 2004 on: per process), not 15.6: a worker only renders,
    // and its waits and its plugins' sleeps otherwise round up to the tick, several block periods.
    timeBeginPeriod(1);
#else
    std::signal(SIGPIPE, SIG_IGN);
#endif
#if defined(__linux__) && !defined(OSCAIRN_SANITIZED)
    // The engine's supervisor enforces the memory limit on resident memory; Linux also enforces
    // address space. That runs well above resident memory (a native engine's worker reserves a
    // gigabyte it never touches), so four times the limit: a backstop for allocations faster than
    // the supervisor.
    if(argc == 3) if(const uint64_t limit = std::strtoull(argv[2], nullptr, 10))
    {
        const rlim_t space = rlim_t(std::min<uint64_t>(limit, RLIM_INFINITY / 4) * 4);
        rlimit r{space, space}; setrlimit(RLIMIT_AS, &r);
    }
#endif
    oscairn::disableTransparentHugePages("oscairn-plugin-worker"); // before the memory is locked or allocated
    // RFC 0025: locked at instrument and above; a committed plugin's worker after the apps in the
    // out-of-memory order, since RFC 0010 restarts it.
    if(const auto missed = oscairn::applyMemoryPolicy(300); !missed.empty() && std::getenv("OSCAIRN_RELIABILITY"))
        std::fprintf(stderr, "oscairn-plugin-worker: %s\n", missed.c_str());
#ifdef _WIN32
    int socket = -1;
    try { socket = oscairn::worker::connectEngine(argv[1]); }
    catch(const std::exception& e) { std::fprintf(stderr, "oscairn-plugin-worker: cannot reach the engine: %s\n", e.what()); return 2; }
    return oscairn::worker::run(socket);
#else
    return oscairn::worker::run(std::atoi(argv[1]));
#endif
}
