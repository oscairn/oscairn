// SPDX-License-Identifier: AGPL-3.0-or-later
//
// The FANTOM-0's message link (BmcLink.h) without the instrument: frames built here, never bytes
// from a unit. The parser: the keys' notes on and off from their own frames, MIDI from the other
// sources from MIDI words, long frames skipped, a stream split across reads, a start at every byte
// of a stream and after garbage finding its place, with Local Switch on (each key also as one MIDI
// word per zone) and off (the keys' own frames and the status frames only), and a long frame of an
// absurd length losing it. Then the reader on a pty in place of /dev/ttyGS0: raw with echo off
// once open, nothing sent back, the zones' MIDI words ignored, a key with Local Switch off read,
// what comes in its first moments dropped, a held note ended when the device ends, and no spinning
// while it is gone. With localOff: the Local Switch frames, byte for byte, written once, only
// after the device is raw with echo off, nothing else ever, and reading goes on; a device that
// cannot be made raw gets nothing. With a cold start's value: the panel's start word before
// Local Switch off, selector 2 and selector 3 after it, exactly, once, and the status frames that follow read without a log line.
//
// With OSCAIRN_BMC_CAPTURE naming a capture of a unit's link (kept off the repository), it also
// parses that from every byte offset of its first 2 KiB and prints the counts.
#include "BmcLink.h"

#include <chrono>
#include <cstdio>
#include <cstdlib>
#include <ctime>
#include <fcntl.h>
#include <fstream>
#include <iterator>
#include <poll.h>
#include <termios.h>
#include <unistd.h>
#include <vector>

using namespace oscairn::host;
using namespace std::chrono_literals;
using Bytes = std::vector<uint8_t>;
using Messages = std::vector<Bytes>;

namespace
{
    int failures = 0;
    void check( bool ok, const std::string& what ) { if( !ok ) { std::fprintf( stderr, "FAIL: %s\n", what.c_str() ); ++failures; } }

    Bytes shortFrame( uint8_t kind, uint8_t from, uint8_t to, Bytes payload )
    {
        Bytes f{ uint8_t( kind << 1 ), from, to, 0, 0, 0, 0, 0, 0, 0, 0, uint8_t( payload.size() ) };
        std::copy( payload.begin(), payload.end(), f.begin() + 4 );
        return f;
    }
    // A key as the keyboard sends it: with Local Switch on, the note Roland's engine plays for it
    // in each of `zones` zones (a MIDI word each, on the zone's channel), then the key's own frame;
    // with it off (zones 0), the key's own frame alone.
    Bytes key( bool on, uint8_t note, uint8_t velocity, int zones = 3 )
    {
        Bytes all;
        for( int z = 0; z < zones; ++z )
        {
            auto f = shortFrame( 3, 0x02, 0x61, { uint8_t( on ? 0x29 : 0x28 ), uint8_t( ( on ? 0x90 : 0x80 ) | z ), note, velocity } );
            f[8] = note; // a stale byte past the count, as a unit leaves there
            all.insert( all.end(), f.begin(), f.end() );
        }
        const auto own = shortFrame( 6, 0x02, 0x60, { uint8_t( on ? 0x88 : 0x87 ), note, 0, velocity } );
        all.insert( all.end(), own.begin(), own.end() );
        return all;
    }
    Bytes longFrame( uint32_t length, uint8_t fill = 0 )
    {
        Bytes f{ 9 << 1 | 1, 0xE1, 0x60, 9, 0x10, 0x20, 0x30, 0x40, 0, 0, 0, 0, uint8_t( length ), uint8_t( length >> 8 ), uint8_t( length >> 16 ), uint8_t( length >> 24 ) };
        f.resize( 16 + length, fill );
        for( uint32_t i = 0; i < length; ++i ) f[16 + i] = uint8_t( fill + i * 7 ); // payload that is not all one byte
        return f;
    }
    Bytes join( std::initializer_list<Bytes> parts ) { Bytes all; for( const auto& p : parts ) all.insert( all.end(), p.begin(), p.end() ); return all; }

