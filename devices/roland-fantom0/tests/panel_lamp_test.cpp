// SPDX-License-Identifier: AGPL-3.0-or-later
//
// The engine's panel.lamps at the device (issue 345, item 3): DeviceReaders.h's panelLamps for the
// FANTOM, through a real keyboard reader (BmcLink.h) on a pty in place of /dev/ttyGS0, resolved by
// the panel map. A lamp's on/off is the app's level 150 and 0, byte for byte as before; a level
// 0-255 lands in the frame's level field unchanged; a control with colored lamps (a pad's red,
// green and blue, its map entry's `lamps`) set by a color turns into those three lamps' levels; and
// a control the map has no lamp for is reported unknown and nothing is sent.
#include "oscairn/control.h"
#include "DeviceReaders.h"
#include "BmcLink.h"

#include <chrono>
#include <cstdio>
#include <cstdint>
#include <fcntl.h>
#include <string>
#include <termios.h>
#include <thread>
#include <unistd.h>
#include <vector>

int main( int argc, char** argv )
{
    if( argc < 2 ) { std::fprintf( stderr, "usage: %s panel-map.json\n", argv[0] ); return 2; }
    int failures = 0;
    auto check = [&]( bool ok, const char* what ) { if( !ok ) { std::fprintf( stderr, "FAIL: %s\n", what ); ++failures; } };
    using Bytes = std::vector<uint8_t>;
    auto frame = []( uint16_t lamp, uint8_t level ) { const auto f = oscairn::host::bmcLamp( lamp, level ); return Bytes( f.begin(), f.end() ); };

    // A pty in place of /dev/ttyGS0; the lamp frames go to its slave side, read back from the master.
    const int master = ::posix_openpt( O_RDWR | O_NOCTTY );
    check( master >= 0 && ::grantpt( master ) == 0 && ::unlockpt( master ) == 0, "a pty" );
    const std::string path = ::ptsname( master );
    ::fcntl( master, F_SETFL, O_NONBLOCK );
    Bytes sent;
    auto drain = [&] { uint8_t b[64]; ssize_t n; while( ( n = ::read( master, b, sizeof b ) ) > 0 ) sent.insert( sent.end(), b, b + n ); };
    {
        auto keyboard = oscairn::host::openKeyboard( path, []( size_t, const uint8_t*, size_t ) {}, false );
        check( bool( keyboard ), "a keyboard reader opens" );
        // Until the reader has opened the device and made it raw (then its link is live and a lamp
        // frame is written through); nothing is written on a plain open, so this is the wait.
        for( auto until = std::chrono::steady_clock::now() + std::chrono::seconds(5); std::chrono::steady_clock::now() < until; std::this_thread::sleep_for( std::chrono::milliseconds(5) ) )
        {
            drain();
            termios t{};
            if( ::tcgetattr( master, &t ) == 0 && !( t.c_lflag & ( ECHO | ICANON ) ) ) break;
        }
        termios raw{};
        if( !( ::tcgetattr( master, &raw ) == 0 && !( raw.c_lflag & ( ECHO | ICANON ) ) ) ) check( false, "the reader made the device raw" );
        auto setLamps = oscairn::host::panelLamps( argv[1], *keyboard );
        auto ask = [&]( const std::vector<oscairn::Control::Lamp>& set ) {
            sent.clear();
            drain(); // whatever a previous call left over
            const auto r = setLamps( set ); // writes the frames through the link, on this thread
            drain();
            return r;
        };
        // on/off is the app's level 150 and 0, byte for byte as before.
        oscairn::Control::Lamps r = ask( { oscairn::Control::Lamp{ "button:1", {}, true } } );
        check( sent == frame( 82, 150 ), "a lamp lit is level 150, the app's, byte for byte" );
        r = ask( { oscairn::Control::Lamp{ "button:1", {}, false } } );
        check( sent == frame( 82, 0 ), "a lamp off is level 0, byte for byte" );
        // A level 0-255 lands unchanged in the frame's level field.
        const auto b = frame( 82, 60 );
        check( ask( { oscairn::Control::Lamp{ "button:1", {}, false, 60 } } ).sent == 1 && sent == b && b[7] == 60 && b[0] == 0x0c, "a level reaches the device message unchanged" );
        check( ask( { oscairn::Control::Lamp{ "button:1", {}, false, 60 } } ).sent == 0 && sent.empty(), "the same level again: nothing sent" );
        // A control's color turns into its colored lamps' levels (this map's pad:1 is red 84, green 100, blue 116).
        oscairn::Control::Lamp pad;
        pad.control = "pad:1";
        pad.color = std::array<uint8_t,3>{ 10, 20, 30 };
        const auto red = frame( 84, 10 ), green = frame( 100, 20 ), blue = frame( 116, 30 );
        Bytes rgb = red; rgb.insert( rgb.end(), green.begin(), green.end() ); rgb.insert( rgb.end(), blue.begin(), blue.end() );
        check( ask( { pad } ).sent == 3 && sent == rgb, "a pad's color sets its three lamps' levels" );
        check( ask( { pad } ).sent == 0 && sent.empty(), "the same color again: nothing sent" );
        // An unknown control is reported unknown and nothing is sent.
        const auto u = ask( { oscairn::Control::Lamp{ "nope", {}, true } } );
        check( u.unknown.size() == 1 && u.unknown[0] == "nope" && sent.empty(), "a control the map has no lamp for is unknown, nothing sent" );
    }
    ::close( master );
    if( failures )
    {
        std::fprintf( stderr, "%d check(s) failed\n", failures );
        return 1;
    }
    std::printf( "ok: a control set's lamps at the device: on/off, level, a pad's color and unknown\n" );
    return 0;
}
