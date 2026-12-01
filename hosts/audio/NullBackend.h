// SPDX-License-Identifier: AGPL-3.0-or-later
#pragma once
// Audio devices that write nowhere: the engine's `--audio null` (tests and checks; never a fallback) and the device tests'
// fake devices, at AudioBackend's boundary. Paced, a stream's own thread plays the callback at the pace of its rate and
// buffer, as a device's would; unpaced, its holder calls render(). Inputs are silent.

#include "AudioBackend.h"

#include <algorithm>
#include <atomic>
#include <chrono>
#include <functional>
#include <map>
#include <mutex>
#include <thread>
#include <utility>

namespace oscairn::host
{
    class NullBackend;

    class NullStream final : public AudioStream
    {
    public:
        NullStream( NullBackend& backend, AudioSink& sink, StreamInfo info, bool paced ) : backend_( backend ), sink_( sink ), info_( std::move( info ) ), paced_( paced ),
              buffer_( size_t( info_.outputChannels + info_.inputChannels ) * info_.frames )
        {
            for( uint32_t c = 0; c < info_.outputChannels; ++c ) outputs_.push_back( buffer_.data() + size_t( c ) * info_.frames );
            for( uint32_t c = 0; c < info_.inputChannels; ++c ) inputs_.push_back( buffer_.data() + size_t( info_.outputChannels + c ) * info_.frames );
        }
        ~NullStream() override;
        StreamInfo info() const override { return info_; }
        std::string start() override;
        StreamStats stats() override { return { callbacks_.load(), -1, 0, 0, false }; }
        /// Paced: its thread ends while it stays open and started, as ALSA's does on a failed write (a device that died).
        void freeze() { stop(); }
        /// Unpaced: one callback, played now; its first output channel, which the next callback overwrites.
        /// An output channel of the last callback.
        const float* output( uint32_t channel ) const { return outputs_[channel]; }
        const float* render()
        {
            std::fill( buffer_.begin(), buffer_.begin() + std::ptrdiff_t( info_.outputChannels * info_.frames ), 0.f );
            sink_.process( inputs_.data(), info_.inputChannels, outputs_.data(), info_.outputChannels, info_.frames );
            ++callbacks_;
            return outputs_[0];
        }

    private:
        void stop()
        {
            stopping_ = true;
            if( thread_.joinable() ) thread_.join();
        }
        void run()
        {
            using Clock = std::chrono::steady_clock;
            const auto period = std::chrono::duration_cast<Clock::duration>( std::chrono::duration<double>( info_.frames / info_.rate ) );
            auto next = Clock::now();
            while( !stopping_ )
            {
                render();
                next += period;
                if( const auto now = Clock::now(); now - next > 4 * period ) next = now; // far behind (the machine stalled): on from now, never in a burst
                std::this_thread::sleep_until( next );
            }
        }
        NullBackend& backend_;
        AudioSink& sink_;
        const StreamInfo info_;
        const bool paced_;
        std::vector<float> buffer_; // every block's, made here, never on the device's thread
        std::vector<float*> outputs_;
        std::vector<const float*> inputs_;
        std::atomic<uint64_t> callbacks_{ 0 };
        std::atomic<bool> stopping_{ false };
        std::thread thread_;
    };

    class NullBackend final : public AudioBackend
    {
    public:
        struct Device
        {
            std::string name;
            std::vector<double> rates{ 48000 };  // the first is its default
            std::vector<uint32_t> sizes{ 128 };
            uint32_t channels = 2;
        };
        NullBackend( std::vector<Device> outputs, std::vector<Device> inputs = {}, bool paced = false ) : outputs_( std::move( outputs ) ), inputs_( std::move( inputs ) ), paced_( paced ) {}

        /// Tests: a device that refuses to open says why here (by its name), and each stream made is announced.
        std::function<std::string( const std::string& name )> refuse;
        /// Devices coming or going, as plugged in or out.
        void change( std::vector<Device> outputs )
        {
            std::lock_guard lock( mutex_ );
            outputs_ = std::move( outputs );
            ++generation_;
        }
        /// Tests: MIDI ports that come and go, a message fed to an input as a device would send it, and what outputs were sent.
        void setMidi( std::vector<MidiPortInfo> inputs, std::vector<MidiPortInfo> outputs )
        {
            std::lock_guard lock( mutex_ );
            midiInputs_ = std::move( inputs );
            midiOutputs_ = std::move( outputs );
            ++midiGeneration_;
        }
        void feed( const std::string& identifier, std::initializer_list<uint8_t> bytes )
        {
            MidiReceive receive;
            { std::lock_guard lock( mutex_ ); if( const auto at = receivers_.find( identifier ); at != receivers_.end() ) receive = at->second; }
            if( receive ) receive( bytes.begin(), bytes.size() );
        }
        struct Sent { std::string identifier; std::vector<uint8_t> bytes; std::chrono::steady_clock::time_point at; };
        std::vector<Sent> sent() { std::lock_guard lock( mutex_ ); return sent_; }
        /// The stream that is started (an unpaced one's callbacks are the test's to play); null if none.
        NullStream* playing() const { return playing_.load(); }