    // The MIDI messages a parser finds in `stream`, fed `chunk` bytes at a time, as the reader takes
    // them: the keys from their own frames, other sources from MIDI words.
    Messages midi( const Bytes& stream, size_t chunk = 4096, BmcLinkParser* keep = nullptr )
    {
        BmcLinkParser local;
        auto& parser = keep ? *keep : local;
        Messages out;
        for( size_t at = 0; at < stream.size(); at += chunk )
            parser.feed( stream.data() + at, std::min( chunk, stream.size() - at ), [&]( const BmcFrame& f ) {
                uint8_t m[3];
                if( const auto n = f.from() == 0x02 ? bmcKey( f, m ) : bmcMidi( f, m ) ) out.emplace_back( m, m + n );
            } );
        return out;
    }
    bool endsWith( const Messages& all, const Messages& tail ) { return tail.size() <= all.size() && std::equal( tail.begin(), tail.end(), all.end() - tail.size() ); }

    // Starting at every byte of `stream`: whatever is found is the stream's own tail, never a place
    // lost; the most messages missed from a start inside the first frame.
    bool everyStart( const Bytes& stream, const Messages& played, size_t& worst )
    {
        bool tails = true;
        worst = 0;
        for( size_t start = 0; start < stream.size(); ++start )
        {
            BmcLinkParser q;
            const auto found = midi( Bytes( stream.begin() + long( start ), stream.end() ), 7, &q );
            tails = tails && endsWith( played, found ) && q.stats().lost == 0;
            if( start < 12 ) worst = std::max( worst, played.size() - found.size() );
        }
        return tails;
    }

    void parser()
    {
        const Messages played{ { 0x90, 60, 100 }, { 0x80, 60, 40 }, { 0x90, 64, 1 }, { 0x80, 64, 127 } };
        const auto stream = join( { key( true, 60, 100 ), longFrame( 112 ), key( false, 60, 40 ), longFrame( 3000, 0x80 ), key( true, 64, 1 ), longFrame( 0 ), key( false, 64, 127 ) } );
        BmcLinkParser p;
        check( midi( stream, 4096, &p ) == played, "Local Switch on: one note per key, with release velocity, from its own frame; the zones' words and long frames passed over" );
        check( p.stats().frames == 19 && p.stats().skipped == 0 && p.stats().lost == 0, "every frame counted, nothing skipped from the start" );
        check( midi( stream, 1 ) == played && midi( stream, 5 ) == played && midi( stream, 13 ) == played, "frames split across reads join up" );
        size_t worst = 0;
        check( everyStart( stream, played, worst ), "started at any byte, only the stream's own messages come out" );
        check( worst <= 1, "started inside the first frame, at most that key is lost" );

        // Local Switch off: no MIDI word at all, only the keys' own frames and the status frames.
        const auto quiet = join( { longFrame( 112 ), key( true, 60, 100, 0 ), longFrame( 112 ), key( false, 60, 40, 0 ), longFrame( 112 ), key( true, 64, 1, 0 ), key( false, 64, 127, 0 ), longFrame( 112 ) } );
        BmcLinkParser o;
        check( midi( quiet, 4096, &o ) == played && o.stats().skipped == 0 && o.stats().lost == 0, "Local Switch off: the same notes" );
        check( everyStart( quiet, played, worst ) && worst <= 1, "and started at any byte, the place found on the keys' and status frames alone" );

        Bytes garbage{ 0x06, 0x02, 0x61, 0x00, 0x29, 0x91 }; // a frame's start, cut off
        for( int i = 0; i < 300; ++i ) garbage.push_back( uint8_t( i * 37 + 11 ) );
        BmcLinkParser g;
        check( midi( join( { garbage, stream } ), 64, &g ) == played, "garbage before the stream is skipped" );
        check( g.stats().skipped == garbage.size(), "and counted" );

        // A long frame of an absurd length loses the place; the next key finds it again.
        Bytes absurd = longFrame( 0 );
        absurd[12] = absurd[13] = absurd[14] = absurd[15] = 0xFF;
        BmcLinkParser a;
        check( midi( join( { key( true, 60, 100 ), absurd, key( false, 60, 40 ), key( true, 64, 1 ) } ), 4096, &a ) == Messages{ { 0x90, 60, 100 }, { 0x80, 60, 40 }, { 0x90, 64, 1 } },
               "an absurd length is not followed" );
        check( a.stats().lost == 1, "it loses the place once" );

        uint8_t m[3];
        BmcFrame f;
        const auto word = shortFrame( 3, 0x81, 0x61, { 0x0B, 0xB0, 7, 99 } );
        std::copy( word.begin(), word.end(), f.raw.begin() ); f.length = 4;
        check( bmcMidi( f, m ) == 3 && m[0] == 0xB0 && m[1] == 7 && m[2] == 99, "a control change" );
        f.raw[4] = 0x0C; f.raw[5] = 0xC2; check( bmcMidi( f, m ) == 2 && m[0] == 0xC2 && m[1] == 7, "a program change: one data byte" );
        f.raw[4] = 0x0E; f.raw[5] = 0xE0; check( bmcMidi( f, m ) == 3, "a pitch bend" );
        f.raw[4] = 0x09; f.raw[5] = 0xB0; check( bmcMidi( f, m ) == 0, "a code index that disagrees with the status is not MIDI" );
        f.raw[0] = 6 << 1; f.raw[4] = 0x0B; check( bmcMidi( f, m ) == 0, "a panel word is not MIDI" );
        f.raw[1] = 0x02; f.raw[4] = 0x88; f.raw[5] = 70; f.raw[6] = 0; f.raw[7] = 33;
        check( bmcKey( f, m ) == 3 && m[0] == 0x90 && m[1] == 70 && m[2] == 33, "a key's own frame: note on, channel 1" );
        f.raw[4] = 0x87; check( bmcKey( f, m ) == 3 && m[0] == 0x80 && m[2] == 33, "and off, with its release velocity" );
        f.raw[1] = 0x75; check( bmcKey( f, m ) == 0, "a panel word from elsewhere is no key" );
    }

