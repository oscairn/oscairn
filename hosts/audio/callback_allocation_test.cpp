// SPDX-License-Identifier: AGPL-3.0-or-later
//
// The engine's audio callback allocates nothing (operator new is forbidden on the thread while it runs, as in the core's
// tests) with notes playing, the transport running and an audio input, at the boundary the device layer calls it at
// (AudioSink::process, here through a null stream's render()). The Rust side of the device thread (block conversion,
// the duplex ring) has its own counting-allocator test in hosts/audio-device/tests/core.rs.
//   oscairn-callback-allocation-test PLUGIN-DIR
#include "../../core/clap-host/tests/AllocationGuard.h"
#include "AudioEngine.h"
#include "NullBackend.h"
#include "oscairn/json_rpc.h"

#include <chrono>
#include <cmath>
#include <cstdio>
#include <cstdlib>
#include <filesystem>
#include <string>
#include <unistd.h>

int main( int argc, char** argv )
{
    if( argc < 2 ) { std::fprintf( stderr, "usage: oscairn-callback-allocation-test PLUGIN-DIR\n" ); return 2; }
    char folder[] = "/tmp/oscairn-callback-allocation-XXXXXX";
    if( !::mkdtemp( folder ) ) return 2;
    ::setenv( "OSCAIRN_DATA_HOME", folder, 1 );
    ::setenv( "OSCAIRN_CONFIG_HOME", folder, 1 );
    int failures = 0;
    try
    {
        using oscairn::host::NullBackend;
        oscairn::host::AudioConfiguration config;
        config.setOption( "--audio-inputs", "0,1" ); // the callback has an input to hand over too
        auto backend = std::make_unique<NullBackend>( std::vector<NullBackend::Device>{ { "Test", { 48000 }, { 128 }, 2 } }, std::vector<NullBackend::Device>{ { "Test in", { 48000 }, { 128 }, 2 } } );
        auto* devices = backend.get();
        oscairn::host::AudioEngine engine( argv[1], config, std::move( backend ) );
        oscairn::JsonRpc rpc( engine.control() );
        auto call = [&]( const std::string& method, const std::string& params ) {
            rpc.dispatch( R"({"jsonrpc":"2.0","id":1,"method":")" + method + R"(","params":)" + params + "}" );
        };
        engine.pump( std::chrono::milliseconds( 50 ) );
        auto* stream = devices->playing();
        if( !stream ) { std::fprintf( stderr, "FAIL: no stream is playing\n" ); return 1; }
        call( "transport.set", R"({"tempo":120,"playing":true})" );
        call( "notes.send", R"({"on":true,"key":60,"velocity":0.8})" );
        call( "notes.send", R"({"on":true,"key":64,"velocity":0.8})" );
        engine.pump( std::chrono::milliseconds( 20 ) ); // the control thread's side of it done
        for( int i = 0; i < 20; ++i ) stream->render(); // warmed up
        double peak = 0;
        forbidAllocation = true;
        for( int i = 0; i < 4000; ++i ) // about ten seconds of 128-frame blocks
        {
            const float* left = stream->render();
            for( uint32_t f = 0; f < stream->info().frames; ++f ) peak = std::max( peak, double( std::abs( left[f] ) ) );
        }
        forbidAllocation = false;
        if( peak < .01 ) { std::fprintf( stderr, "FAIL: nothing sounded (peak %f), so the callback was not exercised\n", peak ); ++failures; }
    }
    catch( const std::exception& e ) { std::fprintf( stderr, "FAIL: %s\n", e.what() ); ++failures; }
    std::filesystem::remove_all( folder );
    if( failures ) return 1;
    std::printf( "ok: the engine's audio callback allocated nothing in 4000 blocks with notes, the transport and an input\n" );
    return 0;
}
