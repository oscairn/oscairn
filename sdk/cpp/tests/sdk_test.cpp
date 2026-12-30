// SPDX-License-Identifier: MIT
//
// The C++ SDK's tests: the example instrument driven through its clap_entry as a host drives it (parameters and their
// texts, hints and pages, state and hostile states, presets, events in a block, the voice budget), and the pieces alone.

#include "../examples/sine/sine.cpp"

#include <cstdio>
#include <string>
#include <vector>

namespace
{
    int failures = 0;
#define CHECK(x) do { if(!(x)) { std::fprintf(stderr, "%s:%d: CHECK(%s) failed\n", __FILE__, __LINE__, #x); ++failures; } } while(0)

    using oscairn::sdk::Param;

    // The table's mistakes are compile-time errors.
    constexpr Param repeated[] = {Param(1, "A", 0, 1, 0), Param(1, "B", 0, 1, 0)};
    constexpr Param outside[] = {Param(1, "A", 0, 1, 2)};
    constexpr Param zero[] = {Param(0, "A", 0, 1, 0)};
    inline constexpr const char* two[] = {"a", "b"};
    constexpr Param labelsWrong[] = {Param(1, "A", 0, 2, 0).labels(two)};
    static_assert(oscairn::sdk::valid(example::Sine::params));
    static_assert(!oscairn::sdk::valid(repeated) && !oscairn::sdk::valid(outside) && !oscairn::sdk::valid(zero) && !oscairn::sdk::valid(labelsWrong));

    uint32_t rescanCount = 0;
    uint32_t lastRescanFlags = 0;
    const clap_host_params_t hostParams{
        [](const clap_host_t*, clap_param_rescan_flags flags) { ++rescanCount; lastRescanFlags = flags; },
        [](const clap_host_t*, clap_id, clap_param_clear_flags) {},
        [](const clap_host_t*) {},
    };
    const clap_host_t host{CLAP_VERSION_INIT, nullptr, "test", "", "", "1",
        [](const clap_host_t*, const char* id) -> const void* { return (id && !std::strcmp(id, CLAP_EXT_PARAMS)) ? &hostParams : nullptr; },
        [](const clap_host_t*) {}, [](const clap_host_t*) {}, [](const clap_host_t*) {}};

    struct Events
    {
        std::vector<std::vector<uint8_t>> list;
        clap_input_events_t in{this, [](const clap_input_events_t* l) { return uint32_t(static_cast<Events*>(l->ctx)->list.size()); },
            [](const clap_input_events_t* l, uint32_t i) { return reinterpret_cast<const clap_event_header_t*>(static_cast<Events*>(l->ctx)->list[i].data()); }};
        clap_output_events_t out{this, [](const clap_output_events_t* l, const clap_event_header_t* e) {
            const auto* b = reinterpret_cast<const uint8_t*>(e); static_cast<Events*>(l->ctx)->list.emplace_back(b, b + e->size); return true; }};
        template<class E> void add(const E& e) { const auto* b = reinterpret_cast<const uint8_t*>(&e); list.emplace_back(b, b + sizeof e); }
        const clap_event_header_t& at(size_t i) const { return *reinterpret_cast<const clap_event_header_t*>(list[i].data()); }
    };
    clap_event_note_t note(uint16_t type, int16_t key, uint32_t time = 0, int32_t id = -1)
    { return {{sizeof(clap_event_note_t), time, CLAP_CORE_EVENT_SPACE_ID, type, 0}, id, 0, 0, key, 0.8}; }
    clap_event_param_value_t value(clap_id id, double v, uint32_t time = 0)
    { return {{sizeof(clap_event_param_value_t), time, CLAP_CORE_EVENT_SPACE_ID, CLAP_EVENT_PARAM_VALUE, 0}, id, nullptr, -1, -1, -1, -1, v}; }

    struct Stream
    {
        std::vector<uint8_t> bytes;
        size_t at = 0, chunk = SIZE_MAX; // reads and writes at most chunk bytes at a time
        clap_ostream_t out{this, [](const clap_ostream_t* s, const void* d, uint64_t n) -> int64_t {
            auto& t = *static_cast<Stream*>(s->ctx); n = std::min<uint64_t>(n, t.chunk);
            t.bytes.insert(t.bytes.end(), static_cast<const uint8_t*>(d), static_cast<const uint8_t*>(d) + n); return int64_t(n); }};
        clap_istream_t in{this, [](const clap_istream_t* s, void* d, uint64_t n) -> int64_t {
            auto& t = *static_cast<Stream*>(s->ctx); n = std::min<uint64_t>({n, t.chunk, t.bytes.size() - t.at});
            if(n) { std::memcpy(d, t.bytes.data() + t.at, n); } t.at += n; return int64_t(n); }};
    };

