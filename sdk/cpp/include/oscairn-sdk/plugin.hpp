// SPDX-License-Identifier: MIT
//
// The Oscairn plugin SDK for C++ (RFC 0048 step 2), header-only. A plugin is a class with its parameters declared once
// in a table, from which this header makes the CLAP parameters, their value texts, their oscairn.ui hints (and so the
// host's generated editor), the pages and tabs, and the saved state. It also gives state save and load with a version,
// presets (preset discovery and clap.preset-load), and oscairn.voice-budget for a pool of voices. See sdk/cpp/README.md
// and docs/plugin-porting.md#the-c-sdk.
//
// A plugin P provides:
//   static constexpr clap_plugin_descriptor_t descriptor   its id, name, version and features
//   static constexpr oscairn::sdk::Param params[]          every parameter (ids nonzero, unique, the plugin's forever)
//   void render(oscairn::sdk::Block&)                      [audio-thread] one stretch of a block between events; an
//                                                          instrument's (no audio input) outputs start silent, so it adds
// and may provide:
//   static constexpr uint32_t stateVersion                 the version its state body is at (default 1)
//   static constexpr uint32_t audioInputs, audioOutputs    channels of its main input and output port (default 0 and 2)
//   static constexpr bool noteInput                        a note input port (default false)
//   static constexpr oscairn_ui_tab_t tabs[]               its pages and tabs (oscairn.ui draft 6); Param::tab places one
//   bool activate(double rate, uint32_t maxFrames)         [main-thread] allocate here, never in render
//   void deactivate(), void reset()
//   void event(const clap_event_header_t&, oscairn::sdk::Block&)  [audio-thread] every event but a parameter value
//   clap_process_status status(bool inputSilent) const     after a block (default CLAP_PROCESS_CONTINUE)
//   void save(std::vector<uint8_t>& body) const            [main-thread] its own state past the parameters
//   bool load(uint32_t version, const uint8_t* body, size_t size, oscairn::sdk::Params&)    [main-thread]
//   bool loadForeign(const uint8_t* bytes, size_t size, oscairn::sdk::Params&)             a state of another format
//   bool loadPreset(uint32_t kind, const char* location, const char* key, oscairn::sdk::Params&)   clap.preset-load
//   using Presets = ...                                    preset discovery (oscairn-clap/preset-discovery-plugin.hpp)
//   oscairn::sdk::VoicePool<N> voices                       its voices: oscairn.voice-budget draft 2 from them
// and the binary ends with OSCAIRN_SDK_ENTRY(P).
//
// Threads: the parameters are atomics, read anywhere. The plugin object itself sits behind one flag: the audio thread
// only tries it and renders silence for a block the main thread holds it through (a state or preset load), so render
// and load never run at once and the audio thread never waits.

#pragma once
#include <clap/clap.h>
#include <oscairn-clap/preset-discovery-plugin.hpp>
#include <oscairn-clap/ui.h>
#include <oscairn-clap/voice-budget-plugin.hpp>

#include <algorithm>
#include <array>
#include <atomic>
#include <cctype>
#include <concepts>
#include <cmath>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <iterator>
#include <locale>
#include <sstream>
#include <string>
#include <string_view>
#include <thread>
#include <tuple>
#include <type_traits>
#include <vector>

namespace oscairn::sdk
{
    // One parameter, declared once. Builders return a changed copy, so a table is a constexpr array:
    //   Param(1, "Cutoff", 20, 20000, 2000).module("Filter").unit("Hz").role(OSCAIRN_ROLE_CUTOFF).priority(1)
    struct Param
    {
        clap_id id = 0;
        const char* name = "";
        double min = 0, max = 1, def = 0;
        const char* modulePath = ""; // the CLAP module path ("Filter/Envelope"): the generated editor's page and tab
        const char* unitText = "";   // shown after the value ("dB", "s", "Hz")
        uint32_t flags = CLAP_PARAM_IS_AUTOMATABLE;
        const char* const* labelList = nullptr; // a stepped parameter's value names, from min up
        uint32_t labelCount = 0;
        oscairn_param_hint_t hint{OSCAIRN_WIDGET_AUTO, 0, CLAP_INVALID_ID, 0, OSCAIRN_ROLE_NONE, 0, OSCAIRN_FIELD_NONE, 0};
        uint32_t tabId = 0; // the page or tab it is on, an id of P::tabs; 0: where its module path puts it

        constexpr Param() = default;
        constexpr Param(clap_id i, const char* n, double lo, double hi, double d) : id(i), name(n), min(lo), max(hi), def(d) {}
        constexpr Param module(const char* m) const { auto p = *this; p.modulePath = m; return p; }
        constexpr Param unit(const char* u) const { auto p = *this; p.unitText = u; return p; }
        constexpr Param stepped() const { auto p = *this; p.flags |= CLAP_PARAM_IS_STEPPED; return p; }
        template<size_t N> constexpr Param labels(const char* const (&l)[N]) const
        { auto p = stepped(); p.flags |= CLAP_PARAM_IS_ENUM; p.labelList = l; p.labelCount = uint32_t(N); return p; }
        constexpr Param hidden() const { auto p = *this; p.flags |= CLAP_PARAM_IS_HIDDEN; return p; }
        constexpr Param withFlags(uint32_t f) const { auto p = *this; p.flags = f; return p; }
        constexpr Param widget(uint32_t w) const { auto p = *this; p.hint.widget = w; return p; }
        constexpr Param priority(uint32_t n) const { auto p = *this; p.hint.priority = n; return p; }
        constexpr Param group(uint32_t g) const { auto p = *this; p.hint.group = g; return p; }
        constexpr Param role(uint32_t r) const { auto p = *this; p.hint.role = r; return p; }
        constexpr Param rangeHigh(clap_id high) const { auto p = widget(OSCAIRN_WIDGET_RANGE); p.hint.range_high = high; return p; }
        constexpr Param view(uint32_t v, uint32_t field, uint32_t index) const
        { auto p = *this; p.hint.view = v; p.hint.field = field; p.hint.index = index; return p; }
        constexpr Param tab(uint32_t t) const { auto p = *this; p.tabId = t; return p; }

