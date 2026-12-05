// SPDX-License-Identifier: AGPL-3.0-or-later
// #23 stage 9's recorder: drives ClockMap, place() and OutputQueue (core/hardware/include/oscairn/timeline.h)
// through one fixed deterministic script and prints one line per call with every output. Doubles print as their
// exact 64-bit pattern in hex, never rounded decimals, so the Rust port is compared bit for bit against the C++.
// The output is recorded in core/hardware/rust/tests/timeline_vectors.txt, which the Rust test replays line by line.
#include <oscairn/timeline.h>
#include <vector>
#include <cstdio>

using namespace oscairn::hardware;

namespace {

// A seeded integer generator written here, not rand(): the same script must give the same numbers in C++ and Rust.
struct Rng {
    uint64_t state;
    uint64_t next() {
        uint64_t z = (state += 0x9E3779B97F4A7C15ULL);
        z = (z ^ (z >> 30)) * 0xBF58476D1CE4E5B9ULL;
        z = (z ^ (z >> 27)) * 0x94D049BB133111EBULL;
        return z ^ (z >> 31);
    }
    uint32_t below(uint32_t n) { return uint32_t(next() % n); }
};

// A double as its exact bits: the 64-bit pattern in hex, so no decimal rounding hides a one-ulp difference.
void bits(double d) {
    uint64_t u;
    static_assert(sizeof u == sizeof d, "a double is 64 bits");
    __builtin_memcpy(&u, &d, sizeof u);
    std::printf(" %016llx", (unsigned long long)u);
}

void u32(uint32_t v) { std::printf(" %u", v); }
void u64(uint64_t v) { std::printf(" %llu", (unsigned long long)v); }
void i64(int64_t v) { std::printf(" %lld", (long long)v); }
void b(bool v) { std::printf(" %d", v ? 1 : 0); }
void text(const char* s) { std::printf(" %s", s); }

const char* kindName(Placement::Kind k) {
    return k == Placement::inBlock ? "inBlock" : k == Placement::late ? "late" : "future";
}

void printPlacement(const Placement& p) {
    text(kindName(p.kind));
    u32(p.offset);
    u64(p.lateBy);
    bits(p.uncertainty);
    text(p.origin == Origin::capture ? "capture" : "receive");
}

const char* queuedName(OutputQueue::Queued q) {
    switch (q) {
        case OutputQueue::Queued::ok: return "ok";
        case OutputQueue::Queued::full: return "full";
        case OutputQueue::Queued::late: return "late";
        case OutputQueue::Queued::staleEpoch: return "staleEpoch";
        case OutputQueue::Queued::canceled: return "canceled";
        case OutputQueue::Queued::invalid: return "invalid";
    }
    return "?";
}

const char* outputKindName(Output::Kind k) {
    switch (k) {
        case Output::noteOn: return "noteOn";
        case Output::noteOff: return "noteOff";
        case Output::gateOn: return "gateOn";
        case Output::gateOff: return "gateOff";
        case Output::data: return "data";
    }
    return "?";
}

void printOutput(const Output& e) {
    u32(e.endpoint);
    u64(e.deadline);
    u32(e.epoch);
    u32(e.generation);
    text(outputKindName(e.kind));
    u32(e.channel);
    u32(e.key);
    u32(e.value);
    u64(e.order);
}

void printStats(const OutputQueue::Stats& s) {
    u64(s.queued);
    u64(s.sent);
    u64(s.full);
    u64(s.late);
    u64(s.stale);
    u64(s.canceled);
    u32(s.occupancy);
    u32(s.peak);
}

} // namespace

