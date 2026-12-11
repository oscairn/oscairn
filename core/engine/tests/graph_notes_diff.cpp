// SPDX-License-Identifier: AGPL-3.0-or-later
// engine-graph-notes-diff (RFC 0049 step 1): the Rust note side (core/engine/rust/src/edit_notes.rs) against the C++
// (graph_notes_cpp.cpp) on the same random edit sequences over two graphs, as a current graph and its replacement:
// note connections made, rezoned and taken apart, draining marks, nodes erased, saves put back, connections carried
// over and taken over from the other graph, taps and harmonies replaced keeping or renewing their ledgers, plans'
// holds kept past their notes, and the two graphs swapped and renewed. After every edit both graphs are compared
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
#include <cstring>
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
        if( ++failures <= 5 ) std::fprintf( stderr, "edit %zu: %s differs\n", step, what );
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
    // The C++ graphs (a) against the Rust (b), both at once, so ledgers shared between graphs count.
    void compare( oscairn_graph_notes* const* a, oscairn_graph_notes* const* b )
    {
        std::vector<const void*> ids[2];
        auto id = [&]( int side, const void* p ) { auto& v = ids[side]; for( size_t i = 0; i < v.size(); ++i ) if( v[i] == p ) return i; v.push_back( p ); return v.size() - 1; };
        auto ledgers = [&]( const oscairn_route* x, const oscairn_route* y ) {
            if( id( 0, x ) != id( 1, y ) ) return false;
            uint32_t p[2], f[2]; uint16_t c[2];
            rust_core_route_shape( x, &p[0], &c[0], &f[0] ); rust_core_route_shape( y, &p[1], &c[1], &f[1] );
            return p[0] == p[1] && c[0] == c[1] && f[0] == f[1]; };
        auto zones = []( const void* x, uint32_t n, const void* y, uint32_t m ) { return n == m && ( !n || std::memcmp( x, y, n * sizeof( oscairn::NoteZone ) ) == 0 ); };
        const auto& C = cpp_graph_note_edits;
        const auto& R = rust_graph_note_edits;
        for( int g = 0; g < 2; ++g )
        {
            const oscairn_graph_note *p = nullptr, *q = nullptr;
            const uint32_t n = C.connections( a[g], &p ), m = R.connections( b[g], &q );
            if( n != m ) { differ( "the connections' count" ); return; }
            for( uint32_t i = 0; i < n; ++i )
            {
                if( p[i].from != q[i].from || p[i].to != q[i].to ) differ( "a connection's ends" );
                if( !ledgers( p[i].ledger, q[i].ledger ) ) differ( "a connection's ledger" );
                if( !zones( p[i].zones, p[i].zone_count, q[i].zones, q[i].zone_count ) ) differ( "a connection's zones" );
            }
            const uint32_t *e = nullptr, *f = nullptr;
            const uint32_t k = C.draining( a[g], &e ), l = R.draining( b[g], &f );
            if( k != l || !std::equal( e, e + 2 * k, f ) ) differ( "the draining marks" );
            const oscairn_graph_tap_staged *t = nullptr, *u = nullptr;
            const uint32_t tn = C.taps( a[g], &t ), tm = R.taps( b[g], &u );
            if( tn != tm ) { differ( "the taps' count" ); return; }
            for( uint32_t i = 0; i < tn; ++i )
            {
                if( t[i].key != u[i].key || t[i].from != u[i].from || t[i].destination != u[i].destination || t[i].ports != u[i].ports || t[i].channel != u[i].channel ) differ( "a tap" );
                if( !ledgers( t[i].ledger, u[i].ledger ) ) differ( "a tap's ledger" );
                if( !zones( t[i].zones, t[i].zone_count, u[i].zones, u[i].zone_count ) ) differ( "a tap's zones" );
            }
            const oscairn_graph_harmony_staged *h = nullptr, *j = nullptr;
            const uint32_t hn = C.harmonies( a[g], &h ), hm = R.harmonies( b[g], &j );
            if( hn != hm ) { differ( "the harmonies' count" ); return; }
            for( uint32_t i = 0; i < hn; ++i )
            {
                if( h[i].key != j[i].key || h[i].input != j[i].input || h[i].root != j[i].root || h[i].scale != j[i].scale ) differ( "a harmony" );
                if( h[i].node_count != j[i].node_count || !std::equal( h[i].nodes, h[i].nodes + h[i].node_count, j[i].nodes ) ) differ( "a harmony's nodes" );
                if( !ledgers( h[i].ledger, j[i].ledger ) || id( 0, h[i].last ) != id( 1, j[i].last ) ) differ( "a harmony's ledger" );
                if( !zones( h[i].zones, h[i].zone_count, j[i].zones, j[i].zone_count ) ) differ( "a harmony's zones" );
            }
        }
    }
}