    // Every frame in a unit's capture: the keys from their own frames, and the place, from offset `start`.
    void capture( const char* path )
    {
        std::ifstream file( path, std::ios::binary );
        const Bytes all{ std::istreambuf_iterator<char>( file ), {} };
        check( !all.empty(), "the capture reads" );
        auto run = [&]( size_t start, BmcLinkParser& p, size_t& keys ) {
            Messages out;
            keys = 0;
            p.feed( all.data() + start, all.size() - start, [&]( const BmcFrame& f ) {
                uint8_t m[3];
                if( const auto n = bmcKey( f, m ) ) { out.emplace_back( m, m + n ); ++keys; }
            } );
            return out;
        };
        BmcLinkParser first;
        size_t keys = 0;
        const auto played = run( 0, first, keys );
        std::printf( "capture: %zu bytes, %llu frames, %zu notes from the keys' own frames, %llu bytes skipped, %llu places lost\n", all.size(),
                     (unsigned long long)first.stats().frames, keys, (unsigned long long)first.stats().skipped, (unsigned long long)first.stats().lost );
        check( keys == 122 && first.stats().skipped == 0 && first.stats().lost == 0, "the capture: 122 notes from the keys, nothing skipped, the place never lost" );
        // Where each key's own frame starts, walking the headers from offset 0 (where the place is known).
        std::vector<size_t> at;
        for( size_t i = 0; i + 12 <= all.size(); )
        {
            if( all[i] & 1 ) { i += 16 + ( size_t( all[i + 12] ) | size_t( all[i + 13] ) << 8 | size_t( all[i + 14] ) << 16 | size_t( all[i + 15] ) << 24 ); continue; }
            if( all[i] == 6 << 1 && all[i + 1] == 0x02 && all[i + 11] == 4 && ( all[i + 4] == 0x88 || all[i + 4] == 0x87 ) ) at.push_back( i );
            i += 12;
        }
        check( at.size() == played.size(), "the walk finds every key's frame" );
        bool exact = true; uint64_t lost = 0, skipped = 0;
        for( size_t start = 1; start < std::min<size_t>( 2048, all.size() ); ++start )
        {
            BmcLinkParser p;
            size_t k = 0;
            const auto found = run( start, p, k );
            const auto after = size_t( at.end() - std::lower_bound( at.begin(), at.end(), start ) );
            exact = exact && found.size() == after && endsWith( played, found );
            lost += p.stats().lost;
            skipped = std::max<uint64_t>( skipped, p.stats().skipped );
        }
        std::printf( "capture from offsets 1 to 2047: the most bytes skipped %llu, places lost %llu, every key whose frame starts at or after the offset found and nothing else: %s\n",
                     (unsigned long long)skipped, (unsigned long long)lost, exact ? "yes" : "no" );
        check( exact && lost == 0, "the capture from any of its first 2 KiB of offsets gives exactly its own messages from there" );
    }