        constexpr bool isStepped() const { return flags & CLAP_PARAM_IS_STEPPED; }
        constexpr bool hinted() const
        {
            return hint.widget || hint.priority || hint.range_high != CLAP_INVALID_ID || hint.group || hint.role || hint.view || hint.field || hint.index;
        }
        // A value brought into the range (stepped: to a whole step); NaN becomes the default.
        double clamp(double v) const
        {
            if(std::isnan(v)) return def;
            v = std::clamp(v, min, max);
            return isStepped() ? std::round(v) : v;
        }
        // The value's text: its label, else the number (whole when stepped, else two decimals) and the unit.
        std::string text(double v) const
        {
            v = clamp(v);
            const double at = std::round(v - min);
            if(labelCount && at >= 0 && at < labelCount) return labelList[size_t(at)];
            std::ostringstream out;
            out.imbue(std::locale::classic());
            out.setf(std::ios::fixed);
            out.precision(isStepped() ? 0 : 2);
            out << v;
            if(*unitText) out << ' ' << unitText;
            return out.str();
        }
        // A text as text() writes it (or a label, or a number with or without the unit) back to a value.
        bool parse(const char* text, double& value) const
        {
            if(!text) return false;
            std::string_view t(text);
            auto trim = [](std::string_view s) {
                while(!s.empty() && std::isspace(static_cast<unsigned char>(s.front()))) s.remove_prefix(1);
                while(!s.empty() && std::isspace(static_cast<unsigned char>(s.back()))) s.remove_suffix(1);
                return s;
            };
            t = trim(t);
            for(uint32_t i = 0; i < labelCount; ++i)
            {
                const std::string_view l(labelList[i]);
                if(l.size() == t.size() && std::equal(l.begin(), l.end(), t.begin(), [](char a, char b) { return std::tolower(static_cast<unsigned char>(a)) == std::tolower(static_cast<unsigned char>(b)); }))
                { value = clamp(min + i); return true; }
            }
            const std::string_view u(unitText);
            if(!u.empty() && t.size() >= u.size() && t.substr(t.size() - u.size()) == u) t = trim(t.substr(0, t.size() - u.size()));
            if(t.empty()) return false;
            std::istringstream in{std::string(t)};
            in.imbue(std::locale::classic());
            double v = 0;
            if(!(in >> v) || !(in >> std::ws).eof() || !std::isfinite(v)) return false;
            value = clamp(v);
            return true;
        }
    };

    // A table's mistakes, found at compile time: static_assert(oscairn::sdk::valid(P::params)) (OSCAIRN_SDK_ENTRY does).
    template<size_t N>
    constexpr bool valid(const Param (&table)[N])
    {
        for(size_t i = 0; i < N; ++i)
        {
            const Param& p = table[i];
            if(p.id == 0 || p.id == CLAP_INVALID_ID || !(p.min <= p.def && p.def <= p.max)) return false;
            if(p.labelCount && (!p.isStepped() || p.max - p.min + 1 != p.labelCount)) return false;
            for(size_t j = 0; j < i; ++j) if(table[j].id == p.id) return false;
        }
        return true;
    }

    // The parameters' current values, one atomic each in the table's order.
    class Params
    {
    public:
        Params(const Param* table, std::atomic<double>* values, size_t count) noexcept : table_(table), values_(values), count_(count) {}
        size_t size() const noexcept { return count_; }
        const Param& info(size_t index) const noexcept { return table_[index]; }
        // The table's index of a parameter; -1 for an id it lacks. A linear search: tables are small.
        int index(clap_id id) const noexcept
        {
            for(size_t i = 0; i < count_; ++i) if(table_[i].id == id) return int(i);
            return -1;
        }
        double get(clap_id id) const noexcept { const int i = index(id); return i < 0 ? 0 : at(size_t(i)); }
        double at(size_t index) const noexcept { return values_[index].load(std::memory_order_relaxed); }
        // Sets a known parameter, clamped to its range (NaN: its default); false for an id the table lacks.
        bool set(clap_id id, double value) noexcept
        {
            const int i = index(id);
            if(i < 0) return false;
            values_[i].store(table_[i].clamp(value), std::memory_order_relaxed);
            return true;
        }
        void reset() noexcept { for(size_t i = 0; i < count_; ++i) values_[i].store(table_[i].def, std::memory_order_relaxed); }

    private:
        const Param* table_;
        std::atomic<double>* values_;
        size_t count_;
    };

