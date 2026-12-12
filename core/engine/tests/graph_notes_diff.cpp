// SPDX-License-Identifier: AGPL-3.0-or-later
// engine-graph-notes-diff (RFC 0049 step 1): the Rust note side (core/engine/rust/src/edit_notes.rs) against the
// answers the C++ (graph_notes_cpp.cpp, since deleted) gave on the same random edit sequences over two graphs, as a
// current graph and its replacement, recorded as digests (graph-vectors/engine-graph-notes-diff.digests; `record FILE`
// writes them again):
// note connections made, rezoned and taken apart, draining marks, nodes erased, saves put back, connections carried
// over and taken over from the other graph, taps and harmonies replaced keeping or renewing their ledgers, plans'
// holds kept past their notes, and the two graphs swapped and renewed. After every edit both graphs are folded
// whole: every list and field, zones bit for bit, each ledger's shape, and which ledgers are shared, numbered by
// first appearance across both graphs.
#include "../src/engine_core.h"
#include "../src/graph_edit.h"
#include "graph_digests.h"
#include "oscairn/note_zone.h"

extern "C" void rust_core_route_shape( const oscairn_route* route, uint32_t* ports, uint16_t* clap_ports, uint32_t* fade_frames ); // lib.rs, for this test

#include <algorithm>
#include <cmath>
#include <cstdio>
#include <deque>
#include <map>
#include <vector>

namespace
{
    uint64_t state = 0x9E3779B97F4A7C15ull;
    uint32_t draw( uint32_t n ) // one draw per statement: argument order differs between compilers
    {
        state ^= state << 13; state ^= state >> 7; state ^= state << 17;
        return uint32_t( ( state >> 11 ) % n );
    }
    bool chance( uint32_t percent ) { return draw( 100 ) < percent; }
    constexpr uint32_t input = 0xFFFFFFFEu;

    std::map<uint32_t, bool> retiring;
    const oscairn_graph_facts facts{ nullptr, nullptr, nullptr, nullptr, nullptr, nullptr,
        []( void*, uint32_t id ) { const auto it = retiring.find( id ); return it != retiring.end() && it->second; }, nullptr };

    uint32_t anyNode()
    {
        if( chance( 20 ) ) return input;
        return 1 + draw( 6 );
    }
    std::vector<oscairn::NoteZone> randomZones()
    {
        std::vector<oscairn::NoteZone> zones( chance( 40 ) ? 0 : 1 + draw( 8 ) );
        for( auto& z : zones )
        {
            z.part = draw( 3 ); z.lowKey = uint8_t( draw( 128 ) ); z.transpose = int8_t( draw( 25 ) ) - 12;
            if( chance( 5 ) ) z.curve = NAN;
            const uint32_t velocity = draw( 4 );
            z.lowVelocity = double( velocity ) / 8;
        }
        return zones;
    }
    std::vector<uint32_t> someNodes()
    {
        std::vector<uint32_t> ids;
        for( uint32_t id = 1; id <= 6; ++id ) if( chance( 40 ) ) ids.push_back( id );
        return ids;
    }