    void reader()
    {
        const int master = ::posix_openpt( O_RDWR | O_NOCTTY );
        check( master >= 0 && ::grantpt( master ) == 0 && ::unlockpt( master ) == 0, "a pty" );
        const std::string path = ::ptsname( master );
        std::mutex lock;
        Messages heard; std::vector<size_t> inputs; std::vector<std::string> logged;
        auto wait = [&]( auto done ) { for( auto until = std::chrono::steady_clock::now() + 3s; std::chrono::steady_clock::now() < until; std::this_thread::sleep_for( 5ms ) ) { std::lock_guard l( lock ); if( done() ) return true; } return false; };
        auto put = [&]( const Bytes& b ) { check( ::write( master, b.data(), b.size() ) == ssize_t( b.size() ), "write to the pty" ); };
        auto quietMaster = [&] { pollfd p{ master, POLLIN, 0 }; return ::poll( &p, 1, 100 ) == 0; };
        std::chrono::steady_clock::time_point stopping;
        {
            BmcLinkReader reader( path, [&]( size_t input, const uint8_t* b, size_t n ) { std::lock_guard l( lock ); heard.emplace_back( b, b + n ); inputs.push_back( input ); },
                                  [&]( const std::string& line ) { std::lock_guard l( lock ); logged.push_back( line ); }, 300ms );
            check( wait( [&] { return reader.stats().opened == 1; } ), "the reader opens the device" );
            termios t{};
            check( ::tcgetattr( master, &t ) == 0 && !( t.c_lflag & ( ECHO | ECHOE | ECHOK | ECHONL | ICANON ) ) && !( t.c_iflag & ( IXON | IXOFF ) ), "raw, with echo and flow control off, once open" );
            put( key( true, 50, 90 ) ); // queued before it settled: stale
            check( wait( [&] { return reader.stats().stale == 1; } ) && heard.empty(), "a key in its first moments is dropped" );
            std::this_thread::sleep_for( 400ms );
            put( join( { longFrame( 112 ), key( true, 60, 100 ), longFrame( 112 ), key( false, 60, 40 ), key( true, 62, 70 ), shortFrame( 3, 0x81, 0x61, { 0x0B, 0xB1, 64, 127 } ) } ) );
            check( wait( [&] { return heard.size() == 4; } ), "then each key is one message, the zones' words ignored" );
            put( join( { key( true, 65, 80, 0 ), key( false, 65, 30, 0 ) } ) ); // Local Switch off
            check( wait( [&] { return heard.size() == 6; } ), "a key with Local Switch off is read too" );
            {
                std::lock_guard l( lock );
                check( heard == Messages{ { 0x90, 60, 100 }, { 0x80, 60, 40 }, { 0x90, 62, 70 }, { 0xB1, 64, 127 }, { 0x90, 65, 80 }, { 0x80, 65, 30 } } &&
                           inputs == std::vector<size_t>{ 0, 0, 0, 1, 0, 0 },
                       "the keys as FANTOM keys on channel 1, MIDI from 0x81 as its own input" );
                check( std::any_of( logged.begin(), logged.end(), []( const std::string& s ) { return s.find( "dropped 1 MIDI messages" ) != std::string::npos; } ), "the drop is logged" );
            }
            put( shortFrame( 5, 0x02, 0x60, { 1, 2 } ) );
            check( wait( [&] { return reader.stats().unknown == 1 && !logged.empty() && logged.back().find( "unknown frame: 0a 02 60 00 01 02" ) != std::string::npos; } ),
                   "an unknown frame is counted and logged with its header" );
            check( quietMaster(), "nothing is sent back to the other side" );
            check( bmcInputName( 0 ) == "FANTOM keys" && bmcInputName( 1 ) == "FANTOM MIDI 0x81", "the inputs' names" );

            ::close( master ); // the device ends
            check( wait( [&] { return heard.size() == 8; } ), "a device that ends ends the notes held" );
            {
                std::lock_guard l( lock );
                check( heard.size() == 8 && heard[6] == Bytes{ 0x80, 62, 0 } && heard[7] == Bytes{ 0xB1, 64, 0 }, "note off for the held key, sustain off for the held pedal" );
            }
            const auto cpu = double( std::clock() ) / CLOCKS_PER_SEC;
            std::this_thread::sleep_for( 1500ms );
            check( double( std::clock() ) / CLOCKS_PER_SEC - cpu < 0.2, "no spinning while the device is gone" );
            stopping = std::chrono::steady_clock::now();
        }
        check( std::chrono::steady_clock::now() - stopping < 300ms, "it stops promptly, in its pause too" );
    }