    // One stretch of a block between two events: frames from `offset`, the buffers already advanced to it.
    struct Block
    {
        const clap_process_t* process;
        uint32_t offset, frames;
        double rate;
        const Params& params;
        double param(clap_id id) const noexcept { return params.get(id); }
        const clap_event_transport_t* transport() const noexcept { return process->transport; }
        uint32_t outputChannels(uint32_t port = 0) const noexcept { return (process && process->audio_outputs && port < process->audio_outputs_count) ? process->audio_outputs[port].channel_count : 0; }
        uint32_t inputChannels(uint32_t port = 0) const noexcept { return (process && process->audio_inputs && port < process->audio_inputs_count) ? process->audio_inputs[port].channel_count : 0; }
        // A channel's samples for this stretch; nullptr when the host gave none.
        float* output(uint32_t port, uint32_t channel) const noexcept
        {
            if(channel >= outputChannels(port) || !process->audio_outputs[port].data32) return nullptr;
            float* d = process->audio_outputs[port].data32[channel];
            return d ? d + offset : nullptr;
        }
        const float* input(uint32_t port, uint32_t channel) const noexcept
        {
            if(channel >= inputChannels(port) || !process->audio_inputs[port].data32) return nullptr;
            const float* d = process->audio_inputs[port].data32[channel];
            return d ? d + offset : nullptr;
        }
        // An event out, at `at` frames into this stretch; false when the host has no room.
        bool send(clap_event_header_t& e, uint32_t at = 0) const noexcept
        {
            e.time = offset + std::min(at, frames);
            return process && process->out_events && process->out_events->try_push && process->out_events->try_push(process->out_events, &e);
        }
        // The NOTE_END for a note the plugin finished (a host frees its address with it).
        bool noteEnd(int32_t noteId, int16_t port, int16_t channel, int16_t key, uint32_t at = 0) const noexcept
        {
            clap_event_note_t e{{sizeof(clap_event_note_t), 0, CLAP_CORE_EVENT_SPACE_ID, CLAP_EVENT_NOTE_END, 0}, noteId, port, channel, key, 0};
            return send(e.header, at);
        }
    };

    // A voice of a VoicePool: its candidate for the voice-budget order, and the note it plays by the host's address.
    struct Voice
    {
        bool active = false;
        oscairn::voices::Candidate c{};
        int32_t noteId = -1;
        int16_t port = 0, channel = -1, key = -1;
    };

    // A pool of N voices under oscairn.voice-budget's limits. The plugin keeps each active voice's candidate current
    // (held, pedaled, loudness, ageMs) as it renders, fades a voice marked c.ending out and then sets active false.
    // A plugin without sound contexts plays every voice in context 0, selected (as the Rust SDK's examples do).
    template<size_t N>
    struct VoicePool
    {
        static_assert(N > 0);
        std::array<Voice, N> slots{};
        oscairn::voices::Limits limits; // as set_limits last gave them
        oscairn::voices::Importance<> importance;
        uint64_t serial = 0; // note-on serials: a slot's next note is told from its last by them

        auto candidates() const noexcept { return [this](size_t i) -> const oscairn::voices::Candidate* { return slots[i].active ? &slots[i].c : nullptr; }; }
        // Voices sounding and not fading out, all of them or those under one context's settings.
        uint32_t sounding() const noexcept
        { uint32_t n = 0; for(const auto& v : slots) n += v.active && !v.c.ending; return n; }
        uint32_t sounding(const oscairn_voice_budget_context_t& settings) const noexcept
        {
            uint32_t n = 0;
            for(const auto& v : slots) n += v.active && !v.c.ending && limits.of(v.c.context, v.c.selected).context == settings.context;
            return n;
        }
        // The slot for a new note in `context`: past a limit the voice the order picks fades out first; with no slot
        // free a fading voice, else the order's pick, is cut and its slot reused. -1: every voice is kept, the note is
        // not played. The slot comes back active, its candidate fresh (held, aged 0, a new serial), and its note address
        // still the last note's (a cut voice's, to end it); set the new note's.
        int start(uint32_t context = 0, bool selected = true) noexcept
        {
            const auto settings = limits.of(context, selected);
            const uint32_t only = settings.context == OSCAIRN_VOICE_BUDGET_SELECTED ? oscairn::voices::none : context;
            const bool overInstance = limits.limit && sounding() >= limits.limit;
            const bool overContext = settings.limit && sounding(settings) >= settings.limit;
            if(overInstance || overContext)
            {
                const int v = oscairn::voices::victim(N, candidates(), limits, context, overContext ? only : oscairn::voices::none);
                if(v < 0) return -1;
                slots[size_t(v)].c.ending = true;
            }
            int slot = -1;
            for(size_t i = 0; i < N && slot < 0; ++i) if(!slots[i].active) slot = int(i);
            for(size_t i = 0; i < N && slot < 0; ++i) if(slots[i].c.ending) slot = int(i);
            if(slot < 0) slot = oscairn::voices::victim(N, candidates(), limits, context);
            if(slot < 0) return -1;
            auto& v = slots[size_t(slot)];
            v.active = true;
            v.c = {};
            v.c.context = context;
            v.c.selected = selected;
            v.c.held = true;
            v.c.ageMs = 0;
            v.c.age = ++serial;
            return slot;
        }
        // At a block's start (the SDK calls it): past a limit set_limits lowered, the voices the last importance report
        // listed fade out first, in its order.
        void enforce() noexcept
        {
            if(limits.limit)
                while(sounding() > limits.limit)
                {
                    const int v = importance.next(N, candidates(), limits);
                    if(v < 0) break;
                    slots[size_t(v)].c.ending = true;
                }
            for(uint32_t k = 0; k < limits.count; ++k)
            {
                const auto& settings = limits.contexts[k];
                if(!settings.limit) continue;
                // shortcut: the SELECTED entry gives up voices of any context, right for a plugin without sound contexts;
                // a plugin with several selected contexts needs next() to take that entry's set of contexts.
                const uint32_t only = settings.context == OSCAIRN_VOICE_BUDGET_SELECTED ? oscairn::voices::none : settings.context;
                while(sounding(settings) > settings.limit)
                {
                    const int v = importance.next(N, candidates(), limits, only);
                    if(v < 0) break;
                    slots[size_t(v)].c.ending = true;
                }
            }
        }
    };

