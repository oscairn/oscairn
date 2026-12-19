// SPDX-License-Identifier: AGPL-3.0-or-later
#pragma once
// The Rust Session (core/control/rust, through oscairn/control_rust.h) with the calls AudioEngine makes of the C++ one, so
// the engine built with OSCAIRN_CONTROL=rust plays it on AudioEngine's devices, MIDI, keyboard, panel and lamps (RFC 0049
// step 4). Threads as Session's: process, midiOutput, panicInput and blockTimes the audio thread's; controllerMidi any
// thread's but that; controllerControl a panel thread's (queued here for the control thread, which the Rust Session's
// controller input is); the rest the control thread's.
// shortcut: no profile memory classes, repositories or capture policy, no preinstalled packages
// and no Mackie surfaces; the profile's CPU budget comes with its slice.
#include "oscairn/control_rust.h"
#include "oscairn/realtime.h"
#include "oscairn/session.h"

#include <chrono>
#include <cstring>
#include <functional>
#include <mutex>
#include <span>
#include <stdexcept>
#include <string>
#include <vector>

namespace oscairn::host
{
    static_assert( sizeof( kick::clap::Event ) == 64, "the Rust engine core's Event is 64 bytes" );
    static_assert( sizeof( Session::MidiClockEvent ) == sizeof( OscairnClock ) && offsetof( Session::MidiClockEvent, sampleTime ) == offsetof( OscairnClock, sampleTime )
                   && offsetof( Session::MidiClockEvent, songPosition ) == offsetof( OscairnClock, songPosition ), "MidiClockEvent crosses the seam as is" );
    static_assert( sizeof( Graph::MidiMessage ) == sizeof( OscairnMidi ) && offsetof( Graph::MidiMessage, ports ) == offsetof( OscairnMidi, ports )
                   && offsetof( Graph::MidiMessage, size ) == offsetof( OscairnMidi, size ) && offsetof( Graph::MidiMessage, bytes ) == offsetof( OscairnMidi, bytes ),
                   "Graph::MidiMessage crosses the seam as is" );

    class RustSession
    {
    public:
        /// The session with the audio layout and the startup Performance (AudioEngine's) from the plugins in `plugins`.
        RustSession( double rate, uint32_t frames, const AudioLayout& layout, const std::string& plugins, const std::string& worker = {}, const std::string& scan = {} )
        {
            std::vector<OscairnPort> in, out;
            for( const auto& p : layout.inputs ) in.push_back( { p.id, p.channels } );
            for( const auto& p : layout.outputs ) out.push_back( { p.id, p.channels } );
            char why[512] = "";
            session_ = oscairn_session_new( rate, frames, in.data(), uint32_t( in.size() ), out.data(), uint32_t( out.size() ), plugins.c_str(), worker.c_str(), scan.c_str(), why, sizeof why );
            if( !session_ ) throw std::runtime_error( std::string( "the session did not start: " ) + why );
            audio_ = oscairn_session_take_audio( session_ );
            midi_ = oscairn_session_controller_midi( session_ );
            // The Session's store (session.cpp's graph_.setAssets): its plugins resolve sound assets, in workers too.
            lendAssets( &assets_, []( void* session, const void* table, AssetAnswer answer ) { oscairn_session_set_assets( static_cast<OscairnSession*>( session ), table, answer ); },
                        session_ );
        }
        ~RustSession()
        {
            oscairn_session_set_lamp_host( session_, nullptr, nullptr );
            oscairn_session_set_audio_host( session_, nullptr, nullptr );
            oscairn_session_set_controller_host( session_, nullptr, nullptr );
            oscairn_session_set_controller_wake( session_, nullptr, nullptr );
            oscairn_controller_midi_free( midi_ );
            oscairn_session_audio_free( audio_ );
            oscairn_session_free( session_ );
        }
        RustSession( const RustSession& ) = delete;
        RustSession& operator=( const RustSession& ) = delete;
        OscairnSession* handle() noexcept { return session_; }