    struct Plugin
    {
        const clap_plugin_t* p;
        const clap_plugin_params_t* params;
        const clap_plugin_state_t* state;
        Plugin()
        {
            const auto* f = static_cast<const clap_plugin_factory_t*>(clap_entry.get_factory(CLAP_PLUGIN_FACTORY_ID));
            p = f->create_plugin(f, &host, "org.oscairn.example.cpp-sine");
            p->init(p);
            params = static_cast<const clap_plugin_params_t*>(p->get_extension(p, CLAP_EXT_PARAMS));
            state = static_cast<const clap_plugin_state_t*>(p->get_extension(p, CLAP_EXT_STATE));
        }
        ~Plugin() { p->destroy(p); }
        double get(clap_id id) const { double v = -999; params->get_value(p, id, &v); return v; }
        void set(clap_id id, double v) { Events e; e.add(value(id, v)); params->flush(p, &e.in, &e.out); }
        std::string text(clap_id id, double v) const { char t[64] = "?"; return params->value_to_text(p, id, v, t, sizeof t) ? t : "refused"; }
        bool parse(clap_id id, const char* t, double& v) const { return params->text_to_value(p, id, t, &v); }
        std::vector<uint8_t> save() const { Stream s; s.chunk = 5; CHECK(state->save(p, &s.out)); return s.bytes; }
        bool load(std::vector<uint8_t> b) const { Stream s; s.bytes = std::move(b); s.chunk = 7; return state->load(p, &s.in); }
        std::vector<float> last; // the last block's left output
        float peak(uint32_t from, uint32_t to) const { float m = 0; for(uint32_t i = from; i < to; ++i) m = std::max(m, std::abs(last[i])); return m; }
        // A block of `frames` (at most 512) with these events; the peak of the left output and the events sent.
        float run(Events& in, Events& out, uint32_t frames, clap_process_status* status = nullptr)
        {
            static float l[512], r[512];
            std::fill(l, l + 512, 1.0f); std::fill(r, r + 512, 1.0f); // the SDK silences an instrument's outputs first
            float* channels[2] = {l, r};
            clap_audio_buffer_t buffer{channels, nullptr, 2, 0, 0};
            clap_process_t pr{0, frames, nullptr, nullptr, &buffer, 0, 1, &in.in, &out.out};
            const auto s = p->process(p, &pr);
            if(status) *status = s;
            last.assign(l, l + frames);
            return peak(0, frames);
        }
    };

    void factory()
    {
        const auto* f = static_cast<const clap_plugin_factory_t*>(clap_entry.get_factory(CLAP_PLUGIN_FACTORY_ID));
        CHECK(f && f->get_plugin_count(f) == 1 && f->get_plugin_descriptor(f, 1) == nullptr);
        CHECK(!std::strcmp(f->get_plugin_descriptor(f, 0)->id, "org.oscairn.example.cpp-sine"));
        CHECK(f->create_plugin(f, &host, "org.other") == nullptr);
        CHECK(f->create_plugin(f, &host, nullptr) == nullptr);
        CHECK(clap_entry.get_factory("nothing") == nullptr && clap_entry.get_factory(nullptr) == nullptr);
        CHECK(clap_entry.get_factory(CLAP_PRESET_DISCOVERY_FACTORY_ID) != nullptr);
    }