    namespace detail
    {
        template<class P> constexpr uint32_t stateVersion() { if constexpr(requires { P::stateVersion; }) return P::stateVersion; else return 1; }
        template<class P> constexpr uint32_t audioInputs() { if constexpr(requires { P::audioInputs; }) return P::audioInputs; else return 0; }
        template<class P> constexpr uint32_t audioOutputs() { if constexpr(requires { P::audioOutputs; }) return P::audioOutputs; else return 2; }
        template<class P> constexpr bool noteInput() { if constexpr(requires { P::noteInput; }) return P::noteInput; else return false; }
        template<class P> concept HasVoices = requires(P& p) { p.voices.slots; p.voices.enforce(); };
        template<class P> concept HasTabs = requires { std::size(P::tabs); };
        template<class P> concept HasPresets = requires { typename P::Presets; };
        template<class P> concept LoadsPresets = requires(P& p, Params& params) { { p.loadPreset(0u, "", "", params) } -> std::same_as<bool>; };

        // The saved state, little-endian, the same format as the Rust SDK's (sdk/rust/oscairn-plugin/src/state.rs):
        //   "OSCS", u8 1 (this format), u32 the plugin's stateVersion,
        //   u32 n then n times (u32 parameter id, f64 value), u32 m then m bytes of the plugin's own body.
        constexpr char magic[4] = {'O', 'S', 'C', 'S'};
        constexpr uint8_t format = 1;
        constexpr size_t maxStateBytes = 16u << 20; // the Rust SDK's bound too

        inline void putU32(std::vector<uint8_t>& out, uint32_t v) { for(int i = 0; i < 4; ++i) out.push_back(uint8_t(v >> (8 * i))); }
        inline void putF64(std::vector<uint8_t>& out, double d)
        {
            uint64_t v; std::memcpy(&v, &d, 8);
            for(int i = 0; i < 8; ++i) out.push_back(uint8_t(v >> (8 * i)));
        }

        struct Reader
        {
            const uint8_t* at; size_t left;
            bool take(size_t n, const uint8_t*& out) { if(left < n) return false; out = at; at += n; left -= n; return true; }
            bool u32(uint32_t& v)
            {
                const uint8_t* b; if(!take(4, b)) return false;
                v = uint32_t(b[0]) | uint32_t(b[1]) << 8 | uint32_t(b[2]) << 16 | uint32_t(b[3]) << 24; return true;
            }
            bool f64(double& d)
            {
                const uint8_t* b; if(!take(8, b)) return false;
                uint64_t v = 0; for(int i = 7; i >= 0; --i) v = v << 8 | b[i];
                std::memcpy(&d, &v, 8); return true;
            }
        };

        struct Saved
        {
            uint32_t version = 0;
            std::vector<std::pair<uint32_t, double>> values;
            const uint8_t* body = nullptr;
            size_t bodySize = 0;
        };
        enum class Read { ok, foreign, damaged };
        // Takes a state apart; foreign when it lacks the magic, damaged when cut short, longer or of a newer format.
        inline Read read(const uint8_t* bytes, size_t size, Saved& out)
        {
            if(size < 4 || std::memcmp(bytes, magic, 4)) return Read::foreign;
            Reader r{bytes + 4, size - 4};
            const uint8_t* f; uint32_t n, m;
            if(!r.take(1, f) || *f != format || !r.u32(out.version) || !r.u32(n)) return Read::damaged;
            if(n > r.left / 12) return Read::damaged; // before reserving anything for it
            out.values.reserve(n);
            for(uint32_t i = 0; i < n; ++i)
            {
                uint32_t id; double v;
                if(!r.u32(id) || !r.f64(v)) return Read::damaged;
                out.values.emplace_back(id, v);
            }
            if(!r.u32(m) || !r.take(m, out.body) || r.left) return Read::damaged;
            out.bodySize = m;
            return Read::ok;
        }
        inline std::vector<uint8_t> write(uint32_t version, const Params& params, const std::vector<uint8_t>& body)
        {
            std::vector<uint8_t> out(magic, magic + 4);
            out.push_back(format);
            putU32(out, version);
            putU32(out, uint32_t(params.size()));
            for(size_t i = 0; i < params.size(); ++i) { putU32(out, params.info(i).id); putF64(out, params.at(i)); }
            putU32(out, uint32_t(body.size()));
            out.insert(out.end(), body.begin(), body.end());
            return out;
        }
    }

