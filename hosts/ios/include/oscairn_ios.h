// SPDX-License-Identifier: AGPL-3.0-or-later
// The iOS app's seam between its Swift shell (Sources/) and its Rust (docs/ios.md, #965). The Rust functions are not
// built yet: this header is their contract.
#pragma once
#include <stdint.h>
#include <AudioToolbox/AudioToolbox.h>

// ---- Rust, called by Swift ----
// The UI and engine: runs the UI's event loop and never returns. The audio session is already active at this rate and
// block.
void oscairn_ios_main(double sample_rate, uint32_t block);
// MIDI 1.0 universal packets from CoreMIDI, on CoreMIDI's thread: `count` 32-bit words, at a host time.
void oscairn_ios_midi(const uint32_t *words, uint32_t count, uint64_t host_time);

// ---- Swift, called by Rust ----
// An installed Audio Unit, as AudioComponentDescription and the component give it (core/control/rust/src/auv3.rs reads
// it as an Installed).
typedef struct {
    uint32_t type, subtype, manufacturer;
    uint32_t version;
} oscairn_ios_au_component;
// The installed instruments, effects, music effects and MIDI processors, at most `capacity` written; how many there are.
uint32_t oscairn_ios_au_list(oscairn_ios_au_component *out, uint32_t capacity);
// One instantiated, its render resources allocated for `frames` at `sample_rate` in stereo; null when it cannot be.
// Blocks on a semaphore until the system has made it, so call on a background thread (never the audio or main thread).
void *oscairn_ios_au_open(const oscairn_ios_au_component *component, double sample_rate, uint32_t frames);
// One block, on the audio thread: `input` (an effect's, else null) in, `output` out.
OSStatus oscairn_ios_au_render(void *unit, uint32_t frames, const AudioBufferList *input, AudioBufferList *output, double sample_time);
void oscairn_ios_au_close(void *unit);
