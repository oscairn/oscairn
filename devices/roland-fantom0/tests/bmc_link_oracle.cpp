// SPDX-License-Identifier: AGPL-3.0-or-later
//
// The C++ side of the message link's differential test (../rust/tests/differential.rs): the same bytes
// through devices/roland-fantom0/src/BmcLink.h, printed as lines the Rust test compares with its own.
// It reads the stream from stdin, so nothing here touches a device.
//
// argv[1] is the mode:
//   parse  argv[2] the chunk size (default 4096): stdin is records of a 4-byte big-endian length and that
//          many bytes of stream; each is fed in chunks of that size and every frame, key and MIDI message
//          and the parser's counts are printed, then "end".
//   frame  stdin is records of 16 header bytes and a 4-byte big-endian length: bmcKey and bmcMidi of the
//          one frame, as "key"/"midi"/"none".
//   encode stdin is lines "localoff", "panelstart", "linuxup <value>", "selector3", "lamp <lamp> <level>",
//          "lampon <lamp> <on>" or "inputname <n>": the encoded bytes in hex, or the name.
//   lamps  the first line is perSecond; then one line per call: the lamp/level pairs, then `;` and, for
//          each frame in order, whether send succeeds (1 or 0; with no `;` every send succeeds). Each
//          call's return is printed, then each frame in order: its hex if it was written, `-` if not. A line
//          "sleep <ms>" waits that long and prints nothing, so the bucket's refill runs on the real clock.
#include "BmcLink.h"

#include <chrono>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <fcntl.h>
#include <mutex>
#include <poll.h>
#include <string>
#include <termios.h>
#include <thread>
#include <unistd.h>
#include <vector>

using namespace oscairn::host;
using Bytes = std::vector<uint8_t>;
using Messages = std::vector<Bytes>;

static void hex( const uint8_t* data, size_t size )
{
    for( size_t i = 0; i < size; ++i ) std::printf( "%02x", data[i] );
}

