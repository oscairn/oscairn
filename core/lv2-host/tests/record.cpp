// SPDX-License-Identifier: AGPL-3.0-or-later
//
// The C++ LV2 host (core/lv2-host/Host.cpp, still the only LV2 host) driven through a fixed script, recording everything a
// caller can observe: the descriptor, parameters and ports; each block's output audio (hashed), its output events and the
// parameter values; a state save (the state.ttl bytes) and restore; a worker's replies; and the URID table the host built.
// The recording is checked in (core/lv2-host/tests/vectors/<target>.vectors). A later Rust port must run this same script
// and match the file item by item; --replay runs the script again and compares, so the host is shown deterministic (it must
// pass twice in a row with the same file). This job records the C++ host only; it does not port it.
//   oscairn-lv2-host-test --record FILE BUNDLE   (writes the transcript)
//   oscairn-lv2-host-test --replay FILE BUNDLE   (exits 77, skipped, where FILE does not exist)
#include "oscairn/plugin_host.h"
#include "oscairn/transport.h"
#include "../Urids.h"
#include "../../plugin-host/src/StateFiles.h"
#include "AllocationGuard.h"
#include <kick_clap/Host.h>
#include <lv2/atom/atom.h>
#include <lv2/buf-size/buf-size.h>
#include <lv2/midi/midi.h>
#include <lv2/parameters/parameters.h>
#include <lv2/patch/patch.h>
#include <lv2/time/time.h>
#include <lv2/urid/urid.h>
#include <algorithm>
#include <array>
#include <cmath>
#include <cstdio>
#include <cstring>
#include <filesystem>
#include <fstream>
#include <iterator>
#include <string>
#include <vector>

