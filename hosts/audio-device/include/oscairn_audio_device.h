// SPDX-License-Identifier: AGPL-3.0-or-later
// The engine's audio devices on cpal, as a shared library: what hosts/audio/CpalBackend.cpp loads and
// hosts/audio-device/src/lib.rs implements. One exported function, oscairn_audio_device_api(), returns the table.
#pragma once
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define OSCAIRN_AUDIO_DEVICE_ABI 2

typedef struct OscairnAudioStream OscairnAudioStream;
typedef struct OscairnMidiPort OscairnMidiPort;

/// One callback's audio, planar: `numInputs` input channels and `numOutputs` output channels of `frames` samples
/// each, on the device's thread; the outputs are zero when called. It must not block or allocate.
typedef void ( *OscairnAudioProcess )( void* user, const float* const* inputs, uint32_t numInputs, float* const* outputs, uint32_t numOutputs, uint32_t frames );

/// What a device offers in one direction, asked of it without playing (a device in use by another program says none).
typedef struct
{
    uint32_t maxChannels;
    uint32_t defaultRate;
    uint32_t rateCount;
    uint32_t rates[16];       // the usual sample rates it runs at
    uint32_t bufferMin, bufferMax; // frames; 0, 0: not known
} OscairnAudioCaps;

typedef struct
{
    const char* output;       // a device's listed name, or its ALSA address (hw:1,0); NULL or empty: the default
    const char* input;        // likewise; ignored without input channels
    uint32_t outputChannels;  // 0: the stream plays nothing out (not used by the engine)
    uint32_t inputChannels;   // 0: no input
    int32_t exactChannels;    // nonzero: the device must open exactly these channels, else as many as it has up to them
    uint32_t rate;            // 0: the device's own
    uint32_t frames;          // 0: the device's own
    OscairnAudioProcess process;
    void* user;
} OscairnAudioOpen;

typedef struct
{
    char output[256], input[256]; // the listed names of the devices opened
    uint32_t outputChannels, inputChannels, rate, frames;
    char format[8];               // the device's sample format as opened: f32, i32 or i16
} OscairnAudioInfo;

typedef struct
{
    uint64_t callbacks;      // output callbacks run
    int64_t xruns;           // the device's underruns and overruns, as it reports them; -1: this host reports none
    uint64_t inputShort;     // callbacks that found the input stream behind (a duplex stream's input side)
    uint64_t errors;         // other stream errors
    uint64_t latencyNanoseconds; // from the last callback to when its audio is played, as the device says
    int32_t lost;            // the device is gone
    int32_t reserved;
} OscairnAudioStats;

/// A MIDI message that came in, on the device's thread.
typedef void ( *OscairnMidiReceive )( void* user, const uint8_t* bytes, uint32_t size, uint64_t microseconds );

typedef struct
{
    uint32_t abi;
    /// Device names for a direction, one per line, default first; the count, or -1. The buffer is cut short when too small.
    int32_t ( *list )( int32_t input, char* buffer, uint64_t size );
    int32_t ( *describe )( const char* name, int32_t input, OscairnAudioCaps* caps ); // 0: described
    /// Opens a stream, stopped. NULL, and `error` says why, when it cannot.
    OscairnAudioStream* ( *open )( const OscairnAudioOpen* request, OscairnAudioInfo* info, char* error, uint64_t errorSize );
    int32_t ( *start )( OscairnAudioStream* stream, char* error, uint64_t errorSize ); // 0: playing
    void ( *stats )( OscairnAudioStream* stream, OscairnAudioStats* out );
    void ( *close )( OscairnAudioStream* stream ); // waits for the callback to end
    /// Changes whenever the devices the host lists change (a poll in the library's own thread).
    uint64_t ( *generation )( void );
    /// The last error a stream's device reported other than an xrun, or "".
    void ( *lastError )( OscairnAudioStream* stream, char* buffer, uint64_t size );
    /// MIDI ports of a direction, one per line as "identifier<TAB>name"; the count, or -1 (none: the host has no MIDI service).
    int32_t ( *midiList )( int32_t input, char* buffer, uint64_t size );
    /// Opens an input (`receive` runs for each message until the port is closed) or an output; NULL, and `error` says why.
    OscairnMidiPort* ( *midiOpen )( int32_t input, const char* identifier, OscairnMidiReceive receive, void* user, char* error, uint64_t errorSize );
    int32_t ( *midiSend )( OscairnMidiPort* port, const uint8_t* bytes, uint32_t size ); // 0: sent
    void ( *midiClose )( OscairnMidiPort* port ); // waits for a receive in progress to end
    uint64_t ( *midiGeneration )( void ); // changes whenever MIDI ports come or go
} OscairnAudioDeviceApi;

const OscairnAudioDeviceApi* oscairn_audio_device_api( void );

#ifdef __cplusplus
}
#endif
