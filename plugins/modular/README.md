# Modular

chillbeast's *Modular* instrument engine from his KICK firmware fork, wrapped as an Oscairn
CLAP instrument. See the [evaluation](../../docs/modular-engine-evaluation.md).

## Upstream

`upstream/` is imported with its history (`git subtree`) from
[chillbeast/0700-AAM](https://github.com/chillbeast/0700-AAM), branch `desktop-build` at
`3598ab49` (v0.1.5), path `Kick/modules/engine/audio_program/instrument/`: `modular/` and
the `mt_instrument_engine.h` interface it implements. AGPL-3.0-or-later; the notices in
the files are authoritative.

Keep `upstream/` unchanged so later versions merge cleanly. Oscairn's code (the CLAP
wrapper, tests) lives beside it, not inside it; offer fixes to chillbeast upstream.

To update:

```sh
git clone --single-branch -b desktop-build https://github.com/chillbeast/0700-AAM.git /tmp/modular
cd /tmp/modular
D=Kick/modules/engine/audio_program/instrument
git filter-repo --path $D/mt_instrument_engine.h --path $D/modular/ --path-rename $D/:
cd -   # back to the Oscairn root
git subtree pull --prefix=plugins/modular/upstream /tmp/modular desktop-build
```

## Oscairn plugin

`org.oscairn.modular`, in Rust: [rust/](rust/), on the plugin SDK (`sdk/rust/oscairn-plugin`). It is a
port of the C++ CLAP wrapper ([src/modular.cpp](src/modular.cpp)) and the upstream engine (#451): the
same plugin id, parameters, factory patches and saved state, sample for sample. Oscairn builds and tests
it but does not install it yet: Modular is moving to a repository of its own (#441). The C++, which no
build adds, stays until then as the reference the Rust is tested against. It links JUCE 9 (`juce_core`,
`juce_audio_basics`, `juce_data_structures`); [src/prefix.h](src/prefix.h) supplies what KICK's build
included for the upstream files, and [src/compat.cpp](src/compat.cpp) puts user presets under Oscairn's
data directory.

- **Notes:** CLAP notes or MIDI, with velocity, pitch bend (±2 semitones), mod wheel,
  polyphonic and channel pressure, sustain pedal, all-notes-off. Each note reaches the
  engine at its sample: the block is rendered in pieces between events.
- **State:** the parameter values, the preset index and the patch as XML, in the C++ plugin's
  text format; states it saved load unchanged.
- **Not yet:** the patch editor (RFC 0011 structured editors), user presets from Oscairn,
  native sound contexts, and NOTE_END reporting (the engine does not say when a voice ends).

### Parameters

| Id | Name | Range | Default | |
|----|------|-------|---------|---|
| 0–7 | Macro 1 … Macro 8 | 0–1 | 0 | The patch's macros; a patch names them and routes them to its knobs. |
| 8 | Level | 0–1 | 0.7 | Output level. |
| 100 | Preset | 0–21, stepped | 0 | A factory patch, loaded on the main thread (below). |

Factory patches, by Preset value from 0: Init, Basic Poly, Pluck String, FM Bell, Wobble Bass, Fold Lead,
Noise Hat, Random Pad, Cross FM, Supersaw Lead, Pressure Pad, Acid Bass, Arp Sparkle, Vowel Lead, Metal Bell,
Sub Bass, Strings, Kick Drum, Snare, Organ, Lo-Fi Keys, Drone.

### Where the Rust differs from the C++

Most are guards the C++ lacked; everything else is tested to be the same (below).

- A parameter value, velocity or pressure that is not a number, or infinite, is ignored; the C++
  passed it on. A parameter value out of range is clamped; the C++ kept it, and then refused the
  state it saved.
- A state is checked whole before anything in it is applied; the C++ applied the values before a
  bad one. Patch XML deeper than 64 levels is refused (the C++ parser recursed without a limit); a
  patch value that is infinite or not a number becomes the knob's default.
- Each instance draws its modules' random seeds from a counter of its own; in the C++ one counter
  served every instance in the process, so a second instance's noise and random modules differed from
  the first's.
- The plugin sleeps (`CLAP_PROCESS_SLEEP`) when no voice sounds and no effect tail is left.
- Events in a non-core event space do not split the block.
- Patch XML: entities a DTD declares are not expanded, and `base64:` attribute values stay text
  (no patch uses either).

The engine's 16-sample modulation grid restarts at every render call, so output changes
slightly with block size and event positions, in both.

### Tests

`modular-cargo` (ctest; `cargo test` in `rust/`). `tests/vectors.rs` holds the Rust to the C++:
`tests/vectors/<os>-<arch>.txt` is what the C++ answered — its descriptor, ports, parameters, value
texts and state handling, and hashes of every output sample's bits, the parameter values after every
block and the saved state over 144 seeded runs (every factory patch, generated patches of every module
type, random blocks, notes, MIDI, pressure, presets, tempo, resets, state saved and loaded, new sample
rates). Its other tests check the guards above, sleep and voice limits; no process call may allocate.
`tests/record.sh` records the vectors again (on macOS itself, or Linux x86_64 in Docker); a system without a
recording only checks that runs repeat. `src/lib.rs` checks the parameter table and the patch names here against the plugin.