        // Audio thread
        bool process( const float* const* inputs, uint32_t ni, float* const* outputs, uint32_t no, uint32_t frames, std::span<const kick::clap::Event> events,
                      std::span<const Session::MidiClockEvent> clocks, std::span<const uint8_t> sources ) noexcept
        {
            // RFC 0045: no wait on a worker past the callback's deadline (realtime.h), as AudioEngine sets it.
            const auto deadline = worker::callbackDeadline;
            oscairn_session_audio_set_deadline( audio_, deadline == std::chrono::steady_clock::time_point{} ? 0
                                                                                                            : int64_t( std::chrono::duration_cast<std::chrono::nanoseconds>( deadline.time_since_epoch() ).count() ) );
            return oscairn_session_audio_process_with( audio_, inputs, ni, outputs, no, frames, events.data(), uint32_t( events.size() ), sources.empty() ? nullptr : sources.data(),
                                                       reinterpret_cast<const OscairnClock*>( clocks.data() ), uint32_t( clocks.size() ) );
        }
        std::span<const Graph::MidiMessage> midiOutput() const noexcept
        {
            const OscairnMidi* messages = nullptr;
            const auto n = oscairn_session_audio_midi_output( audio_, &messages );
            return { reinterpret_cast<const Graph::MidiMessage*>( messages ), n };
        }
        void panicInput() noexcept { oscairn_session_audio_panic_input( audio_ ); }
        void blockTimes( int64_t start, int64_t end, int64_t period ) noexcept { oscairn_session_audio_block_times( audio_, start, end, period ); }
        void audioStarted() noexcept { oscairn_session_audio_started( session_ ); }

        // MIDI threads
        void controllerMidi( uint8_t source, const uint8_t* bytes, size_t size ) noexcept { oscairn_controller_midi_push( midi_, source, bytes, size ); }
        // Panel threads: the control thread plays them (serviceControllers, service).
        bool controllerControl( const std::string& control, ControlInput input ) noexcept { return queue( { control, input, false, {} } ); }
        bool controllerControl( const std::string& control, ControlInput input, const Navigation& navigation ) noexcept { return queue( { control, input, true, navigation } ); }

        // Control thread
        void setControllerWake( std::function<void()> wake )
        {
            // No MIDI or panel thread calls wake_ while it changes: the Rust side's cleared first (it waits for a call under
            // way), the panels' under their lock.
            oscairn_session_set_controller_wake( session_, nullptr, nullptr );
            {
                std::lock_guard lock( controlsLock_ );
                wake_ = std::move( wake );
            }
            if( wake_ ) oscairn_session_set_controller_wake( session_, +[]( void* self ) { static_cast<RustSession*>( self )->wake_(); }, this );
        }
        void serviceControllers() { playControls(); oscairn_session_service_controllers( session_ ); }
        void service()
        {
            playControls();
            char why[512] = "";
            if( !oscairn_session_service( session_, why, sizeof why ) ) throw std::runtime_error( why );
        }
        void setPlaying( bool playing ) { oscairn_session_set_playing( session_, playing ); }
        bool pad( uint32_t index, bool on, double velocity ) { return oscairn_session_pad( session_, index, on, velocity ); }
        void setSampleRate( double rate )
        {
            char why[512] = "";
            if( !oscairn_session_set_sample_rate( session_, rate, why, sizeof why ) ) throw std::runtime_error( why );
        }
        void setHostStatus( const Control::SessionStatus& s )
        {
            auto endpoints = []( const std::vector<MidiEndpoint>& list ) {
                std::vector<OscairnEndpoint> out;
                for( const auto& e : list ) out.push_back( { uint32_t( e.kind ), e.source, e.name.c_str(), e.port } );
                return out;
            };
            const auto in = endpoints( s.midiInputs ), out = endpoints( s.midiOutputs );
            const auto notice = s.notices.empty() ? std::string() : s.notices.front();
            const OscairnHostStatus status{ in.data(), uint32_t( in.size() ), out.data(), uint32_t( out.size() ), s.audioReady, s.audioDevice.c_str(), s.sampleRate, s.bufferSize, s.cpuLoad,
                                            s.audioUnderruns, s.audioDeviceList, s.midiPortList, s.midiEventDrops, notice.c_str() };
            oscairn_session_set_host_status( session_, &status );
        }
        void setControllers( const std::vector<ControlGroup>& groups, const std::vector<Control::ControllerPort>& ports ) { controllers( groups, ports, {}, false ); }
        void setHostControllers( const std::vector<ControlGroup>& groups, const std::vector<Control::ControllerPort>& ports, const std::vector<std::string>& ignored )
        {
            controllers( groups, ports, ignored, true );
        }
        void setLampHost( std::function<Control::Lamps( const std::vector<Control::Lamp>& )> host )
        {
            lamps_ = std::move( host );
            oscairn_session_set_lamp_host( session_, lamps_ ? &RustSession::lamps : nullptr, this );
        }
        void setAudioHost( std::function<Control::AudioDevices()> list, std::function<Control::AudioDevices( const Control::AudioSetting& )> set )
        {
            audioList_ = std::move( list );
            audioSet_ = std::move( set );
            oscairn_session_set_audio_host( session_, audioList_ ? &RustSession::audio : nullptr, this );
        }
        void setControllerHost( Session::ControllerHost host )
        {
            ports_ = std::move( host );
            oscairn_session_set_controller_host( session_, ports_.list ? &RustSession::ports : nullptr, this );
        }
        void setCpuBudget( double cpu )
        {
            const auto request = "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"budget.set\",\"params\":{\"cpu\":" + number( cpu ) + "}}";
            char reply[256] = "";
            if( !oscairn_session_request( session_, request.c_str(), reply, sizeof reply ) ) throw std::runtime_error( std::string( "budget.set: " ) + reply );
        }
        void recordRetro( double seconds )
        {
            char reply[256] = "";
            const auto request = "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"record.retro\",\"params\":{\"seconds\":" + std::to_string( seconds ) + "}}";
            if( !oscairn_session_request( session_, request.c_str(), reply, sizeof reply ) ) throw std::runtime_error( std::string( "record.retro: " ) + reply );
        }
        void preinstall( const std::filesystem::path& ) {} // shortcut: preinstalled packages (above)

