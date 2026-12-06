// SPDX-License-Identifier: AGPL-3.0-or-later
//
// The C++ URID map (core/lv2-host/Urids.h) as a program reading a script from stdin, one command per
// line, and printing one result per line, so tests/differential.rs can feed the same script through
// both and compare every line. Nothing opens a device or a plugin.
//
//   N          map a null URI            -> the id (0)
//   E          map an empty URI          -> the id
//   M <uri>    map <uri>                 -> the id
//   U <id>     unmap <id>                -> the string, or "null"
//   B <hex>    map the bytes <hex>       -> the id
//   H <id>     unmap <id>                -> the string's bytes in hex, or "null"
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
        else if (line.rfind("B ", 0) == 0)
        {
            std::string uri;
            for (size_t at = 2; at + 1 < line.size(); at += 2) uri.push_back(char(std::stoul(line.substr(at, 2), nullptr, 16)));
            std::printf("%u\n", (unsigned)oscairn::lv2::Urids::map(&urids, uri.c_str()));
        }
        else if (line.rfind("H ", 0) == 0)
        {
            const char* const text = oscairn::lv2::Urids::unmap(&urids, (unsigned)std::stoul(line.substr(2)));
            if (!text) std::printf("null\n");
            else { for (const char* c = text; *c; ++c) std::printf("%02x", (unsigned char)*c); std::printf("\n"); }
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