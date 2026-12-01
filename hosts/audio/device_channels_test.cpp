// SPDX-License-Identifier: AGPL-3.0-or-later
//
// With no channel map (the desktop), a device offering only 8 output channels opens with 8 and the engine's stereo main plays in
// channels 0 and 1, the rest silent. With no output device at all the engine stays up with no sound (a silent stand-in plays
// the callbacks), says so in session.status, and opens the device when one appears.
//   oscairn-device-channels-test PLUGIN-DIR
#include "AudioEngine.h"
#include "NullBackend.h"
#include "../common/Json.h"
#include "oscairn/json_rpc.h"

#include <algorithm>
#include <chrono>
#include <cmath>
#include <cstdio>
#include <cstdlib>
#include <filesystem>
#include <string>
#include <unistd.h>

namespace
{
    int failures = 0;
    void check( bool ok, const std::string& what ) { if( !ok ) { std::fprintf( stderr, "FAIL: %s\n", what.c_str() ); ++failures; } }
    using Value = oscairn::standalone::json::Value;
    using Ms = std::chrono::milliseconds;
    using oscairn::host::NullBackend;
}

int main( int argc, char** argv )
{
    if( argc < 2 ) { std::fprintf( stderr, "usage: oscairn-device-channels-test PLUGIN-DIR\n" ); return 2; }
    char folder[] = "/tmp/oscairn-device-channels-XXXXXX";
    if( !::mkdtemp( folder ) ) return 2;
    ::setenv( "OSCAIRN_DATA_HOME", folder, 1 );
    ::setenv( "OSCAIRN_CONFIG_HOME", folder, 1 );
    try
    {
        auto parse = []( oscairn::JsonRpc& rpc, const std::string& method, const std::string& params = "{}" ) {
            Value v;
            oscairn::standalone::json::parse( rpc.dispatch( R"({"jsonrpc":"2.0","id":1,"method":")" + method + R"(","params":)" + params + "}" ).value_or( "" ), v );
            return v;
        };
        // An interface that offers only 8 channels.
        {
            auto backend = std::make_unique<NullBackend>( std::vector<NullBackend::Device>{ { "Interface", { 48000 }, { 128 }, 8 } } );
            auto* devices = backend.get();
            oscairn::host::AudioEngine engine( argv[1], {}, std::move( backend ) );
            oscairn::JsonRpc rpc( engine.control() );
            engine.pump( Ms( 20 ) );
            auto* stream = devices->playing();
            check( stream && stream->info().outputChannels == 8, "the device opens with its 8 channels" );
            auto status = parse( rpc, "session.status" )["result"];
            check( bool( status["audioReady"] ) && status["audioOutputs"].size() == 2 && bool( status["audioOutputs"][1]["available"] ), "and plays: the engine's stereo main is mapped" );
            parse( rpc, "notes.send", R"({"on":true,"key":60,"velocity":0.8})" );
            engine.pump( Ms( 20 ) );
            double peak[8] = {};
            for( int i = 0; i < 200; ++i )
            {
                stream = devices->playing();
                stream->render();
                for( uint32_t c = 0; c < 8; ++c )
                    for( uint32_t f = 0; f < stream->info().frames; ++f ) peak[c] = std::max( peak[c], double( std::abs( stream->output( c )[f] ) ) );
            }
            check( peak[0] > .01 && peak[1] > .01, "the main sounds in channels 0 and 1" );
            for( int c = 2; c < 8; ++c ) check( peak[c] == 0, "channel " + std::to_string( c ) + " is silent" );
        }
        // No output device at all.
        {
            auto backend = std::make_unique<NullBackend>( std::vector<NullBackend::Device>{} );
            auto* devices = backend.get();
            oscairn::host::AudioEngine engine( argv[1], {}, std::move( backend ) ); // does not throw
            oscairn::JsonRpc rpc( engine.control() );
            engine.pump( Ms( 100 ) );
            auto status = parse( rpc, "session.status" )["result"];
            std::string notices;
            for( const auto& n : status["notices"].items() ) notices += n.toString() + "\n";
            check( !bool( status["audioReady"] ) && status["audioDevice"].toString().empty(), "no device: the engine is up, with no audio" );
            check( notices.find( "No audio device opened" ) != std::string::npos, "and says so: " + notices );
            check( parse( rpc, "transport.get" )["result"]["tempo"].isDouble() || parse( rpc, "transport.get" )["result"]["tempo"].isInt(), "the control socket's session answers" );
            // A device appears: it opens, within a few seconds, and sounds.
            devices->change( { { "Studio", { 48000 }, { 128 }, 2 } } );
            bool opened = false;
            for( int i = 0; i < 60 && !opened; ++i )
            {
                engine.pump( Ms( 50 ) );
                opened = bool( parse( rpc, "session.status" )["result"]["audioReady"] );
            }
            status = parse( rpc, "session.status" )["result"];
            check( opened && status["audioDevice"] == "Studio", "a device that appears later opens" );
            parse( rpc, "notes.send", R"({"on":true,"key":60,"velocity":0.8})" );
            engine.pump( Ms( 20 ) );
            double peak = 0;
            for( int i = 0; i < 100 && devices->playing(); ++i )
            {
                auto* stream = devices->playing();
                const float* left = stream->render();
                for( uint32_t f = 0; f < stream->info().frames; ++f ) peak = std::max( peak, double( std::abs( left[f] ) ) );
            }
            check( peak > .01, "and plays" );
        }
    }
    catch( const std::exception& e ) { std::fprintf( stderr, "FAIL: %s\n", e.what() ); ++failures; }
    std::filesystem::remove_all( folder );
    if( failures ) return 1;
    std::printf( "ok: an 8-channel device plays the main in channels 0 and 1; no device keeps the engine up until one appears\n" );
    return 0;
}
