// SPDX-License-Identifier: AGPL-3.0-or-later
//
// The C++ side of the panel decoder's differential test (../rust/tests/panel.rs): the same map and
// messages through devices/roland-fantom0/src/panel_reader.cpp, printed as lines the Rust test compares
// with its own. Nothing here touches a device: the map is read from a file and the messages from stdin.
//
// argv[1] is the mode, argv[2] the panel map file (devices/roland-fantom0/panels/fantom-07.json):
//   map    PanelMap::parse of the file, then every field decode reads, one per line: the layout's
//          fields, the kind codes, analogMax and encoderStep, then one line per control.
//   decode stdin is 4-byte messages: every PanelEvent field of each, one line per message.
//   turns  stdin is lines "<id> <direction> <nanoseconds>": TurnAcceleration::steps of each, one line
//          per call (the time point built from the nanoseconds).
#include "oscairn/panel_reader.h"

#include <chrono>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <fstream>
#include <iostream>
#include <sstream>
#include <string>

using namespace oscairn;

namespace
{
    uint64_t bits(double d) { uint64_t u; std::memcpy(&u, &d, sizeof u); return u; }

    void field(const PanelMap::Field& f)
    {
        if(f.parts.empty())
        {
            std::printf("bytes");
            for(const auto b : f.bytes) std::printf(" %u", unsigned(b));
            std::printf(" bits %u shift %u mask %u sign %d\n", unsigned(f.bits), unsigned(f.shift), unsigned(f.mask), int(f.sign));
        }
        else
        {
            std::printf("parts");
            for(const auto& p : f.parts) std::printf(" %u:%u:%u", unsigned(p.byte), unsigned(p.shift), unsigned(p.bits));
            std::printf(" sign %d\n", int(f.sign));
        }
    }

    // argv[2] read whole; the map is the shipped file, so a refusal is the oracle's own failure.
    bool readMap(const char* path, PanelMap& m)
    {
        std::ifstream in(path, std::ios::binary);
        if(!in) { std::fprintf(stderr, "oracle: cannot read %s\n", path); return false; }
        std::ostringstream ss;
        ss << in.rdbuf();
        const std::string text = ss.str();
        try { m = PanelMap::parse(text); }
        catch(const std::exception& e) { std::fprintf(stderr, "oracle: the map is refused: %s\n", e.what()); return false; }
        return true;
    }

    // One map on stdin, as tests/map.rs writes it: every field of the parsed map, or the refusal.
    int parseMode()
    {
        std::ostringstream ss;
        ss << std::cin.rdbuf();
        PanelMap m;
        try { m = PanelMap::parse(ss.str()); }
        catch(const std::exception& e) { std::printf("refused %s\n", e.what()); return 0; }
        std::printf("map\n");
        std::printf("kind ");
        field(m.kind);
        std::printf("kinds %lld %lld %lld %lld\n", static_cast<long long>(m.kinds[0]), static_cast<long long>(m.kinds[1]),
                    static_cast<long long>(m.kinds[2]), static_cast<long long>(m.kinds[3]));
        if(m.analogId.bytes.empty() && m.analogId.parts.empty()) std::printf("analog unset\n");
        else { std::printf("analog "); field(m.analogId); }
        std::printf("id ");
        field(m.id);
        std::printf("value ");
        field(m.value);
        std::printf("delta ");
        field(m.delta);
        std::printf("analogmax %lld\n", static_cast<long long>(m.analogMax));
        std::printf("encoderstep %.17g\n", m.encoderStep);
        std::printf("analogdeadband %lld\n", static_cast<long long>(m.analogDeadband));
        std::printf("estimated %zu\n", m.estimated.size());
        for(const auto& e : m.estimated) std::printf("estimated %s\n", e.c_str());
        for(const auto& c : m.controls)
        {
            std::printf("control %d %d %u %lld %.17g %d", int(c.mapped), int(c.kind), c.id, static_cast<long long>(c.max), c.step,
                        int(c.invert));
            if(c.navigate) std::printf(" nav %d %d %d", int(c.navigate->action), c.navigate->pane, c.navigate->steps);
            std::printf(" lamp %d lamps", c.lamp ? int(*c.lamp) : -1);
            for(const auto& l : c.lamps) std::printf(" %s=%u", l.first.c_str(), unsigned(l.second));
            std::printf(" ");
            std::fwrite(c.control.data(), 1, c.control.size(), stdout); // whole, a NUL a name may hold included
            std::printf("\n");
        }
        return 0;
    }

