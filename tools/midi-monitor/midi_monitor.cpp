// SPDX-License-Identifier: AGPL-3.0-or-later
//
// oscairn-midi-monitor: lists the MIDI inputs and prints every message from all of them, one line
// each (port, channel, type, number, value), then, on Enter or Ctrl-C, a table with a row per
// control: how often it sent, its lowest and highest value and the values it sent. Move each
// control of a controller in turn and paste the table back to fill in its profile (RFC 0024).
// --seconds N listens for N seconds instead of waiting for Enter, for running it where there is no
// keyboard input (a shell that runs one command and returns its output).
//   oscairn-midi-monitor [--list | --seconds N | --self-test]
#include "CpalBackend.h"

#include <algorithm>
#include <csignal>
#include <cstdint>
#include <cstdlib>
#include <chrono>
#include <thread>
#include <cstdio>
#include <iostream>
#include <memory>
#include <map>
#include <mutex>
#include <optional>
#include <set>
#include <string>
#include <tuple>

namespace
{
    struct Event { std::string port; int channel = 0; std::string type; int number = -1; int value = 0; }; // number -1: none

    // A message as the monitor shows it; nothing for clock, active sensing and other real-time bytes.
    std::optional<Event> describe(const std::string& port, const uint8_t* m, size_t size)
    {
        if(size == 0) return std::nullopt;
        const int status = m[0], kind = status & 0xF0;
        const int one = size > 1 ? m[1] : 0, two = size > 2 ? m[2] : 0;
        Event e; e.port = port; e.channel = (status & 0x0F) + 1;
        if(kind == 0x90 && two != 0) { e.type = "note-on"; e.number = one; e.value = two; }
        else if(kind == 0x80 || kind == 0x90) { e.type = "note-off"; e.number = one; e.value = two; }
        else if(kind == 0xB0) { e.type = "cc"; e.number = one; e.value = two; }
        else if(kind == 0xE0) { e.type = "pitch-bend"; e.value = (one | two << 7) - 8192; }
        else if(kind == 0xA0) { e.type = "poly-pressure"; e.number = one; e.value = two; }
        else if(kind == 0xD0) { e.type = "pressure"; e.value = one; }
        else if(kind == 0xC0) { e.type = "program"; e.number = one; }
        else if(status == 0xF0) { e.channel = 0; e.type = "sysex"; e.value = int(size) - (m[size - 1] == 0xF7 ? 2 : 1); }
        else return std::nullopt;
        return e;
    }

    std::string line(const Event& e)
    {
        char text[512];
        std::snprintf(text, sizeof text, "%-28s ch %-2d %-13s %-4s %d", e.port.c_str(), e.channel, e.type.c_str(), e.number < 0 ? "-" : std::to_string(e.number).c_str(), e.value);
        return text;
    }

    // A row per control: port, channel, type and number.
    class Summary
    {
    public:
        void add(const Event& e)
        {
            auto& s = rows_[{e.port, e.channel, e.type, e.number}];
            if(!s.count++) s.low = s.high = e.value;
            s.low = std::min(s.low, e.value); s.high = std::max(s.high, e.value);
            s.values.insert(e.value);
        }
        std::string table() const
        {
            std::string out = "port                         ch type          num  count  low  high values\n";
            for(const auto& [k, s] : rows_)
            {
                const auto& [port, channel, type, number] = k;
                char row[512];
                std::snprintf(row, sizeof row, "%-28s %-2d %-13s %-4s %-6d %-4d %-4d", port.c_str(), channel, type.c_str(), number < 0 ? "-" : std::to_string(number).c_str(), s.count, s.low, s.high);
                std::string values;
                size_t shown = 0;
                for(const auto v : s.values) { if(shown++ == 24) { values += " ..."; break; } values += " " + std::to_string(v); }
                out += row + values + "\n";
            }
            return out;
        }
    private:
        struct Stats { int count = 0, low = 0, high = 0; std::set<int> values; };
        std::map<std::tuple<std::string, int, std::string, int>, Stats> rows_;
    };