    void params()
    {
        Plugin s;
        CHECK(s.params->count(s.p) == 4);
        clap_param_info_t info{};
        CHECK(s.params->get_info(s.p, 3, &info) && info.id == example::octave && !std::strcmp(info.name, "Octave") && !std::strcmp(info.module, "Output"));
        CHECK((info.flags & CLAP_PARAM_IS_STEPPED) && (info.flags & CLAP_PARAM_IS_ENUM) && info.min_value == -1 && info.max_value == 1);
        CHECK(!s.params->get_info(s.p, 4, &info));
        CHECK(s.get(example::level) == -12 && s.get(example::release) == 0.3);
        double v = 0;
        CHECK(!s.params->get_value(s.p, 99, &v));
        CHECK(s.text(example::level, -12) == "-12.00 dB");
        CHECK(s.text(example::octave, 1) == "+1" && s.text(example::octave, 0.4) == "0");
        CHECK(s.text(example::level, NAN) == "refused" && s.text(99, 0) == "refused");
        CHECK(s.parse(example::level, " -24 dB ", v) && v == -24);
        CHECK(s.parse(example::level, "-24", v) && v == -24);
        CHECK(s.parse(example::level, "-100 dB", v) && v == -60); // clamped
        CHECK(s.parse(example::octave, "+1", v) && v == 1);
        CHECK(!s.parse(example::level, "loud", v) && !s.parse(example::level, "1e999", v) && !s.parse(example::level, "", v));
        CHECK(!s.parse(example::level, "-3 dBx", v) && !s.parse(example::level, nullptr, v));
        // Values from events are clamped; non-finite ones and per-note modulation are not a parameter's value.
        s.set(example::level, 10);
        CHECK(s.get(example::level) == 0);
        s.set(example::level, INFINITY);
        CHECK(s.get(example::level) == 0);
        s.set(example::octave, 0.7);
        CHECK(s.get(example::octave) == 1);
        Events e; auto perNote = value(example::level, -30); perNote.key = 60; e.add(perNote);
        s.params->flush(s.p, &e.in, &e.out);
        CHECK(s.get(example::level) == 0);
    }

    void hints()
    {
        Plugin s;
        const auto* ui = static_cast<const oscairn_plugin_ui_t*>(s.p->get_extension(s.p, OSCAIRN_EXT_UI));
        CHECK(ui && ui == s.p->get_extension(s.p, OSCAIRN_EXT_UI_DRAFT_4) && !s.p->get_extension(s.p, OSCAIRN_EXT_UI_DRAFT_3));
        oscairn_param_hint_t h{};
        CHECK(ui->param_hint(s.p, example::level, &h) && h.role == OSCAIRN_ROLE_LEVEL && h.priority == 1 && h.range_high == CLAP_INVALID_ID);
        CHECK(ui->param_hint(s.p, example::attack, &h) && h.view == example::envelopeView && h.field == OSCAIRN_FIELD_ATTACK);
        CHECK(ui->param_hint(s.p, example::octave, &h) && h.widget == OSCAIRN_WIDGET_BUTTONS);
        CHECK(!ui->param_hint(s.p, 99, &h));
        CHECK(ui->tab_count(s.p) == 3);
        oscairn_ui_tab_t t{};
        CHECK(ui->tab(s.p, 1, &t) && t.id == example::envelopeTab && t.parent == example::sound && !std::strcmp(t.name, "Envelope"));
        CHECK(!ui->tab(s.p, 3, &t));
        uint32_t tab = 0;
        CHECK(ui->param_tab(s.p, example::level, &tab) && tab == example::outputTab && !ui->param_tab(s.p, 99, &tab));
        CHECK(s.p->get_extension(s.p, "unknown") == nullptr && s.p->get_extension(s.p, nullptr) == nullptr);
        // A table without hints has none, and no pages.
        constexpr Param plain[] = {Param(1, "A", 0, 1, 0)};
        CHECK(!plain[0].hinted() && example::Sine::params[0].hinted());
    }