    int mapMode(const char* path)
    {
        PanelMap m;
        if(!readMap(path, m)) return 2;
        std::printf("kind ");
        field(m.kind);
        std::printf("kinds %lld %lld %lld %lld\n", static_cast<long long>(m.kinds[0]), static_cast<long long>(m.kinds[1]),
                    static_cast<long long>(m.kinds[2]), static_cast<long long>(m.kinds[3]));
        if(m.analogId.bytes.empty() && m.analogId.parts.empty()) std::printf("analog unset\n");
        else { std::printf("analog "); field(m.analogId); }
        std::printf("id ");
        field(m.id);
        std::printf("value ");
        field(m.value);
        std::printf("delta ");
        field(m.delta);
        std::printf("analogmax %lld\n", static_cast<long long>(m.analogMax));
        std::printf("encoderstep %llu\n", static_cast<unsigned long long>(bits(m.encoderStep)));
        for(const auto& c : m.controls)
        {
            std::printf("control %d %d %u %lld %llu %d", int(c.mapped), int(c.kind), c.id, static_cast<long long>(c.max),
                        static_cast<unsigned long long>(bits(c.step)), int(c.invert));
            if(c.navigate) std::printf(" nav %d %d %d", int(c.navigate->action), c.navigate->pane, c.navigate->steps);
            std::printf(" %s\n", c.control.c_str());
        }
        return 0;
    }

    int decodeMode(const char* path)
    {
        PanelMap m;
        if(!readMap(path, m)) return 2;
        std::array<uint8_t, 4> message{};
        while(std::fread(message.data(), 1, message.size(), stdin) == message.size())
        {
            const auto e = decode(m, message);
            std::printf("event ");
            for(const auto b : e.raw) std::printf("%02x", b);
            std::printf(" %d %u %lld %d %llu %d", int(e.kind), e.id, static_cast<long long>(e.value), int(e.input.kind),
                        static_cast<unsigned long long>(bits(e.input.value)), int(e.chatter));
            if(e.navigation)
                std::printf(" 1 %d %d %d", int(e.navigation->action), e.navigation->pane, e.navigation->steps);
            else
                std::printf(" 0 0 0 0");
            std::printf(" %s\n", e.control.c_str());
        }
        return 0;
    }

    int turnsMode()
    {
        TurnAcceleration turns;
        long long id, direction, nanoseconds;
        while(std::scanf("%lld %lld %lld", &id, &direction, &nanoseconds) == 3)
        {
            const auto now = std::chrono::steady_clock::time_point(std::chrono::nanoseconds(nanoseconds));
            std::printf("%d\n", turns.steps(uint32_t(id), int(direction), now));
        }
        return 0;
    }
}

int main(int argc, char** argv)
{
    if(argc < 2) { std::fprintf(stderr, "usage: %s map|decode|turns|parse <panel map>\n", argv[0]); return 2; }
    const std::string mode = argv[1];
    if(mode == "parse") return parseMode();
    if(argc < 3) { std::fprintf(stderr, "usage: %s map|decode|turns <panel map>\n", argv[0]); return 2; }
    if(mode == "map") return mapMode(argv[2]);
    if(mode == "decode") return decodeMode(argv[2]);
    if(mode == "turns") return turnsMode();
    std::fprintf(stderr, "oracle: unknown mode: %s\n", mode.c_str());
    return 2;
}