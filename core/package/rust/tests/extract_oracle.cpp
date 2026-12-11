// SPDX-License-Identifier: AGPL-3.0-or-later
//
// The C++ side of tests/extract.rs: core/plugin-host/src/extract.cpp as it ships, built as a
// program that answers `--extract <extractor> <file>` the way oscairn-plugin-scan does (exit 0 with
// the JSON object on stdout, else exit 1 with the reason on stderr). Built by the test with the
// system C++ compiler; nothing opens a device.
//
// extract.cpp calls oscairn::assets::sha256File, whose real definition is in
// core/plugin-host/src/assets.cpp and needs the whole host. This file supplies it (SHA-256 is
// FIPS 180-4 section 4.2.2), so the oracle is extract.cpp itself and nothing else.
#include "../../../plugin-host/src/extract.cpp"

#include <cstdint>
#include <cstdio>
#include <cstring>
#include <fstream>
#include <algorithm>

namespace
{
    // SHA-256 (FIPS 180-4 section 4.2.2).
    uint32_t rotr(uint32_t x, int n) { return x >> n | x << (32 - n); }
    struct Sha256
    {
        uint32_t h[8] = {0x6a09e667u, 0xbb67ae85u, 0x3c6ef372u, 0xa54ff53au, 0x510e527fu, 0x9b05688cu, 0x1f83d9abu, 0x5be0cd19u};
        uint8_t buf[64] = {};
        size_t used = 0;
        uint64_t total = 0;

        void block(const uint8_t* p)
        {
            static const uint32_t k[64] = {
                0x428a2f98u, 0x71374491u, 0xb5c0fbcfu, 0xe9b5dba5u, 0x3956c25bu, 0x59f111f1u, 0x923f82a4u, 0xab1c5ed5u,
                0xd807aa98u, 0x12835b01u, 0x243185beu, 0x550c7dc3u, 0x72be5d74u, 0x80deb1feu, 0x9bdc06a7u, 0xc19bf174u,
                0xe49b69c1u, 0xefbe4786u, 0x0fc19dc6u, 0x240ca1ccu, 0x2de92c6fu, 0x4a7484aau, 0x5cb0a9dcu, 0x76f988dau,
                0x983e5152u, 0xa831c66du, 0xb00327c8u, 0xbf597fc7u, 0xc6e00bf3u, 0xd5a79147u, 0x06ca6351u, 0x14292967u,
                0x27b70a85u, 0x2e1b2138u, 0x4d2c6dfcu, 0x53380d13u, 0x650a7354u, 0x766a0abbu, 0x81c2c92eu, 0x92722c85u,
                0xa2bfe8a1u, 0xa81a664bu, 0xc24b8b70u, 0xc76c51a3u, 0xd192e819u, 0xd6990624u, 0xf40e3585u, 0x106aa070u,
                0x19a4c116u, 0x1e376c08u, 0x2748774cu, 0x34b0bcb5u, 0x391c0cb3u, 0x4ed8aa4au, 0x5b9cca4fu, 0x682e6ff3u,
                0x748f82eeu, 0x78a5636fu, 0x84c87814u, 0x8cc70208u, 0x90befffau, 0xa4506cebu, 0xbef9a3f7u, 0xc67178f2u};
            uint32_t w[64];
            for(int i = 0; i < 16; ++i)
                w[i] = uint32_t(p[4 * i]) << 24 | uint32_t(p[4 * i + 1]) << 16 | uint32_t(p[4 * i + 2]) << 8 | uint32_t(p[4 * i + 3]);
            for(int i = 16; i < 64; ++i)
            {
                const uint32_t s0 = rotr(w[i - 15], 7) ^ rotr(w[i - 15], 18) ^ (w[i - 15] >> 3);
                const uint32_t s1 = rotr(w[i - 2], 17) ^ rotr(w[i - 2], 19) ^ (w[i - 2] >> 10);
                w[i] = w[i - 16] + s0 + w[i - 7] + s1;
            }
            uint32_t a = h[0], b = h[1], c = h[2], d = h[3], e = h[4], f = h[5], g = h[6], hh = h[7];
            for(int i = 0; i < 64; ++i)
            {
                const uint32_t s1 = rotr(e, 6) ^ rotr(e, 11) ^ rotr(e, 25);
                const uint32_t ch = (e & f) ^ (~e & g);
                const uint32_t t1 = hh + s1 + ch + k[i] + w[i];
                const uint32_t s0 = rotr(a, 2) ^ rotr(a, 13) ^ rotr(a, 22);
                const uint32_t maj = (a & b) ^ (a & c) ^ (b & c);
                const uint32_t t2 = s0 + maj;
                hh = g; g = f; f = e; e = d + t1; d = c; c = b; b = a; a = t1 + t2;
            }
            h[0] += a; h[1] += b; h[2] += c; h[3] += d; h[4] += e; h[5] += f; h[6] += g; h[7] += hh;
        }
        void add(const uint8_t* p, size_t n)
        {
            total += n;
            while(n)
            {
                const size_t take = std::min(n, size_t(64) - used);
                std::memcpy(buf + used, p, take);
                used += take; p += take; n -= take;
                if(used == 64) { block(buf); used = 0; }
            }
        }
        std::string hex()
        {
            const uint64_t bits = total * 8;
            const uint8_t one = 0x80;
            add(&one, 1);
            const uint8_t zero = 0;
            while(used != 56) add(&zero, 1);
            uint8_t len[8];
            for(int i = 0; i < 8; ++i) len[i] = uint8_t(bits >> (56 - 8 * i));
            add(len, 8);
            static const char* digits = "0123456789abcdef";
            std::string out;
            for(uint32_t word : h)
                for(int i = 3; i >= 0; --i) { const auto byte = uint8_t(word >> (8 * i)); out += digits[byte >> 4]; out += digits[byte & 15]; }
            return out;
        }
    };
}

namespace oscairn::assets
{
    std::string sha256File(const std::filesystem::path& file, uint64_t offset, uint64_t length)
    {
        std::ifstream in(file, std::ios::binary);
        if(!in) throw std::runtime_error("cannot read the file");
        in.seekg(std::streamoff(offset));
        Sha256 hash;
        char block[1 << 16];
        uint64_t left = length;
        while(left)
        {
            const auto n = size_t(std::min<uint64_t>(left, sizeof block));
            in.read(block, std::streamsize(n));
            if(!in) throw std::runtime_error("cannot read the file");
            hash.add(reinterpret_cast<const uint8_t*>(block), n);
            left -= n;
        }
        return hash.hex();
    }
}

int main(int argc, char** argv)
{
    try
    {
        if(argc != 4 || std::string(argv[1]) != "--extract") return 2;
        const auto out = oscairn::extract(argv[2], argv[3]);
        std::fwrite(out.data(), 1, out.size(), stdout);
        return 0;
    }
    catch(const std::exception& e)
    {
        std::fprintf(stderr, "%s\n", e.what());
        return 1;
    }
}