    private:
        struct Played { std::string control; ControlInput input; bool navigating; Navigation navigation; };
        bool queue( Played played ) noexcept
        {
            try
            {
                std::lock_guard lock( controlsLock_ );
                if( controls_.size() >= 1024 ) return false; // the control thread is behind; a panel's next move says it again
                controls_.push_back( std::move( played ) );
                if( wake_ ) wake_();
            }
            catch( const std::exception& ) { return false; }
            return true;
        }
        void playControls()
        {
            std::vector<Played> played;
            { std::lock_guard lock( controlsLock_ ); played.swap( controls_ ); }
            for( const auto& p : played )
                oscairn_session_controller_control( session_, p.control.c_str(), uint32_t( p.input.kind ), p.input.value, p.navigating, uint32_t( p.navigation.action ), p.navigation.pane,
                                                    p.navigation.steps );
        }

        static std::string quote( const std::string& s )
        {
            std::string out = "\"";
            for( const unsigned char c : s )
            {
                if( c == '"' || c == '\\' ) { out += '\\'; out += char( c ); }
                else if( c < 0x20 ) { char u[7]; std::snprintf( u, sizeof u, "\\u%04x", c ); out += u; }
                else out += char( c );
            }
            return out + '"';
        }
        template <typename T, typename F> static std::string list( const std::vector<T>& items, F text )
        {
            std::string out;
            for( const auto& i : items ) out += ( out.empty() ? "" : "," ) + text( i );
            return '[' + out + ']';
        }
        static std::string number( double x )
        {
            char text[32];
            std::snprintf( text, sizeof text, "%.17g", x );
            return text;
        }
        // The groups as controllers.set takes them (RemoteControl::setControllers'), with a host's jump, follows and rest.
        void controllers( const std::vector<ControlGroup>& groups, const std::vector<Control::ControllerPort>& ports, const std::vector<std::string>& ignored, bool host )
        {
            static constexpr std::array<const char*, 4> roles{ "notes", "screen", "assign", "fixed" }, messages{ "cc", "note", "pitchBend", "pressure" };
            auto text = [&]( const ControlGroup& g ) {
                const auto& m = g.midi;
                std::string t = "{\"role\":" + quote( roles[size_t( g.role )] ) + ",\"kind\":" + quote( g.kind ) + ",\"count\":" + std::to_string( g.count ) + ",\"rows\":" +
                                list( g.rows, []( const ControlGroup::Row& r ) { return "{\"name\":" + quote( r.name ) + ",\"bank\":" + quote( bankKinds[size_t( r.bank )] ) + '}'; } ) +
                                ",\"modes\":" + list( g.modes, quote ) + ",\"functions\":" + list( g.functions, quote ) + ",\"scenes\":" + ( g.scenes ? "true" : "false" ) +
                                ",\"paged\":" + ( g.paged ? "true" : "false" ) + ",\"switches\":" + ( g.switches ? "true" : "false" ) + ",\"panic\":" + ( g.panic ? "true" : "false" ) +
                                ",\"jump\":" + ( g.jump ? "true" : "false" ) + ",\"follows\":" + list( g.follows, quote ) +
                                ",\"rest\":" + list( g.rest, []( double r ) { return std::isnan( r ) ? std::string( "null" ) : number( r ); } );
                if( !m.device.empty() )
                    t += ",\"midi\":{\"device\":" + quote( m.device ) + ",\"port\":" + std::to_string( m.port ) + ",\"channel\":" + std::to_string( m.channel ) +
                         ",\"channels\":" + list( m.channels, []( uint32_t n ) { return std::to_string( n ); } ) + ",\"message\":" + quote( messages[size_t( m.message )] ) +
                         ",\"numbers\":" + list( m.numbers, []( uint8_t n ) { return std::to_string( n ); } ) +
                         ",\"encodings\":" + list( m.encodings, []( Encoding e ) { return quote( e == Encoding::Steps ? "steps" : encodings[size_t( e )] ); } ) +
                         ",\"steps\":" + list( m.steps, []( const std::array<uint8_t, 2>& s ) { return '[' + std::to_string( s[0] ) + ',' + std::to_string( s[1] ) + ']'; } ) +
                         ",\"latch\":" + ( m.latch ? "true" : "false" ) + ",\"feedback\":" + ( m.feedback ? "true" : "false" ) + '}';
                return t + '}';
            };
            const auto json = "{\"groups\":" + list( groups, text ) + ",\"ports\":" +
                              list( ports, []( const Control::ControllerPort& p ) { return "{\"input\":" + quote( p.input ) + ",\"device\":" + quote( p.device ) + ",\"port\":" + std::to_string( p.port ) + '}'; } ) +
                              ",\"ignored\":" + list( ignored, quote ) + '}';
            char why[512] = "";
            if( !oscairn_session_set_controllers( session_, json.c_str(), host, why, sizeof why ) ) throw std::runtime_error( std::string( "the control groups: " ) + why );
        }

