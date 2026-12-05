// SPDX-License-Identifier: AGPL-3.0-or-later
//
// A tempo ramp glides the transport's tempo sample by sample, over a time or a number of beats,
// along a curve, and the CLAP transport carries the per-sample change in tempo_inc. With MIDI
// clock as the source the incoming clock wins and a ramp is off.

#include "oscairn/transport.h"

#include <cmath>
#include <cstdio>

namespace
{
    // A fixture stepping the transport block by block and reading what a plugin would get.
    struct Fixture
    {
        oscairn::Transport transport;
        double lastTempo = 0;
        double lastInc = 0;

        Fixture( double rate, double tempo ) : transport( rate, tempo ) {}

        void step( uint32_t frames )
        {
            const auto t = transport.current();
            lastTempo = t.tempo;
            lastInc = t.tempo_inc;
            transport.advance( frames );
        }

        double tempo() const { return transport.current().tempo; }
        double inc() const { return transport.current().tempo_inc; }
    };

    bool near( double a, double b, double tol ) { return std::abs( a - b ) <= tol; }
}

int main()
{
    constexpr double   rate  = 48000.0;
    constexpr uint32_t block = 480;
    int failures = 0;

    // A linear ramp over one second from 120 to 240 BPM: the tempo rises a little each block and
    // tempo_inc is the rise per sample, so a plugin's delay and arpeggiator follow it.
    {
        Fixture f( rate, 120.0 );
        f.transport.setPlaying( true );
        f.transport.rampTempo( 240.0, 1.0, oscairn::Transport::TempoCurve::Linear );
        for( int i = 0; i < 100; ++i ) f.step( block );
        if( !near( f.tempo(), 240.0, 1e-6 ) || !near( f.inc(), 0.0, 1e-9 ) )
        {
            std::fprintf( stderr, "FAIL: linear ramp ended at %f BPM with tempo_inc %f (expected 240 and 0)\n", f.tempo(), f.inc() );
            ++failures;
        }
        // A block in the middle: the tempo is between the ends and tempo_inc is the rise per sample.
        Fixture g( rate, 120.0 );
        g.transport.setPlaying( true );
        g.transport.rampTempo( 240.0, 1.0, oscairn::Transport::TempoCurve::Linear );
        for( int i = 0; i < 50; ++i ) g.step( block );
        const double expectedInc = ( 240.0 - 120.0 ) / rate;
        if( !near( g.tempo(), 180.0, 1e-6 ) || !near( g.inc(), expectedInc, 1e-12 ) )
        {
            std::fprintf( stderr, "FAIL: linear ramp at the halfway block is %f BPM with tempo_inc %f (expected 180 and %f)\n", g.tempo(), g.inc(), expectedInc );
            ++failures;
        }
    }

    // An exponential ramp: the tempo is 120 * (240/120)^u, so at the halfway block it is
    // 120 * sqrt(2), and tempo_inc is the slope there per sample.
    {
        Fixture g( rate, 120.0 );
        g.transport.setPlaying( true );
        g.transport.rampTempo( 240.0, 1.0, oscairn::Transport::TempoCurve::Exponential );
        for( int i = 0; i < 50; ++i ) g.step( block );
        const double half = 120.0 * std::sqrt( 2.0 );
        const double inc  = half * std::log( 240.0 / 120.0 ) / rate;
        if( !near( g.tempo(), half, 1e-6 ) || !near( g.inc(), inc, 1e-12 ) )
        {
            std::fprintf( stderr, "FAIL: exponential ramp at the halfway block is %f BPM with tempo_inc %f (expected %f and %f)\n", g.tempo(), g.inc(), half, inc );
            ++failures;
        }
    }

    // An S-curve: the tempo moves slowly at the ends and fastest in the middle; at the halfway
    // block it is halfway and tempo_inc is the steepest slope.
    {
        Fixture g( rate, 120.0 );
        g.transport.setPlaying( true );
        g.transport.rampTempo( 240.0, 1.0, oscairn::Transport::TempoCurve::SCurve );
        for( int i = 0; i < 50; ++i ) g.step( block );
        const double inc = ( 240.0 - 120.0 ) * 6 * 0.5 * 0.5 / rate;
        if( !near( g.tempo(), 180.0, 1e-6 ) || !near( g.inc(), inc, 1e-12 ) )
        {
            std::fprintf( stderr, "FAIL: S-curve ramp at the halfway block is %f BPM with tempo_inc %f (expected 180 and %f)\n", g.tempo(), g.inc(), inc );
            ++failures;
        }
    }

    // A ramp over beats: it spans the requested number of beats of the transport's timeline, so
    // it ends once the transport has moved 6 beats, at whatever tempo it reached.
    {
        Fixture g( rate, 120.0 );
        g.transport.setPlaying( true );
        g.transport.rampTempoBeats( 240.0, 6.0, oscairn::Transport::TempoCurve::Linear );
        int blocks = 0;
        while( g.inc() != 0.0 && blocks < 1000 ) { g.step( block ); ++blocks; }
        const double beats = (double)g.transport.current().song_pos_beats / (double)CLAP_BEATTIME_FACTOR;
        if( !near( beats, 6.0, 0.05 ) || !near( g.tempo(), 240.0, 1e-6 ) )
        {
            std::fprintf( stderr, "FAIL: beats ramp ended at %f beats and %f BPM (expected 6 and 240)\n", beats, g.tempo() );
            ++failures;
        }
    }

    // With MIDI clock as the source a ramp is off: the tempo stays where it was and tempo_inc is 0.
    {
        Fixture g( rate, 120.0 );
        g.transport.setClockSource( oscairn::Transport::ClockSource::MidiClock );
        g.transport.rampTempo( 240.0, 1.0, oscairn::Transport::TempoCurve::Linear );
        for( int i = 0; i < 100; ++i ) g.step( block );
        if( !near( g.tempo(), 120.0, 1e-9 ) || !near( g.inc(), 0.0, 1e-12 ) )
        {
            std::fprintf( stderr, "FAIL: a ramp under MIDI clock is %f BPM with tempo_inc %f (expected 120 and 0)\n", g.tempo(), g.inc() );
            ++failures;
        }
    }

    // A ramp started mid-song keeps the beats already played: two seconds at 120 are four beats,
    // and the first ramp block adds to them rather than starting from the last anchor.
    {
        Fixture g( rate, 120.0 );
        g.transport.setPlaying( true );
        for( int i = 0; i < 200; ++i ) g.step( block );
        g.transport.rampTempo( 240.0, 1.0, oscairn::Transport::TempoCurve::Linear );
        g.step( block );
        const double beats = (double)g.transport.current().song_pos_beats / (double)CLAP_BEATTIME_FACTOR;
        if( !near( beats, 4.0 + block / rate * 2.0, 1e-6 ) )
        {
            std::fprintf( stderr, "FAIL: a ramp started at beat 4 moved the position to %f beats\n", beats );
            ++failures;
        }
        // Once it ends it stays at the target and the beats move on at it.
        for( int i = 0; i < 200; ++i ) g.step( block );
        const double before = (double)g.transport.current().song_pos_beats / (double)CLAP_BEATTIME_FACTOR;
        g.step( block );
        const double after = (double)g.transport.current().song_pos_beats / (double)CLAP_BEATTIME_FACTOR;
        if( !near( g.tempo(), 240.0, 1e-9 ) || !near( g.inc(), 0.0, 1e-12 ) || !near( after - before, block / rate * 4.0, 1e-6 ) )
        {
            std::fprintf( stderr, "FAIL: after its end a ramp is %f BPM, tempo_inc %f, %f beats a block\n", g.tempo(), g.inc(), after - before );
            ++failures;
        }
    }

    // A ramp cut short (a new Performance's rewind, a clock source or sample rate change) lands
    // on its target instead of staying where it was cut.
    for( int cut = 0; cut < 3; ++cut )
    {
        Fixture g( rate, 120.0 );
        g.transport.setPlaying( true );
        g.transport.rampTempo( 240.0, 10.0, oscairn::Transport::TempoCurve::Linear );
        for( int i = 0; i < 100; ++i ) g.step( block );
        if( cut == 0 ) g.transport.rewind();
        if( cut == 1 ) { g.transport.setClockSource( oscairn::Transport::ClockSource::MidiClock ); g.transport.setClockSource( oscairn::Transport::ClockSource::Internal ); }
        if( cut == 2 ) g.transport.setSampleRate( 44100.0 );
        for( int i = 0; i < 10; ++i ) g.step( block );
        if( !near( g.tempo(), 240.0, 1e-9 ) || !near( g.inc(), 0.0, 1e-12 ) )
        {
            std::fprintf( stderr, "FAIL: a ramp cut short (%d) is %f BPM with tempo_inc %f (expected 240 and 0)\n", cut, g.tempo(), g.inc() );
            ++failures;
        }
    }

    if( failures )
        return 1;
    std::printf( "ok: tempo ramps glide linearly, exponentially and along an S-curve, over seconds or beats, and are off under MIDI clock\n" );
    return 0;
}