    void localSwitch()
    {
        check( Bytes( bmcLocalOff.begin(), bmcLocalOff.end() ) == Bytes{ 0x0e, 0x00, 0xef, 0x01, 0x00, 0x00, 0x00, 0xcf, 0x00, 0x00, 0x00, 0x05,
                                                                           0x10, 0x00, 0xef, 0x00, 0x01, 0x00, 0x00, 0x00, 0x0c, 0x0c, 0xff, 0x07 },
               "the Local Switch off frames, as traced" );
        const int master = ::posix_openpt( O_RDWR | O_NOCTTY );
        check( master >= 0 && ::grantpt( master ) == 0 && ::unlockpt( master ) == 0, "a pty" );
        const std::string path = ::ptsname( master );
        ::fcntl( master, F_SETFL, O_NONBLOCK );
        std::mutex lock;
        Messages heard;
        Bytes sent;
        auto drain = [&] { uint8_t b[256]; ssize_t n; while( ( n = ::read( master, b, sizeof b ) ) > 0 ) sent.insert( sent.end(), b, b + n ); };
        {
            BmcLinkReader reader( path, [&]( size_t, const uint8_t* b, size_t n ) { std::lock_guard l( lock ); heard.emplace_back( b, b + n ); }, {}, 0ms, true );
            for( auto until = std::chrono::steady_clock::now() + 3s; sent.size() < bmcLocalOff.size() && std::chrono::steady_clock::now() < until; std::this_thread::sleep_for( 5ms ) ) drain();
            termios t{};
            check( ::tcgetattr( master, &t ) == 0 && !( t.c_lflag & ( ECHO | ICANON ) ), "raw with echo off when it writes" );
            check( reader.stats().opened == 1 && sent == Bytes( bmcLocalOff.begin(), bmcLocalOff.end() ), "Local Switch off written once, exactly" );
            std::this_thread::sleep_for( 200ms );
            const auto k = key( true, 60, 100 );
            check( ::write( master, k.data(), k.size() ) == ssize_t( k.size() ), "a key" );
            for( auto until = std::chrono::steady_clock::now() + 3s; std::chrono::steady_clock::now() < until; std::this_thread::sleep_for( 5ms ) ) { std::lock_guard l( lock ); if( !heard.empty() ) break; }
            { std::lock_guard l( lock ); check( heard == Messages{ { 0x90, 60, 100 } }, "and the link is read after it" ); }
            std::this_thread::sleep_for( 200ms );
            drain();
            check( sent.size() == bmcLocalOff.size(), "and nothing else is written" );
        }
        ::close( master );

        // A device that cannot be made raw (a plain file) gets nothing written.
        char file[] = "/tmp/oscairn-bmc-link-XXXXXX";
        const int fd = ::mkstemp( file );
        ::close( fd );
        std::vector<std::string> logged;
        {
            BmcLinkReader reader( file, {}, [&]( const std::string& line ) { std::lock_guard l( lock ); logged.push_back( line ); }, 0ms, true );
            std::this_thread::sleep_for( 300ms );
        }
        std::ifstream in( file, std::ios::binary );
        check( in.peek() == std::char_traits<char>::eof() && !logged.empty() && logged[0].find( "cannot be made raw" ) != std::string::npos, "a device not made raw gets nothing" );
        ::unlink( file );
    }