    template<class P>
    struct Instance
    {
        static constexpr size_t count = std::size(P::params);
        clap_plugin_t plugin{};
        const clap_host_t* host;
        std::array<std::atomic<double>, count> values{};
        Params params{P::params, values.data(), count};
        std::atomic<bool> busy{false};
        std::atomic<bool> resetPending{false};
        double rate = 0;
        bool active = false;
        P p{};

        explicit Instance(const clap_host_t* h) : host(h)
        {
            params.reset();
            plugin.desc = &P::descriptor;
            plugin.plugin_data = this;
            plugin.init = [](const clap_plugin_t*) { return true; };
            plugin.destroy = [](const clap_plugin_t* c) { delete maybe(c); };
            plugin.activate = activate;
            plugin.deactivate = [](const clap_plugin_t* c) {
                auto* s = maybe(c);
                if(!s) return;
                s->active = false;
                if constexpr(requires { s->p.deactivate(); }) { Hold h(*s); s->p.deactivate(); }
            };
            plugin.start_processing = [](const clap_plugin_t*) { return true; };
            plugin.stop_processing = [](const clap_plugin_t*) {};
            plugin.reset = [](const clap_plugin_t* c) {
                auto* s = maybe(c);
                if(!s) return;
                if constexpr(requires { s->p.reset(); })
                {
                    if(s->tryHold())
                    {
                        s->resetPending.store(false, std::memory_order_relaxed);
                        s->p.reset();
                        s->release();
                    }
                    else
                    {
                        s->resetPending.store(true, std::memory_order_relaxed);
                    }
                }
            };
            plugin.process = process;
            plugin.get_extension = extension;
            plugin.on_main_thread = [](const clap_plugin_t*) {};
        }

        static Instance& of(const clap_plugin_t* c) { return *static_cast<Instance*>(c->plugin_data); }
        static Instance* maybe(const clap_plugin_t* c) noexcept { return c ? static_cast<Instance*>(c->plugin_data) : nullptr; }

        // The main thread's hold on the plugin object: waits for a block in progress to end.
        struct Hold
        {
            Instance& s;
            explicit Hold(Instance& i) : s(i) { bool f = false; while(!s.busy.compare_exchange_weak(f, true, std::memory_order_acquire)) { f = false; std::this_thread::yield(); } }
            ~Hold() { s.busy.store(false, std::memory_order_release); }
        };
        // The audio thread's: never waits.
        bool tryHold() noexcept { bool f = false; return busy.compare_exchange_strong(f, true, std::memory_order_acquire); }
        void release() noexcept { busy.store(false, std::memory_order_release); }

        static bool activate(const clap_plugin_t* c, double rate, uint32_t, uint32_t maxFrames)
        {
            auto* sp = maybe(c);
            if(!sp) return false;
            auto& s = *sp;
            if(!std::isfinite(rate) || rate < 1 || rate > 768000) return false;
            try
            {
                Hold h(s);
                if constexpr(requires { { s.p.activate(rate, maxFrames) } -> std::same_as<bool>; })
                    if(!s.p.activate(rate, maxFrames)) return false;
                s.rate = rate; s.active = true;
                return true;
            }
            catch(...) { return false; }
        }

        // A parameter value event for the whole plugin (per-note or per-port modulation is not a parameter's value).
        bool apply(const clap_event_header_t* h) noexcept
        {
            if(!h || h->space_id != CLAP_CORE_EVENT_SPACE_ID || h->type != CLAP_EVENT_PARAM_VALUE || h->size < sizeof(clap_event_param_value_t)) return false;
            const auto& e = *reinterpret_cast<const clap_event_param_value_t*>(h);
            if(e.note_id == -1 && e.port_index == -1 && e.channel == -1 && e.key == -1 && std::isfinite(e.value)) params.set(e.param_id, e.value);
            return true;
        }

        static void silence(const clap_process_t* pr)
        {
            if(!pr || !pr->audio_outputs) return;
            for(uint32_t o = 0; o < pr->audio_outputs_count; ++o)
                for(uint32_t ch = 0; pr->audio_outputs[o].data32 && ch < pr->audio_outputs[o].channel_count; ++ch)
                    if(float* d = pr->audio_outputs[o].data32[ch]) std::fill(d, d + pr->frames_count, 0.0f);
        }

        static clap_process_status process(const clap_plugin_t* c, const clap_process_t* pr)
        {
            auto* sp = maybe(c);
            if(!sp || !pr) return CLAP_PROCESS_ERROR;
            auto& s = *sp;
            if(!s.tryHold()) { silence(pr); return CLAP_PROCESS_CONTINUE; }
            if constexpr(requires { s.p.reset(); })
                if(s.resetPending.exchange(false, std::memory_order_relaxed)) s.p.reset();
            if constexpr(detail::HasVoices<P>) s.p.voices.enforce();
            if constexpr(detail::audioInputs<P>() == 0) silence(pr); // an instrument's outputs start silent; an effect writes each sample
            const uint32_t frames = pr->frames_count;
            const uint32_t n = (pr->in_events && pr->in_events->size && pr->in_events->get) ? pr->in_events->size(pr->in_events) : 0;
            uint32_t at = 0;
            auto renderTo = [&](uint32_t end) {
                if(end <= at) return;
                Block b{pr, at, end - at, s.rate, s.params};
                s.p.render(b);
                at = end;
            };
            for(uint32_t i = 0; i < n; ++i)
            {
                const auto* h = pr->in_events->get(pr->in_events, i);
                if(!h) continue;
                renderTo(std::min(h->time, frames));
                if(s.apply(h)) continue;
                if constexpr(requires(Block& b) { s.p.event(*h, b); })
                {
                    Block b{pr, at, 0, s.rate, s.params};
                    s.p.event(*h, b);
                }
            }
            renderTo(frames);
            clap_process_status status = CLAP_PROCESS_CONTINUE;
            if constexpr(requires { { s.p.status(false) } -> std::convertible_to<clap_process_status>; })
            {
                bool silent = true;
                if(pr->audio_inputs)
                    for(uint32_t p = 0; p < pr->audio_inputs_count && silent; ++p) silent = pr->audio_inputs[p].constant_mask == ~uint64_t(0);
                status = s.p.status(silent && n == 0);
            }
            s.release();
            return status;
        }

