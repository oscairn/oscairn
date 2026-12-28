// SPDX-License-Identifier: MIT
//
// The C++ SDK's example instrument: sixteen sine voices with an attack and release, a NOTE_END for every note it ends,
// chokes and given-up voices faded over 3 ms, and the voice budget from its VoicePool. Its parameters, hints, pages and
// presets are declared once below; the host draws its editor from them. Asleep with no voice sounding.

#include <oscairn-sdk/plugin.hpp>

#include <cmath>
#include <cstring>
#include <numbers>

namespace example
{
    using oscairn::sdk::Param;

    enum : clap_id { level = 1, attack = 2, release = 3, octave = 4 };
    enum : uint32_t { sound = 1, envelopeTab = 2, outputTab = 3 }; // its page and the page's tabs
    constexpr uint32_t envelopeView = 1;                             // the rich view the attack and release make
    inline constexpr const char* octaves[] = {"-1", "0", "+1"};

    struct Sine
    {
        static constexpr const char* features[] = {CLAP_PLUGIN_FEATURE_INSTRUMENT, CLAP_PLUGIN_FEATURE_SYNTHESIZER, CLAP_PLUGIN_FEATURE_STEREO, nullptr};
        static constexpr clap_plugin_descriptor_t descriptor{CLAP_VERSION_INIT, "org.oscairn.example.cpp-sine", "Example Sine (C++)", "Oscairn",
            "https://github.com/oscairn/oscairn", "", "", "0.1.0", "The C++ SDK's example instrument", features};
        static constexpr Param params[] = {
            Param(level, "Level", -60, 0, -12).module("Output").unit("dB").role(OSCAIRN_ROLE_LEVEL).priority(1).tab(outputTab),
            Param(attack, "Attack", 0.001, 2, 0.005).module("Envelope").unit("s").role(OSCAIRN_ROLE_ATTACK).priority(2)
                .view(envelopeView, OSCAIRN_FIELD_ATTACK, 0).tab(envelopeTab),
            Param(release, "Release", 0.005, 5, 0.3).module("Envelope").unit("s").role(OSCAIRN_ROLE_RELEASE).priority(3)
                .view(envelopeView, OSCAIRN_FIELD_RELEASE, 0).tab(envelopeTab),
            Param(octave, "Octave", -1, 1, 0).labels(octaves).module("Output").widget(OSCAIRN_WIDGET_BUTTONS).tab(outputTab),
        };
        static constexpr oscairn_ui_tab_t tabs[] = {{sound, 0, "Sound"}, {envelopeTab, sound, "Envelope"}, {outputTab, sound, "Output"}};
        static constexpr bool noteInput = true;

        // Factory presets inside the plugin, found by preset discovery and loaded by clap.preset-load.
        struct Preset { const char* name; double attack, release; };
        static constexpr Preset presets[] = {{"Pluck", 0.001, 0.2}, {"Pad", 0.8, 2.5}};
        struct Presets
        {
            static constexpr clap_preset_discovery_provider_descriptor_t descriptor{CLAP_VERSION_INIT, "org.oscairn.example.cpp-sine.presets", "Example Sine", "Oscairn"};
            static constexpr const char* pluginId = Sine::descriptor.id;
            static void declare(oscairn::presets::Declarations& d) { d.inside("Factory"); }
            static void list(uint32_t kind, const char*, oscairn::presets::Listing& l)
            {
                if(kind == CLAP_PRESET_DISCOVERY_LOCATION_PLUGIN) for(const auto& p : presets) if(!l.add(p.name, p.name)) return;
            }
        };
        bool loadPreset(uint32_t kind, const char*, const char* key, oscairn::sdk::Params& params)
        {
            if(kind != CLAP_PRESET_DISCOVERY_LOCATION_PLUGIN || !key) return false;
            for(const auto& p : presets)
                if(!std::strcmp(p.name, key)) { params.set(attack, p.attack); params.set(release, p.release); return true; }
            return false;
        }

        struct Tone { double phase = 0, increment = 0, envelope = 0, velocity = 0; bool releasing = false; };
        oscairn::sdk::VoicePool<16> voices;
        std::array<Tone, 16> tones{};
        double rate = 48000;

        bool activate(double r, uint32_t) { rate = r; reset(); return true; }
        void reset() { voices.slots = {}; tones = {}; }

        void event(const clap_event_header_t& h, oscairn::sdk::Block& b)
        {
            if(h.space_id != CLAP_CORE_EVENT_SPACE_ID || h.size < sizeof(clap_event_note_t)) return;
            const auto& n = reinterpret_cast<const clap_event_note_t&>(h);
            if(n.port_index > 0) return;
            const auto matches = [&](const oscairn::sdk::Voice& v) {
                return v.active && (n.note_id >= 0 ? v.noteId == n.note_id : (n.key < 0 || v.key == n.key) && (n.channel < 0 || v.channel == n.channel));
            };
            if(h.type == CLAP_EVENT_NOTE_ON && n.key >= 0 && n.key < 128)
            {
                const int k = voices.start();
                if(k < 0) return;
                auto& v = voices.slots[size_t(k)];
                if(tones[size_t(k)].envelope > 0) b.noteEnd(v.noteId, v.port, v.channel, v.key); // a cut voice ends now
                v.noteId = n.note_id; v.port = 0; v.channel = n.channel; v.key = n.key;
                const double key = n.key + 12 * b.param(octave);
                tones[size_t(k)] = {0, 440 * std::pow(2.0, (key - 69) / 12) / rate, 0, std::clamp(n.velocity, 0.0, 1.0), false};
            }
            else if(h.type == CLAP_EVENT_NOTE_OFF || h.type == CLAP_EVENT_NOTE_CHOKE)
                for(size_t k = 0; k < voices.slots.size(); ++k)
                    if(matches(voices.slots[k]))
                    {
                        voices.slots[k].c.held = false;
                        tones[k].releasing = true;
                        if(h.type == CLAP_EVENT_NOTE_CHOKE) voices.slots[k].c.ending = true;
                    }
        }

        void render(oscairn::sdk::Block& b)
        {
            float* left = b.output(0, 0);
            float* right = b.output(0, 1);
            if(!left || !right) return;
            const double gain = std::pow(10.0, b.param(level) / 20);
            const double up = 1 / (b.param(attack) * rate), down = 1 / (b.param(release) * rate), fade = 1 / (0.003 * rate);
            for(size_t k = 0; k < voices.slots.size(); ++k)
            {
                auto& v = voices.slots[k];
                auto& t = tones[k];
                if(!v.active) continue;
                for(uint32_t i = 0; i < b.frames; ++i)
                {
                    if(v.c.ending || t.releasing) t.envelope -= v.c.ending ? fade : down;
                    else t.envelope = std::min(1.0, t.envelope + up);
                    if(t.envelope <= 0)
                    {
                        b.noteEnd(v.noteId, v.port, v.channel, v.key, i);
                        v.active = false; t = {};
                        break;
                    }
                    const float s = float(std::sin(t.phase * 2 * std::numbers::pi) * t.envelope * t.velocity * gain);
                    t.phase = std::fmod(t.phase + t.increment, 1.0);
                    left[i] += s; right[i] += s;
                }
                v.c.loudness = t.envelope * t.velocity * gain;
                v.c.ageMs += b.frames * 1000 / rate;
            }
        }

        clap_process_status status(bool) const
        {
            for(const auto& v : voices.slots) if(v.active) return CLAP_PROCESS_CONTINUE;
            return CLAP_PROCESS_SLEEP;
        }
    };
}

OSCAIRN_SDK_ENTRY(example::Sine);
