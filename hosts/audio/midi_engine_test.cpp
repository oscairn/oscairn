// SPDX-License-Identifier: AGPL-3.0-or-later
//
// The engine's MIDI through a backend (AudioBackend.h), on null devices: inputs and outputs listed with their numbers; a note
// fed to an input sounding on the synth (the held key shown for that input's source); MIDI clock out to an output, Start
// first, 24 a beat, at the time it is due; ports coming and going noticed and reopened, a unplugged input silent.
//   oscairn-midi-engine-test PLUGIN-DIR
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
}

int main( int argc, char** argv )
{
    if( argc < 2 ) { std::fprintf( stderr, "usage: oscairn-midi-engine-test PLUGIN-DIR\n" ); return 2; }
    char folder[] = "/tmp/oscairn-midi-engine-XXXXXX";
    if( !::mkdtemp( folder ) ) return 2;
    ::setenv( "OSCAIRN_DATA_HOME", folder, 1 );
    ::setenv( "OSCAIRN_CONFIG_HOME", folder, 1 );
    try
    {
        using oscairn::host::NullBackend;
        auto backend = std::make_unique<NullBackend>( std::vector<NullBackend::Device>{ { "Test", { 48000 }, { 128 }, 2 } } );
        auto* devices = backend.get();
        devices->setMidi( { { "in-1", "Keys" } }, { { "out-1", "Module" } } );
        oscairn::host::AudioEngine engine( argv[1], {}, std::move( backend ) );
        oscairn::JsonRpc rpc( engine.control() );
        auto call = [&]( const std::string& method, const std::string& params = "{}" ) {
            Value v;
            oscairn::standalone::json::parse( rpc.dispatch( R"({"jsonrpc":"2.0","id":1,"method":")" + method + R"(","params":)" + params + "}" ).value_or( "" ), v );
            return v;
        };
        engine.pump( Ms( 20 ) );
        auto status = call( "session.status" )["result"];
        check( status["midiInputs"].size() == 1 && status["midiInputs"][0]["name"] == "Keys" && status["midiOutputs"].size() == 1 && status["midiOutputs"][0]["name"] == "Module", "the ports are listed by name" );
        const auto source = int( status["midiInputs"][0]["source"] );
        check( source >= 1 && source < 64, "an input has a source number" );
        // The blocks the device plays, as it would between the loop's ticks; the stream is looked for each time (a reopened device is another).
        double peak = 0;
        auto render = [&]( int blocks ) {
            for( int i = 0; i < blocks; ++i )
            {
                auto* stream = devices->playing();
                const float* left = stream->render();
                for( uint32_t f = 0; f < stream->info().frames; ++f ) peak = std::max( peak, double( std::abs( left[f] ) ) );
            }
        };

        // A note from the input: held, shown for its source, and heard.
        devices->feed( "in-1", { 0x90, 60, 100 } );
        render( 100 );
        engine.pump( Ms( 20 ) );
        const auto held = call( "session.status" )["result"]["heldNotes"];
        check( held.size() == 1 && int( held[0]["source"] ) == source && held[0]["keys"].size() == 1 && int( held[0]["keys"][0] ) == 60, "the note is held, on the input's source" );
        check( peak > .01, "and heard" );
        devices->feed( "in-1", { 0x80, 60, 0 } );
        render( 10 );

        // Clock out: Start, then 24 a beat at 120 bpm (48 a second), to the output.
        call( "transport.set", R"({"tempo":120,"clockOutputs":[{"kind":"all"}]})" );
        call( "transport.set", R"({"playing":true})" );
        engine.pump( Ms( 20 ) );
        for( int i = 0; i < 75; ++i ) { render( 5 ); engine.pump( Ms( 5 ) ); } // a second of 128-frame blocks, the sender handing each message to the output when it is due
        engine.pump( Ms( 100 ) );
        render( 1 );
        const auto sent = devices->sent();
        size_t clocks = 0; bool started = false, ordered = true;
        for( const auto& m : sent )
        {
            if( m.identifier != "out-1" || m.bytes.empty() ) { ordered = false; continue; }
            if( m.bytes[0] == 0xFA ) started = clocks == 0; // Start before any clock
            if( m.bytes[0] == 0xF8 ) ++clocks;
        }
        check( started && ordered, "Start first, to the output" );
        check( clocks >= 40 && clocks <= 56, "24 clocks a beat: " + std::to_string( clocks ) + " in a second of 120 bpm" );
        call( "transport.set", R"({"playing":false})" );
        render( 10 );
        engine.pump( Ms( 100 ) );

        // An input plugged out and another in: noticed within a second or two, the old one closed, its number kept for it.
        devices->setMidi( { { "in-2", "Pads" } }, { { "out-1", "Module" } } );
        engine.pump( Ms( 100 ) );
        status = call( "session.status" )["result"];
        check( status["midiInputs"].size() == 1 && status["midiInputs"][0]["name"] == "Pads" && int( status["midiInputs"][0]["source"] ) != source, "the new input is listed with a number of its own" );
        devices->feed( "in-1", { 0x90, 62, 100 } ); // the old one is gone: nothing reaches the engine
        render( 50 );
        engine.pump( Ms( 20 ) );
        check( call( "session.status" )["result"]["heldNotes"].size() == 0, "a message from the unplugged input is not heard" );
        devices->setMidi( { { "in-2", "Pads" }, { "in-1", "Keys" } }, { { "out-1", "Module" } } );
        engine.pump( Ms( 100 ) );
        status = call( "session.status" )["result"];
        bool again = false;
        for( const auto& i : status["midiInputs"].items() ) again = again || ( i["name"] == "Keys" && int( i["source"] ) == source );
        check( status["midiInputs"].size() == 2 && again, "the first input back keeps its number" );
    }
    catch( const std::exception& e ) { std::fprintf( stderr, "FAIL: %s\n", e.what() ); ++failures; }
    std::filesystem::remove_all( folder );
    if( failures ) return 1;
    std::printf( "ok: MIDI in, clock out and ports coming and going through a backend\n" );
    return 0;
}