    void state()
    {
        Plugin s;
        s.set(example::level, -24); s.set(example::octave, -1);
        const auto saved = s.save();
        // The Rust SDK's format: "OSCS", format 1, version 1, four (id, f64) pairs, an empty body.
        CHECK(saved.size() == 4 + 1 + 4 + 4 + 4 * 12 + 4);
        CHECK(std::memcmp(saved.data(), "OSCS\x01\x01\x00\x00\x00\x04\x00\x00\x00\x01\x00\x00\x00", 17) == 0);
        double first; std::memcpy(&first, saved.data() + 17, 8); // little-endian on the machines this runs on
        CHECK(first == -24);
        s.set(example::level, -6); s.set(example::octave, 1);
        rescanCount = 0; lastRescanFlags = 0;
        CHECK(s.load(saved) && s.get(example::level) == -24 && s.get(example::octave) == -1);
        CHECK(rescanCount == 1 && lastRescanFlags == CLAP_PARAM_RESCAN_VALUES);
        CHECK(s.save() == saved); // deterministic

        // Damaged, foreign and newer states are refused and leave every value as it was.
        s.set(example::level, -6);
        for(size_t cut = 0; cut < saved.size(); ++cut)
            if(s.load(std::vector<uint8_t>(saved.begin(), saved.begin() + long(cut)))) { CHECK(!"a cut state loaded"); break; }
        auto longer = saved; longer.push_back(0);
        auto newerFormat = saved; newerFormat[4] = 2;
        auto newerVersion = saved; newerVersion[5] = 2;
        auto hugeCount = saved; hugeCount[9] = hugeCount[10] = hugeCount[11] = hugeCount[12] = 0xff;
        auto hugeBody = saved; std::fill(hugeBody.end() - 4, hugeBody.end(), 0xff);
        CHECK(!s.load(longer) && !s.load(newerFormat) && !s.load(newerVersion) && !s.load(hugeCount) && !s.load(hugeBody));
        CHECK(!s.load({'<', 'x', 'm', 'l', '/', '>'})); // no loadForeign
        CHECK(s.get(example::level) == -6);

        // A state with an id this build lacks skips it; one missing a parameter loads it at its default; NaN is the default.
        std::vector<uint8_t> partial = {'O', 'S', 'C', 'S', 1, 1, 0, 0, 0, 2, 0, 0, 0};
        auto pair = [&](uint32_t id, double d) {
            for(int i = 0; i < 4; ++i) partial.push_back(uint8_t(id >> 8 * i));
            uint64_t u; std::memcpy(&u, &d, 8); for(int i = 0; i < 8; ++i) partial.push_back(uint8_t(u >> 8 * i));
        };
        pair(77, 1); pair(example::release, NAN);
        partial.insert(partial.end(), {0, 0, 0, 0});
        s.set(example::release, 4); s.set(example::attack, 1);
        CHECK(s.load(partial) && s.get(example::level) == -12 && s.get(example::attack) == 0.005 && s.get(example::release) == 0.3);

        // A stream that fails, or claims more bytes than it was asked for, is refused.
        Stream bad; bad.in.read = [](const clap_istream_t*, void*, uint64_t n) -> int64_t { return int64_t(n) + 1; };
        CHECK(!s.state->load(s.p, &bad.in));
        bad.out.write = [](const clap_ostream_t*, const void*, uint64_t) -> int64_t { return -1; };
        CHECK(!s.state->save(s.p, &bad.out));
    }

    void presets()
    {
        Plugin s;
        const auto* load = static_cast<const clap_plugin_preset_load_t*>(s.p->get_extension(s.p, CLAP_EXT_PRESET_LOAD));
        CHECK(load);
        s.set(example::level, -30);
        CHECK(load->from_location(s.p, CLAP_PRESET_DISCOVERY_LOCATION_PLUGIN, nullptr, "Pad"));
        CHECK(s.get(example::attack) == 0.8 && s.get(example::release) == 2.5 && s.get(example::level) == -12); // from the defaults
        s.set(example::level, -30);
        CHECK(!load->from_location(s.p, CLAP_PRESET_DISCOVERY_LOCATION_PLUGIN, nullptr, "Nothing"));
        CHECK(!load->from_location(s.p, CLAP_PRESET_DISCOVERY_LOCATION_FILE, nullptr, "Pad"));
        CHECK(s.get(example::level) == -30 && s.get(example::attack) == 0.8); // as they were
    }

    void process()
    {
        Plugin s;
        CHECK(!s.p->activate(s.p, NAN, 1, 512) && !s.p->activate(s.p, 0, 1, 512));
        CHECK(s.p->activate(s.p, 48000, 1, 512));
        Events in, out; clap_process_status status;
        CHECK(s.run(in, out, 256, &status) == 0 && status == CLAP_PROCESS_SLEEP);
        in.add(note(CLAP_EVENT_NOTE_ON, 69, 0, 7));
        CHECK(s.run(in, out, 256, &status) > 0.01f && status == CLAP_PROCESS_CONTINUE);
        // A value event in the middle of a block applies from its frame on.
        in.list.clear(); in.add(value(example::level, -60, 128));
        s.run(in, out, 256);
        CHECK(s.get(example::level) == -60 && s.peak(0, 128) > 0.01f && s.peak(128, 256) < s.peak(0, 128) / 100);
        in.list.clear(); in.add(note(CLAP_EVENT_NOTE_OFF, 69, 0, 7));
        out.list.clear();
        for(int i = 0; i < 200 && status != CLAP_PROCESS_SLEEP; ++i) { s.run(in, out, 512, &status); in.list.clear(); }
        CHECK(status == CLAP_PROCESS_SLEEP);
        CHECK(out.list.size() == 1 && out.at(0).type == CLAP_EVENT_NOTE_END && reinterpret_cast<const clap_event_note_t&>(out.at(0)).note_id == 7);

        // While the main thread holds the plugin (a load), a block is silent and does not wait,
        // and reset() does not busy-spin either: it defers until the next block.
        in.add(note(CLAP_EVENT_NOTE_ON, 60));
        s.set(example::level, 0);
        auto& instance = oscairn::sdk::Instance<example::Sine>::of(s.p);
        instance.busy = true;
        CHECK(s.run(in, out, 64, &status) == 0 && status == CLAP_PROCESS_CONTINUE);
        s.p->reset(s.p);
        CHECK(instance.resetPending.load());
        instance.busy = false;
        CHECK(s.run(in, out, 64) > 0.01f);
        CHECK(!instance.resetPending.load());
        s.p->deactivate(s.p);
    }

