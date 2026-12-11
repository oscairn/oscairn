// SPDX-License-Identifier: AGPL-3.0-or-later
//
// The C++ `oscairn::pluginSearchPaths` (core/plugin-host/src/discovery.cpp) as a program: it prints the
// search paths, one per line, as the byte length then the path's native bytes in hex, so
// tests/plugin_discovery.rs can feed both the same environment and compare every path exactly.
// Nothing opens a device or a plugin.
#include "oscairn/discovery.h"
#include <cstdio>
#include <string>

int main()
{
    const auto paths = oscairn::pluginSearchPaths();
    std::printf("%zu\n", paths.size());
    for (const auto& path : paths)
    {
        const std::string bytes = path.string();
        std::printf("%zu ", bytes.size());
        for (const unsigned char c : bytes) std::printf("%02x", c);
        std::printf("\n");
    }
    return 0;
}
