// SPDX-License-Identifier: AGPL-3.0-or-later
//
// An audio device that stops calling back (its thread ended on a failed write, as ALSA's
// does, and as on the FANTOM-07 when a burst of kernel messages froze the DMA) is opened
// again by the engine, the Performance playing on as it was; one that will not open
// again is tried three times at once, then every 10 s, said in the status meanwhile. On the test's
// null devices (--audio null, played at real-time pace by their own threads): nothing reaches a
// speaker, and no MIDI device is opened.
//   oscairn-audio-recovery-test PLUGIN-DIR
#include "AudioEngine.h"
#include "NullBackend.h"
#include "../common/Json.h"
#include "oscairn/json_rpc.h"

#include <atomic>
#include <chrono>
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
    int opened = 0;
    bool refuse = false; // the next opens fail, as a device that is not back yet
    Value parse( const std::string& text ) { Value v; oscairn::standalone::json::parse( text, v ); return v; }
    std::string reply( oscairn::JsonRpc& rpc, const std::string& method, const std::string& params = "{}" )
    {
        return rpc.dispatch( R"({"jsonrpc":"2.0","id":1,"method":")" + method + R"(","params":)" + params + "}" ).value_or( "" );
    }
    Value call( oscairn::JsonRpc& rpc, const std::string& method, const std::string& params = "{}" ) { return parse( reply( rpc, method, params ) ); }
}

int main( int argc, char** argv )
{
    if( argc < 2 ) { std::fprintf( stderr, "usage: oscairn-audio-recovery-test PLUGIN-DIR\n" ); return 2; }
    char folder[] = "/tmp/oscairn-audio-recovery-XXXXXX";
    if( !::mkdtemp( folder ) ) return 2;
    ::setenv( "OSCAIRN_DATA_HOME", folder, 1 );
    ::setenv( "OSCAIRN_CONFIG_HOME", folder, 1 );
    try
    {
        oscairn::host::AudioConfiguration null;
        null.setOption( "--audio", "null" );
        // A paced device that opens, counted, unless told not to; its started stream is the one the test freezes.
        auto backend = std::make_unique<oscairn::host::NullBackend>( std::vector<oscairn::host::NullBackend::Device>{ { "null", { 48000 }, { 128 }, 2 } }, std::vector<oscairn::host::NullBackend::Device>{}, true );
        backend->refuse = []( const std::string& ) { if( refuse ) return std::string( "not back yet" ); ++opened; return std::string(); };
        auto* devices = backend.get();
        oscairn::host::AudioEngine engine( argv[1], null, std::move( backend ) );
        auto wait = [&]( int ms ) { engine.pump( std::chrono::milliseconds( ms ) ); };
        auto freeze = [&] { devices->playing()->freeze(); };
        oscairn::JsonRpc rpc( engine.control() );
        auto beat = [&] { return double( call( rpc, "transport.get" )["result"]["beat"] ); };
        auto status = [&] { return call( rpc, "session.status" )["result"]; };
        auto notices = [&] { const auto now = status(); std::string all; for( const auto& n : now["notices"].items() ) all += n.toString() + "\n"; return all; };
        call( rpc, "transport.set", R"({"tempo":120,"playing":true})" );
        wait( 300 );
        const int first = opened;
        const double before = beat();
        wait( 300 );
        check( first == 1 && beat() > before && bool( status()["audioReady"] ), "the device plays" );

        const auto graph = reply( rpc, "graph.get" );
        // Its thread ends: within a second it is opened again and plays on.
        freeze();
        wait( 1500 );
        const double after = beat();
        wait( 300 );
        check( opened == 2 && beat() > after, "a device that stopped calling back is opened again and plays: opened " + std::to_string( opened ) );
        check( reply( rpc, "graph.get" ) == graph, "the Performance as it was, its plugins kept" );
        check( bool( status()["audioReady"] ) && notices().find( "stopped and was opened again (1 try)" ) != std::string::npos, "and the status says so: " + notices() );

        // One that will not open again: three tries at once, half a second apart, then every 10 s.
        refuse = true;
        freeze();
        wait( 2500 );
        const auto meanwhile = status();
        check( !bool( meanwhile["audioReady"] ) && notices().find( "opening it again, try 3" ) != std::string::npos, "tried three times, said meanwhile: " + notices() );
        wait( 4000 );
        check( notices().find( "try 3" ) != std::string::npos, "then not for 10 s" );
        refuse = false;
        wait( 7000 );
        const double back = beat();
        wait( 300 );
        check( opened == 3 && beat() > back && bool( status()["audioReady"] ) && notices().find( "(4 tries)" ) != std::string::npos, "and back at the slow try once it opens: " + notices() );
    }
    catch( const std::exception& e ) { std::fprintf( stderr, "FAIL: %s\n", e.what() ); ++failures; }
    std::filesystem::remove_all( folder );
    if( failures ) return 1;
    std::printf( "ok: a device that stops calling back is opened again, the Performance playing on\n" );
    return 0;
}