    void voiceBudget()
    {
        Plugin s;
        const auto* vb = static_cast<const oscairn_plugin_voice_budget_t*>(s.p->get_extension(s.p, OSCAIRN_EXT_VOICE_BUDGET_DRAFT_2));
        CHECK(vb && vb == s.p->get_extension(s.p, OSCAIRN_EXT_VOICE_BUDGET));
        s.p->activate(s.p, 48000, 1, 512);
        Events in, out;
        for(int16_t k = 60; k < 64; ++k) in.add(note(CLAP_EVENT_NOTE_ON, k, 0, k));
        s.run(in, out, 64);
        CHECK(vb->active_voices(s.p, nullptr) == 4);
        oscairn_voice_budget_note_t notes[8]{};
        CHECK(vb->notes(s.p, notes, 8) == 4 && notes[0].voices == 1 && notes[0].loudness > 0);
        CHECK(vb->notes(s.p, notes, 2) == 2);
        oscairn_voice_budget_importance_t lists[2]{};
        CHECK(vb->importance(s.p, lists, 2) == 1 && lists[0].voices == 4 && lists[0].count == 4);
        // A lowered limit: the voices listed first fade out at the next block's start, the rest sound on.
        const oscairn_voice_budget_context_t selected{OSCAIRN_VOICE_BUDGET_SELECTED, 0, 0, 5, 0};
        vb->set_limits(s.p, 2, &selected, 1);
        in.list.clear(); s.run(in, out, 64);
        const auto& pool = oscairn::sdk::Instance<example::Sine>::of(s.p).p.voices;
        CHECK(pool.sounding() == 2);
        CHECK(pool.slots[0].c.ending && pool.slots[1].c.ending && !pool.slots[2].c.ending); // the oldest
        // A new note at the limit takes a voice the same way.
        in.add(note(CLAP_EVENT_NOTE_ON, 70, 0, 70));
        s.run(in, out, 64);
        CHECK(pool.sounding() == 2);
        // A context's own limit is kept too.
        const oscairn_voice_budget_context_t one{OSCAIRN_VOICE_BUDGET_SELECTED, 1, 0, 5, 0};
        vb->set_limits(s.p, 0, &one, 1);
        in.list.clear(); s.run(in, out, 64);
        CHECK(pool.sounding() == 1);
    }

    void pool()
    {
        // Every slot held, no limit: the order cuts the oldest for a new note.
        oscairn::sdk::VoicePool<2> p;
        const int a = p.start(), b = p.start(), c = p.start();
        CHECK(a == 0 && b == 1 && c == 0 && p.slots[0].c.age == 3);
        // A fading voice is cut before a sounding one.
        p.slots[1].c.ending = true;
        CHECK(p.start() == 1);
        // A held mono key is never given up: the new note is not played.
        oscairn::sdk::VoicePool<1> mono;
        const oscairn_voice_budget_context_t m{OSCAIRN_VOICE_BUDGET_SELECTED, 0, 0, 0, OSCAIRN_VOICE_BUDGET_MONO};
        mono.limits.set(0, &m, 1);
        CHECK(mono.start() == 0 && mono.start() == -1);
    }
}

int main()
{
    factory();
    params();
    hints();
    state();
    presets();
    process();
    voiceBudget();
    pool();
    if(failures) std::fprintf(stderr, "%d checks failed\n", failures);
    else std::printf("all checks passed\n");
    return failures ? 1 : 0;
}
