// SPDX-License-Identifier: AGPL-3.0-or-later
// The iOS app's seam between its Swift shell (Sources/) and its Rust (hosts/ios/rust, docs/ios.md, #965).
#pragma once
#include <stdbool.h>
#include <stdint.h>
#include <AudioToolbox/AudioToolbox.h>

// ---- Rust, called by Swift ----
// The app started once the audio session is active at this rate and block (1 to 8192 frames): binaries outside the
// app refused, the linked-in engines registered from the program's folder. False, and why on stderr, when it cannot be.
bool oscairn_ios_start(double sample_rate, uint32_t block);
// MIDI and blocks no longer taken; oscairn_ios_start resumes.
void oscairn_ios_stop(void);
// MIDI 1.0 universal packets from CoreMIDI, on CoreMIDI's thread: `count` 32-bit words (at most 64 read), at a host
// time; dropped when the app is stopped or the audio thread is behind.
void oscairn_ios_midi(const uint32_t *words, uint32_t count, uint64_t host_time);
// One block on the audio thread, allocating nothing: two channels of `frames` (at most the started block); 0, or
// kAudio_ParamError for null or longer channels.
OSStatus oscairn_ios_render(float *left, float *right, uint32_t frames, double sample_time);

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
// A clap-wrapper AUv3's CLAP state, its fullState's "clapState" (core/control/rust/src/auv3.rs), off the audio thread.
// Set: false when the unit's fullState has no clapState to replace (not a clap-wrapper) or no data is given.
bool oscairn_ios_au_set_clap_state(void *unit, const uint8_t *data, uint64_t size);
// Read: written into `out` when it fits in `capacity`; its whole size, or -1 when the unit keeps none.
int64_t oscairn_ios_au_clap_state(void *unit, uint8_t *out, uint64_t capacity);