namespace
{
using namespace oscairn;
using Event = kick::clap::Event;

// A transcript: labeled items, each its bytes. The same shape as the CLAP host's recording, so the two read alike.
struct Transcript
{
    std::string out;
    void item(const std::string& label, const void* data, size_t size)
    {
        const uint32_t l = uint32_t(label.size()), n = uint32_t(size);
        out.append(reinterpret_cast<const char*>(&l), 4).append(label).append(reinterpret_cast<const char*>(&n), 4).append(static_cast<const char*>(data), size);
    }
    template<class T> void put(const std::string& label, const T& v) { item(label, &v, sizeof v); }
    void text(const std::string& label, const char* s) { item(label, s, s ? std::strlen(s) : 0); }
};

constexpr double rate = 48000;
constexpr uint32_t frames = 64;
using Audio = std::array<float, frames>;

Event param(double value, uint32_t time = 0, uint32_t id = 0)
{
    clap_event_param_value_t e{}; e.header = {sizeof(e), time, CLAP_CORE_EVENT_SPACE_ID, CLAP_EVENT_PARAM_VALUE, 0};
    e.param_id = id; e.value = value; e.note_id = -1; e.port_index = e.channel = e.key = -1; return Event::from(e);
}

// One block: the outputs, the events the host emitted, and every parameter value, into the transcript.
void block(Transcript& t, PluginHost& host, const std::string& label, const Event* events = nullptr, uint32_t count = 0,
           const clap_event_transport_t* time = nullptr, const float* in = nullptr)
{
    Audio out{}; const float* inputs[]{in}; float* outputs[]{out.data()};
    forbidAllocation = true;
    const bool ok = host.process(in ? inputs : nullptr, in ? 1u : 0u, outputs, 1, frames, events, count, time);
    forbidAllocation = false;
    t.put(label + " ok", ok);
    t.item(label + " audio", out.data(), out.size() * sizeof(float));
    uint32_t emitted = 0; const auto* e = host.outputEvents(emitted);
    t.item(label + " events", e, size_t(emitted) * sizeof(Event));
    for (const auto& p : host.parameters()) t.put(label + " value " + std::to_string(p.id), host.parameterValue(p.id));
}

// The description a caller sees: descriptor, parameters, ports, note counts, state support.
void describe(Transcript& t, PluginHost& host, const std::string& n)
{
    const auto& d = host.descriptor();
    t.text(n + "id", d.id.c_str()); t.text(n + "name", d.name.c_str()); t.text(n + "vendor", d.vendor.c_str());
    for (const auto& f : d.features) t.text(n + "feature", f.c_str());
    for (const auto& p : host.parameters())
    {
        const auto q = n + "parameter " + std::to_string(p.id);
        t.text(q + " name", p.name.c_str());
        for (const double x : {p.minimum, p.maximum, p.defaultValue}) t.put(q + " range", x);
        t.put(q + " flags", p.flags);
    }
    for (const auto& p : host.inputPorts()) { t.put(n + "input port id", p.id); t.text(n + "input port name", p.name.c_str()); t.put(n + "input port channels", p.channels); }
    for (const auto& p : host.outputPorts()) { t.put(n + "output port id", p.id); t.text(n + "output port name", p.name.c_str()); t.put(n + "output port channels", p.channels); }
    t.put(n + "note inputs", host.noteInputPorts()); t.put(n + "note outputs", host.noteOutputPorts());
    t.put(n + "supports state", host.supportsState());
}

// The synth fixture: parameters set, a few blocks of audio and MIDI (notes, pressure, a transport), the exact-sample split.
void synth(Transcript& t, const std::string& bundle)
{
    const std::string n = "synth: ";
    auto host = loadPlugin(bundle, "urn:oscairn:test:synth", rate, frames);
    describe(t, *host, n);
    t.put(n + "set gain", host->setParameter(0, .75));
    Audio in{}; for (size_t i = 0; i < in.size(); ++i) in[i] = float(int(i) - 32) / 64;
    const auto on = Event::note(true, 60, 1, 0);
    block(t, *host, n + "block 0", &on, 1, nullptr, in.data());
    const auto off = Event::note(false, 60, 0, 4);
    clap_event_note_expression_t pe{}; pe.header = {sizeof(pe), 8, CLAP_CORE_EVENT_SPACE_ID, CLAP_EVENT_NOTE_EXPRESSION, 0};
    pe.expression_id = CLAP_NOTE_EXPRESSION_PRESSURE; pe.note_id = -1; pe.port_index = 0; pe.channel = 0; pe.key = 60; pe.value = 0.5;
    const auto pressure = Event::from(pe);
    const std::array events{off, pressure, param(.5, 12)};
    block(t, *host, n + "block 1", events.data(), uint32_t(events.size()), nullptr, in.data());
    oscairn::Transport transport(rate, 120); transport.setPlaying(true); transport.advance(256);
    const auto now = transport.current();
    const auto midi = Event::midi(0x90, 62, 100, 3);
    block(t, *host, n + "block 2", &midi, 1, &now, in.data());
    block(t, *host, n + "block 3", nullptr, 0, &now, in.data());
}

// The state fixture: a parameter set, a state saved (its bytes recorded), changed, restored, and the next block.
void state(Transcript& t, const std::string& bundle)
{
    const std::string n = "state: ";
    state_files::TemporaryDirectory temp;
    auto host = loadPlugin(bundle, "urn:oscairn:test:state", rate, frames);
    describe(t, *host, n);
    const auto on = Event::note(true, 60, 1, 0);
    t.put(n + "set", host->setParameter(0, .625));
    block(t, *host, n + "before save", &on, 1);
    const auto saved = (temp.path / "saved").string();
    host->saveState(saved);
    const auto bytes = state_files::read(std::filesystem::path(saved) / "state.ttl", 16 * 1024 * 1024);
    t.item(n + "state.ttl", bytes.data(), bytes.size());
    t.put(n + "set changed", host->setParameter(0, .1));
    block(t, *host, n + "changed", &on, 1);
    host->loadState(saved);
    block(t, *host, n + "restored", &on, 1);
}

// The worker fixture, offline so the reply is deterministic: a note schedules work, the reply and end_run show in the values.
void worker(Transcript& t, const std::string& bundle)
{
    const std::string n = "worker: ";
    auto host = loadPlugin(bundle, "urn:oscairn:test:worker", rate, frames, ProcessingMode::Offline);
    describe(t, *host, n);
    const auto on = Event::note(true, 60, 1, 0);
    block(t, *host, n + "block 0", &on, 1);
    block(t, *host, n + "block 1");
}

// The URID map's own behavior (lv2::Urids, the class the host maps through), for the URIs the host maps at its start in
// that order and two of the fixture's: the IDs it assigns. Not read from a running host, whose map PluginHost does not show;
// the proof for a port of the URIDs section alone.
void urids(Transcript& t)
{
    lv2::Urids map;
    const char* uris[] = {
        LV2_ATOM__Sequence, LV2_ATOM__Chunk, LV2_ATOM__frameTime, LV2_MIDI__MidiEvent, LV2_TIME__Position,
        LV2_TIME__frame, LV2_TIME__speed, LV2_TIME__beatsPerMinute, LV2_TIME__beat, LV2_TIME__bar, LV2_TIME__barBeat,
        LV2_TIME__beatUnit, LV2_TIME__beatsPerBar, LV2_BUF_SIZE__minBlockLength, LV2_BUF_SIZE__maxBlockLength,
        LV2_BUF_SIZE__sequenceSize, LV2_PARAMETERS__sampleRate, LV2_ATOM__Float, LV2_ATOM__Double, LV2_ATOM__Int,
        LV2_ATOM__Path, LV2_ATOM__Object, LV2_ATOM__Blank, LV2_PATCH__Message, LV2_PATCH__Set, LV2_PATCH__Get,
        "urn:oscairn:test:value", "urn:oscairn:test:file",
    };
    for (const char* uri : uris) { const auto id = map(uri); t.text("urid " + std::string(uri), uri); t.put("urid id " + std::string(uri), id); }
}

std::string run(const std::string& bundle)
{
    Transcript t;
    synth(t, bundle);
    state(t, bundle);
    worker(t, bundle);
    urids(t);
    return t.out;
}

// The items of a transcript: label and bytes.
std::vector<std::pair<std::string, std::string>> items(const std::string& s)
{
    std::vector<std::pair<std::string, std::string>> r;
    for (size_t at = 0; at + 4 <= s.size();)
    {
        uint32_t l, n; std::memcpy(&l, s.data() + at, 4); at += 4; auto label = s.substr(at, l); at += l;
        std::memcpy(&n, s.data() + at, 4); at += 4; r.emplace_back(std::move(label), s.substr(at, n)); at += n;
    }
    return r;
}
} // namespace

