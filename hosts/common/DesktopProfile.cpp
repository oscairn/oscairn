// SPDX-License-Identifier: AGPL-3.0-or-later
// The desktop's own profile, read from the computer (--device-profile desktop). No screen: the Rust UI
// is the window and sizes itself.
#include "../common/Profile.h"
#ifdef _WIN32
#define NOMINMAX
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#else
#include <unistd.h>
#endif
#include <algorithm>
#include <stdexcept>
#include <thread>

namespace oscairn::standalone
{
    Profile Profile::desktop()
    {
        Profile p;
        p.id = "desktop"; p.name = "This computer";
#if defined(__APPLE__)
        p.platform.os = "macos";
#elif defined(_WIN32)
        p.platform.os = "windows";
#else
        p.platform.os = "linux";
#endif
#if defined(__aarch64__) || defined(__arm__)
        p.platform.cpu = "arm64";
#else
        p.platform.cpu = "x86_64";
#endif
        p.compute.cores = int(std::max(1u, std::thread::hardware_concurrency()));
#ifdef _WIN32
        MEMORYSTATUSEX memory{sizeof memory};
        p.compute.memory = GlobalMemoryStatusEx(&memory) ? int(memory.ullTotalPhys >> 20) : 0;
#else
        p.compute.memory = int((uint64_t(::sysconf(_SC_PHYS_PAGES)) * uint64_t(::sysconf(_SC_PAGE_SIZE))) >> 20);
#endif
        p.reliability = "desktop";
        p.install = {"desktop", "none", "separate", 1};
        p.apps = {"oscairn.performance", "oscairn.library", "oscairn.setlist", "oscairn.recordings", "oscairn.settings"};
        p.alwaysAvailable = {"oscairn.performance", "oscairn.library"};
        return p;
    }

    Profile loadProfile(const std::string& nameOrFile)
    {
        if(nameOrFile.empty() || nameOrFile == "desktop") return Profile::desktop();
        auto p = readProfile(nameOrFile);
        if(p.controller()) throw std::invalid_argument("profile: " + p.id + " is a controller's profile: it joins the device's when connected");
        return p;
    }
}
