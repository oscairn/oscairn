// SPDX-License-Identifier: AGPL-3.0-or-later
//
// The tempo a Performance, a scene and a request set (issue #471):
// - a scene carries a tempo only when the user asks it to (scenes.tempo); storing or adding a
//   scene never captures the tempo, so recalling one leaves the tempo alone;
// - recalling a scene with a tempo sets it, instant or as a ramp;
// - transport.set with a ramp glides the tempo over the requested seconds or beats instead of
//   applying the target at once, and an instant tempo ends the ramp;
// - settings.keepTempo keeps the current tempo across a Performance switch, and is off by default.

#include "oscairn/session.h"
#include "AllocationGuard.h"
#include "../../plugin-host/src/StateFiles.h"

#include <array>
#include <cmath>
#include <cstdio>
#include <filesystem>
#include <string>

using namespace oscairn;
namespace
{
    constexpr uint32_t frames = 512;
    int failures = 0;

    void check( bool ok, const std::string& what )
    {
        if( !ok ) { std::fprintf( stderr, "FAIL: %s\n", what.c_str() ); ++failures; }
    }

    struct Audio
    {
        std::array<float, frames> left{}, right{};
        float* out[2]{ left.data(), right.data() };
        void run( Session& s ) { s.service(); forbidAllocation = true; const bool ok = s.process( out, frames ); forbidAllocation = false; check( ok, "render" ); }
    };

    bool near( double a, double b ) { return std::abs( a - b ) < 1e-6; }
}

int main()
{
    try
    {
        state_files::TemporaryDirectory home;
        ::setenv( "OSCAIRN_DATA_HOME", home.path.c_str(), 1 );

        // A scene stores a tempo only when the user asks it to.
        {
            Session s( 48000, frames );
            Audio x;
            s.setTempo( 150.0 );
            x.run( s );
            check( near( s.transportState().tempo, 150.0 ), "the tempo set before a scene is stored" );
            const auto scene = s.addScene( "One" );
            s.setTempo( 200.0 );
            x.run( s );
            s.selectScene( scene );
            x.run( s );
            check( near( s.transportState().tempo, 200.0 ), "recalling a stored scene leaves the tempo alone" );

            // A tempo the user asks the scene to set: instant.
            s.setSceneTempo( scene, 300.0, 0.0, Transport::TempoCurve::Linear );
            s.selectScene( scene );
            x.run( s );
            check( near( s.transportState().tempo, 300.0 ), "a scene with a tempo sets it when recalled" );

            // A tempo the user asks the scene to set: a ramp, so the tempo does not jump at once.
            s.setSceneTempo( scene, 100.0, 2.0, Transport::TempoCurve::Linear );
            s.setTempo( 200.0 );
            x.run( s );
            s.selectScene( scene );
            x.run( s );
            check( s.transportState().tempo > 199.0 && s.transportState().tempo < 201.0,
                   "a scene with a ramped tempo starts the ramp where the tempo is" );
            for( int i = 0; i < 200; ++i ) x.run( s );
            check( s.transportState().tempo < 101.0, "a scene's tempo ramp arrives" );

            // A scene without a tempo of its own leaves the tempo alone, whatever was stored before.
            const auto other = s.addScene( "Two" );
            s.setSceneTempo( other, 400.0, 0.0, Transport::TempoCurve::Linear );
            s.setSceneTempo( other, std::nullopt, 0.0, Transport::TempoCurve::Linear );
            s.setTempo( 123.0 );
            x.run( s );
            s.selectScene( other );
            x.run( s );
            check( near( s.transportState().tempo, 123.0 ), "a scene whose tempo is cleared leaves the tempo alone" );
        }

        // A ramp request: the transport glides to the target instead of applying it at once.
        {
            Session s( 48000, frames );
            Audio x;
            s.setTempo( 120.0 );
            x.run( s );
            s.control().rampTempo( 240.0, 1.0, Transport::TempoCurve::Linear );
            x.run( s );
            check( s.transportState().tempo > 119.0 && s.transportState().tempo < 121.0,
                   "a ramp request does not apply the target at the first block" );
            for( int i = 0; i < 50; ++i ) x.run( s );
            check( s.transportState().tempo > 170.0 && s.transportState().tempo < 190.0,
                   "a ramp request glides the tempo over the requested seconds" );
            for( int i = 0; i < 100; ++i ) x.run( s );
            check( near( s.transportState().tempo, 240.0 ), "a ramp request arrives at the target" );

            // An instant tempo ends a ramp.
            s.control().rampTempo( 100.0, 5.0, Transport::TempoCurve::Linear );
            x.run( s );
            s.setTempo( 180.0 );
            x.run( s );
            check( near( s.transportState().tempo, 180.0 ), "an instant tempo ends a ramp" );
        }

        // Keep the tempo across a Performance switch: off by default, on when asked, and saved.
        {
            const auto first = std::filesystem::path( home.path ) / "First.oscairn";
            const auto second = std::filesystem::path( home.path ) / "Second.oscairn";
            {
                Session s( 48000, frames );
                s.setTempo( 100.0 );
                s.savePerformance( first.string() );
                s.setTempo( 150.0 );
                s.savePerformance( second.string() );
            }
            {
                Session s( 48000, frames );
                Audio x;
                check( !s.keepTempo(), "keep-tempo is off by default" );
                s.loadPerformance( first.string() );
                x.run( s );
                check( near( s.transportState().tempo, 100.0 ), "a Performance's own tempo is the default" );
                s.setKeepTempo( true );
                check( s.keepTempo(), "keep-tempo is on once set" );
                s.loadPerformance( second.string() );
                x.run( s );
                check( near( s.transportState().tempo, 100.0 ), "keep-tempo keeps the current tempo across a switch" );
                s.setKeepTempo( false );
                s.setTempo( 120.0 );
                x.run( s );
                s.loadPerformance( second.string() );
                x.run( s );
                check( near( s.transportState().tempo, 150.0 ), "with keep-tempo off a switch takes the incoming tempo" );
            }
            // The choice is saved in the engine's config, so a new engine keeps it.
            {
                Session s( 48000, frames );
                check( !s.keepTempo(), "a new engine reads the saved keep-tempo choice" );
            }
        }
    }
    catch( const std::exception& e )
    {
        forbidAllocation = false;
        std::fprintf( stderr, "FAIL: %s\n", e.what() );
        return 1;
    }
    if( failures )
        return 1;
    std::printf( "ok: scenes carry a tempo only when asked, a ramp request glides, and keep-tempo holds across a switch\n" );
    return 0;
}