    // Which ledgers taps or harmonies have before they are replaced, then whether each kept the one `keep` names or a new one.
    template<class T> std::vector<const void*> ledgersOf( const T* list, uint32_t n ) { std::vector<const void*> v; for( uint32_t i = 0; i < n; ++i ) v.push_back( list[i].ledger ); return v; }
    bool keptAsSaid( const std::vector<const void*>& before, const std::vector<const void*>& after, const std::vector<int32_t>& keep )
    {
        for( size_t i = 0; i < keep.size(); ++i )
            if( keep[i] >= 0 ? after[i] != before[size_t( keep[i] )] : std::find( before.begin(), before.end(), after[i] ) != before.end() ) return false;
        return true;
    }
    int failures = 0;
    size_t step = 0;
    void differ( const char* what )
    {
        if( ++failures <= 5 ) std::fprintf( stderr, "edit %zu: %s wrong\n", step, what );
    }
    // Both graphs whole into the digests: every list and field, each ledger's shape, and ledgers (and harmonies' last
    // chords) numbered by first appearance across both graphs.
    Digests digests;
    void fold( const oscairn_graph_note_edits& e, oscairn_graph_notes* const* a )
    {
        std::vector<const void*> ids;
        auto id = [&]( const void* p ) { for( size_t i = 0; i < ids.size(); ++i ) if( ids[i] == p ) return uint32_t( i ); ids.push_back( p ); return uint32_t( ids.size() - 1 ); };
        auto ledger = [&]( const oscairn_route* x ) {
            digests.add( id( x ) );
            uint32_t p, f; uint16_t c;
            rust_core_route_shape( x, &p, &c, &f );
            digests.add( p ); digests.add( c ); digests.add( f ); };
        for( int g = 0; g < 2; ++g )
        {
            const oscairn_graph_note* p = nullptr;
            const uint32_t n = e.connections( a[g], &p );
            digests.add( n );
            for( uint32_t i = 0; i < n; ++i ) { digests.add( p[i].from ); digests.add( p[i].to ); ledger( p[i].ledger ); digests.zones( p[i].zones, p[i].zone_count ); }
            const uint32_t* d = nullptr;
            const uint32_t k = e.draining( a[g], &d );
            digests.add( k );
            for( uint32_t i = 0; i < 2 * k; ++i ) digests.add( d[i] );
            const oscairn_graph_tap_staged* t = nullptr;
            const uint32_t tn = e.taps( a[g], &t );
            digests.add( tn );
            for( uint32_t i = 0; i < tn; ++i )
            {
                digests.add( t[i].key ); digests.add( t[i].from ); digests.add( t[i].destination ); digests.add( t[i].ports ); digests.add( t[i].channel );
                ledger( t[i].ledger ); digests.zones( t[i].zones, t[i].zone_count );
            }
            const oscairn_graph_harmony_staged* h = nullptr;
            const uint32_t hn = e.harmonies( a[g], &h );
            digests.add( hn );
            for( uint32_t i = 0; i < hn; ++i )
            {
                digests.add( h[i].key ); digests.add( h[i].input ); digests.add( h[i].root ); digests.add( h[i].scale );
                digests.add( h[i].node_count ); for( uint32_t j = 0; j < h[i].node_count; ++j ) digests.add( h[i].nodes[j] );
                ledger( h[i].ledger ); digests.add( id( h[i].last ) ); digests.zones( h[i].zones, h[i].zone_count );
            }
        }
    }
}