    // A cold start: the panel's start word, Local Switch off, then selector 2 with its value, then selector 3, exactly and
    // once; then the status frames those start, 10 a second, read and dropped without a log line.
    void coldStart()
    {
        check( Bytes( bmcPanelStart.begin(), bmcPanelStart.end() ) == Bytes{ 0x0c, 0x00, 0x75, 0x00, 0x80, 0x30, 0x00, 0x00, 0x01, 0x00, 0x00, 0x04 }, "the panel's start word, as traced" );
        check( Bytes( bmcSelector3.begin(), bmcSelector3.end() ) == Bytes{ 0x12, 0x00, 0xe1, 0x03, 0xff, 0xff, 0x00, 0x00, 0xe8, 0x3c, 0xe9, 0x00 }, "selector 3, as traced" );
        const auto up = bmcLinuxUp( 1 );
        check( Bytes( up.begin(), up.end() ) == Bytes{ 0x12, 0x00, 0xe1, 0x02, 0x01, 0x00, 0x00, 0x00, 0x6c, 0x00, 0xc1, 0x04 }, "selector 2 with the unit's value 1, as traced" );
        const auto other = bmcLinuxUp( 0x04030201 );
        check( other[4] == 1 && other[5] == 2 && other[6] == 3 && other[7] == 4, "selector 2's value low byte first" );
        const int master = ::posix_openpt( O_RDWR | O_NOCTTY );
        check( master >= 0 && ::grantpt( master ) == 0 && ::unlockpt( master ) == 0, "a pty" );
        const std::string path = ::ptsname( master );
        ::fcntl( master, F_SETFL, O_NONBLOCK );
        std::mutex lock;
        Messages heard;
        std::vector<std::string> logged;
        Bytes sent, expected( bmcPanelStart.begin(), bmcPanelStart.end() );
        expected.insert( expected.end(), bmcLocalOff.begin(), bmcLocalOff.end() );
        expected.insert( expected.end(), up.begin(), up.end() );
        expected.insert( expected.end(), bmcSelector3.begin(), bmcSelector3.end() );
        auto drain = [&] { uint8_t b[256]; ssize_t n; while( ( n = ::read( master, b, sizeof b ) ) > 0 ) sent.insert( sent.end(), b, b + n ); };
        {
            BmcLinkReader reader( path, [&]( size_t, const uint8_t* b, size_t n ) { std::lock_guard l( lock ); heard.emplace_back( b, b + n ); },
                                  [&]( const std::string& line ) { std::lock_guard l( lock ); logged.push_back( line ); }, 0ms, true, 1u );
            for( auto until = std::chrono::steady_clock::now() + 3s; sent.size() < expected.size() && std::chrono::steady_clock::now() < until; std::this_thread::sleep_for( 5ms ) ) drain();
            check( sent == expected, "a cold open writes the panel's start word, Local Switch off, selector 2, selector 3, exactly" );
            std::this_thread::sleep_for( 200ms );
            for( int i = 0; i < 20; ++i ) // two seconds' status frames, then a key
            {
                const auto s = longFrame( 112 );
                // a pty holds about a kilobyte on macOS: wait for the reader, as the unit's slower frames would
                size_t at = 0;
                for( auto until = std::chrono::steady_clock::now() + 3s; at < s.size() && std::chrono::steady_clock::now() < until; )
                {
                    const auto n = ::write( master, s.data() + at, s.size() - at );
                    if( n > 0 ) at += size_t( n ); else std::this_thread::sleep_for( 2ms );
                }
                check( at == s.size(), "a status frame" );
            }
            const auto k = key( true, 60, 100 );
            check( ::write( master, k.data(), k.size() ) == ssize_t( k.size() ), "a key" );
            for( auto until = std::chrono::steady_clock::now() + 3s; std::chrono::steady_clock::now() < until; std::this_thread::sleep_for( 5ms ) ) { std::lock_guard l( lock ); if( !heard.empty() ) break; }
            {
                std::lock_guard l( lock );
                check( heard == Messages{ { 0x90, 60, 100 } } && reader.stats().unknown == 0 && reader.stats().frames >= 21, "the status frames are read and dropped, the key after them heard" );
                check( logged.size() == 3 && logged[0] == "cold start: the panel's start word sent" && logged[1] == "Local Switch off sent" && logged[2].find( "cold start" ) == 0 && logged[2].find( "value 1" ) != std::string::npos,
                       "a line for each step, none for the status frames" );
            }
            std::this_thread::sleep_for( 200ms );
            drain();
            check( sent.size() == expected.size(), "and nothing else is written" );
        }
        ::close( master );
    }

