# Yamaha MONTAGE M and MODX M

Oscairn does not run on these instruments. They are a source: Performances made for them (or for
their software version, ESP) are converted to Oscairn's own plugins. No Yamaha implementation or
sample content is incorporated into Oscairn.

## Status & Support Matrix

| | Status |
| --- | --- |
| **Tier** | Conversion (a source of sounds; not a host target) |
| **Audio** | N/A |
| **MIDI** | N/A on the instrument. A MODX M can control Oscairn over USB, with an estimated [controller profile](../../hosts/common/profiles/modx-m-usb.json) |
| **Display / UI** | N/A on the instrument. A MODX M panel layout can be shown on a computer |
| **Panel controls** | N/A |
| **Storage** | N/A |
| **Persistent install** | N/A |
| **Physically tested** | N/A: not a host target |
| **Sound / Performance conversion** | 83.5% of active stock synth and drum parts ([by engine](#conversion-by-engine)) |

## Hardware

From Yamaha's specifications for the
[MONTAGE M](https://europe.yamaha.com/en/musical-instruments/keyboards/products/synthesizers/montagem/specs.html) and
[MODX M](https://usa.yamaha.com/products/music_production/synthesizers/modxm/specs.html), as of OS v3.0.

| | MONTAGE M | MODX M |
| --- | --- | --- |
| **SoC / CPU** | Not published | Not published |
| **RAM** | Not published | Not published |
| **Wave memory** | 11.29 GB preset (as 16-bit linear), 3.7 GB user | 11.29 GB preset (as 16-bit linear), 1.9 GB user |
| **DSP / tone generators** | AWM2, FM-X and AN-X; the chips are not published. Polyphony: 256, 128 and 16 | AWM2, FM-X and AN-X; the chips are not published. Polyphony: 128, 128 and 12 |
| **Audio I/O** | Main and assignable stereo outputs (balanced), PHONES, A/D INPUT (L/MONO, R) | Main stereo output, PHONES, A/D INPUT (L/MONO, R) |
| **USB audio** at 44.1 kHz | 6 in, 32 out | 4 in, 10 out |
| **MIDI / USB** | MIDI IN, OUT and THRU; USB TO HOST, 2 × USB TO DEVICE | MIDI IN and OUT; USB TO HOST, USB TO DEVICE |
| **Pedals** | 2 foot controllers, 2 foot switches | 2 foot controllers, 2 foot switches |
| **Display** | 7" color touchscreen (wide VGA) and a 512 × 64 LCD | 7" color touchscreen (wide VGA) |
| **Keyboard** | 61, 76 or 88 keys; channel aftertouch, polyphonic on the 88 | 61, 76 or 88 keys; no aftertouch |
| **Controls** | 8 knobs, 8 sliders, 6 display knobs, Super Knob, data dial, 2 wheels, ribbon, 2 assignable switches | 4 knobs, 8 sliders, 6 display knobs, Super Knob, data dial, 2 wheels, 2 assignable switches |

## Conversion by engine

Measured on December 21, 2026, on the instrument's stock Performances. A part counts when every
engine setting it uses is covered by the Oscairn plugin that plays it; the others still convert,
as a best effort.

| Engine | Oscairn plugin | Stock parts fully covered |
| --- | --- | --- |
| AWM2 | Sampler | 91.0% |
| Drum | Sampler | 100% |
| FM-X | FM | 86.2% |
| AN-X | VA | 16.8% |
| **All active synth and drum parts** | | **83.5%** |

On a benchmark library of Performances played at gigs, 90.9% of active parts are fully covered.

**Effects** are counted apart: 25 of the 102 effect types switched on in the stock Performances
are converted, and those 25 are 70.0% of the uses.

These figures are per part. A Performance also has effects, controller routings and scenes, so
most whole Performances still lose something. They count settings; they do not measure how close
the result sounds.

## Sample and format notes

Research of October 29, 2026, behind Oscairn's
[sample engine](../developing/plugins/sample-players-and-formats.md).

### What Yamaha exposes to musicians

The [MONTAGE M Waveform Edit documentation](https://manual.yamaha.com/mi/synth/montage_m/en/om02screenparameters0090.html)
describes a Waveform assembled from Key Banks, with note/velocity ranges, a center note,
level, pan and tuning. An AWM2 Element chooses a Waveform. This is a useful distinction:
audio content, mapping and the sound's synthesis settings are separate concepts.

### What a library holds

An inventory of files only, of one user's ESP library (2,028 Performances) and the factory
content (3,631). Nothing was copied into the repository.

- **Factory waveforms** are not plain PCM: they measure about 8 bits per byte of entropy. Treat
  them as compressed or protected; Oscairn does not decode them.
- **User samples** in an exported library file are plain 16-bit little-endian PCM, so a user's own
  samples can be recovered from an export.
- **The engine of Part 1:**

  | | AWM2 | Drum | FM-X | AN-X |
  | --- | --- | --- | --- | --- |
  | User library | 1,170 | 538 | 295 | 25 |
  | Factory | 2,280 | 477 | 463 | 411 |

- About three quarters of the user Performances (1,532) appear to use a factory waveform. The count
  is indicative: it extends a pattern verified on user waveforms only.

[`esp_inventory.py`](../../tools/sampler-research/esp_inventory.py) reproduces these counts
(`python3 -I tools/sampler-research/esp_inventory.py <performance directory>`).

Most of such a library therefore depends on factory waveforms that no export supplies. Matching
the sound also takes AWM2's envelopes, filters, interpolation and effects, so "sounds the same"
must be measured against reference renders, not assumed from a parameter mapping.

### What Oscairn takes from this

Keep immutable samples, region mappings, patch settings and playing voices separate.
A musician should be able to reuse one sample or mapped instrument in several sounds
without duplicating the decoded audio merely because filter/envelope settings differ.
An outgoing voice must retain the sample and settings it needs until it ends.

Use ordinary WAV/SFZ/SoundFont content and proven open-source components where appropriate;
do not reproduce Yamaha's proprietary file formats, compressed codec or implementation
from these notes.

Memory use, disk-streaming deadlines, the hardware's sample ROM and Yamaha's
seamless-transition guarantees were not measured.
