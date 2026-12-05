// SPDX-License-Identifier: AGPL-3.0-or-later
//
// The C++ URID map (core/lv2-host/Urids.h) as a program reading a script from stdin, one command per
// line, and printing one result per line, so tests/differential.rs can feed the same script through
// both and compare every line. Nothing opens a device or a plugin.
//
// This machine has no <lv2/urid/urid.h>; tests/lv2/urid/urid.h declares the types Urids.h uses, and
// the test builds with -I tests so that header stands in for the LV2 one.
//
//   N          map a null URI            -> the id (0)
//   E          map an empty URI          -> the id
//   M <uri>    map <uri>                 -> the id
//   U <id>     unmap <id>                -> the string, or "null"
#include "Urids.h"
#include <cstdio>
#include <iostream>
#include <string>

int main()
{
    oscairn::lv2::Urids urids;
    std::string line;
    while (std::getline(std::cin, line))
    {
        if (line == "N")
        {
            std::printf("%u\n", (unsigned)oscairn::lv2::Urids::map(&urids, nullptr));
        }
        else if (line == "E")
        {
            std::printf("%u\n", (unsigned)oscairn::lv2::Urids::map(&urids, ""));
        }
        else if (line.rfind("M ", 0) == 0)
        {
            const std::string uri = line.substr(2);
            std::printf("%u\n", (unsigned)oscairn::lv2::Urids::map(&urids, uri.c_str()));
        }
        else if (line.rfind("U ", 0) == 0)
        {
            const auto id = (unsigned)std::stoul(line.substr(2));
            const char* const text = oscairn::lv2::Urids::unmap(&urids, id);
            std::printf("%s\n", text ? text : "null");
        }
    }
    return 0;
}