    // The panel's lamps: each frame byte for byte as Roland's app sends it (docs/fantom-0.md, "Lamps"),
    // a repeat sending nothing, too many too soon refused whole, and the frames through the reader to the device.
    void lamps()
    {
        auto bytes = []( uint16_t lamp, bool on ) { const auto f = bmcLamp( lamp, on ); return Bytes( f.begin(), f.end() ); };
        check( bytes( 1, true ) == Bytes{ 0x0c, 0x00, 0x75, 0x00, 0x85, 0x01, 0x48, 0x16, 0, 0, 0, 0x04 }, "lamp 1 lit: level 150, as the app's" );
        check( bytes( 1, false ) == Bytes{ 0x0c, 0x00, 0x75, 0x00, 0x85, 0x01, 0x00, 0x00, 0, 0, 0, 0x04 }, "and off" );
        check( bytes( 131, true )[5] == 0x03 && bytes( 131, true )[6] == 0x49, "a number past 127: its top bits in byte 2" );
        // A level on its own: 0-255, and the on/off form is exactly level 150 and 0.
        auto level = []( uint16_t lamp, uint8_t v ) { const auto f = bmcLamp( lamp, v ); return Bytes( f.begin(), f.end() ); };
        check( level( 1, 150 ) == bytes( 1, true ) && level( 1, 0 ) == bytes( 1, false ), "level 150 and 0 are the on and off forms, byte for byte" );
        check( level( 1, 60 )[7] == 60 && level( 1, 120 )[7] == 120, "a middle level lands in byte 3 (the level field)" );
        {
            const Bytes lo = level( 1, 60 ), hi = level( 1, 120 );
            bool onlyLevelField = lo.size() == hi.size();
            for( size_t i = 0; onlyLevelField && i < lo.size(); ++i ) if( i != 7 && lo[i] != hi[i] ) onlyLevelField = false;
            check( onlyLevelField, "two different levels' frames differ only in the level field" );
        }
        std::vector<Bytes> sent;
        bool open = true;
        BmcLamps l( [&]( const uint8_t* f, size_t n ) { if( open ) sent.emplace_back( f, f + n ); return open; }, 5 );
        check( l.set( { { 1, uint8_t( 150 ) }, { 55, uint8_t( 150 ) } } ) == 2 && sent == std::vector<Bytes>{ bytes( 1, true ), bytes( 55, true ) }, "two lamps lit: two frames" );
        check( l.set( { { 1, uint8_t( 150 ) }, { 55, uint8_t( 150 ) } } ) == 0 && sent.size() == 2, "the same level again: nothing sent" );
        check( l.set( { { 1, uint8_t( 0 ) } } ) == 1 && sent.back() == bytes( 1, false ), "one changed: only it" );
        check( l.set( { { 1, uint8_t( 0 ) } } ) == 0 && sent.size() == 3, "a repeated level sends nothing" );
        check( l.set( { { 1, uint8_t( 60 ) } } ) == 1 && sent.back() == level( 1, 60 ), "a changed level sends once, at the new level" );
        check( l.set( { { 1, uint8_t( 60 ) } } ) == 0 && sent.size() == 4, "and the new level again, nothing" );
        check( l.set( { { 2, uint8_t( 150 ) }, { 3, uint8_t( 150 ) }, { 4, uint8_t( 150 ) } } ) == -1 && sent.size() == 4, "past the rate: refused, nothing sent" );
        open = false;
        check( l.set( { { 2, uint8_t( 150 ) } } ) == 0, "the link not open: not sent" );
        open = true;
        std::this_thread::sleep_for( 250ms );
        check( l.set( { { 2, uint8_t( 150 ) } } ) == 1 && sent.back() == bytes( 2, true ), "and sent the next time, once the rate allows" );

        const int master = ::posix_openpt( O_RDWR | O_NOCTTY );
        check( master >= 0 && ::grantpt( master ) == 0 && ::unlockpt( master ) == 0, "a pty" );
        ::fcntl( master, F_SETFL, O_NONBLOCK );
        {
            BmcLinkReader reader( ::ptsname( master ), {}, {}, 0ms );
            const auto frame = bmcLamp( 55, true );
            bool ok = false;
            for( auto until = std::chrono::steady_clock::now() + 3s; !ok && std::chrono::steady_clock::now() < until; std::this_thread::sleep_for( 5ms ) ) ok = reader.send( frame.data(), frame.size() );
            check( ok, "the reader writes a frame once the device is open" );
            Bytes got;
            uint8_t b[64];
            for( auto until = std::chrono::steady_clock::now() + 1s; got.size() < frame.size() && std::chrono::steady_clock::now() < until; std::this_thread::sleep_for( 5ms ) )
                if( const auto n = ::read( master, b, sizeof b ); n > 0 ) got.insert( got.end(), b, b + n );
            check( got == Bytes( frame.begin(), frame.end() ), "and the device gets it whole" );
        }
        ::close( master );
    }

