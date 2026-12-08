// SPDX-License-Identifier: AGPL-3.0-or-later
//
// The C++ side of the panel byte stream's differential test (../rust/tests/stream.rs): the shipped map
// through devices/roland-fantom0/src/panel_reader.cpp's PanelReader on a pipe, printed as lines the
// Rust test compares with its own PanelStream. Nothing here touches a device: the map is read from a
// file and the stream from stdin.
//
// argv[1] is the mode, argv[2] the panel map file (devices/roland-fantom0/panels/fantom-07.json):
//   map    PanelMap::parse of the file, then every field PanelStream reads, one per line: the layout's
//          fields, the kind codes, analogMax, encoderStep and analogDeadband, then one line per control.
//   stream stdin is a byte stream: PanelReader on a pipe, then every PanelEvent the sink got (raw bytes,
//          kind, id, value, control, chatter, the input's value with %.17g, the navigation's action,
//          pane and steps), every log line, then the three counts.
#include "oscairn/panel_reader.h"

#include <cerrno>
#include <chrono>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <fstream>
#include <memory>
#include <sstream>
#include <string>
#include <vector>

#include <unistd.h>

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
        std::printf("analogdeadband %lld\n", static_cast<long long>(m.analogDeadband));
        for(const auto& c : m.controls)
        {
            std::printf("control %d %d %u %lld %llu %d", int(c.mapped), int(c.kind), c.id, static_cast<long long>(c.max),
                        static_cast<unsigned long long>(bits(c.step)), int(c.invert));
            if(c.navigate) std::printf(" nav %d %d %d", int(c.navigate->action), c.navigate->pane, c.navigate->steps);
            std::printf(" %s\n", c.control.c_str());
        }
        return 0;
    }

    // stdin read whole; the stream is the shipped panel's, so a short read is the oracle's own failure.
    bool readStream(std::vector<uint8_t>& bytes)
    {
        char buffer[4096];
        size_t n;
        while((n = std::fread(buffer, 1, sizeof buffer, stdin)) > 0) bytes.insert(bytes.end(), buffer, buffer + n);
        return std::ferror(stdin) == 0;
    }

    int streamMode(const char* path)
    {
        PanelMap m;
        if(!readMap(path, m)) return 2;
        std::vector<uint8_t> input;
        if(!readStream(input)) return 2;
        int fds[2];
        if(::pipe(fds) != 0) return 2;
        std::vector<PanelEvent> events;
        std::vector<std::string> log;
        PanelReader::Stats stats;
        {
            PanelReader reader(fds[0], m, [&](const PanelEvent& e) { events.push_back(e); }, [&](const std::string& line) { log.push_back(line); });
            size_t off = 0;
            while(off < input.size())
            {
                const ssize_t w = ::write(fds[1], input.data() + off, input.size() - off);
                if(w < 0) { if(errno == EINTR) continue; return 2; }
                off += size_t(w);
            }
            ::close(fds[1]);
            // The reader returns when the pipe ends, but it may not have been scheduled yet: the wait
            // below must not mistake "not run" for "done". Wait until the counts stop changing for two
            // consecutive 50 ms windows, so a reader descheduled past one window is still waited for.
            // The destructor joins the reader at the block's end, so the counts are final.
            stats = reader.stats();
            auto quiet = std::chrono::steady_clock::now();
            int still = 0;
            for(;;)
            {
                std::this_thread::sleep_for(std::chrono::milliseconds(2));
                const auto now = reader.stats();
                const auto at = std::chrono::steady_clock::now();
                if(now.messages == stats.messages && now.skipped == stats.skipped && now.unknown == stats.unknown)
                {
                    if(at - quiet >= std::chrono::milliseconds(50))
                    {
                        quiet = at;
                        if(++still == 2) break;
                    }
                }
                else
                {
                    stats = now;
                    quiet = at;
                    still = 0;
                }
            }
            stats = reader.stats();
        }
        ::close(fds[0]);
        for(const auto& e : events)
        {
            std::printf("event ");
            for(const auto b : e.raw) std::printf("%02x", b);
            std::printf(" %d %u %lld %d %.17g", int(e.kind), e.id, static_cast<long long>(e.value), int(e.chatter), e.input.value);
            if(e.navigation)
                std::printf(" 1 %d %d %d", int(e.navigation->action), e.navigation->pane, e.navigation->steps);
            else
                std::printf(" 0 0 0 0");
            std::printf(" %s\n", e.control.c_str());
        }
        for(const auto& line : log) std::printf("log %s\n", line.c_str());
        std::printf("counts %llu %llu %llu\n", static_cast<unsigned long long>(stats.messages),
                    static_cast<unsigned long long>(stats.skipped), static_cast<unsigned long long>(stats.unknown));
        return 0;
    }
}

int main(int argc, char** argv)
{
    if(argc < 3) { std::fprintf(stderr, "usage: %s map|stream <panel map>\n", argv[0]); return 2; }
    const std::string mode = argv[1];
    if(mode == "map") return mapMode(argv[2]);
    if(mode == "stream") return streamMode(argv[2]);
    std::fprintf(stderr, "oracle: unknown mode: %s\n", mode.c_str());
    return 2;
}