    class Monitor
    {
    public:
        void received(const std::string& port, const uint8_t* bytes, size_t size)
        {
            const auto e = describe(port, bytes, size);
            if(!e) return;
            std::lock_guard lock(lock_); // inputs call from threads of their own
            std::printf("%s\n", line(*e).c_str());
            std::fflush(stdout);
            summary_.add(*e);
        }
        std::string table() { std::lock_guard lock(lock_); return summary_.table(); }
    private:
        std::mutex lock_;
        Summary summary_;
    };

    int selfTest()
    {
        int failures = 0;
        auto check = [&](bool ok, const char* what) { if(!ok) { std::fprintf(stderr, "FAIL: %s\n", what); ++failures; } };
        auto message = [](std::initializer_list<uint8_t> bytes) { return std::vector<uint8_t>(bytes); };
        auto read = [&](const std::vector<uint8_t>& m) { return describe("SMK37 Elite", m.data(), m.size()); };
        const auto cc = read(message({0xB0, 74, 65}));
        check(cc && line(*cc) == "SMK37 Elite                  ch 1  cc            74   65", "a CC's line");
        const auto bend = read(message({0xE0, (8192 + 100) & 0x7F, (8192 + 100) >> 7}));
        check(bend && bend->type == "pitch-bend" && bend->value == 100 && bend->number == -1, "pitch bend, centered on 0");
        const auto pad = read(message({0x99, 36, 100}));
        check(pad && pad->type == "note-on" && pad->channel == 10 && pad->number == 36 && pad->value == 100, "a pad's note");
        check(!read(message({0xF8})), "clock is left out");
        const auto off = read(message({0x90, 36, 0}));
        check(off && off->type == "note-off", "a note on with no velocity is a note off");
        Summary s;
        for(const int v : {1, 1, 65, 69}) s.add({"SMK37 Elite", 1, "cc", 19, v});
        const auto table = s.table();
        check(table.find("SMK37 Elite                  1  cc            19   4      1    69   1 65 69") != std::string::npos, "a control's row: count, low, high, values");
        if(!failures) std::puts("ok: the MIDI monitor's lines and table");
        return failures ? 1 : 0;
    }

    void stop(int) {} // only interrupts the wait for Enter
}

int main(int argc, char** argv)
{
    const std::string option = argc > 1 ? argv[1] : "";
    if(option == "--self-test") return selfTest();
    int seconds = 0;
    if(option == "--seconds" && argc == 3) seconds = std::atoi(argv[2]);
    if((!option.empty() && option != "--list" && seconds <= 0) || seconds > 3600) { std::fprintf(stderr, "usage: %s [--list | --seconds N | --self-test]\n", argv[0]); return 2; }
    const auto backend = oscairn::host::makeCpalBackend(); // the engine's own MIDI service
    const auto devices = backend->midiPorts(true);
    std::printf("MIDI inputs:\n");
    for(const auto& d : devices) std::printf("  %s\n", d.name.c_str());
    if(devices.empty()) std::printf("  (none)\n");
    if(option == "--list") return 0;
    Monitor monitor;
    std::vector<std::unique_ptr<oscairn::host::MidiInputPort>> inputs;
    for(const auto& d : devices)
    {
        std::string error;
        if(auto input = backend->openMidiInput(d.identifier, [&monitor, name = d.name](const uint8_t* bytes, size_t size) { monitor.received(name, bytes, size); }, error)) inputs.push_back(std::move(input));
        else std::fprintf(stderr, "could not open %s: %s\n", d.name.c_str(), error.c_str());
    }
    if(seconds) std::printf("\nMove each control, one at a time; the table comes in %d seconds.\n\n", seconds);
    else std::printf("\nMove each control, one at a time; press Enter (or Ctrl-C) for the table.\n\n");
    std::fflush(stdout);
#ifdef _WIN32
    std::signal(SIGINT, stop); // Windows has no sigaction; Ctrl-C runs this on a thread of its own
#else
    struct sigaction action{};
    action.sa_handler = stop; // no SA_RESTART: Ctrl-C ends the wait below
    sigaction(SIGINT, &action, nullptr);
#endif
    if(seconds) std::this_thread::sleep_for(std::chrono::seconds(seconds)); // MIDI arrives on the library's own threads meanwhile
    else { std::string ignored; std::getline(std::cin, ignored); }
    inputs.clear(); // closed: no message after the table
    std::printf("\n%s", monitor.table().c_str());
    return 0;
}