        // clap.params
        static uint32_t paramsCount(const clap_plugin_t*) { return uint32_t(count); }
        static bool paramsInfo(const clap_plugin_t*, uint32_t i, clap_param_info_t* info)
        {
            if(i >= count || !info) return false;
            const Param& p = P::params[i];
            *info = {};
            info->id = p.id;
            info->flags = p.flags;
            std::snprintf(info->name, sizeof info->name, "%s", p.name);
            std::snprintf(info->module, sizeof info->module, "%s", p.modulePath);
            info->min_value = p.min; info->max_value = p.max; info->default_value = p.def;
            return true;
        }
        static bool paramsValue(const clap_plugin_t* c, clap_id id, double* v)
        {
            auto* s = maybe(c);
            const int i = s ? s->params.index(id) : -1;
            if(i < 0 || !v) return false;
            *v = s->params.at(size_t(i)); return true;
        }
        static bool paramsToText(const clap_plugin_t* c, clap_id id, double v, char* out, uint32_t size)
        {
            auto* s = maybe(c);
            const int i = s ? s->params.index(id) : -1;
            if(i < 0 || !out || !size || !std::isfinite(v)) return false;
            try { std::snprintf(out, size, "%s", P::params[i].text(v).c_str()); return true; }
            catch(...) { return false; }
        }
        static bool paramsFromText(const clap_plugin_t* c, clap_id id, const char* text, double* v)
        {
            auto* s = maybe(c);
            const int i = s ? s->params.index(id) : -1;
            if(i < 0 || !v) return false;
            try { return P::params[i].parse(text, *v); }
            catch(...) { return false; }
        }
        static void paramsFlush(const clap_plugin_t* c, const clap_input_events_t* in, const clap_output_events_t*)
        {
            auto* s = maybe(c);
            if(!s || !in || !in->size || !in->get) return;
            for(uint32_t i = 0; i < in->size(in); ++i) s->apply(in->get(in, i));
        }
        static constexpr clap_plugin_params_t paramsExt{paramsCount, paramsInfo, paramsValue, paramsToText, paramsFromText, paramsFlush};

        // clap.state
        static bool stateSave(const clap_plugin_t* c, const clap_ostream_t* stream)
        {
            auto* sp = maybe(c);
            if(!sp || !stream || !stream->write) return false;
            auto& s = *sp;
            try
            {
                std::vector<uint8_t> body, bytes;
                {
                    Hold h(s);
                    if constexpr(requires { s.p.save(body); }) s.p.save(body);
                    bytes = detail::write(detail::stateVersion<P>(), s.params, body);
                }
                for(size_t at = 0; at < bytes.size();)
                {
                    const int64_t w = stream->write(stream, bytes.data() + at, bytes.size() - at);
                    if(w <= 0 || uint64_t(w) > bytes.size() - at) return false;
                    at += size_t(w);
                }
                return true;
            }
            catch(...) { return false; }
        }
        // Loads a whole sound with f from every parameter at its default; when f fails the parameters are as they were.
        template<class F>
        bool replace(F&& f)
        {
            Hold h(*this);
            std::array<double, count> before{};
            for(size_t i = 0; i < count; ++i) before[i] = params.at(i);
            params.reset();
            bool ok = false;
            try { ok = f(); }
            catch(...) { ok = false; }
            if(ok) return true;
            for(size_t i = 0; i < count; ++i) values[i].store(before[i], std::memory_order_relaxed);
            return false;
        }
        static bool stateLoad(const clap_plugin_t* c, const clap_istream_t* stream)
        {
            auto* sp = maybe(c);
            if(!sp || !stream || !stream->read) return false;
            auto& s = *sp;
            try
            {
                std::vector<uint8_t> bytes;
                uint8_t chunk[4096];
                for(;;)
                {
                    const int64_t got = stream->read(stream, chunk, sizeof chunk);
                    if(got == 0) break;
                    if(got < 0 || uint64_t(got) > sizeof chunk || bytes.size() + size_t(got) > detail::maxStateBytes) return false;
                    bytes.insert(bytes.end(), chunk, chunk + got);
                }
                detail::Saved saved;
                const auto kind = detail::read(bytes.data(), bytes.size(), saved);
                if(kind == detail::Read::damaged || (kind == detail::Read::ok && saved.version > detail::stateVersion<P>())) return false;
                const bool ok = s.replace([&] {
                    if(kind == detail::Read::foreign)
                    {
                        if constexpr(requires { { s.p.loadForeign(bytes.data(), bytes.size(), s.params) } -> std::same_as<bool>; })
                            return s.p.loadForeign(bytes.data(), bytes.size(), s.params);
                        else return false;
                    }
                    for(const auto& [id, v] : saved.values) s.params.set(id, v); // an id this build lacks is skipped
                    if constexpr(requires { { s.p.load(0u, saved.body, saved.bodySize, s.params) } -> std::same_as<bool>; })
                        return s.p.load(saved.version, saved.body, saved.bodySize, s.params);
                    else return true;
                });
                const auto* params = s.host && s.host->get_extension ? static_cast<const clap_host_params_t*>(s.host->get_extension(s.host, CLAP_EXT_PARAMS)) : nullptr;
                if(ok && params && params->rescan) params->rescan(s.host, CLAP_PARAM_RESCAN_VALUES);
                return ok;
            }
            catch(...) { return false; }
        }
        static constexpr clap_plugin_state_t stateExt{stateSave, stateLoad};