    // Hostile bytes, for a sanitizer build to watch: the unknown frames a unit logged, long frames of
    // every awkward length split at every byte, and random streams cut at random places. Nothing to
    // compare, only that the parser stays inside its buffer and every frame it hands on is whole.
    // OSCAIRN_STRESS=N runs N times as many random streams.
    void fuzz()
    {
        const Bytes unitShort{ 0x04, 0xa1, 0x60, 0x00, 0xf0, 0xf7, 0x05, 0x01, 0x00, 0x00, 0x00, 0x02 };
        Bytes unitLong{ 0x05, 0xa1, 0x60, 0x00, 0x84, 0x0c, 0xc0, 0x60, 0x6b, 0xc1, 0x00, 0x00, 0x20, 0x00, 0x00, 0x00 };
        unitLong.resize( 16 + 0x20, 0x5a );
        uint64_t frames = 0;
        auto frame = [&]( const BmcFrame& f ) { uint8_t m[3]; bmcKey( f, m ); bmcMidi( f, m ); ++frames; if( !f.isLong && f.length > 7 ) check( false, "a short frame's count fits" ); };
        auto feed = [&]( BmcLinkParser& p, const Bytes& s, size_t at ) { p.feed( s.data(), at, frame ); p.feed( s.data() + at, s.size() - at, frame ); };
        auto header = [&]( uint8_t first, uint32_t length ) {
            Bytes h = unitLong; h.resize( 16 ); h[0] = first;
            for( int i = 0; i < 4; ++i ) h[size_t( 12 + i )] = uint8_t( length >> ( 8 * i ) );
            return h;
        };
        for( const uint32_t length : { 0u, 1u, 15u, 16u, 17u, 32u, 4095u, 4096u, 4097u, 65535u, 1u << 20, ( 1u << 20 ) + 1, 1u << 31, 0xFFFFFFFFu } )
            for( const uint8_t first : { uint8_t( 0x05 ), uint8_t( 9 << 1 | 1 ) } )
            {
                // The header alone, then as much payload as fits a test, then keys: split at every byte.
                auto big = header( first, length );
                big.resize( 16 + std::min<size_t>( length, 600 ), 0x80 );
                const auto s = join( { key( true, 60, 100 ), unitShort, big, unitLong, key( false, 60, 40 ), unitShort } );
                for( size_t at = 0; at <= s.size(); ++at ) { BmcLinkParser p; feed( p, s, at ); }
            }
        uint32_t seed = 12345;
        auto next = [&] { seed = seed * 1664525u + 1013904223u; return seed >> 8; };
        const char* stress = std::getenv( "OSCAIRN_STRESS" );
        const long rounds = 5000 * std::max( 1L, stress ? std::atol( stress ) : 1L );
        BmcLinkParser p; // one parser across all of them, as a reader keeps it
        const Bytes pieces[]{ unitShort, unitLong, key( true, 64, 1 ), key( false, 64, 1, 0 ), longFrame( 112 ), header( 0x13, 4096 ), header( 0x13, 4097 ), header( 0x05, 0x20 ) };
        for( long r = 0; r < rounds; ++r )
        {
            Bytes s;
            for( int n = int( next() % 6 ); n-- > 0; )
            {
                if( next() % 3 ) { const auto& x = pieces[next() % std::size( pieces )]; s.insert( s.end(), x.begin(), x.end() ); }
                else for( int k = int( next() % 40 ); k-- > 0; ) s.push_back( uint8_t( next() ) );
                if( !s.empty() && next() % 4 == 0 ) s[next() % s.size()] ^= uint8_t( 1u << ( next() % 8 ) ); // a flipped bit
            }
            feed( p, s, s.empty() ? 0 : next() % ( s.size() + 1 ) );
            if( next() % 1000 == 0 ) p.reset();
        }
        check( frames > 0, "the fuzzed streams gave frames" );
        std::printf( "fuzz: %ld random streams, %llu frames\n", rounds, (unsigned long long)frames );
    }
}

int main()
{
    parser();
    fuzz();
    if( const char* path = std::getenv( "OSCAIRN_BMC_CAPTURE" ) ) capture( path );
    else std::printf( "OSCAIRN_BMC_CAPTURE unset: the capture check is skipped\n" );
    reader();
    localSwitch();
    coldStart();
    lamps();
    if( failures ) return 1;
    std::printf( "ok: the link's frames, their place found again, and its reader\n" );
    return 0;
}
