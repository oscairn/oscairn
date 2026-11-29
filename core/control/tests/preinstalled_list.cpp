// SPDX-License-Identifier: AGPL-3.0-or-later
//
// The list of packages a release ships (tools/preinstalled.txt, RFC 0031 "Preinstalled packages"):
// each non-comment line is a package ID and a dotted version, and the included Sampler ships with
// the types package it needs. A first run that installs org.oscairn.sampler but not
// org.oscairn.sample-types has none of the Sampler's sample and waveform types, so no sample
// package can install on it (docs/library-archive.md: the Sampler needs the types package), so
// whenever org.oscairn.sampler is listed, org.oscairn.sample-types must be listed too.
//   oscairn-preinstall-list-test tools/preinstalled.txt
#include <cstdio>
#include <fstream>
#include <set>
#include <string>

namespace
{
    int failures = 0;
    void check(bool ok, const std::string& what) { if(!ok) { std::fprintf(stderr, "FAIL: %s\n", what.c_str()); ++failures; } }
    std::string trim(const std::string& s)
    {
        const auto a = s.find_first_not_of(" \t\r");
        if(a == std::string::npos) return {};
        const auto b = s.find_last_not_of(" \t\r");
        return s.substr(a, b - a + 1);
    }
    // "1.2.3" runs of digits; anything else (missing, a bare id, a label) is not a dotted version.
    bool dotted(const std::string& v)
    {
        if(v.empty()) return false;
        size_t i = 0;
        for(;;)
        {
            if(v[i] < '0' || v[i] > '9') return false;
            const auto end = v.find_first_not_of("0123456789", i);
            if(end == std::string::npos) return true;
            if(v[end] != '.') return false;
            i = end + 1;
        }
    }
}

int main(int argc, char** argv)
{
    if(argc < 2) { std::fprintf(stderr, "usage: %s tools/preinstalled.txt\n", argv[0]); return 2; }
    std::ifstream in(argv[1]);
    if(!in) { std::fprintf(stderr, "FAIL: cannot open %s\n", argv[1]); return 1; }
    std::set<std::string> ids;
    int n = 0;
    std::string line;
    while(std::getline(in, line))
    {
        const auto t = trim(line);
        if(t.empty() || t[0] == '#') continue;
        ++n;
        const auto sp = t.find_first_of(" \t");
        check(sp != std::string::npos, "a package line has an id and a version: '" + t + "'");
        const auto id = trim(sp == std::string::npos ? t : t.substr(0, sp));
        const auto version = trim(sp == std::string::npos ? std::string() : t.substr(sp));
        check(!id.empty() && id.find(' ') == std::string::npos, "a package line has an id: '" + t + "'");
        check(dotted(version), "a package line has a dotted version: '" + t + "'");
        check(ids.insert(id).second, "a package is listed once: " + id);
    }
    check(n > 0, "the list is not empty");
    // The Sampler is listed (it ships); its types package must be listed with it.
    check(!ids.count("org.oscairn.sampler") || ids.count("org.oscairn.sample-types"),
          "the shipped Sampler (org.oscairn.sampler) lists its types package org.oscairn.sample-types too, so a first run installs both");
    if(failures) return 1;
    std::puts("preinstalled list: ok");
    return 0;
}
