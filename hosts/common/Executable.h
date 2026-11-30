// SPDX-License-Identifier: AGPL-3.0-or-later
#pragma once
// This program's own file, which its helpers (oscairn-engine, oscairn-plugin-scan), its themes
// and its plugins are found beside. On Linux, argv[0] as given, taken against the working directory,
// is wrong when the program is started by its bare name through PATH ("Oscairn"): it is a file in the
// working directory that is not there. Linux's own record of it is used there.

#include <filesystem>
#include <string>
#ifdef __linux__
#include <unistd.h>
#elif defined(__APPLE__)
#include <mach-o/dyld.h>
#include <vector>
#endif

namespace oscairn::standalone
{
    inline std::filesystem::path executableFile()
    {
#ifdef __linux__
        char path[4096];
        if(const auto n = ::readlink("/proc/self/exe", path, sizeof path - 1); n > 0 && path[0] == '/') return std::filesystem::path(std::string(path, size_t(n)));
#elif defined(__APPLE__)
        uint32_t size = 0;
        _NSGetExecutablePath(nullptr, &size);
        std::vector<char> path(size);
        if(_NSGetExecutablePath(path.data(), &size) == 0) return std::filesystem::absolute(path.data()).lexically_normal();
#endif
        return {}; // shortcut: no other platform runs the engine yet; add it with its port
    }
}
