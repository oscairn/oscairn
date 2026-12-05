// SPDX-License-Identifier: AGPL-3.0-or-later
#include "CpalBackend.h"
#include "BufferSizes.h"
#include "../common/Executable.h"
#include "oscairn_audio_device.h"

#include <algorithm>
#include <cstdlib>
#ifndef _WIN32
#include <dlfcn.h>
#endif
#include <filesystem>
#include <sstream>
#include <stdexcept>

namespace oscairn::host
{
    namespace
    {
        class CpalStream final : public AudioStream
        {
        public:
            CpalStream( const OscairnAudioDeviceApi& api, OscairnAudioStream* stream, StreamInfo info ) : api_( api ), stream_( stream ), info_( std::move( info ) ) {}
            ~CpalStream() override { api_.close( stream_ ); }
            StreamInfo info() const override { return info_; }
            std::string start() override
            {
                char error[256] = {};
                return api_.start( stream_, error, sizeof error ) == 0 ? std::string() : std::string( error );
            }
            StreamStats stats() override
            {
                OscairnAudioStats s{};
                api_.stats( stream_, &s );
                return { s.callbacks, s.xruns, s.errors, s.latencyNanoseconds / 1e6, s.lost != 0 };
            }
            std::string lastError() override
            {
                char error[256] = {};
                api_.lastError( stream_, error, sizeof error );
                return error;
            }

        private:
            const OscairnAudioDeviceApi& api_;
            OscairnAudioStream* stream_;
            const StreamInfo info_;
        };

        // A receiving port: closing it waits for the callback, which this holds, so it goes after the port.
        struct Input final : MidiInputPort
        {
            Input( const OscairnAudioDeviceApi& api, MidiReceive r ) : api_( api ), receive( std::move( r ) ) {}
            ~Input() override { if( port ) api_.midiClose( port ); }
            const OscairnAudioDeviceApi& api_;
            MidiReceive receive;
            OscairnMidiPort* port = nullptr;
        };
        struct Output final : MidiOutputPort
        {
            Output( const OscairnAudioDeviceApi& api, OscairnMidiPort* p ) : api_( api ), port( p ) {}
            ~Output() override { api_.midiClose( port ); }
            void send( const uint8_t* bytes, size_t size ) override { api_.midiSend( port, bytes, uint32_t( size ) ); }
            const OscairnAudioDeviceApi& api_;
            OscairnMidiPort* port;
        };

        class CpalBackend final : public AudioBackend
        {
        public:
            explicit CpalBackend( const OscairnAudioDeviceApi& api ) : api_( api ) {}
            std::vector<std::string> list( bool input ) override
            {
                std::string buffer( 64 * 1024, '\0' );
                const auto count = api_.list( input, buffer.data(), buffer.size() );
                std::vector<std::string> names;
                std::istringstream lines( buffer.c_str() );
                for( std::string line; count > 0 && std::getline( lines, line ); ) if( !line.empty() ) names.push_back( line );
                return names;
            }
            std::optional<AudioCaps> describe( const std::string& name, bool input ) override
            {
                OscairnAudioCaps c{};
                if( api_.describe( name.c_str(), input, &c ) != 0 ) return std::nullopt;
                AudioCaps caps;
                caps.channels = c.maxChannels;
                for( uint32_t i = 0; i < c.rateCount && i < 16; ++i ) caps.rates.push_back( c.rates[i] );
                // The common block sizes the device's range takes, and the ends it reports; one that cannot say takes the common ones.
                caps.bufferSizes = commonBufferSizes( c.bufferMin, c.bufferMax );
                return caps;
            }
            uint64_t generation() override { return api_.generation(); }
            std::vector<MidiPortInfo> midiPorts( bool input ) override
            {
                std::string buffer( 64 * 1024, '\0' );
                const auto count = api_.midiList( input, buffer.data(), buffer.size() );
                std::vector<MidiPortInfo> ports;
                std::istringstream lines( buffer.c_str() );
                for( std::string line; count > 0 && std::getline( lines, line ); )
                    if( const auto tab = line.find( '\t' ); tab != std::string::npos ) ports.push_back( { line.substr( 0, tab ), line.substr( tab + 1 ) } );
                return ports;
            }
            std::unique_ptr<MidiInputPort> openMidiInput( const std::string& identifier, MidiReceive receive, std::string& error ) override
            {
                auto port = std::make_unique<Input>( api_, std::move( receive ) );
                char message[256] = {};
                port->port = api_.midiOpen( 1, identifier.c_str(), []( void* user, const uint8_t* bytes, uint32_t size, uint64_t ) { ( *static_cast<MidiReceive*>( user ) )( bytes, size ); }, &port->receive, message, sizeof message );
                if( !port->port ) { error = message; return {}; }
                return port;
            }
            std::unique_ptr<MidiOutputPort> openMidiOutput( const std::string& identifier, std::string& error ) override
            {
                char message[256] = {};
                auto* port = api_.midiOpen( 0, identifier.c_str(), nullptr, nullptr, message, sizeof message );
                if( !port ) { error = message; return {}; }
                return std::make_unique<Output>( api_, port );
            }
            uint64_t midiGeneration() override { return api_.midiGeneration(); }
            std::unique_ptr<AudioStream> open( const StreamRequest& r, AudioSink& sink, std::string& error ) override
            {
                OscairnAudioOpen request{};
                request.output = r.output.c_str();
                request.input = r.input.c_str();
                request.outputChannels = r.outputChannels;
                request.inputChannels = r.inputChannels;
                request.exactChannels = r.exactChannels;
                request.rate = uint32_t( r.rate );
                request.frames = r.frames;
                request.process = []( void* user, const float* const* in, uint32_t ni, float* const* out, uint32_t no, uint32_t frames ) {
                    static_cast<AudioSink*>( user )->process( in, ni, out, no, frames );
                };
                request.user = &sink;
                OscairnAudioInfo info{};
                char message[256] = {};
                auto* stream = api_.open( &request, &info, message, sizeof message );
                if( !stream ) { error = message; return {}; }
                StreamInfo opened;
                opened.output = info.output;
                opened.input = info.input;
                opened.outputChannels = info.outputChannels;
                opened.inputChannels = info.inputChannels;
                opened.rate = info.rate;
                opened.frames = info.frames;
                return std::make_unique<CpalStream>( api_, stream, std::move( opened ) );
            }

