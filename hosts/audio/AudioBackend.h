// SPDX-License-Identifier: AGPL-3.0-or-later
#pragma once
// The engine's audio devices, as AudioEngine sees them: a backend lists devices and opens a stream on them, and the stream
// calls the engine's sink on the device's own thread. The real backend is cpal (CpalBackend.h); the null one (NullBackend.h)
// is `--audio null` and the tests' fake devices.

#include <cstddef>
#include <cstdint>
#include <functional>
#include <memory>
#include <optional>
#include <string>
#include <vector>

namespace oscairn::host
{
    /// What a device offers in one direction.
    struct AudioCaps
    {
        uint32_t channels = 0;              // the most it opens
        std::vector<double> rates;          // the sample rates it runs at
        std::vector<uint32_t> bufferSizes;  // the block sizes it takes, in frames
    };

    struct StreamRequest
    {
        std::string output, input;  // a listed name or an address; empty: the default
        uint32_t outputChannels = 0, inputChannels = 0;
        bool exactChannels = false; // else the device may open more (the first ones play) or fewer
        double rate = 0;            // 0: the device's own
        uint32_t frames = 0;        // 0: the device's own
    };

    /// What was opened.
    struct StreamInfo
    {
        std::string output, input;  // listed names
        uint32_t outputChannels = 0, inputChannels = 0;
        double rate = 0;
        uint32_t frames = 0;
    };

    struct StreamStats
    {
        uint64_t callbacks = 0;
        int64_t xruns = -1;         // underruns and overruns the device reported; -1: this host reports none
        uint64_t errors = 0;
        double latencyMs = 0;       // from a callback to when its audio is played, as the device says; 0: not known
        bool lost = false;          // the device is gone
    };

    /// The engine's side of a stream. process() runs on the device's thread: it must not allocate or take a lock.
    class AudioSink
    {
    public:
        virtual void process( const float* const* inputs, uint32_t numInputs, float* const* outputs, uint32_t numOutputs, uint32_t frames ) = 0;

    protected:
        ~AudioSink() = default;
    };

    class AudioStream
    {
    public:
        virtual ~AudioStream() = default; // waits for the callback to end
        virtual StreamInfo info() const = 0;
        virtual std::string start() = 0;  // callbacks begin; empty, or why not
        virtual StreamStats stats() = 0;
        virtual std::string lastError() { return {}; }
    };

    /// A MIDI port the system lists: its identifier (stable while it is plugged in) and its name.
    struct MidiPortInfo { std::string identifier, name; };
    /// A message received, on the device's thread.
    using MidiReceive = std::function<void( const uint8_t* bytes, size_t size )>;
    class MidiInputPort { public: virtual ~MidiInputPort() = default; /* closing waits for a receive in progress */ };
    class MidiOutputPort { public: virtual ~MidiOutputPort() = default; virtual void send( const uint8_t* bytes, size_t size ) = 0; };

    class AudioBackend
    {
    public:
        virtual ~AudioBackend() = default;
        /// The devices of a direction by name, the default first.
        virtual std::vector<std::string> list( bool input ) = 0;
        /// What a device offers, asked without playing; none if it cannot say (busy, gone).
        virtual std::optional<AudioCaps> describe( const std::string& name, bool input ) = 0;
        /// Changes whenever the devices come or go.
        virtual uint64_t generation() = 0;
        /// A stream on the devices, stopped; null with `error` saying why not. `sink` outlives it.
        virtual std::unique_ptr<AudioStream> open( const StreamRequest& request, AudioSink& sink, std::string& error ) = 0;

        // MIDI through the same backend: none unless it says (a null device opens no MIDI).
        virtual std::vector<MidiPortInfo> midiPorts( bool /*input*/ ) { return {}; }
        virtual std::unique_ptr<MidiInputPort> openMidiInput( const std::string& /*identifier*/, MidiReceive /*receive*/, std::string& error ) { error = "no MIDI"; return {}; }
        virtual std::unique_ptr<MidiOutputPort> openMidiOutput( const std::string& /*identifier*/, std::string& error ) { error = "no MIDI"; return {}; }
        /// Changes whenever MIDI ports come or go.
        virtual uint64_t midiGeneration() { return 0; }
    };
}
