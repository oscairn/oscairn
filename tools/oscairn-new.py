#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""oscairn new: scaffold a new Oscairn CLAP plugin project (Rust or C++).

Creates a complete MIT-licensed plugin repository with:
- Parameter table + oscairn.ui hints (C++ header-only SDK or Rust #[derive(Params)])
- Real-time-safe audio processing, state serialization, and (for instruments) voice budget
- A starter layout file in Layouts/
- Multi-platform CI workflow (.github/workflows/ci.yml) covering Linux, macOS, Windows,
  oscairn-plugin-check, and oscairn-sign release signing.
"""

from __future__ import annotations

import argparse
import json
import os
import re
import sys
from pathlib import Path

NAME_RE = re.compile(r"^[a-z][a-z0-9-]{0,47}$")
ID_RE = re.compile(r"^[a-z][a-z0-9-]*(\.[a-z][a-z0-9-]*){1,7}$")
VENDOR_RE = re.compile(r"^[A-Za-z0-9][A-Za-z0-9 ._-]{0,63}$")

MIT_LICENSE = """\
MIT License

Copyright (c) {vendor}

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
"""


def pascal_case(slug: str) -> str:
    return "".join(part.capitalize() for part in slug.split("-") if part)


def title_case(slug: str) -> str:
    return " ".join(part.capitalize() for part in slug.split("-") if part)


def slugify_vendor(vendor: str) -> str:
    cleaned = re.sub(r"[^a-z0-9]+", "-", vendor.lower()).strip("-")
    if not cleaned or not cleaned[0].isalpha():
        return "example"
    return cleaned[:24].rstrip("-") or "example"


def make_layout(display_name: str, kind: str) -> str:
    if kind == "instrument":
        elements = [
            {"element": "knob", "param": 1, "label": "Level"},
            {"element": "knob", "param": 2, "label": "Attack"},
            {"element": "knob", "param": 3, "label": "Release"},
        ]
    else:
        elements = [
            {"element": "knob", "param": 1, "label": "Gain"},
        ]
    layout = {
        "format": "oscairn.layout",
        "version": 1,
        "min": [480, 270],
        "pages": [
            {
                "name": display_name,
                "elements": elements,
            }
        ],
    }
    return json.dumps(layout, indent=2) + "\n"


def cpp_cmake(name: str, display_name: str) -> str:
    target = name.replace("-", "_")
    return f"""\
cmake_minimum_required(VERSION 3.21)
project({target} VERSION 0.1.0 LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)

# Point OSCAIRN_DIR at your checkout of https://github.com/oscairn/oscairn
set(OSCAIRN_DIR "${{CMAKE_CURRENT_SOURCE_DIR}}/../oscairn" CACHE PATH "Path to the oscairn repository")

add_library({target} MODULE src/plugin.cpp)
target_include_directories({target} PRIVATE
    "${{OSCAIRN_DIR}}/sdk/cpp/include"
    "${{OSCAIRN_DIR}}/core/clap-ext/include"
    "${{OSCAIRN_DIR}}/core/clap-host/third_party/clap/include"
)
set_target_properties({target} PROPERTIES
    PREFIX ""
    OUTPUT_NAME "{name}"
    SUFFIX ".clap"
    CXX_VISIBILITY_PRESET hidden
    VISIBILITY_INLINES_HIDDEN ON
)
"""


def cpp_plugin_source(name: str, display_name: str, plugin_id: str, vendor: str, kind: str) -> str:
    cls = pascal_case(name)
    if kind == "instrument":
        return f"""\
// SPDX-License-Identifier: MIT
#include <oscairn-sdk/plugin.hpp>

#include <algorithm>
#include <array>
#include <cmath>
#include <numbers>

namespace
{{
using oscairn::sdk::Param;

enum ParamId : clap_id {{ kLevel = 1, kAttack = 2, kRelease = 3 }};
enum TabId : uint32_t {{ kSoundTab = 1, kEnvelopeTab = 2, kOutputTab = 3 }};
constexpr uint32_t kEnvelopeView = 1;

struct {cls}
{{
    static constexpr const char* features[] = {{
        CLAP_PLUGIN_FEATURE_INSTRUMENT,
        CLAP_PLUGIN_FEATURE_SYNTHESIZER,
        CLAP_PLUGIN_FEATURE_STEREO,
        nullptr,
    }};
    static constexpr clap_plugin_descriptor_t descriptor{{
        CLAP_VERSION_INIT,
        "{plugin_id}",
        "{display_name}",
        "{vendor}",
        "",
        "",
        "",
        "0.1.0",
        "{display_name} (Oscairn C++ SDK)",
        features,
    }};
    static constexpr Param params[] = {{
        Param(kLevel, "Level", -60, 0, -12).module("Output").unit("dB").role(OSCAIRN_ROLE_LEVEL).priority(1).tab(kOutputTab),
        Param(kAttack, "Attack", 0.001, 2.0, 0.005).module("Envelope").unit("s").role(OSCAIRN_ROLE_ATTACK).priority(2)
            .view(kEnvelopeView, OSCAIRN_FIELD_ATTACK, 0).tab(kEnvelopeTab),
        Param(kRelease, "Release", 0.005, 5.0, 0.3).module("Envelope").unit("s").role(OSCAIRN_ROLE_RELEASE).priority(3)
            .view(kEnvelopeView, OSCAIRN_FIELD_RELEASE, 0).tab(kEnvelopeTab),
    }};
    static constexpr oscairn_ui_tab_t tabs[] = {{
        {{kSoundTab, 0, "Sound"}},
        {{kEnvelopeTab, kSoundTab, "Envelope"}},
        {{kOutputTab, kSoundTab, "Output"}},
    }};
    static constexpr bool noteInput = true;

    struct Tone
    {{
        double phase = 0;
        double increment = 0;
        double envelope = 0;
        double velocity = 0;
        bool releasing = false;
    }};

    oscairn::sdk::VoicePool<16> voices;
    std::array<Tone, 16> tones{{}};
    double rate = 48000;

    bool activate(double r, uint32_t)
    {{
        if (!(r > 0.0) || !std::isfinite(r))
            return false;
        rate = r;
        reset();
        return true;
    }}

    void reset()
    {{
        voices.slots = {{}};
        tones = {{}};
    }}

    void event(const clap_event_header_t& h, oscairn::sdk::Block& b)
    {{
        if (h.space_id != CLAP_CORE_EVENT_SPACE_ID || h.size < sizeof(clap_event_note_t))
            return;
        const auto& n = reinterpret_cast<const clap_event_note_t&>(h);
        if (n.port_index > 0)
            return;
        const auto matches = [&](const oscairn::sdk::Voice& v) {{
            return v.active && (n.note_id >= 0 ? v.noteId == n.note_id : (n.key < 0 || v.key == n.key) && (n.channel < 0 || v.channel == n.channel));
        }};
        if (h.type == CLAP_EVENT_NOTE_ON && n.key >= 0 && n.key < 128)
        {{
            const int k = voices.start();
            if (k < 0)
                return;
            auto& v = voices.slots[size_t(k)];
            if (tones[size_t(k)].envelope > 0)
                b.noteEnd(v.noteId, v.port, v.channel, v.key);
            v.noteId = n.note_id;
            v.port = 0;
            v.channel = n.channel;
            v.key = n.key;
            tones[size_t(k)] = {{0, 440.0 * std::pow(2.0, (n.key - 69) / 12.0) / rate, 0, std::clamp(n.velocity, 0.0, 1.0), false}};
        }}
        else if (h.type == CLAP_EVENT_NOTE_OFF || h.type == CLAP_EVENT_NOTE_CHOKE)
        {{
            for (size_t k = 0; k < voices.slots.size(); ++k)
                if (matches(voices.slots[k]))
                {{
                    voices.slots[k].c.held = false;
                    tones[k].releasing = true;
                    if (h.type == CLAP_EVENT_NOTE_CHOKE)
                        voices.slots[k].c.ending = true;
                }}
        }}
    }}

    void render(oscairn::sdk::Block& b)
    {{
        float* left = b.output(0, 0);
        float* right = b.output(0, 1);
        if (!left || !right)
            return;
        const double gain = std::pow(10.0, b.param(kLevel) / 20.0);
        const double up = 1.0 / (b.param(kAttack) * rate);
        const double down = 1.0 / (b.param(kRelease) * rate);
        const double fade = 1.0 / (0.003 * rate);
        for (size_t k = 0; k < voices.slots.size(); ++k)
        {{
            auto& v = voices.slots[k];
            if (!v.active)
                continue;
            auto& t = tones[k];
            for (uint32_t i = 0; i < b.frames; ++i)
            {{
                if (v.c.ending)
                    t.envelope -= fade;
                else if (t.releasing)
                    t.envelope -= down;
                else
                    t.envelope = std::min(1.0, t.envelope + up);
                if (t.envelope <= 0)
                {{
                    v.active = false;
                    t.envelope = 0;
                    b.noteEnd(v.noteId, v.port, v.channel, v.key, i);
                    break;
                }}
                const float sample = float(std::sin(t.phase * 2.0 * std::numbers::pi) * t.envelope * t.velocity * gain);
                t.phase += t.increment;
                if (t.phase >= 1.0)
                    t.phase -= 1.0;
                left[i] += sample;
                right[i] += sample;
            }}
            v.c.loudness = t.envelope * t.velocity * gain;
            v.c.ageMs += double(b.frames) * 1000.0 / rate;
        }}
    }}

    clap_process_status status(bool) const
    {{
        for (const auto& v : voices.slots)
            if (v.active)
                return CLAP_PROCESS_CONTINUE;
        return CLAP_PROCESS_SLEEP;
    }}
}};
}} // namespace

OSCAIRN_SDK_ENTRY({cls});
"""
    return f"""\
// SPDX-License-Identifier: MIT
#include <oscairn-sdk/plugin.hpp>

#include <cmath>

namespace
{{
using oscairn::sdk::Param;

enum ParamId : clap_id {{ kGain = 1 }};

struct {cls}
{{
    static constexpr const char* features[] = {{
        CLAP_PLUGIN_FEATURE_AUDIO_EFFECT,
        CLAP_PLUGIN_FEATURE_STEREO,
        nullptr,
    }};
    static constexpr clap_plugin_descriptor_t descriptor{{
        CLAP_VERSION_INIT,
        "{plugin_id}",
        "{display_name}",
        "{vendor}",
        "",
        "",
        "",
        "0.1.0",
        "{display_name} (Oscairn C++ SDK)",
        features,
    }};
    static constexpr Param params[] = {{
        Param(kGain, "Gain", -60, 12, -6).module("Output").unit("dB").role(OSCAIRN_ROLE_LEVEL).priority(1),
    }};
    static constexpr uint32_t audioInputs = 2;

    void render(oscairn::sdk::Block& b)
    {{
        const float gain = float(std::pow(10.0, b.param(kGain) / 20.0));
        for (uint32_t ch = 0; ch < 2; ++ch)
            if (const float* in = b.input(0, ch); float* out = in ? b.output(0, ch) : nullptr)
                for (uint32_t i = 0; i < b.frames; ++i)
                    out[i] = in[i] * gain;
    }}

    clap_process_status status(bool inputSilent) const
    {{
        return inputSilent ? CLAP_PROCESS_SLEEP : CLAP_PROCESS_CONTINUE;
    }}
}};
}} // namespace

OSCAIRN_SDK_ENTRY({cls});
"""


def rust_cargo_toml(name: str, sdk_path: Path | None) -> str:
    if sdk_path is not None:
        plugin_dep = f'oscairn-plugin = {{ path = "{(sdk_path / "sdk/rust/oscairn-plugin").as_posix()}" }}'
        derive_dep = f'oscairn-plugin-derive = {{ path = "{(sdk_path / "sdk/rust/oscairn-plugin-derive").as_posix()}" }}'
    else:
        plugin_dep = 'oscairn-plugin = { git = "https://github.com/oscairn/oscairn" }'
        derive_dep = 'oscairn-plugin-derive = { git = "https://github.com/oscairn/oscairn" }'
    return f"""\
[package]
name = "{name}"
version = "0.1.0"
edition = "2021"
license = "MIT"

[lib]
crate-type = ["cdylib", "rlib"]

[dependencies]
{plugin_dep}
{derive_dep}
"""


def rust_lib_source(name: str, display_name: str, plugin_id: str, vendor: str, kind: str) -> str:
    cls = pascal_case(name)
    if kind == "instrument":
        return f"""\
// SPDX-License-Identifier: MIT
use oscairn_plugin::notes::{{self, Notes}};
use oscairn_plugin::sys::oscairn_field::{{OSCAIRN_FIELD_ATTACK, OSCAIRN_FIELD_RELEASE}};
use oscairn_plugin::sys::oscairn_role::{{OSCAIRN_ROLE_ATTACK, OSCAIRN_ROLE_LEVEL, OSCAIRN_ROLE_RELEASE}};
use oscairn_plugin::{{AudioPort, Block, Descriptor, Event, Host, Note, NotePort, Param, Plugin, Status, VoiceContext, VoiceNote}};

const VOICES: usize = 16;
const ENVELOPE: u32 = 1;

#[derive(oscairn_plugin_derive::Params)]
#[repr(u32)]
pub enum Params {{
    #[param(name = "Level", min = -60.0, max = 0.0, default = -12.0, module = "Output", unit = "dB", role = OSCAIRN_ROLE_LEVEL, priority = 1)]
    Level = 1,
    #[param(name = "Attack", min = 0.001, max = 2.0, default = 0.005, module = "Envelope", unit = "s", role = OSCAIRN_ROLE_ATTACK, priority = 2, view = (ENVELOPE, OSCAIRN_FIELD_ATTACK, 0))]
    Attack = 2,
    #[param(name = "Release", min = 0.005, max = 5.0, default = 0.3, module = "Envelope", unit = "s", role = OSCAIRN_ROLE_RELEASE, priority = 3, view = (ENVELOPE, OSCAIRN_FIELD_RELEASE, 0))]
    Release = 3,
}}

#[derive(Clone, Copy, PartialEq)]
enum Stage {{
    Attack,
    Held,
    Release,
}}

#[derive(Clone, Copy)]
struct Voice {{
    stage: Stage,
    phase: f32,
    frequency: f32,
    envelope: f32,
}}

impl notes::Voice for Voice {{
    fn start(&mut self, note: Note, _velocity: f64) {{
        self.frequency = 440.0 * 2f32.powf((f32::from(note.key) - 69.0) / 12.0);
    }}
    fn release(&mut self) {{
        self.stage = Stage::Release;
    }}
}}

const FRESH: Voice = Voice {{ stage: Stage::Attack, phase: 0.0, frequency: 0.0, envelope: 0.0 }};

pub struct {cls} {{
    notes: Notes<Voice, VOICES>,
    rate: f32,
    limit: u32,
}}

impl {cls} {{
    fn give_up(&mut self, keep: u32) {{
        while self.notes.sounding() > keep {{
            let slots = self.notes.slots();
            let victim = (0..VOICES)
                .filter(|&i| slots[i].active() && !slots[i].ending())
                .min_by_key(|&i| (slots[i].voice.stage != Stage::Release, slots[i].started()));
            let Some(i) = victim else {{ return }};
            self.notes.fade_out(i);
        }}
    }}
}}

impl Plugin for {cls} {{
    const DESCRIPTOR: Descriptor = Descriptor {{
        id: c"{plugin_id}",
        name: c"{display_name}",
        vendor: c"{vendor}",
        version: c"0.1.0",
        description: c"{display_name} (Oscairn Rust SDK)",
        features: &[c"instrument", c"synthesizer", c"stereo"],
        ..Descriptor::DEFAULT
    }};
    const PARAMS: &'static [Param] = Params::PARAMS;
    const AUDIO_OUTPUTS: &'static [AudioPort] = &[AudioPort::STEREO];
    const NOTE_INPUTS: &'static [NotePort] = &[NotePort::CLAP_AND_MIDI];
    const VOICE_BUDGET: bool = true;
    const HONORS_VOLUME: bool = true;

    fn new(_host: Host) -> Self {{
        Self {{ notes: Notes::new(FRESH), rate: 48000.0, limit: 0 }}
    }}

    fn activate(&mut self, rate: f64, _max_frames: u32) {{
        self.rate = rate as f32;
        self.notes.set_sample_rate(rate);
        self.reset();
    }}

    fn reset(&mut self) {{
        self.notes.reset();
    }}

    fn event(&mut self, event: &Event, block: &mut Block) {{
        if let Event::NoteOn {{ .. }} = event {{
            let keep = if self.limit == 0 {{ VOICES as u32 }} else {{ self.limit.min(VOICES as u32) }};
            self.give_up(keep - 1);
        }}
        self.notes.event(event, block);
    }}

    fn render(&mut self, block: &mut Block) {{
        let level = 10f32.powf(block.param(Params::Level as u32) as f32 / 20.0);
        let attack = 1.0 / (block.param(Params::Attack as u32) as f32 * self.rate);
        let release = 1.0 / (block.param(Params::Release as u32) as f32 * self.rate);
        let frames = block.frames();
        let mut ended = [None; VOICES];
        {{
            let Some([left, right]) = block.outputs::<2>(0) else {{ return }};
            for (k, s) in self.notes.active() {{
                let (increment, velocity) = (s.voice.frequency / self.rate, s.velocity as f32);
                for i in 0..frames {{
                    let gain = s.gain(i as u32) as f32;
                    let v = &mut s.voice;
                    match v.stage {{
                        Stage::Attack => {{
                            v.envelope += attack;
                            if v.envelope >= 1.0 {{
                                v.envelope = 1.0;
                                v.stage = Stage::Held;
                            }}
                        }}
                        Stage::Held => {{}}
                        Stage::Release => {{
                            v.envelope -= release;
                            if v.envelope <= 0.0 {{
                                ended[k] = Some(i as u32);
                                break;
                            }}
                        }}
                    }}
                    let x = (v.phase * std::f32::consts::TAU).sin() * v.envelope * velocity * gain * level;
                    v.phase = (v.phase + increment).fract();
                    left[i] += x;
                    right[i] += x;
                }}
            }}
        }}
        for (k, at) in ended.iter().enumerate() {{
            if let Some(at) = *at {{
                self.notes.finish(k, at, block);
            }}
        }}
        self.notes.advance(block);
    }}

    fn status(&self, _input_silent: bool) -> Status {{
        if self.notes.count() == 0 {{ Status::Sleep }} else {{ Status::Continue }}
    }}

    fn set_voice_limits(&mut self, limit: u32, _contexts: &[VoiceContext]) {{
        self.limit = limit;
        if limit > 0 {{
            self.give_up(limit);
        }}
    }}

    fn active_voices(&self) -> (u32, f64) {{
        (self.notes.count(), 0.0)
    }}

    fn voice_notes(&self, out: &mut [VoiceNote]) -> usize {{
        let mut n = 0;
        for (slot, s) in out.iter_mut().zip(self.notes.slots().iter().filter(|s| s.active())) {{
            *slot = VoiceNote {{
                note_id: s.note.id,
                port_index: s.note.port,
                channel: s.note.channel,
                key: s.note.key,
                voices: 1,
                loudness: (f64::from(s.voice.envelope) * s.velocity * s.gain(0)) as f32,
            }};
            n += 1;
        }}
        n
    }}
}}

oscairn_plugin::entry!({cls});
"""
    return f"""\
// SPDX-License-Identifier: MIT
use oscairn_plugin::sys::oscairn_role::OSCAIRN_ROLE_LEVEL;
use oscairn_plugin::{{AudioPort, Block, Descriptor, Host, Param, Plugin, Status}};

#[derive(oscairn_plugin_derive::Params)]
#[repr(u32)]
pub enum Params {{
    #[param(name = "Gain", min = -60.0, max = 12.0, default = -6.0, module = "Output", unit = "dB", role = OSCAIRN_ROLE_LEVEL, priority = 1)]
    Gain = 1,
}}

pub struct {cls};

impl Plugin for {cls} {{
    const DESCRIPTOR: Descriptor = Descriptor {{
        id: c"{plugin_id}",
        name: c"{display_name}",
        vendor: c"{vendor}",
        version: c"0.1.0",
        description: c"{display_name} (Oscairn Rust SDK)",
        features: &[c"audio-effect", c"stereo"],
        ..Descriptor::DEFAULT
    }};
    const PARAMS: &'static [Param] = Params::PARAMS;
    const AUDIO_INPUTS: &'static [AudioPort] = &[AudioPort::STEREO];
    const AUDIO_OUTPUTS: &'static [AudioPort] = &[AudioPort::STEREO];

    fn new(_host: Host) -> Self {{
        Self
    }}

    fn render(&mut self, block: &mut Block) {{
        let gain = 10f32.powf(block.param(Params::Gain as u32) as f32 / 20.0);
        let Some([left, right]) = block.outputs::<2>(0) else {{ return }};
        for (l, r) in left.iter_mut().zip(right) {{
            *l *= gain;
            *r *= gain;
        }}
    }}

    fn status(&self, input_silent: bool) -> Status {{
        if input_silent {{ Status::Sleep }} else {{ Status::Continue }}
    }}
}}

oscairn_plugin::entry!({cls});
"""


def rust_test_source(name: str, plugin_id: str, kind: str) -> str:
    crate = name.replace("-", "_")
    if kind == "instrument":
        return f"""\
// SPDX-License-Identifier: MIT
use oscairn_plugin::testing::{{Harness, Send}};
use {crate}::{{Params, clap_entry}};

fn peak(out: &[Vec<f32>]) -> f32 {{
    out.iter().flatten().fold(0.0, |m, &x| m.max(x.abs()))
}}

#[test]
fn plays_a_note_and_round_trips_state() {{
    let mut h = Harness::new(&clap_entry, c"{plugin_id}", 48000.0, 256).unwrap();
    let mut out = vec![vec![0.0; 256]; 2];
    h.process(&mut [], &mut out, &[Send::NoteOn {{ time: 0, id: 1, key: 69, velocity: 0.9 }}]);
    let loud = peak(&out);
    assert!(loud > 0.01, "expected audible note, got peak={{loud}}");

    h.process(&mut [], &mut out, &[Send::Param {{ time: 0, id: Params::Level as u32, value: -24.0 }}, Send::NoteOff {{ time: 0, id: 1, key: 69 }}]);
    let state = h.save().unwrap();
    h.process(&mut [], &mut out, &[Send::Param {{ time: 0, id: Params::Level as u32, value: -6.0 }}]);
    assert!(h.load(&state));
    h.process(&mut [], &mut out, &[Send::NoteOn {{ time: 0, id: 2, key: 69, velocity: 0.9 }}]);
    let quieter = peak(&out);
    assert!(quieter > 0.001 && quieter < loud, "restored -24 dB level should be quieter than -12 dB");
}}
"""
    return f"""\
// SPDX-License-Identifier: MIT
use oscairn_plugin::testing::{{Harness, Send}};
use {crate}::{{Params, clap_entry}};

#[test]
fn scales_audio_and_round_trips_state() {{
    let mut h = Harness::new(&clap_entry, c"{plugin_id}", 48000.0, 128).unwrap();
    let mut input = vec![vec![1.0f32; 128]; 2];
    let mut out = vec![vec![0.0f32; 128]; 2];
    h.process(&mut input, &mut out, &[Send::Param {{ time: 0, id: Params::Gain as u32, value: -12.0 }}]);
    assert!((out[0][64] - 10f32.powf(-12.0 / 20.0)).abs() < 1e-4);

    let state = h.save().unwrap();
    h.process(&mut input, &mut out, &[Send::Param {{ time: 0, id: Params::Gain as u32, value: 0.0 }}]);
    assert!(h.load(&state));
    h.process(&mut input, &mut out, &[]);
    assert!((out[0][64] - 10f32.powf(-12.0 / 20.0)).abs() < 1e-4);
}}
"""


def ci_workflow(name: str, plugin_id: str, lang: str, kind: str) -> str:
    check_kind = "synth" if kind == "instrument" else "effect"
    lib_name = name.replace("-", "_")
    if lang == "cpp":
        build_steps = f"""\
      - name: Configure and build
        shell: bash
        run: |
          cmake -S . -B build -DCMAKE_BUILD_TYPE=Release -DOSCAIRN_DIR="$GITHUB_WORKSPACE/oscairn"
          cmake --build build --config Release
          mkdir -p dist
          if [ -f "build/Release/{name}.clap" ]; then
            cp "build/Release/{name}.clap" "dist/{name}.clap"
          else
            cp "build/{name}.clap" "dist/{name}.clap"
          fi
"""
        bundle_path = f"dist/{name}.clap"
    else:
        build_steps = f"""\
      - name: Build and test
        run: |
          cargo test --release
          cargo build --release
      - name: Package .clap bundle
        shell: bash
        run: |
          mkdir -p dist
          if [ -f target/release/lib{lib_name}.dylib ]; then
            cp target/release/lib{lib_name}.dylib dist/{name}.clap
          elif [ -f target/release/lib{lib_name}.so ]; then
            cp target/release/lib{lib_name}.so dist/{name}.clap
          else
            cp target/release/{lib_name}.dll dist/{name}.clap
          fi
"""
        bundle_path = f"dist/{name}.clap"

    return f"""\
name: CI

on:
  push:
    branches: [main]
    tags: ["v*"]
  pull_request:

jobs:
  build:
    strategy:
      fail-fast: false
      matrix:
        include:
          - os: ubuntu-latest
            platform: linux-x86_64
          - os: macos-15
            platform: macos-arm64
          - os: windows-latest
            platform: windows-x86_64
    runs-on: ${{{{ matrix.os }}}}
    steps:
      - uses: actions/checkout@v4
      - name: Checkout Oscairn SDK headers
        if: ${{{{ '{lang}' == 'cpp' }}}}
        uses: actions/checkout@v4
        with:
          repository: oscairn/oscairn
          path: oscairn
{build_steps}
      - name: Check with oscairn-plugin-check (when available)
        shell: bash
        run: |
          if command -v oscairn-plugin-check >/dev/null 2>&1; then
            oscairn-plugin-check "{bundle_path}" "{plugin_id}" {check_kind}
          else
            echo "oscairn-plugin-check not installed in runner; install from oscairn releases to run host checks"
          fi
      - name: Sign release bundle on tags
        if: startsWith(github.ref, 'refs/tags/v')
        shell: bash
        run: |
          if command -v oscairn-sign >/dev/null 2>&1 && [ -n "${{{{ secrets.OSCAIRN_SIGNING_KEY }}}}" ]; then
            echo "${{{{ secrets.OSCAIRN_SIGNING_KEY }}}}" > signing.key
            oscairn-sign build --key signing.key "{bundle_path}"
            rm -f signing.key
          else
            echo "Skipping oscairn-sign (configure OSCAIRN_SIGNING_KEY and oscairn-sign for release signing)"
          fi
"""


def readme_text(name: str, display_name: str, plugin_id: str, lang: str, kind: str) -> str:
    check_kind = "synth" if kind == "instrument" else "effect"
    if lang == "cpp":
        build = f"""\
```sh
cmake -S . -B build -DCMAKE_BUILD_TYPE=Release -DOSCAIRN_DIR=/path/to/oscairn
cmake --build build
oscairn-plugin-check build/{name}.clap {plugin_id} {check_kind}
```"""
    else:
        lib_name = name.replace("-", "_")
        build = f"""\
```sh
cargo test
cargo build --release
cp target/release/lib{lib_name}.dylib {name}.clap  # .so on Linux, {lib_name}.dll on Windows
oscairn-plugin-check {name}.clap {plugin_id} {check_kind}
```"""
    return f"""\
# {display_name}

An Oscairn CLAP {kind} (`{plugin_id}`), scaffolded with `oscairn new` ({lang.upper()} SDK, MIT).

## Build and check

{build}

## Packaging and signing

```sh
oscairn-sign package --key signing.key --id {plugin_id} --version 0.1.0 \\
  --build macos-arm64={name}.clap --layouts Layouts --license-file LICENSE -o {name}.olib
```
"""


def scaffold(
    name: str,
    *,
    lang: str,
    kind: str,
    plugin_id: str | None = None,
    vendor: str = "Example",
    out_dir: Path | None = None,
    sdk_path: Path | None = None,
) -> Path:
    if not NAME_RE.match(name):
        raise ValueError(f"invalid plugin name {name!r}: use lowercase letters, digits, and hyphens starting with a letter")
    if lang not in ("rust", "cpp"):
        raise ValueError(f"unsupported language {lang!r}: expected 'rust' or 'cpp'")
    if kind not in ("instrument", "effect"):
        raise ValueError(f"unsupported kind {kind!r}: expected 'instrument' or 'effect'")
    if not VENDOR_RE.match(vendor):
        raise ValueError(f"invalid vendor {vendor!r}: use 1-64 alphanumeric, space, dot, underscore, or hyphen characters")

    resolved_id = f"com.{slugify_vendor(vendor)}.{name}" if plugin_id is None else plugin_id
    if not ID_RE.match(resolved_id):
        raise ValueError(f"invalid plugin id {resolved_id!r}: use lowercase reverse-DNS (e.g. com.example.my-synth)")

    target = out_dir if out_dir is not None else Path.cwd() / name
    if target.exists():
        if not target.is_dir():
            raise ValueError(f"output path {target} exists and is not a directory")
        if any(target.iterdir()):
            raise ValueError(f"output directory {target} is not empty")

    display_name = title_case(name)
    files: dict[str, str] = {
        "LICENSE": MIT_LICENSE.format(vendor=vendor),
        "README.md": readme_text(name, display_name, resolved_id, lang, kind),
        f"Layouts/{name}.json": make_layout(display_name, kind),
        ".github/workflows/ci.yml": ci_workflow(name, resolved_id, lang, kind),
    }
    if lang == "cpp":
        files["CMakeLists.txt"] = cpp_cmake(name, display_name)
        files["src/plugin.cpp"] = cpp_plugin_source(name, display_name, resolved_id, vendor, kind)
    else:
        files["Cargo.toml"] = rust_cargo_toml(name, sdk_path)
        files["src/lib.rs"] = rust_lib_source(name, display_name, resolved_id, vendor, kind)
        files["tests/plugin.rs"] = rust_test_source(name, resolved_id, kind)

    for rel, content in files.items():
        path = target / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(content, encoding="utf-8")

    return target


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(prog="oscairn new", description="Scaffold a new Oscairn CLAP plugin project.")
    parser.add_argument("name", help="Plugin slug (e.g. my-synth)")
    parser.add_argument("--lang", choices=("rust", "cpp"), default="rust", help="SDK language (default: rust)")
    parser.add_argument("--kind", choices=("instrument", "effect"), default="instrument", help="Plugin kind (default: instrument)")
    parser.add_argument("--id", dest="plugin_id", default=None, help="Reverse-DNS CLAP plugin ID (default: com.<vendor>.<name>)")
    parser.add_argument("--vendor", default="Example", help="Vendor name (default: Example)")
    parser.add_argument("--out", type=Path, default=None, help="Output directory (default: ./<name>)")
    parser.add_argument("--sdk-path", type=Path, default=None, help="Local oscairn repository path for offline Rust builds")
    args = parser.parse_args(argv)

    try:
        out = scaffold(
            args.name,
            lang=args.lang,
            kind=args.kind,
            plugin_id=args.plugin_id,
            vendor=args.vendor,
            out_dir=args.out,
            sdk_path=args.sdk_path,
        )
    except ValueError as err:
        print(f"error: {err}", file=sys.stderr)
        return 2

    print(f"Created Oscairn {args.lang.upper()} {args.kind} plugin in {out}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