        std::vector<std::string> list( bool input ) override
        {
            std::lock_guard lock( mutex_ );
            std::vector<std::string> names;
            for( const auto& d : input ? inputs_ : outputs_ ) names.push_back( d.name );
            return names;
        }
        std::optional<AudioCaps> describe( const std::string& name, bool input ) override
        {
            std::lock_guard lock( mutex_ );
            const auto* d = find( name, input );
            if( !d ) return std::nullopt;
            return AudioCaps{ d->channels, d->rates, d->sizes };
        }
        uint64_t generation() override { return generation_.load(); }
        std::vector<MidiPortInfo> midiPorts( bool input ) override { std::lock_guard lock( mutex_ ); return input ? midiInputs_ : midiOutputs_; }
        uint64_t midiGeneration() override { return midiGeneration_.load(); }
        std::unique_ptr<MidiInputPort> openMidiInput( const std::string& identifier, MidiReceive receive, std::string& ) override
        {
            struct Input final : MidiInputPort
            {
                Input( NullBackend& b, std::string i ) : backend( b ), id( std::move( i ) ) {}
                ~Input() override { std::lock_guard lock( backend.mutex_ ); backend.receivers_.erase( id ); }
                NullBackend& backend; std::string id;
            };
            { std::lock_guard lock( mutex_ ); receivers_[identifier] = std::move( receive ); }
            return std::make_unique<Input>( *this, identifier );
        }
        std::unique_ptr<MidiOutputPort> openMidiOutput( const std::string& identifier, std::string& ) override
        {
            struct Output final : MidiOutputPort
            {
                Output( NullBackend& b, std::string i ) : backend( b ), id( std::move( i ) ) {}
                void send( const uint8_t* bytes, size_t size ) override { std::lock_guard lock( backend.mutex_ ); backend.sent_.push_back( { id, std::vector<uint8_t>( bytes, bytes + size ), std::chrono::steady_clock::now() } ); }
                NullBackend& backend; std::string id;
            };
            return std::make_unique<Output>( *this, identifier );
        }
        std::unique_ptr<AudioStream> open( const StreamRequest& r, AudioSink& sink, std::string& error ) override
        {
            Device out, in;
            {
                std::lock_guard lock( mutex_ );
                const auto* o = find( r.output, false );
                if( !o ) { error = "no audio output device is named " + r.output; return {}; }
                out = *o;
                if( r.inputChannels )
                {
                    const auto* i = find( r.input, true );
                    if( !i ) { error = "no audio input device is named " + r.input; return {}; }
                    in = *i;
                }
            }
            if( refuse ) if( auto why = refuse( out.name ); !why.empty() ) { error = std::move( why ); return {}; }
            if( r.exactChannels && ( r.outputChannels > out.channels || r.inputChannels > in.channels ) ) { error = "it lacks the channels asked for"; return {}; }
            StreamInfo info;
            info.output = out.name;
            info.input = r.inputChannels ? in.name : std::string();
            info.outputChannels = out.channels;
            info.inputChannels = std::min( in.channels, r.inputChannels );
            info.rate = r.rate > 0 ? r.rate : out.rates[0];
            info.frames = r.frames > 0 ? r.frames : out.sizes[0];
            return std::make_unique<NullStream>( *this, sink, info, paced_ );
        }

    private:
        friend class NullStream;
        const Device* find( const std::string& name, bool input ) const
        {
            const auto& list = input ? inputs_ : outputs_;
            if( list.empty() ) return nullptr;
            if( name.empty() ) return &list.front();
            const auto at = std::find_if( list.begin(), list.end(), [&]( const Device& d ) { return d.name == name; } );
            return at == list.end() ? nullptr : &*at;
        }
        std::mutex mutex_;
        std::vector<Device> outputs_, inputs_;
        const bool paced_;
        std::atomic<uint64_t> generation_{ 1 }, midiGeneration_{ 1 };
        std::vector<MidiPortInfo> midiInputs_, midiOutputs_;
        std::map<std::string, MidiReceive> receivers_;
        std::vector<Sent> sent_;
        std::atomic<NullStream*> playing_{ nullptr };
    };

    inline std::string NullStream::start()
    {
        backend_.playing_ = this;
        if( paced_ ) thread_ = std::thread( [this] { run(); } );
        return {};
    }

    inline NullStream::~NullStream()
    {
        stop();
        NullStream* self = this;
        backend_.playing_.compare_exchange_strong( self, nullptr );
    }
}