int main( int argc, char** argv )
{
    if( argc < 2 ) { std::fprintf( stderr, "usage: %s parse|frame|encode|lamps|reader [chunk]\n", argv[0] ); return 2; }
    const std::string mode = argv[1];
    if( mode == "encode" )
    {
        char line[128];
        while( std::fgets( line, sizeof line, stdin ) )
        {
            std::string text( line );
            while( !text.empty() && ( text.back() == '\n' || text.back() == '\r' ) ) text.pop_back();
            if( text == "localoff" ) { hex( bmcLocalOff.data(), bmcLocalOff.size() ); std::printf( "\n" ); }
            else if( text == "panelstart" ) { hex( bmcPanelStart.data(), bmcPanelStart.size() ); std::printf( "\n" ); }
            else if( text == "selector3" ) { hex( bmcSelector3.data(), bmcSelector3.size() ); std::printf( "\n" ); }
            else if( text.rfind( "linuxup ", 0 ) == 0 ) { const auto f = bmcLinuxUp( uint32_t( std::strtoul( text.c_str() + 8, nullptr, 0 ) ) ); hex( f.data(), f.size() ); std::printf( "\n" ); }
            else if( text.rfind( "lamp ", 0 ) == 0 ) { const auto f = bmcLamp( uint16_t( std::strtoul( text.c_str() + 5, nullptr, 0 ) ), uint8_t( std::strtoul( std::strchr( text.c_str() + 5, ' ' ) + 1, nullptr, 0 ) ) ); hex( f.data(), f.size() ); std::printf( "\n" ); }
            else if( text.rfind( "lampon ", 0 ) == 0 ) { const auto f = bmcLamp( uint16_t( std::strtoul( text.c_str() + 7, nullptr, 0 ) ), std::strtoul( std::strchr( text.c_str() + 7, ' ' ) + 1, nullptr, 0 ) != 0 ); hex( f.data(), f.size() ); std::printf( "\n" ); }
            else if( text.rfind( "inputname ", 0 ) == 0 ) { std::printf( "%s\n", bmcInputName( size_t( std::strtoul( text.c_str() + 10, nullptr, 0 ) ) ).c_str() ); }
            else { std::fprintf( stderr, "oracle: unknown line: %s\n", text.c_str() ); return 3; }
        }
        return 0;
    }
    if( mode == "lamps" )
    {
        // BmcLamps (BmcLink.h) as a program. Every call is made at once, so the C++ steady_clock's
        // refill stays far below one token (perSecond is at most 200 in the script): the Rust side is
        // given the same near-zero time steps.
        char line[256];
        if( !std::fgets( line, sizeof line, stdin ) ) return 4;
        std::vector<bool> ok;
        std::vector<std::string> frames;
        BmcLamps lamps( [&]( const uint8_t* frame, size_t size ) {
            const bool write = ok.empty() ? true : ok.front();
            if( !ok.empty() ) ok.erase( ok.begin() );
            std::string text;
            if( write )
            {
                static const char digits[] = "0123456789abcdef";
                for( size_t i = 0; i < size; ++i ) { text.push_back( digits[frame[i] >> 4] ); text.push_back( digits[frame[i] & 0x0F] ); }
            }
            else text = "-";
            frames.push_back( std::move( text ) );
            return write;
        }, std::strtod( line, nullptr ) );
        while( std::fgets( line, sizeof line, stdin ) )
        {
            std::string text( line );
            while( !text.empty() && ( text.back() == '\n' || text.back() == '\r' ) ) text.pop_back();
            if( text.rfind( "sleep ", 0 ) == 0 ) { std::this_thread::sleep_for( std::chrono::milliseconds( std::strtoul( text.c_str() + 6, nullptr, 0 ) ) ); continue; }
            ok.clear();
            frames.clear();
            const auto semi = text.find( ';' );
            if( semi != std::string::npos )
                for( size_t at = semi + 1; at < text.size(); )
                {
                    while( at < text.size() && text[at] == ' ' ) ++at;
                    if( at < text.size() ) ok.push_back( text[at] == '1' );
                    while( at < text.size() && text[at] != ' ' ) ++at;
                }
            const std::string pairs = text.substr( 0, semi );
            std::vector<std::pair<uint16_t, uint8_t>> set;
            for( size_t at = 0; at < pairs.size(); )
            {
                while( at < pairs.size() && pairs[at] == ' ' ) ++at;
                if( at >= pairs.size() ) break;
                char* end = nullptr;
                const unsigned long lamp = std::strtoul( pairs.c_str() + at, &end, 0 );
                if( end == pairs.c_str() + at ) { std::fprintf( stderr, "oracle: bad lamp: %s\n", text.c_str() ); return 3; }
                at = size_t( end - pairs.c_str() );
                while( at < pairs.size() && pairs[at] == ' ' ) ++at;
                const unsigned long level = std::strtoul( pairs.c_str() + at, &end, 0 );
                if( end == pairs.c_str() + at ) { std::fprintf( stderr, "oracle: bad level: %s\n", text.c_str() ); return 3; }
                at = size_t( end - pairs.c_str() );
                set.emplace_back( uint16_t( lamp ), uint8_t( level ) );
            }
            const int sent = lamps.set( set );
            std::printf( "%d", sent );
            for( const auto& f : frames ) std::printf( " %s", f.c_str() );
            std::printf( "\n" );
        }
        return 0;
    }
    if( mode == "frame" )
    {
        for( ;; )
        {
            BmcFrame f;
            if( std::fread( f.raw.data(), 1, 16, stdin ) != 16 ) break;
            uint32_t length = 0;
            if( std::fread( &length, 1, 4, stdin ) != 4 ) return 4;
            f.length = length;
            f.isLong = ( f.raw[0] & 1 ) != 0; // as the Rust test builds its frame
            uint8_t out[3] = { 0, 0, 0 };
            if( bmcKey( f, out ) ) { std::printf( "key " ); hex( out, 3 ); std::printf( "\n" ); }
            else if( bmcMidi( f, out ) ) { std::printf( "midi " ); hex( out, 3 ); std::printf( "\n" ); }
            else std::printf( "none\n" );
        }
        return 0;
    }
    if( mode == "reader" )
    {
        // The real reader on a pty in place of /dev/ttyGS0, as tests/bmc_link_test.cpp drives it: no
        // Local Switch, no cold start, and a settle of 0 ms. stdin is records of a 4-byte big-endian
        // length and that many bytes, each written to the master as it is read. Every message the
        // callback gets (its input and its bytes in hex), the log lines and the counts are printed;
        // the log lines are those the frames produced, taken before the master is closed, so the
        // reader's own open and end lines (they carry the pty's path) are not printed.
        const int master = ::posix_openpt( O_RDWR | O_NOCTTY );
        if( master < 0 || ::grantpt( master ) != 0 || ::unlockpt( master ) != 0 ) { std::fprintf( stderr, "no pty\n" ); return 3; }
        const std::string path = ::ptsname( master );
        std::mutex lock;
        Messages heard;
        std::vector<size_t> inputs;
        std::vector<std::string> logged;
        BmcLinkReader reader( path, [&]( size_t input, const uint8_t* b, size_t n ) { std::lock_guard l( lock ); heard.emplace_back( b, b + n ); inputs.push_back( input ); },
                              [&]( const std::string& line ) { std::lock_guard l( lock ); logged.push_back( line ); }, std::chrono::milliseconds( 0 ) );
        bool opened = false;
        for( auto until = std::chrono::steady_clock::now() + std::chrono::seconds( 5 ); std::chrono::steady_clock::now() < until; std::this_thread::sleep_for( std::chrono::milliseconds( 5 ) ) )
        {
            std::lock_guard l( lock );
            if( reader.stats().opened == 1 ) { opened = true; break; }
        }
        if( !opened ) { std::fprintf( stderr, "the reader does not open the pty\n" ); return 3; }
        // The master is in canonical mode with echo on, so the slave's reads are line buffered. The
        // master is made raw with echo off too, as the C++ reader makes the slave, so what is written
        // is read at once.
        termios m{};
        if( ::tcgetattr( master, &m ) == 0 )
        {
            ::cfmakeraw( &m );
            m.c_lflag &= ~( ECHO | ECHOE | ECHOK | ECHONL | ICANON );
            ::tcsetattr( master, TCSANOW, &m );
        }
        // Its first poll with nothing waiting has passed, so its 0 ms settle is over: BmcLink.cpp's
        // `run` clears `settling_` only with a read that left nothing waiting, so what is written
        // from here is new and not dropped. What is written before that would be dropped as stale.
        std::this_thread::sleep_for( std::chrono::milliseconds( 200 ) );
        for( ;; )
        {
            uint8_t size[4];
            if( std::fread( size, 1, 4, stdin ) != 4 ) break;
            const size_t n = ( size_t( size[0] ) << 24 ) | ( size_t( size[1] ) << 16 ) | ( size_t( size[2] ) << 8 ) | size[3];
            Bytes stream( n );
            if( n && std::fread( stream.data(), 1, n, stdin ) != n ) return 4;
            size_t done = 0;
            while( done < n )
            {
                const auto w = ::write( master, stream.data() + done, n - done );
                if( w <= 0 ) break;
                done += size_t( w );
            }
        }
        // The counts stop changing: every frame has been read and routed (`frames` includes the status
        // and zone frames `frame` drops, and is stored after `parser_.feed` has returned).
        auto quiet = [&] { std::lock_guard l( lock ); const auto s = reader.stats(); return s.frames + s.messages + s.stale + s.unknown; };
        auto still = [&]( uint64_t& last, unsigned& same ) { const auto n = quiet(); if( n == last ) { if( ++same >= 40 ) return true; } else { same = 0; last = n; } return false; };
        uint64_t last = quiet();
        unsigned same = 0;
        for( auto until = std::chrono::steady_clock::now() + std::chrono::seconds( 5 ); std::chrono::steady_clock::now() < until; std::this_thread::sleep_for( std::chrono::milliseconds( 5 ) ) )
            if( still( last, same ) ) break;
        std::vector<std::string> lines;
        {
            std::lock_guard l( lock );
            lines = logged;
        }
        ::close( master ); // the device ends: the notes and the pedal passed on are ended
        last = quiet();
        same = 0;
        for( auto until = std::chrono::steady_clock::now() + std::chrono::seconds( 5 ); std::chrono::steady_clock::now() < until; std::this_thread::sleep_for( std::chrono::milliseconds( 5 ) ) )
            if( still( last, same ) ) break;
        std::lock_guard l( lock );
        for( size_t i = 0; i < heard.size(); ++i )
        {
            std::printf( "message %zu ", inputs[i] );
            hex( heard[i].data(), heard[i].size() );
            std::printf( "\n" );
        }
        for( const auto& line : lines ) std::printf( "log %s\n", line.c_str() );
        const auto s = reader.stats();
        std::printf( "counts %llu %llu %llu\n", (unsigned long long)s.messages, (unsigned long long)s.stale, (unsigned long long)s.unknown );
        return 0;
    }
    const size_t chunk = argc > 2 ? size_t( std::strtoul( argv[2], nullptr, 0 ) ) : 4096;
    for( ;; )
    {
        uint8_t size[4];
        if( std::fread( size, 1, 4, stdin ) != 4 ) break;
        const size_t n = ( size_t( size[0] ) << 24 ) | ( size_t( size[1] ) << 16 ) | ( size_t( size[2] ) << 8 ) | size[3];
        Bytes stream( n );
        if( n && std::fread( stream.data(), 1, n, stdin ) != n ) return 4;
        BmcLinkParser parser;
        for( size_t at = 0; at < stream.size(); at += chunk )
            parser.feed( stream.data() + at, std::min( chunk, stream.size() - at ), []( const BmcFrame& f ) {
                std::printf( "frame %d %u %u %u %u ", f.isLong ? 1 : 0, unsigned( f.kind() ), unsigned( f.from() ), unsigned( f.to() ), f.length );
                hex( f.raw.data(), f.isLong ? 16 : 12 );
                std::printf( "\n" );
                uint8_t out[3] = { 0, 0, 0 };
                if( bmcKey( f, out ) ) { std::printf( "key " ); hex( out, 3 ); std::printf( "\n" ); }
                if( bmcMidi( f, out ) ) { std::printf( "midi " ); hex( out, 3 ); std::printf( "\n" ); }
            } );
        const auto& s = parser.stats();
        std::printf( "stats %llu %llu %llu\n", (unsigned long long)s.frames, (unsigned long long)s.skipped, (unsigned long long)s.lost );
        std::printf( "end\n" );
    }
    return 0;
}