        // clap.audio-ports and clap.note-ports: one main port each way that has channels.
        static uint32_t audioCount(const clap_plugin_t*, bool input) { return (input ? detail::audioInputs<P>() : detail::audioOutputs<P>()) > 0 ? 1 : 0; }
        static bool audioGet(const clap_plugin_t*, uint32_t index, bool input, clap_audio_port_info_t* info)
        {
            const uint32_t channels = input ? detail::audioInputs<P>() : detail::audioOutputs<P>();
            if(index || !channels || !info) return false;
            *info = {};
            info->id = 0;
            info->flags = CLAP_AUDIO_PORT_IS_MAIN;
            info->channel_count = channels;
            info->port_type = channels == 2 ? CLAP_PORT_STEREO : channels == 1 ? CLAP_PORT_MONO : nullptr;
            info->in_place_pair = CLAP_INVALID_ID;
            std::snprintf(info->name, sizeof info->name, "%s", input ? "Input" : "Output");
            return true;
        }
        static constexpr clap_plugin_audio_ports_t audioExt{audioCount, audioGet};
        static uint32_t noteCount(const clap_plugin_t*, bool input) { return input && detail::noteInput<P>() ? 1 : 0; }
        static bool noteGet(const clap_plugin_t*, uint32_t index, bool input, clap_note_port_info_t* info)
        {
            if(index || !input || !detail::noteInput<P>() || !info) return false;
            *info = {};
            info->id = 0;
            info->supported_dialects = CLAP_NOTE_DIALECT_CLAP | CLAP_NOTE_DIALECT_MIDI;
            info->preferred_dialect = CLAP_NOTE_DIALECT_CLAP;
            std::snprintf(info->name, sizeof info->name, "Notes");
            return true;
        }
        static constexpr clap_plugin_note_ports_t noteExt{noteCount, noteGet};

        // oscairn.ui: the hints and pages the table declares.
        static bool hint(const clap_plugin_t* c, clap_id id, oscairn_param_hint_t* out)
        {
            auto* s = maybe(c);
            const int i = s ? s->params.index(id) : -1;
            if(i < 0 || !out || !P::params[i].hinted()) return false;
            *out = P::params[i].hint; return true;
        }
        static uint32_t tabCount(const clap_plugin_t*)
        {
            if constexpr(detail::HasTabs<P>) return uint32_t(std::size(P::tabs)); else return 0;
        }
        static bool tab(const clap_plugin_t*, uint32_t index, oscairn_ui_tab_t* out)
        {
            if constexpr(detail::HasTabs<P>) { if(index < std::size(P::tabs) && out) { *out = P::tabs[index]; return true; } }
            return false;
        }
        static bool paramTab(const clap_plugin_t* c, clap_id id, uint32_t* out)
        {
            auto* s = maybe(c);
            const int i = s ? s->params.index(id) : -1;
            if(i < 0 || !out || !P::params[i].tabId) return false;
            *out = P::params[i].tabId; return true;
        }
        // shortcut: no FM algorithm routing, stage seconds or value icons; add the members when a plugin needs them.
        static constexpr oscairn_plugin_ui_t uiExt{hint, nullptr, nullptr, tabCount, tab, paramTab, nullptr};

        // clap.preset-load
        static bool presetLoad(const clap_plugin_t* c, uint32_t kind, const char* location, const char* key)
        {
            auto* sp = maybe(c);
            if(!sp) return false;
            auto& s = *sp;
            bool ok = false;
            if constexpr(detail::LoadsPresets<P>)
                ok = (kind == CLAP_PRESET_DISCOVERY_LOCATION_PLUGIN || location) && s.replace([&] { return s.p.loadPreset(kind, location, key, s.params); });
            const auto* host = s.host && s.host->get_extension ? static_cast<const clap_host_preset_load_t*>(s.host->get_extension(s.host, CLAP_EXT_PRESET_LOAD)) : nullptr;
            if(host && ok && host->loaded) host->loaded(s.host, kind, location, key);
            if(host && !ok && host->on_error) host->on_error(s.host, kind, location, key, 0, "the preset could not be loaded");
            const auto* params = s.host && s.host->get_extension ? static_cast<const clap_host_params_t*>(s.host->get_extension(s.host, CLAP_EXT_PARAMS)) : nullptr;
            if(ok && params && params->rescan) params->rescan(s.host, CLAP_PARAM_RESCAN_VALUES);
            return ok;
        }
        static constexpr clap_plugin_preset_load_t presetExt{presetLoad};

