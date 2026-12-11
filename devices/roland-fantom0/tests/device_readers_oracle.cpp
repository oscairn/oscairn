// SPDX-License-Identifier: AGPL-3.0-or-later
//
// The C++ side of the device readers' differential test (../rust/tests/device_readers.rs): the logic
// devices/roland-fantom0/src/DeviceReaders.cpp still runs, printed as lines the Rust test compares with
// its own. Nothing here touches a real device: the keyboard reader is opened on a pty in place of
// /dev/ttyGS0, as tests/panel_lamp_test.cpp does, and the map is the shipped file.
//
// argv[1] is the mode:
//   inputs  keyboardInputs(), one line per input: "input <name> <key>".
//   lamps   argv[2] the panel map file; stdin is lamp-set records (below); for each, one line:
//           "call <sent> <unknown-count> <unknown...> frames <hex bytes written>".
//           A record is a line "<M>" then M lines "<control> <has_number> <number> <on> <has_level>
//           <level> <has_color> <r> <g> <b>", each field separated by a space; <control> has no spaces.
#include "oscairn/control.h"
#include "DeviceReaders.h"

#include <chrono>
#include <cstdint>
#include <cstdio>
#include <fcntl.h>
#include <string>
#include <termios.h>
#include <thread>
#include <unistd.h>
#include <vector>

using namespace oscairn;

namespace
{
    int inputsMode()
    {
        for(const auto& k : host::keyboardInputs()) std::printf("input %s %s\n", k.name.c_str(), k.key.c_str());
        return 0;
    }

    // The pty in place of /dev/ttyGS0; the lamp frames go to its slave side, read back from the master.
    int lampsMode(const char* map)
    {
        const int master = ::posix_openpt( O_RDWR | O_NOCTTY );
        if( master < 0 || ::grantpt( master ) != 0 || ::unlockpt( master ) != 0 ) { std::fprintf( stderr, "a pty\n" ); return 2; }
        const std::string path = ::ptsname( master );
        ::fcntl( master, F_SETFL, O_NONBLOCK );
        std::vector<uint8_t> sent;
        auto drain = [&] { uint8_t b[64]; ssize_t n; while( ( n = ::read( master, b, sizeof b ) ) > 0 ) sent.insert( sent.end(), b, b + n ); };
        auto keyboard = host::openKeyboard( path, []( size_t, const uint8_t*, size_t ) {}, false );
        if( !keyboard ) { std::fprintf( stderr, "a keyboard reader opens\n" ); return 2; }
        // Until the reader has opened the device and made it raw (then its link is live and a lamp
        // frame is written through); nothing is written on a plain open, so this is the wait.
        for( auto until = std::chrono::steady_clock::now() + std::chrono::seconds( 5 ); std::chrono::steady_clock::now() < until; std::this_thread::sleep_for( std::chrono::milliseconds( 5 ) ) )
        {
            drain();
            termios t{};
            if( ::tcgetattr( master, &t ) == 0 && !( t.c_lflag & ( ECHO | ICANON ) ) ) break;
        }
        auto setLamps = host::panelLamps( map, *keyboard );
        int calls;
        if( std::scanf( "%d", &calls ) != 1 ) { std::fprintf( stderr, "the call count\n" ); return 2; }
        for( int c = 0; c < calls; ++c )
        {
            int m;
            if( std::scanf( "%d", &m ) != 1 ) { std::fprintf( stderr, "a call's lamp count\n" ); return 2; }
            std::vector<Control::Lamp> set;
            for( int i = 0; i < m; ++i )
            {
                char control[256];
                int hasNumber = 0, on = 0, hasLevel = 0, hasColor = 0;
                unsigned number = 0, level = 0, r = 0, g = 0, b = 0;
                if( std::scanf( "%255s %d %u %d %d %u %d %u %u %u", control, &hasNumber, &number, &on, &hasLevel, &level, &hasColor, &r, &g, &b ) != 10 )
                { std::fprintf( stderr, "a lamp\n" ); return 2; }
                Control::Lamp l;
                l.control = ( control[0] == '\x01' && control[1] == '\0' ) ? std::string() : std::string( control );
                if( hasNumber ) l.number = uint16_t( number );
                l.on = on != 0;
                if( hasLevel ) l.level = uint8_t( level );
                if( hasColor ) l.color = std::array<uint8_t, 3>{ uint8_t( r ), uint8_t( g ), uint8_t( b ) };
                set.push_back( std::move( l ) );
            }
            sent.clear();
            drain(); // whatever a previous call left over
            const auto res = setLamps( set ); // writes the frames through the link, on this thread
            drain();
            std::printf( "call %u %zu", res.sent, res.unknown.size() );
            for( const auto& u : res.unknown ) std::printf( " %s", u.c_str() );
            std::printf( " frames" );
            for( const auto byte : sent ) std::printf( "%02x", byte );
            std::printf( "\n" );
        }
        ::close( master );
        return 0;
    }
}

int main( int argc, char** argv )
{
    if( argc < 2 ) { std::fprintf( stderr, "usage: %s inputs | lamps <panel map>\n", argv[0] ); return 2; }
    const std::string mode = argv[1];
    if( mode == "inputs" ) return inputsMode();
    if( mode == "lamps" && argc >= 3 ) return lampsMode( argv[2] );
    std::fprintf( stderr, "oracle: unknown mode or missing map: %s\n", mode.c_str() );
    return 2;
}