        // The host callbacks the Rust Session makes on the control thread.
        static size_t answer( const std::string& text, char* reply, size_t size )
        {
            if( !size ) return 0;
            const auto n = std::min( text.size(), size - 1 );
            std::memcpy( reply, text.data(), n );
            reply[n] = 0;
            return n;
        }
        template <typename F> static size_t answered( F work, char* reply, size_t size ) noexcept
        {
            try { return answer( work(), reply, size ); }
            catch( const std::exception& e ) { return answer( "{\"error\":" + quote( e.what() ) + '}', reply, size ); }
        }
        static bool lamps( void* self, const OscairnLamp* lamps, size_t count, uint8_t* unknown, uint32_t* sent )
        {
            try
            {
                std::vector<Control::Lamp> list;
                for( size_t i = 0; i < count; ++i )
                {
                    const auto& l = lamps[i];
                    Control::Lamp x{ l.control, std::nullopt, l.on };
                    if( l.number >= 0 ) x.number = uint16_t( l.number );
                    if( l.level >= 0 ) x.level = uint8_t( l.level );
                    if( l.hasColor ) x.color = std::array<uint8_t, 3>{ l.color[0], l.color[1], l.color[2] };
                    list.push_back( std::move( x ) );
                }
                const auto result = static_cast<RustSession*>( self )->lamps_( list );
                for( size_t i = 0; i < count; ++i ) unknown[i] = std::find( result.unknown.begin(), result.unknown.end(), list[i].control ) != result.unknown.end();
                *sent = result.sent;
                return result.supported;
            }
            catch( const std::exception& ) { return false; }
        }
        static std::string devices( const Control::AudioDevices& d )
        {
            auto devices = []( const std::vector<Control::AudioDevice>& l ) {
                return list( l, []( const Control::AudioDevice& a ) {
                    return "{\"name\":" + quote( a.name ) + ",\"sampleRates\":" + list( a.sampleRates, number ) +
                           ",\"bufferSizes\":" + list( a.bufferSizes, []( uint32_t n ) { return std::to_string( n ); } ) + '}';
                } );
            };
            return "{\"outputs\":" + devices( d.outputs ) + ",\"inputs\":" + devices( d.inputs ) + ",\"output\":" + quote( d.output ) + ",\"input\":" + quote( d.input ) +
                   ",\"sampleRate\":" + number( d.sampleRate ) + ",\"bufferSize\":" + std::to_string( d.bufferSize ) + ",\"source\":" + quote( d.source ) +
                   ",\"fixed\":" + ( d.fixed ? "true" : "false" ) + ",\"notice\":" + quote( d.notice ) + '}';
        }
        // The setting as the Rust Session writes it: {} lists; else each of output, input, sampleRate and bufferSize it sets.
        static size_t audio( void* context, const char* request, char* reply, size_t size )
        {
            auto& self = *static_cast<RustSession*>( context );
            return answered( [&] {
                const std::string r = request;
                if( r == "{}" ) return devices( self.audioList_() );
                Control::AudioSetting s;
                auto field = [&]( const char* name ) -> std::optional<std::string> {
                    const auto key = std::string( "\"" ) + name + "\":";
                    const auto at = r.find( key );
                    if( at == std::string::npos ) return std::nullopt;
                    auto from = at + key.size();
                    if( r[from] != '"' ) return r.substr( from, r.find_first_of( ",}", from ) - from );
                    std::string value;
                    for( ++from; from < r.size() && r[from] != '"'; ++from ) value += r[from] == '\\' && from + 1 < r.size() ? r[++from] : r[from];
                    return value;
                };
                s.output = field( "output" );
                s.input = field( "input" );
                if( const auto v = field( "sampleRate" ) ) s.sampleRate = std::stod( *v );
                if( const auto v = field( "bufferSize" ) ) s.bufferSize = uint32_t( std::stoul( *v ) );
                return devices( self.audioSet_( s ) );
            }, reply, size );
        }
        static std::string portsJson( const std::vector<Control::MidiPort>& ports )
        {
            return "{\"inputs\":" + list( ports, []( const Control::MidiPort& p ) {
                return "{\"name\":" + quote( p.name ) + ",\"profiles\":" +
                       list( p.profiles, []( const Control::ControllerProfile& f ) { return "{\"id\":" + quote( f.id ) + ",\"name\":" + quote( f.name ) + '}'; } ) +
                       ",\"automatic\":" + ( p.automatic ? "true" : "false" ) + ",\"chosen\":" + list( p.chosen, quote ) + ",\"playing\":" + list( p.playing, quote ) +
                       ",\"use\":" + quote( p.use ) + ",\"ignored\":" + ( p.ignored ? "true" : "false" ) + '}';
            } ) + '}';
        }
        // {"list":true}, {"choose":INPUT,"profiles":[...]|null} or {"ignore":INPUT,"ignored":B}, as the Rust Session writes them.
        static size_t ports( void* context, const char* request, char* reply, size_t size )
        {
            auto& self = *static_cast<RustSession*>( context );
            return answered( [&] {
                const std::string r = request;
                auto stringAt = [&]( size_t from ) {
                    std::string value;
                    for( ++from; from < r.size() && r[from] != '"'; ++from ) value += r[from] == '\\' && from + 1 < r.size() ? r[++from] : r[from];
                    return value;
                };
                if( r.starts_with( "{\"list\"" ) ) return portsJson( self.ports_.list() );
                if( r.starts_with( "{\"choose\":" ) )
                {
                    const auto input = stringAt( 10 );
                    std::optional<std::vector<std::string>> profiles;
                    if( const auto at = r.find( "\"profiles\":[" ); at != std::string::npos )
                    {
                        profiles.emplace();
                        for( auto from = r.find( '"', at + 12 ); from != std::string::npos && from < r.find( ']', at ); from = r.find( '"', r.find( '"', from + 1 ) + 1 ) )
                            profiles->push_back( stringAt( from ) );
                    }
                    return portsJson( self.ports_.choose( input, profiles ) );
                }
                if( r.starts_with( "{\"ignore\":" ) ) return portsJson( self.ports_.ignore( stringAt( 10 ), r.find( "\"ignored\":true" ) != std::string::npos ) );
                throw std::invalid_argument( "unknown controller host request" );
            }, reply, size );
        }

        assets::Store assets_; // outlives the session, whose plugins resolve through it
        OscairnSession* session_ = nullptr;
        OscairnSessionAudio* audio_ = nullptr;
        OscairnControllerMidi* midi_ = nullptr;
        std::function<void()> wake_;
        std::function<Control::Lamps( const std::vector<Control::Lamp>& )> lamps_;
        std::function<Control::AudioDevices()> audioList_;
        std::function<Control::AudioDevices( const Control::AudioSetting& )> audioSet_;
        Session::ControllerHost ports_;
        std::mutex controlsLock_; // the panel threads' and the control thread's, never the audio thread's
        std::vector<Played> controls_;
    };
}