        private:
            const OscairnAudioDeviceApi& api_;
        };
    }

    std::unique_ptr<AudioBackend> makeCpalBackend()
    {
#ifdef __APPLE__
        const char* name = "liboscairn_audio_device.dylib";
#elif defined( _WIN32 )
        const char* name = "oscairn_audio_device.dll"; // cargo's name for a cdylib there: no lib prefix
#else
        const char* name = "liboscairn_audio_device.so";
#endif
        // OSCAIRN_AUDIO_DEVICE_LIB (a path), else beside this program, else where it was built.
        std::vector<std::filesystem::path> places;
        if( const char* given = std::getenv( "OSCAIRN_AUDIO_DEVICE_LIB" ); given && *given ) places.emplace_back( given );
        const auto binary = standalone::executableFile().parent_path();
        places.push_back( binary / name );
        places.push_back( binary.parent_path() / "lib" / name );
#ifdef OSCAIRN_AUDIO_DEVICE_LIB_PATH
        places.emplace_back( OSCAIRN_AUDIO_DEVICE_LIB_PATH );
#endif
        std::string tried;
        for( const auto& place : places )
        {
            std::error_code ec;
            if( !std::filesystem::is_regular_file( place, ec ) ) { tried += ( tried.empty() ? "" : ", " ) + place.string(); continue; }
#ifdef _WIN32
            // Its own folder searched for what it needs, not the working directory (LoadLibraryExW's safe search).
            const HMODULE library = ::LoadLibraryExW( std::filesystem::absolute( place, ec ).c_str(), nullptr, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS );
            if( !library ) throw std::runtime_error( "the audio device library " + place.string() + " did not load: error " + std::to_string( ::GetLastError() ) );
            const auto entry = reinterpret_cast<const OscairnAudioDeviceApi* ( * )()>( reinterpret_cast<void*>( ::GetProcAddress( library, "oscairn_audio_device_api" ) ) );
#else
            void* library = ::dlopen( place.c_str(), RTLD_NOW | RTLD_LOCAL ); // kept for the process: streams run code in it
            if( !library ) throw std::runtime_error( "the audio device library " + place.string() + " did not load: " + ::dlerror() );
            const auto entry = reinterpret_cast<const OscairnAudioDeviceApi* ( * )()>( ::dlsym( library, "oscairn_audio_device_api" ) );
#endif
            const auto* api = entry ? entry() : nullptr;
            if( !api || api->abi != OSCAIRN_AUDIO_DEVICE_ABI ) throw std::runtime_error( "the audio device library " + place.string() + " is not this engine's version" );
            return std::make_unique<CpalBackend>( *api );
        }
        throw std::runtime_error( std::string( "the audio device library " ) + name + " is not beside the program (looked in " + tried + ")" );
    }
}