int main(int argc, char** argv)
{
    std::string record, replay;
    while (argc > 2 && (!std::strcmp(argv[1], "--record") || !std::strcmp(argv[1], "--replay")))
    {
        (argv[1][2] == 'r' && argv[1][3] == 'e' && argv[1][4] == 'c' ? record : replay) = argv[2];
        argv += 2; argc -= 2;
    }
    if (argc != 2 || record.empty() == replay.empty())
    {
        std::fprintf(stderr, "usage: oscairn-lv2-host-test --record FILE | --replay FILE BUNDLE\n");
        return 2;
    }
    const std::string bundle = argv[1];
    const auto got = items(run(bundle));
    if (!record.empty())
    {
        std::ofstream out(record, std::ios::binary);
        out << "oscairn lv2-host vectors 1\nrecorded from: the C++ LV2 host (core/lv2-host/Host.cpp)\n"
               "scenarios: synth (parameters, audio, MIDI, transport); state (save bytes, restore); worker (offline reply); urids\n"
            << "items: " << got.size() << "\n\n";
        for (const auto& [label, value] : got) { const uint32_t l = uint32_t(label.size()), n = uint32_t(value.size()); out.write(reinterpret_cast<const char*>(&l), 4); out << label; out.write(reinterpret_cast<const char*>(&n), 4); out.write(value.data(), n); }
        if (!out) { std::fprintf(stderr, "FAIL: cannot write %s\n", record.c_str()); return 1; }
        std::printf("lv2 host: recorded %zu items\n", got.size());
        return 0;
    }
    std::ifstream in(replay, std::ios::binary);
    const std::string file(std::istreambuf_iterator<char>(in), {});
    if (!in.is_open()) { std::printf("skipped: no vectors at %s\n", replay.c_str()); return 77; }
    const auto body = file.find("\n\n");
    if (file.rfind("oscairn lv2-host vectors 1\n", 0) != 0 || body == std::string::npos) { std::fprintf(stderr, "FAIL: no recording in %s\n", replay.c_str()); return 1; }
    const auto expected = items(file.substr(body + 2));
    int failures = 0;
    for (size_t i = 0; i < std::max(expected.size(), got.size()) && failures < 10; ++i)
    {
        const auto* a = i < expected.size() ? &expected[i] : nullptr;
        const auto* b = i < got.size() ? &got[i] : nullptr;
        if (a && b && a->first == b->first && a->second == b->second) continue;
        std::fprintf(stderr, "FAIL: item %zu differs: recorded \"%s\" (%zu bytes) against run \"%s\" (%zu bytes)\n", i,
                     a ? a->first.c_str() : "(none)", a ? a->second.size() : 0, b ? b->first.c_str() : "(none)", b ? b->second.size() : 0);
        if (a && b && a->second != b->second)
            for (size_t k = 0; k < std::min(a->second.size(), b->second.size()); ++k)
                if (a->second[k] != b->second[k]) { std::fprintf(stderr, "  first at byte %zu\n", k); break; }
        // A text item (state.ttl) is shown whole, so a run on another machine says what it wrote.
        if (b && b->second.size() <= 4096 && std::all_of(b->second.begin(), b->second.end(), [](char c) { return c == '\t' || c == '\n' || (c >= ' ' && c < 0x7f); }))
            std::fprintf(stderr, "  run's bytes:\n%s\n  (end)\n", b->second.c_str());
        ++failures;
    }
    if (failures) return 1;
    std::printf("lv2 host: the run matches the recording over %zu items\n", expected.size());
    return 0;
}