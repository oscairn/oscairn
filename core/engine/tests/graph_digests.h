// SPDX-License-Identifier: AGPL-3.0-or-later
// The graph differentials' recorded answers (RFC 0049 step 1): FNV-1a over each stretch of steps, one 64-bit digest a
// line in core/engine/tests/graph-vectors/<test>.digests. `record FILE` writes them; `FILE` replays and compares.
// Fields are folded one by one at their own width, never as structs (padding), so every platform folds the same bytes.
#pragma once

#include "oscairn/note_zone.h"

#include <cinttypes>
#include <cstdio>
#include <cstring>
#include <string>
#include <type_traits>
#include <vector>

struct Digests
{
    static constexpr uint64_t basis = 0xcbf29ce484222325ull;
    uint64_t hash = basis;
    std::vector<uint64_t> lines;

    void bytes( const void* p, size_t n ) { for( size_t i = 0; i < n; ++i ) { hash ^= static_cast<const uint8_t*>( p )[i]; hash *= 0x100000001b3ull; } }
    template<class T> void add( T v )
    {
        static_assert( std::is_arithmetic_v<T> );
        if constexpr( std::is_same_v<T, bool> ) add( uint8_t( v ) );
        else
        {
            uint8_t b[sizeof v];
            std::memcpy( b, &v, sizeof v );
            bytes( b, sizeof v ); // little-endian on every target the suite runs on
        }
    }
    void zones( const void* data, uint32_t count )
    {
        add( count );
        for( uint32_t i = 0; i < count; ++i )
        {
            const auto& z = static_cast<const oscairn::NoteZone*>( data )[i];
            add( z.lowKey ); add( z.highKey ); add( z.lowVelocity ); add( z.highVelocity ); add( z.channels ); add( z.transpose ); add( z.curve );
            add( z.fixedVelocity ); add( z.sources ); add( z.maxNotes ); add( z.part ); add( z.reserve ); add( z.priority ); add( z.pedals ); add( z.functions );
        }
    }
    void end() { lines.push_back( hash ); hash = basis; }

    // Records into `path`, or compares with it: 0 when equal (or written), 1 otherwise.
    int finish( bool record, const char* path, const char* test ) const
    {
        if( record )
        {
            FILE* f = std::fopen( path, "w" );
            if( !f ) { std::fprintf( stderr, "%s: cannot write %s\n", test, path ); return 1; }
            for( const auto h : lines ) std::fprintf( f, "%016" PRIx64 "\n", h );
            const bool ok = std::fclose( f ) == 0;
            std::printf( "%s: recorded %zu digests\n", test, lines.size() );
            return ok ? 0 : 1;
        }
        FILE* f = std::fopen( path, "r" );
        if( !f ) { std::fprintf( stderr, "%s: cannot read %s\n", test, path ); return 1; }
        std::vector<uint64_t> recorded;
        for( uint64_t h; std::fscanf( f, "%" SCNx64, &h ) == 1; ) recorded.push_back( h );
        std::fclose( f );
        size_t differ = 0;
        for( size_t i = 0; i < lines.size() && i < recorded.size(); ++i )
            if( lines[i] != recorded[i] && ++differ <= 3 ) std::fprintf( stderr, "%s: stretch %zu differs from the recorded answers\n", test, i );
        if( lines.size() != recorded.size() ) std::fprintf( stderr, "%s: %zu stretches, %zu recorded\n", test, lines.size(), recorded.size() );
        if( differ ) std::fprintf( stderr, "%s: %zu of %zu stretches differ\n", test, differ, lines.size() );
        return differ || lines.size() != recorded.size() ? 1 : 0;
    }
};

// The digests' arguments: [record] FILE, then the rest (first index in *rest).
inline bool digestArgs( int argc, char** argv, bool& record, const char*& path, int& rest )
{
    record = argc > 2 && std::string( argv[1] ) == "record";
    if( argc < 2 + int( record ) ) return false;
    path = argv[1 + int( record )];
    rest = 2 + int( record );
    return true;
}