        // oscairn.voice-budget draft 2, from the pool; every call is audio-thread, after process().
        static bool honorsVolume(const clap_plugin_t*) { return false; }
        static void setLimits(const clap_plugin_t* c, uint32_t limit, const oscairn_voice_budget_context_t* list, uint32_t n)
        {
            auto* sp = maybe(c);
            if(!sp) return;
            auto& s = *sp;
            if constexpr(detail::HasVoices<P>) if(s.tryHold()) { s.p.voices.limits.set(limit, list, n); s.release(); }
        }
        static uint32_t activeVoices(const clap_plugin_t* c, double* cost)
        {
            if(cost) *cost = 0;
            auto* sp = maybe(c);
            if(!sp) return 0;
            auto& s = *sp;
            uint32_t n = 0;
            if constexpr(detail::HasVoices<P>) if(s.tryHold()) { for(const auto& v : s.p.voices.slots) n += v.active; s.release(); }
            return n;
        }
        static uint32_t notes(const clap_plugin_t* c, oscairn_voice_budget_note_t* out, uint32_t capacity)
        {
            auto* sp = maybe(c);
            if(!sp) return 0;
            auto& s = *sp;
            uint32_t n = 0;
            if constexpr(detail::HasVoices<P>)
                if(s.tryHold())
                {
                    oscairn::voices::Report<std::tuple_size_v<decltype(s.p.voices.slots)>> report;
                    for(const auto& v : s.p.voices.slots) if(v.active) report.add(v.noteId, v.port, v.channel, v.key, v.c.loudness);
                    n = report.write(out, capacity);
                    s.release();
                }
            return n;
        }
        static uint32_t importance(const clap_plugin_t* c, oscairn_voice_budget_importance_t* out, uint32_t capacity)
        {
            auto* sp = maybe(c);
            if(!sp) return 0;
            auto& s = *sp;
            uint32_t n = 0;
            if constexpr(detail::HasVoices<P>)
                if(s.tryHold())
                {
                    auto& pool = s.p.voices;
                    pool.importance.list(pool.slots.size(), pool.candidates(), pool.limits);
                    n = pool.importance.write(out, capacity);
                    s.release();
                }
            return n;
        }
        static constexpr oscairn_plugin_voice_budget_t voiceExt{honorsVolume, setLimits, activeVoices, notes, importance};

        static const void* extension(const clap_plugin_t*, const char* id)
        {
            if(!id) return nullptr;
            auto is = [id](const char* x) { return !std::strcmp(id, x); };
            if(is(CLAP_EXT_PARAMS) && count) return &paramsExt;
            if(is(CLAP_EXT_STATE)) return &stateExt;
            if(is(CLAP_EXT_AUDIO_PORTS)) return &audioExt;
            if(is(CLAP_EXT_NOTE_PORTS) && detail::noteInput<P>()) return &noteExt;
            // Draft 3's hint struct is 12 bytes shorter than draft 4/5/6 (ui.h): only serve draft 4+.
            if(is(OSCAIRN_EXT_UI) || is(OSCAIRN_EXT_UI_DRAFT_5) || is(OSCAIRN_EXT_UI_DRAFT_4)) return &uiExt;
            if constexpr(detail::LoadsPresets<P>) if(is(CLAP_EXT_PRESET_LOAD) || is(CLAP_EXT_PRESET_LOAD_COMPAT)) return &presetExt;
            if constexpr(detail::HasVoices<P>) if(is(OSCAIRN_EXT_VOICE_BUDGET_DRAFT_2) || is(OSCAIRN_EXT_VOICE_BUDGET)) return &voiceExt;
            return nullptr;
        }
    };

    // The binary's factories: one plugin, and its presets when it has them.
    template<class P>
    struct Entry
    {
        static_assert(valid(P::params), "a parameter id is 0 or repeated, a default is out of range, or labels do not match a stepped range");
        static constexpr clap_plugin_factory_t factory{
            [](const clap_plugin_factory_t*) -> uint32_t { return 1; },
            [](const clap_plugin_factory_t*, uint32_t i) -> const clap_plugin_descriptor_t* { return i ? nullptr : &P::descriptor; },
            [](const clap_plugin_factory_t*, const clap_host_t* host, const char* id) -> const clap_plugin_t* {
                if(!id || std::strcmp(id, P::descriptor.id)) return nullptr;
                try { return &(new Instance<P>(host))->plugin; }
                catch(...) { return nullptr; }
            }};
        static const void* get(const char* id)
        {
            if(!id) return nullptr;
            if(!std::strcmp(id, CLAP_PLUGIN_FACTORY_ID)) return &factory;
            if constexpr(detail::HasPresets<P>)
                if(!std::strcmp(id, CLAP_PRESET_DISCOVERY_FACTORY_ID) || !std::strcmp(id, CLAP_PRESET_DISCOVERY_FACTORY_ID_COMPAT))
                    return &oscairn::presets::Factory<typename P::Presets>::factory;
            return nullptr;
        }
    };
}

// The plugin binary's entry point, once per binary.
#define OSCAIRN_SDK_ENTRY(P)                                                                                                 \
    extern "C" CLAP_EXPORT const clap_plugin_entry_t clap_entry = {                                                         \
        CLAP_VERSION_INIT, [](const char*) { return true; }, [] {}, [](const char* id) { return ::oscairn::sdk::Entry<P>::get(id); }}
