// SPDX-License-Identifier: AGPL-3.0-or-later
#pragma once

#include "oscairn/session.h"
#include "AudioBackend.h"
#include "ControlLoop.h"
#include "ChannelMap.h"
#include "ControllerPorts.h"
#include "ControllerSurfaces.h"
#include "MidiBlock.h"
#ifdef __linux__
#include "RawMidi.h"
#endif
#include "DeviceReaders.h"
#ifdef OSCAIRN_CONTROL_RUST
#include "../engine/RustSession.h"
#endif

#include "Fifo.h"

#include <atomic>
#include <condition_variable>
#include <thread>
#include <chrono>
#include <csignal>
#include <functional>
#include <map>
#include <memory>
#include <optional>
#include <mutex>
#include <string>
#include <vector>

namespace oscairn::host
{
#ifdef OSCAIRN_CONTROL_RUST
    // RFC 0049 step 4: built into the engine with OSCAIRN_CONTROL=rust, the engine plays the Rust Session (RustSession.h),
    // a class of its own beside the C++ build's in the audio host library.
    inline namespace rust
    {
    using EngineSession = RustSession;
    using EngineSurfaces = RustSurfaces;
#else
    using EngineSession = Session;
    using EngineSurfaces = ControllerSurfaces;
#endif
    /// The demo instrument: the step sequencer and pads playing the basic synth, through
    /// the delay, on the default audio device, with every MIDI input as a source of notes,
    /// aftertouch and clock.
    ///
    /// Device ownership shared by the standalone in-process mode and engine helper.
    /// The UI and socket adapter reach the session through Control.
    class AudioEngine : private AudioSink
    {
    public:
        /// Loads the plugins from `pluginDir` and opens the user's saved audio device (audio.set),
        /// else the profile's (`audio`), else the default output. `devices`: a test's backend, listed
        /// and opened instead of the system's (cpal). With `audio.nullDevice` (--audio null) only the
        /// null device, and no MIDI device. Throws std::runtime_error if a plugin does not
        /// load or no audio output opens.
        explicit AudioEngine( const std::string& pluginDir, AudioConfiguration audio = {}, std::unique_ptr<AudioBackend> devices = {} );
        ~AudioEngine();

#ifndef OSCAIRN_CONTROL_RUST
        Control& control() noexcept { return session_->control(); }
#else
        RustSession& session() noexcept { return *session_; }
#endif

        /// Main-loop work: plugin callbacks, freeing retired graph plans, reopening MIDI
        /// inputs after devices change. Run every 5 ms by run() and pump(), on the thread that calls them.
        void service();
        /// The main thread's loop, until `stopping`: service() every 5 ms, and at once for a wake().
        void run( const volatile std::sig_atomic_t& stopping );
        /// The same for `duration` (a test's clock).
        void pump( std::chrono::milliseconds duration );
        /// From any thread but the audio thread's: a control moved or a request came, which the loop handles now.
        void wake() { loop_.wake(); }
        /// Called on the main thread after service() and after a control's move reached the model:
        /// the engine sends what changed then, not on a timer of its own.
        void setServiced( std::function<void()> serviced ) { serviced_ = std::move( serviced ); }

    private:
        // Audio thread
        void process( const float* const* inputs, uint32_t numInputs, float* const* outputs, uint32_t numOutputs, uint32_t numSamples ) override;
        // Control thread: what a stream opened means (the device it is, whether it plays this engine's channels), before its callbacks begin.
        void prepare( const StreamInfo& info, bool adopt );
        // MIDI input threads
        // A message from a backend's input numbered `source`, from raw input `raw` (an index into midiSources_), or from a keyboard's.
        void incoming( const uint8_t* bytes, size_t size, int raw, uint8_t source = untaggedSource );

        uint8_t push( const uint8_t* bytes, size_t size, int raw, uint8_t source ); // the input's source number
        uint8_t sourceNumber( const std::string& identifier, const std::vector<uint8_t>& taken ); // maxSources for none
        void tick(); // the main loop's every 5 ms
        void handleWake() { contained( [this] { playPads(); session_->serviceControllers(); if( serviced_ ) serviced_(); } ); } // a control moved: its model, at once
        void playPads(); // the panel's pads pressed and released since, in order
        void openMidiInputs();
#ifdef __linux__
        void openRawMidiInputs();
#endif
        void openMidiOutputs();
        void queueMidiOut( uint32_t offset, double seconds ) noexcept; // audio thread: the session's MIDI out, for the sender
        // The main thread's work, which the loop does not catch: an exception from it would end the
        // engine (std::terminate). It is logged, once until a different one comes, and the engine goes
        // on; what failed (a plugin's worker) is the session status's to report.
        void contained( const std::function<void()>& work ) noexcept;
        std::string lastFailure_, lastDeviceError_;
        // The audio device (Control::audioDevices, setAudio), on the control thread.
        Control::AudioDevices listDevices();
        Control::AudioDevices setDevice( const Control::AudioSetting& setting );
        void applyRate(); // the device restarted at another rate: every plugin activated again at it
        void devicesChanged(); // devices came or went

        // The device a stream was asked for: names as the backend lists them, empty for the default; 0 for the device's own.
        struct DeviceSetup { std::string output, input; double rate = 0; uint32_t frames = 0; };
        // Opens the stream for `setup` (the old one closed first), prepares it and starts it; empty, or why not.
        enum class Open { Normal, StandIn, Keeping };
        std::string openStream( const DeviceSetup& setup, bool adopt, bool start = true, Open mode = Open::Normal );
        // No device opened at start: a silent stand-in plays the callbacks while the devices are tried again (watchDevice).
        std::unique_ptr<AudioBackend> standIn_;
        bool silent_ = false;
        std::vector<DeviceSetup> candidates_;
        std::vector<std::string> candidateSources_;
        void tryDevices(); // the stand-in's retry: each device that was wanted, the real one taking over when one opens
        void closeStream(); // waits for the callback to end
        AudioCaps capsOf( const std::string& name, bool input ); // an open device's, as asked before it opened; another's, asked of the backend
        ControlLoop              loop_;
        std::unique_ptr<AudioBackend> backend_;
        std::unique_ptr<AudioStream> stream_; // the device played, on the control thread
        StreamInfo               info_;       // what it is
        DeviceSetup              setup_;      // what it was asked for, with the names it opened as
        AudioCaps                outputCaps_, inputCaps_; // the open devices' capabilities
        uint64_t                 seenGeneration_ = 0;
        std::atomic<double>      sampleRate_{ 48000.0 }; // the graph's: the sender thread reads it too
        std::atomic<double>      pendingRate_{ 0 };      // the device restarted at it: service() moves the graph to it
        static constexpr uint32_t maxFrames  = 512;

        std::unique_ptr<EngineSession> session_;
        std::unique_ptr<DeviceReader> panel_; // the profile's panel, on its own thread, into the session's controls
        std::unique_ptr<DeviceReader> inputKeys_; // the profile's inputKeys, likewise
        std::unique_ptr<DeviceReader> keyboard_; // the profile's keys, on their own thread, as MIDI inputs
        std::mutex padLock_;
        std::vector<std::pair<uint32_t, bool>> pads_; // from the panel's thread, for the control thread (Session::pad is its alone)
        // The keyboard's inputs (keyboardInputs()' order), listed after the devices' and numbered once.
        std::vector<uint8_t> keyboardSources_;
        std::vector<std::string> keyboardNames_;
        std::function<void()> serviced_;
        ChannelMap channelMap_;
        // External controllers (RFC 0024): their profiles and the musician's choices, and the
        // changes() last played (main thread).
        std::unique_ptr<ControllerPorts> controllers_;
        uint64_t controllerChanges_ = 0;
        // Mackie Control surfaces the engine drives, and the outputs of their feedback (indexes into midiOutputs_), main thread.
        std::unique_ptr<EngineSurfaces> surfaces_;
        std::map<ControllerSurfaces::Key, std::vector<size_t>> surfaceOutputs_;
        void bindSurfaces();
        uint64_t seenMidiGeneration_ = 0;
        // The device the engine plays: what a restart must find again. Recorded by prepare() for a
        // device chosen, or any device opened when the profile fixes none.
        std::string initialDevice_;
        uint32_t initialInputs_ = 0, initialOutputs_ = 0; // its channel counts
        // Control thread: where the device came from ("user", "profile", "default"), a choice passed
        // over, whether the profile fixes it (its channel map names that device's channels), the open
        // device's name, and the devices last listed, counted in status's audioDeviceList.
        std::string source_, notice_, opened_;
        bool fixed_ = false;
        std::vector<std::string> seenDevices_;
        uint64_t deviceList_ = 0;
        std::atomic<bool>        started_{ false }; // the device's rate matched the graph's
        // The device watched (watchDevice): callbacks played (audio thread), and on the control thread
        // the count last seen and when it moved, the reopenings since it last played, when the next
        // may be tried, and what is said of it in the status.
        std::atomic<uint64_t>    callbacks_{ 0 };
        uint64_t                 seenCallbacks_ = 0;
        std::chrono::steady_clock::time_point movedAt_{}, retryAt_{}, watchedAt_{};
        uint32_t                 reopenings_ = 0;
        std::string              deviceNotice_, stalledName_;
        DeviceSetup              stalledSetup_;
        void watchDevice();
        // Callbacks that came more than a buffer late, counted as underruns where the device
        // reports none of its own (audio thread; reset when the device starts).
        std::atomic<uint64_t>    lateCallbacks_{ 0 };
        double                   lastCallback_ = 0;
        bool                     realtime_ = false; // the device's thread set to the engine's priority (Linux)
        std::atomic<double>      cpuLoad_{ 0 };     // the callback's time over the block's, smoothed (audio thread)

        // Physical MIDI to the audio thread: many producers, serialized by the mutex
        // (never taken on the audio thread), one consumer.
        struct Incoming
        {
            uint8_t bytes[3];
            uint8_t size; // bytes used
            uint8_t source; // the input's source number (note_zone.h)
            double  seconds; // Time::getMillisecondCounterHiRes() / 1000 at arrival
        };
        std::mutex                    pushLock_;
        Fifo                          fifo_{ 1024 };
        std::array<Incoming, 1024>    incoming_{};
        std::atomic<uint64_t>         droppedMidi_{ 0 };
        std::atomic<bool> midiOverflow_{false};

        // Audio thread preallocated event buffers:
        MidiBlock notes_;
        std::array<Session::MidiClockEvent, 1024> clocks_{};

        // Audio thread: when the last block started (seconds and sample), and where the
        // next one starts, on the transport's timeline. Places MIDI clock in time.
        double  blockSeconds_   = 0.0;
        int64_t lastBlockStart_ = 0, blockSample_ = 0;

        // MIDI inputs, main thread; each with its source number. The input threads read both
        // under pushLock_, which the main thread holds to change them. A device keeps its
        // number while the app runs, so selectors resolved before it was unplugged still match.
        std::vector<std::unique_ptr<MidiInputPort>> midiInputs_;
        std::vector<uint8_t>                          midiSources_;
        std::vector<std::string>                      midiNames_; // the inputs' names, in midiSources_' order
        std::map<std::string, uint8_t>                sourceOf_; // by device identifier
#ifdef __linux__
        // No ALSA sequencer (a FANTOM-0's kernel): the inputs are raw MIDI devices instead of midir's,
        // decided once at startup, read by one reader in midiSources_' order.
        bool                                          rawMidi_ = false;
        std::unique_ptr<RawMidiReader>                rawInputs_;
#endif

        // MIDI outputs (RFC 0012), each numbered by device like the inputs, apart from them. The
        // audio thread queues each message with the wall-clock time it is due (its sample, plus the
        // audio output's latency, so it sounds with the block it belongs to); the sender thread
        // hands it to the MIDI output (midir), which sends it then. The lock is the sender's and the main
        // thread's (reopening), never the audio thread's.
        struct Outgoing { double ms; uint64_t ports; uint8_t size; uint8_t bytes[3]; };
        Fifo                                          outFifo_{ 4096 };
        std::array<Outgoing, 4096>                    outgoing_{};
        std::atomic<uint64_t>                         droppedOut_{ 0 };
        std::atomic<double>                           outputLatencyMs_{ 0 }; // the device's, from its first callbacks
        std::mutex                                    outputLock_;
        std::vector<std::unique_ptr<MidiOutputPort>> midiOutputs_; // opened, each with its number
        std::vector<std::string>                      midiOutputNames_;
        std::vector<uint8_t>                          outputNumbers_;
        std::map<std::string, uint8_t>                outputNumberOf_; // by device identifier
        // The sender thread takes what the audio thread queued, keeps it until it is due, and sends it (below).
        struct Sender
        {
            explicit Sender( AudioEngine& e ) : engine( e ) {}
            void start() { thread = std::thread( [this] { run(); } ); }
            void stop() { { std::lock_guard lock( mutex ); exit = true; } condition.notify_one(); if( thread.joinable() ) thread.join(); }
            void run();
            AudioEngine& engine;
            std::thread thread;
            std::mutex mutex;
            std::condition_variable condition;
            bool exit = false;
        } sender_{ *this };
        std::atomic<bool>                             midiDevicesDirty_{ false };
    };
#ifdef OSCAIRN_CONTROL_RUST
    }
#endif
}
