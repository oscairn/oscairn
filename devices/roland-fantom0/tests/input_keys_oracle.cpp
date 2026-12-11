// SPDX-License-Identifier: AGPL-3.0-or-later
//
// The C++ side of the gpio keys' differential test (../rust/tests/input_keys.rs): the same byte
// stream through devices/roland-fantom0/src/InputKeys.cpp, printed as lines the Rust test compares
// with its own. It reads records from stdin, so nothing here touches a device.
//
// stdin is records of a 4-byte big-endian length and that many bytes of stream. The stream is fed
// to InputKeys in chunks of argv[1] bytes (default 4096) through a pipe, as evdev gives it; every
// control InputKeys plays is printed as "control kind value" with the value at full precision
// (%.17g), then "end". A chunk boundary that splits a record is the case the reader must join.

#include "InputKeys.h"

#include <algorithm>
#include <chrono>
#include <sys/ioctl.h>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <map>
#include <mutex>
#include <string>
#include <thread>
#include <unistd.h>
#include <vector>

using namespace oscairn::host;

int main( int argc, char** argv )
{
    const size_t chunk = argc > 1 ? size_t( std::strtoul( argv[1], nullptr, 0 ) ) : 4096;
    // The same map the C++ test uses (tests/input_keys_test.cpp): 157 write, 139 menu, 152 tempo.
    const std::map<uint16_t, std::string> keys{ { 157, "write" }, { 139, "menu" }, { 152, "tempo" } };
    std::mutex lock;
    std::vector<std::string> heard;
    for( ;; )
    {
        uint8_t size[4];
        if( std::fread( size, 1, 4, stdin ) != 4 ) break;
        const size_t n = ( size_t( size[0] ) << 24 ) | ( size_t( size[1] ) << 16 ) | ( size_t( size[2] ) << 8 ) | size[3];
        std::vector<char> stream( n );
        if( n && std::fread( stream.data(), 1, n, stdin ) != n ) return 4;
        int fds[2];
        if( ::pipe( fds ) != 0 ) { std::perror( "pipe" ); return 2; }
        {
            InputKeys reader( fds[0], keys, [&]( const std::string& control, const oscairn::ControlInput& in ) {
                std::lock_guard g( lock );
                char line[512];
                const char* kind = in.kind == oscairn::ControlInput::Kind::Switch ? "Switch" : in.kind == oscairn::ControlInput::Kind::Absolute ? "Absolute" : "Relative";
                std::snprintf( line, sizeof line, "%s %s %.17g", control.c_str(), kind, in.value );
                heard.push_back( line );
            } );
            // The stream in chunks: a record split across two chunks is joined by the reader.
            size_t at = 0;
            while( at < stream.size() )
            {
                const size_t want = std::min( chunk, stream.size() - at );
                const ssize_t put = ::write( fds[1], stream.data() + at, want );
                if( put != ssize_t( want ) ) { std::perror( "write" ); return 2; }
                at += size_t( put );
            }
            // The reader reads until the descriptor ends (not owned): closing it ends the read, and
            // the reader is joined as it leaves scope before the lines below are printed.
            ::close( fds[1] );
            // The reader is joined as it leaves scope, but it may exit at the top of its loop before the pipe is
            // drained: wait until the pipe is empty (the reader has read it all; the join then waits out its
            // handling of the last chunk), bounded at two seconds.
            for( int i = 0; i < 2000; ++i )
            {
                int pending = 0;
                if( ::ioctl( fds[0], FIONREAD, &pending ) != 0 || pending == 0 ) break;
                std::this_thread::sleep_for( std::chrono::milliseconds( 1 ) );
            }
        }
        ::close( fds[0] );
        std::lock_guard g( lock );
        for( const auto& h : heard ) std::printf( "%s\n", h.c_str() );
        std::printf( "end\n" );
        heard.clear();
    }
    return 0;
}