int main( int argc, char** argv )
{
    bool record; const char* path; int rest;
    if( !digestArgs( argc, argv, record, path, rest ) ) { std::fprintf( stderr, "usage: oscairn-graph-notes-diff-test [record] DIGESTS\n" ); return 2; }
    const auto& R = rust_graph_note_edits;
    std::map<int, size_t> ops;
    size_t shared = 0, kept = 0, renewed = 0, taken = 0;
    for( int run = 0; run < 400; ++run )
    {
        oscairn_graph_notes* r[2] = { R.create(), R.create() };
        oscairn_graph_notes* saved[2] = {};
        std::deque<oscairn_graph_hold*> holds;
        retiring.clear();
        for( int k = 0; k < 200; ++k, ++step )
        {
            const int g = chance( 30 ) ? 1 : 0;
            const int op = int( draw( 15 ) );
            ++ops[op];
            switch( op )
            {
            case 0: case 1: case 2: {
                const auto zones = randomZones();
                const uint32_t from = anyNode(), to = 1 + draw( 6 ), ports = draw( 4 ), fade = draw( 2 ) ? 240 : 0;
                const uint16_t clap = uint16_t( draw( 65536 ) );
                R.connect( r[g], from, to, zones.data(), uint32_t( zones.size() ), ports, clap, fade );
                break; }
            case 3: {
                const oscairn_graph_note* list = nullptr;
                const uint32_t n = R.connections( r[g], &list );
                const uint32_t from = n && chance( 70 ) ? list[draw( n )].from : anyNode();
                const uint32_t to = n && chance( 70 ) ? list[draw( n )].to : 1 + draw( 6 );
                R.disconnect( r[g], from, to );
                break; }
            case 4: {
                const uint32_t from = anyNode(), to = 1 + draw( 6 ); const bool on = chance( 60 );
                R.set_draining( r[g], from, to, on );
                break; }
            case 5: {
                const uint32_t node = anyNode(); const bool draining = chance( 50 );
                R.erase_node( r[g], node, draining );
                break; }
            case 6: { // a save, or a save put back (Graph::replace on failure)
                if( saved[g] && chance( 60 ) ) R.restore( r[g], saved[g] );
                if( saved[g] ) R.destroy( saved[g] );
                saved[g] = R.save( r[g] );
                break; }
            case 7: {
                const auto ids = someNodes();
                R.carry_over( r[g], r[1 - g], ids.data(), uint32_t( ids.size() ) );
                break; }
            case 8: {
                for( uint32_t id = 1; id <= 6; ++id ) if( chance( 30 ) ) retiring[id] = !retiring[id];
                const uint32_t from = 1 + draw( 6 ), node = 1 + draw( 6 );
                R.take_notes( r[g], &facts, r[1 - g], from, node );
                break; }
            case 9: case 10: { // every tap replaced, as Graph::setMidiTaps: some keep their ledgers
                const oscairn_graph_tap_staged* old = nullptr;
                const uint32_t no = R.taps( r[g], &old );
                std::vector<std::vector<oscairn::NoteZone>> zones( draw( 5 ) );
                std::vector<oscairn_graph_tap_staged> taps;
                std::vector<oscairn_graph_tap> o, n;
                for( uint32_t i = 0; i < no; ++i ) o.push_back( { old[i].key, old[i].from, old[i].destination } );
                for( auto& z : zones )
                {
                    z = randomZones();
                    const uint32_t key = draw( 4 ), from = chance( 50 ) ? input : 1 + draw( 2 );
                    const uint64_t destination = draw( 2 ), ports = draw( 8 );
                    const uint8_t channel = uint8_t( draw( 17 ) );
                    taps.push_back( { key, from, destination, ports, channel, z.data(), uint32_t( z.size() ), nullptr } );
                    n.push_back( { key, from, destination } );
                }
                std::vector<int32_t> keep( n.size() );
                rust_graph_edits.keep_taps( o.data(), uint32_t( o.size() ), n.data(), uint32_t( n.size() ), keep.data() );
                for( const auto x : keep ) { ++( x >= 0 ? kept : renewed ); digests.add( x ); }
                const auto before = ledgersOf( old, no );
                R.set_taps( r[g], taps.data(), uint32_t( taps.size() ), keep.data() );
                const oscairn_graph_tap_staged* rt = nullptr;
                const uint32_t rn = R.taps( r[g], &rt );
                if( rn != keep.size() || !keptAsSaid( before, ledgersOf( rt, rn ), keep ) ) differ( "which taps kept their ledgers" );
                break; }
            case 11: { // every harmony replaced, as Graph::setHarmonies
                const oscairn_graph_harmony_staged* old = nullptr;
                const uint32_t no = R.harmonies( r[g], &old );
                std::vector<std::vector<oscairn::NoteZone>> zones( draw( 4 ) );
                std::vector<std::vector<uint32_t>> nodes( zones.size() );
                std::vector<oscairn_graph_harmony_staged> harmonies;
                std::vector<oscairn_graph_harmony> o, n;
                for( uint32_t i = 0; i < no; ++i ) o.push_back( { old[i].key, old[i].input, old[i].zones, old[i].zone_count } );
                for( size_t i = 0; i < zones.size(); ++i )
                {
                    const uint32_t key = draw( 4 );
                    const auto* same = std::find_if( old, old + no, [&]( const auto& h ) { return h.key == key; } );
                    if( same != old + no && chance( 60 ) ) zones[i].assign( static_cast<const oscairn::NoteZone*>( same->zones ), static_cast<const oscairn::NoteZone*>( same->zones ) + same->zone_count );
                    else zones[i] = randomZones();
                    nodes[i] = someNodes();
                    const bool in = same != old + no && chance( 70 ) ? same->input : chance( 50 );
                    const uint8_t root = uint8_t( draw( 12 ) ); const uint16_t scale = uint16_t( 1 + 2 * draw( 2048 ) );
                    harmonies.push_back( { key, in, root, scale, zones[i].data(), uint32_t( zones[i].size() ), nodes[i].data(), uint32_t( nodes[i].size() ), nullptr, nullptr } );
                    n.push_back( { key, in, zones[i].data(), uint32_t( zones[i].size() ) } );
                }
                std::vector<int32_t> keep( n.size() );
                rust_graph_edits.keep_harmonies( o.data(), uint32_t( o.size() ), n.data(), uint32_t( n.size() ), keep.data() );
                for( const auto x : keep ) { ++( x >= 0 ? kept : renewed ); digests.add( x ); }
                const auto before = ledgersOf( old, no );
                R.set_harmonies( r[g], harmonies.data(), uint32_t( harmonies.size() ), keep.data() );
                const oscairn_graph_harmony_staged* rh = nullptr;
                const uint32_t rn = R.harmonies( r[g], &rh );
                if( rn != keep.size() || !keptAsSaid( before, ledgersOf( rh, rn ), keep ) ) differ( "which harmonies kept their ledgers" );
                break; }
            case 12: { // a plan holds the ledgers; plans are freed oldest first, now and then
                holds.push_back( R.hold( r[g] ) );
                while( holds.size() > 3 || ( !holds.empty() && chance( 20 ) ) ) { R.release( holds.front() ); holds.pop_front(); }
                break; }
            case 13: // a replacement published: the graphs trade places
                std::swap( r[0], r[1] );
                break;
            default: // a graph renewed (Graph::prepareReplacement), the other and the plans keep their ledgers
                R.destroy( r[g] ); r[g] = R.create();
                break;
            }
            fold( R, r );
            // How often edits share a ledger between the graphs (carried over, taken over).
            const oscairn_graph_note *x = nullptr, *y = nullptr;
            const uint32_t nx = R.connections( r[0], &x ), ny = R.connections( r[1], &y );
            for( uint32_t i = 0; i < nx; ++i ) for( uint32_t j = 0; j < ny; ++j ) if( x[i].ledger == y[j].ledger ) { ++shared; if( x[i].to != y[j].to ) ++taken; }
        }
        for( auto* h : holds ) R.release( h );
        for( int g = 0; g < 2; ++g )
        {
            R.destroy( r[g] );
            if( saved[g] ) R.destroy( saved[g] );
        }
        if( run % 4 == 3 ) digests.end();
    }
    std::printf( "edits:" );
    for( const auto& [op, n] : ops ) std::printf( " %d:%zu", op, n );
    std::printf( "\nshared %zu (taken over %zu), kept %zu, renewed %zu\n", shared, taken, kept, renewed );
    if( shared < 100 || taken < 20 || kept < 100 || renewed < 100 ) { std::fprintf( stderr, "the random edits no longer share, take over, keep and renew ledgers\n" ); return 1; }
    if( failures ) std::fprintf( stderr, "%d differences\n", failures );
    const int replayed = digests.finish( record, path, "engine-graph-notes-diff" );
    return failures || replayed ? 1 : 0;
}
