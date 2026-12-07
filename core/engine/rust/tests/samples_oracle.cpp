// SPDX-License-Identifier: AGPL-3.0-or-later
//
// The deterministic core of core/plugin-host/src/samples.cpp as a program reading a script from
// stdin, one command per line, and printing one result per line, so the Rust port's differential
// test (../src/samples.rs) can feed the same script through both and compare every line. It includes
// the real samples.cpp, so the anonymous-namespace helpers are the ones that ship; nothing opens a
// device or a pack.
//
//   ID <string>            hexId            -> 1 or 0
//   REF <string>           contentRef       -> "<handler>|<id>" or "-"
//   ST <int>               status           -> the status string
//   UNH <64hex>            unhex            -> the id's bytes in hex
//   CRC <hex>              crc32c           -> 8 hex digits
//   HDR                    header           -> the header's bytes in hex
//   TL <count>             trailerLength    -> the length
//   TR <at> <count> <id> <off> <len> <pre> ...   trailer -> the trailer's bytes in hex
#include "../../../plugin-host/src/samples.cpp"
#include <cstdio>
#include <iostream>
#include <sstream>
#include <string>
namespace
{
    std::string hex(const uint8_t* id)
    {
        constexpr char digits[] = "0123456789abcdef";
        std::string out;
        for (int i = 0; i < SP_SAMPLE_ID_BYTES; ++i) { out += digits[id[i] >> 4]; out += digits[id[i] & 15]; }
        return out;
    }
    std::string hex(const std::vector<uint8_t>& bytes)
    {
        constexpr char digits[] = "0123456789abcdef";
        std::string out;
        for (uint8_t b : bytes) { out += digits[b >> 4]; out += digits[b & 15]; }
        return out;
    }
}

int main()
{
    std::string line;
    while (std::getline(std::cin, line))
    {
        if (line.rfind("ID ", 0) == 0)
        {
            std::printf("ID %d\n", int(oscairn::assets::hexId(line.substr(3))));
        }
        else if (line.rfind("REF ", 0) == 0)
        {
            std::string handler, id;
            if (oscairn::assets::contentRef(line.substr(4), handler, id)) std::printf("REF %s|%s\n", handler.c_str(), id.c_str());
            else std::puts("REF -");
        }
        else if (line.rfind("UNH ", 0) == 0)
        {
            uint8_t id[SP_SAMPLE_ID_BYTES];
            oscairn::assets::unhex(line.substr(4), id);
            std::printf("UNH %s\n", hex(id).c_str());
        }
        else if (line.rfind("ST ", 0) == 0)
        {
            std::printf("ST %s\n", oscairn::assets::status(std::stoi(line.substr(3))).c_str());
        }
        else if (line.rfind("CRC ", 0) == 0)
        {
            std::vector<uint8_t> bytes;
            const std::string hex = line.substr(4);
            for (size_t at = 0; at + 1 < hex.size(); at += 2) bytes.push_back(uint8_t(std::stoi(hex.substr(at, 2), nullptr, 16)));
            std::printf("CRC %08x\n", oscairn::assets::crc32c(bytes.data(), bytes.size()));
        }
        else if (line == "HDR")
        {
            std::printf("HDR %s\n", hex(oscairn::assets::header()).c_str());
        }
        else if (line.rfind("TL ", 0) == 0)
        {
            std::printf("TL %llu\n", (unsigned long long)oscairn::assets::trailerLength(std::stoull(line.substr(3))));
        }
        else if (line.rfind("TR ", 0) == 0)
        {
            std::istringstream in(line.substr(3));
            uint64_t where;
            size_t count;
            in >> where >> count;
            std::vector<sp_index_entry> entries;
            for (size_t i = 0; i < count; ++i)
            {
                sp_index_entry entry{};
                std::string id;
                in >> id >> entry.offset >> entry.length >> entry.preload;
                for (int b = 0; b < SP_SAMPLE_ID_BYTES; ++b) entry.id[b] = uint8_t(std::stoi(id.substr(2 * b, 2), nullptr, 16));
                entries.push_back(entry);
            }
            std::printf("TR %s\n", hex(oscairn::assets::trailer(entries, where)).c_str());
        }
    }
    return 0;
}