int main() {
    Rng rng{0x4C494E4B00000001ULL}; // "LINK"

    // Several clocks: drift 0, +50, -120 and 200 ppm, offsets of both signs, a jump, a reset.
    const double drifts[] = {0.0, 50.0, -120.0, 200.0};
    const int64_t offsets[] = {0, 123456789, -987654321, 42, -1};
    for (int c = 0; c < 4; ++c) {
        const double drift = drifts[c];
        const int64_t offset = offsets[rng.below(5)];
        const uint64_t jumpAt = (c == 2) ? 240000 : UINT64_MAX;
        const int64_t jump = (c == 2) ? 240 * 1000 : 0;
        FakeClock clock{1000, drift, offset, jumpAt, jump};
        ClockMap map(1000, (c == 3) ? 32 : 64); // a different jump threshold for the last clock
        std::printf("clock %d drift", c);
        bits(drift);
        i64(offset);
        u64(jumpAt);
        i64(jump);
        std::printf("\n");

        // Readings at block boundaries, with observe(), sample(), ticks(), driftPpm(), uncertainty() and
        // generation() at many points before, inside and after the readings.
        for (uint64_t s = 0; s <= 480000; s += 128) {
            const bool continuous = map.observe(s, clock.ticks(s));
            std::printf("observe %d", c);
            u64(s);
            i64(clock.ticks(s));
            b(continuous);
            b(map.valid());
            u32(map.generation());
            bits(map.driftPpm());
            bits(map.uncertainty());
            std::printf("\n");
            if ((s / 128) % 37 == 0) { // sample() and ticks() at many points
                const int64_t probe = clock.ticks(s) + int64_t(rng.below(2001)) - 1000;
                std::printf("probe %d", c);
                u64(s);
                i64(probe);
                bits(map.sample(probe));
                i64(map.ticks(double(s) + double(rng.below(2001)) - 1000.0));
                std::printf("\n");
            }
        }

        // place() for both origins with in-block, late and future inputs.
        for (int o = 0; o < 2; ++o) {
            const Origin origin = o == 0 ? Origin::capture : Origin::receive;
            for (uint64_t start = 896; start <= 1408; start += 128) {
                Input in;
                in.source = uint32_t(rng.below(4));
                in.sequence = uint32_t(rng.below(1024));
                in.ticks = clock.ticks(1000) + int64_t(rng.below(257)) - 128;
                in.origin = origin;
                const Placement p = place(in, map, start, 128, 64);
                std::printf("place %d", c);
                u32(in.source);
                u32(in.sequence);
                i64(in.ticks);
                u64(start);
                printPlacement(p);
                std::printf("\n");
            }
        }

        if (c == 1 || c == 3) { // a reset, then readings again in a new generation
            const uint32_t before = map.generation();
            map.reset();
            std::printf("reset %d", c);
            u32(before);
            u32(map.generation());
            bits(map.driftPpm());
            bits(map.uncertainty());
            std::printf("\n");
            for (uint64_t s = 480128; s <= 480128 + 128 * 8; s += 128)
                map.observe(s, clock.ticks(s));
            std::printf("afterreset %d", c);
            u32(map.generation());
            bits(map.driftPpm());
            bits(map.uncertainty());
            std::printf("\n");
        }
    }

    // OutputQueue: push results reaching every Queued value (ok, full, late, staleEpoch, canceled, invalid),
    // cancel, send with equal deadlines (the order), disconnect's releases and every stats field.
    for (int q = 0; q < 4; ++q) {
        OutputQueue queue(q == 3 ? 8 : 32, q == 2 ? 0 : 16); // a different lead and reserve
        std::printf("queue %d\n", q);
        uint64_t now = 0;
        auto push = [&](Output e, uint64_t at) {
            const OutputQueue::Queued r = queue.push(e, at);
            std::printf("push %d", q);
            printOutput(e);
            u64(at);
            text(queuedName(r));
            u32(queue.size());
            std::printf("\n");
        };
        auto make = [](Output::Kind k, uint64_t at, uint8_t key, uint32_t endpoint, uint32_t epoch, uint32_t gen) {
            Output e;
            e.kind = k;
            e.deadline = at;
            e.key = key;
            e.endpoint = endpoint;
            e.epoch = epoch;
            e.generation = gen;
            return e;
        };

        // Every Queued value. invalid: endpoint past maxEndpoints. staleEpoch: a wrong epoch. canceled: an old
        // generation after a cancel. late: an ordinary event inside the lead time. full: the queue is full.
        push(make(Output::noteOn, 100, 60, 0, 0, 0), now);        // ok
        push(make(Output::noteOn, 100, 61, 9, 0, 0), now);        // invalid
        push(make(Output::noteOn, 100, 62, 0, 1, 0), now);        // staleEpoch
        push(make(Output::noteOn, 4, 63, 0, 0, 0), now);         // late: an ordinary event inside the lead time
        push(make(Output::noteOff, 10, 60, 0, 0, 0), now);       // a late release, still ok
        now = 200;
        for (uint32_t i = 0; i < OutputQueue::capacity + 8; ++i)  // fill past capacity: ok then full
            push(make(Output::data, 1000 + i, 0, 0, 0, 0), now);

        // send with equal deadlines (the order), then every stats field.
        now = 400;
        for (uint32_t i = 0; i < 6; ++i)
            push(make(Output::noteOn, 500, uint8_t(70 + i), 0, 0, 0), now);
        uint32_t sent = 0;
        std::vector<Output> handed;
        sent = queue.send(500, [&](const Output& e) { handed.push_back(e); });
        std::printf("send %d", q);
        u64(500);
        u32(sent);
        u32(queue.size());
        for (const auto& e : handed) printOutput(e);
        printStats(queue.stats());
        std::printf("\n");

        // cancel: an old generation at or after the boundary goes; a note already on keeps its release at it.
        const uint64_t boundary = queue.cancel(1, 600, now);
        std::printf("cancel %d", q);
        u64(boundary);
        u32(queue.generation());
        printStats(queue.stats());
        std::printf("\n");
        push(make(Output::noteOn, 3000, 80, 0, 0, 0), now); // canceled: the old generation
        push(make(Output::noteOn, 3000, 81, 0, 0, 1), now); // ok: the new generation

        // disconnect's releases and every stats field.
        std::vector<Output> released;
        const uint32_t n = queue.disconnect(7, [&](const Output& e) { released.push_back(e); });
        std::printf("disconnect %d", q);
        u32(n);
        u32(queue.size());
        u32(queue.epoch());
        for (const auto& e : released) printOutput(e);
        printStats(queue.stats());
        std::printf("\n");
    }

    return 0;
}