int main( int argc, char** argv )
{
    bool record; const char* path; int rest;
    if( !digestArgs( argc, argv, record, path, rest ) ) { std::fprintf( stderr, "usage: oscairn-graph-notes-diff-test [record] DIGESTS\n" ); return 2; }
    const auto& C = cpp_graph_note_edits;
    const auto& R = rust_graph_note_edits;
    std::map<int, size_t> ops;
    size_t shared = 0, kept = 0, renewed = 0, taken = 0;
    for( int run = 0; run < 400; ++run )
    {
        oscairn_graph_notes* c[2] = { C.create(), C.create() };
        oscairn_graph_notes* r[2] = { R.create(), R.create() };
        oscairn_graph_notes* saved[2][2] = {};
        std::deque<std::pair<oscairn_graph_hold*, oscairn_graph_hold*>> holds;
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
                C.connect( c[g], from, to, zones.data(), uint32_t( zones.size() ), ports, clap, fade );
                R.connect( r[g], from, to, zones.data(), uint32_t( zones.size() ), ports, clap, fade );
                break; }
            case 3: {
                const oscairn_graph_note* list = nullptr;
                const uint32_t n = C.connections( c[g], &list );
                const uint32_t from = n && chance( 70 ) ? list[draw( n )].from : anyNode();
                const uint32_t to = n && chance( 70 ) ? list[draw( n )].to : 1 + draw( 6 );
                C.disconnect( c[g], from, to ); R.disconnect( r[g], from, to );
                break; }
            case 4: {
                const uint32_t from = anyNode(), to = 1 + draw( 6 ); const bool on = chance( 60 );
                C.set_draining( c[g], from, to, on ); R.set_draining( r[g], from, to, on );
                break; }
            case 5: {
                const uint32_t node = anyNode(); const bool draining = chance( 50 );
                C.erase_node( c[g], node, draining ); R.erase_node( r[g], node, draining );
                break; }
            case 6: { // a save, or a save put back (Graph::replace on failure)
                if( saved[g][0] && chance( 60 ) ) { C.restore( c[g], saved[g][0] ); R.restore( r[g], saved[g][1] ); }
                if( saved[g][0] ) { C.destroy( saved[g][0] ); R.destroy( saved[g][1] ); }
                saved[g][0] = C.save( c[g] ); saved[g][1] = R.save( r[g] );
                break; }
            case 7: {
                const auto ids = someNodes();
                C.carry_over( c[g], c[1 - g], ids.data(), uint32_t( ids.size() ) ); R.carry_over( r[g], r[1 - g], ids.data(), uint32_t( ids.size() ) );
                break; }
            case 8: {
                for( uint32_t id = 1; id <= 6; ++id ) if( chance( 30 ) ) retiring[id] = !retiring[id];
                const uint32_t from = 1 + draw( 6 ), node = 1 + draw( 6 );
                C.take_notes( c[g], &facts, c[1 - g], from, node ); R.take_notes( r[g], &facts, r[1 - g], from, node );
                break; }
            case 9: case 10: { // every tap replaced, as Graph::setMidiTaps: some keep their ledgers
                const oscairn_graph_tap_staged* old = nullptr;
                const uint32_t no = C.taps( c[g], &old );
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
                cpp_graph_edits.keep_taps( o.data(), uint32_t( o.size() ), n.data(), uint32_t( n.size() ), keep.data() );
                for( const auto x : keep ) { ++( x >= 0 ? kept : renewed ); digests.add( x ); }
                const oscairn_graph_tap_staged* rold = nullptr;
                const uint32_t rno = R.taps( r[g], &rold );
                const auto beforeC = ledgersOf( old, no ), beforeR = ledgersOf( rold, rno );
                C.set_taps( c[g], taps.data(), uint32_t( taps.size() ), keep.data() ); R.set_taps( r[g], taps.data(), uint32_t( taps.size() ), keep.data() );
                const oscairn_graph_tap_staged *ct = nullptr, *rt = nullptr;
                const uint32_t cn = C.taps( c[g], &ct ), rn = R.taps( r[g], &rt );
                if( cn != keep.size() || rn != keep.size() || !keptAsSaid( beforeC, ledgersOf( ct, cn ), keep ) || !keptAsSaid( beforeR, ledgersOf( rt, rn ), keep ) ) differ( "which taps kept their ledgers" );
                break; }
            case 11: { // every harmony replaced, as Graph::setHarmonies
                const oscairn_graph_harmony_staged* old = nullptr;
                const uint32_t no = C.harmonies( c[g], &old );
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
                cpp_graph_edits.keep_harmonies( o.data(), uint32_t( o.size() ), n.data(), uint32_t( n.size() ), keep.data() );
                for( const auto x : keep ) { ++( x >= 0 ? kept : renewed ); digests.add( x ); }
                const oscairn_graph_harmony_staged* rold = nullptr;
                const uint32_t rno = R.harmonies( r[g], &rold );
                const auto beforeC = ledgersOf( old, no ), beforeR = ledgersOf( rold, rno );
                C.set_harmonies( c[g], harmonies.data(), uint32_t( harmonies.size() ), keep.data() ); R.set_harmonies( r[g], harmonies.data(), uint32_t( harmonies.size() ), keep.data() );
                const oscairn_graph_harmony_staged *ch = nullptr, *rh = nullptr;
                const uint32_t cn = C.harmonies( c[g], &ch ), rn = R.harmonies( r[g], &rh );
                if( cn != keep.size() || rn != keep.size() || !keptAsSaid( beforeC, ledgersOf( ch, cn ), keep ) || !keptAsSaid( beforeR, ledgersOf( rh, rn ), keep ) ) differ( "which harmonies kept their ledgers" );
                break; }
            case 12: { // a plan holds the ledgers; plans are freed oldest first, now and then
                holds.emplace_back( C.hold( c[g] ), R.hold( r[g] ) );
                while( holds.size() > 3 || ( !holds.empty() && chance( 20 ) ) ) { C.release( holds.front().first ); R.release( holds.front().second ); holds.pop_front(); }
                break; }
            case 13: // a replacement published: the graphs trade places
                std::swap( c[0], c[1] ); std::swap( r[0], r[1] );
                break;
            default: // a graph renewed (Graph::prepareReplacement), the other and the plans keep their ledgers
                C.destroy( c[g] ); R.destroy( r[g] ); c[g] = C.create(); r[g] = R.create();
                break;
            }
            compare( c, r );
            fold( C, c );
            // How often edits share a ledger between the graphs (carried over, taken over).
            const oscairn_graph_note *x = nullptr, *y = nullptr;
            const uint32_t nx = C.connections( c[0], &x ), ny = C.connections( c[1], &y );
            for( uint32_t i = 0; i < nx; ++i ) for( uint32_t j = 0; j < ny; ++j ) if( x[i].ledger == y[j].ledger ) { ++shared; if( x[i].to != y[j].to ) ++taken; }
        }
        for( auto& [h, i] : holds ) { C.release( h ); R.release( i ); }
        for( int g = 0; g < 2; ++g )
        {
            C.destroy( c[g] ); R.destroy( r[g] );
            if( saved[g][0] ) { C.destroy( saved[g][0] ); R.destroy( saved[g][1] ); }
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
