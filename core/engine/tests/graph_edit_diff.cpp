// SPDX-License-Identifier: AGPL-3.0-or-later
// engine-graph-edit-diff (RFC 0049 step 1): the Rust graph edits (core/engine/rust/src/edit.rs) against the C++
// (graph_edit_cpp.cpp) on the same random edit sequences: connections made, refused and taken apart, nodes removed
// and shared, ring-out from a current graph, carried-over routes with frozen live gains, fades, the checks of note
// connections, taps and harmonies, and which taps and harmonies keep their held notes. Every answer and the whole
// routes (gains bit for bit) are compared after every edit.
#include "../src/graph_edit.h"
#include "graph_digests.h"
#include "oscairn/note_zone.h"

#include <cmath>
#include <cstdio>
#include <cstring>
#include <map>
#include <vector>

namespace
{
    uint64_t state = 0x2545F4914F6CDD1Dull;
    uint32_t draw( uint32_t n ) // one draw per statement: argument order differs between compilers
    {
        state ^= state << 13; state ^= state >> 7; state ^= state << 17;
        return uint32_t( ( state >> 11 ) % n );
    }
    bool chance( uint32_t percent ) { return draw( 100 ) < percent; }
    constexpr uint32_t input = 0xFFFFFFFEu, output = 0xFFFFFFFFu, ringOut = 0xFFFFFFFEu;

    struct Node { std::vector<oscairn_graph_port> inputs, outputs; std::vector<uint32_t> mainIn, mainOut; bool ringsOut = false, retiring = false; uint32_t in = 0, out = 0, notesIn = 0, notesOut = 0; };
    std::map<uint32_t, Node> nodes;
    const Node* find( uint32_t id ) { const auto it = nodes.find( id ); return it == nodes.end() ? nullptr : &it->second; }
    const oscairn_graph_facts facts{ nullptr,
        []( void*, uint32_t id ) { return find( id ) != nullptr; },
        []( void*, uint32_t id, bool outputs, oscairn_graph_port* out, uint32_t capacity ) {
            const auto* n = find( id ); if( !n ) return 0u;
            const auto& p = outputs ? n->outputs : n->inputs;
            for( size_t i = 0; i < p.size() && i < capacity; ++i ) out[i] = p[i];
            return uint32_t( p.size() ); },
        []( void*, uint32_t id, bool in, uint32_t* out, uint32_t capacity ) {
            const auto* n = find( id ); if( !n ) return 0u;
            const auto& m = in ? n->mainIn : n->mainOut;
            for( size_t i = 0; i < m.size() && i < capacity; ++i ) out[i] = m[i];
            return uint32_t( m.size() ); },
        []( void*, uint32_t id ) { const auto* n = find( id ); return n && n->ringsOut; },
        []( void*, uint32_t id, bool outputs ) { const auto* n = find( id ); return !n ? 0u : outputs ? n->out : n->in; },
        []( void*, uint32_t id ) { const auto* n = find( id ); return n && n->retiring; },
        []( void*, uint32_t id, bool outputs ) { const auto* n = find( id ); return !n ? 0u : outputs ? n->notesOut : n->notesIn; } };

    std::vector<oscairn_graph_port> randomPorts( uint32_t& total, uint32_t most )
    {
        std::vector<oscairn_graph_port> ports;
        const uint32_t count = draw( most + 1 );
        for( uint32_t p = 0; p < count; ++p ) { const uint32_t channels = 1 + draw( 4 ); ports.push_back( { p * 2 + draw( 2 ), channels } ); total += channels; }
        if( count > 20 ) ports.resize( 20 );
        return ports;
    }
    void randomNodes()
    {
        nodes.clear();
        const uint32_t count = 1 + draw( 6 );
        for( uint32_t i = 1; i <= count; ++i )
        {
            Node n;
            n.inputs = randomPorts( n.in, 2 );
            n.outputs = randomPorts( n.out, chance( 5 ) ? 18 : 2 ); // now and then more ports than the first ask's room
            if( chance( 5 ) ) n.out += 1; // channels held no longer the host's
            for( const auto& p : n.inputs ) if( chance( 70 ) ) n.mainIn.push_back( p.id );
            for( const auto& p : n.outputs ) if( chance( 70 ) ) n.mainOut.push_back( p.id );
            if( chance( 5 ) ) n.mainOut.push_back( 77 ); // a main port the host does not list
            n.ringsOut = chance( 30 ); n.retiring = chance( 30 );
            n.notesIn = draw( 3 ); n.notesOut = draw( 3 );
            nodes[i] = n;
        }
    }
    uint32_t anyNode( bool source )
    {
        if( chance( 20 ) ) return source ? input : output;
        if( chance( 3 ) ) return source ? output : input;
        if( chance( 3 ) ) return 99;
        if( nodes.empty() ) return 99; // a modulo by zero is a SIGFPE on x86
        return 1 + draw( uint32_t( nodes.size() ) );
    }
    oscairn_graph_route randomRoute()
    {
        oscairn_graph_route r{};
        r.from.node = anyNode( true ); r.to.node = anyNode( false );
        auto pick = [&]( oscairn_graph_endpoint& e, bool source ) {
            const auto* n = find( e.node );
            if( n && source && n->ringsOut && chance( 25 ) ) { e.port = ringOut; e.channel = draw( 5 ); return; }
            const auto& ports = !n ? std::vector<oscairn_graph_port>{ { 0, 2 } } : source ? n->outputs : n->inputs;
            const uint32_t k = ports.empty() ? 0 : draw( uint32_t( ports.size() ) );
            e.port = ports.empty() || chance( 3 ) ? 9 : ports[k].id;
            e.channel = draw( 3 );
        };
        pick( r.from, true ); pick( r.to, false );
        r.channels = draw( 4 );
        const uint32_t gain = draw( 40 );
        r.gain = gain == 0 ? NAN : gain == 1 ? 17 : gain == 2 ? -16 : ( double( gain ) - 20 ) / 3;
        for( auto& l : r.live ) { const uint32_t slot = draw( 6 ); l = chance( 40 ) ? uint8_t( slot ) : 0; }
        if( chance( 10 ) ) for( auto& l : r.live ) l = uint8_t( 1 + draw( 5 ) ); // every live gain named: fade_from folds the last
        return r;
    }
    std::vector<float> randomLive()
    {
        std::vector<float> live( 256 );
        for( auto& g : live ) { const uint32_t v = draw( 5 ); g = v == 0 ? 0.f : v == 1 ? 1.f : float( v ) / 7; }
        return live;
    }
    std::vector<oscairn::NoteZone> randomZones()
    {
        std::vector<oscairn::NoteZone> zones( draw( 10 ) );
        for( auto& z : zones )
        {
            z.part = draw( 3 );
            const uint32_t bad = draw( 30 );
            if( bad == 0 ) z.lowKey = 100, z.highKey = 20;
            else if( bad == 1 ) z.highKey = 200;
            else if( bad == 2 ) z.curve = NAN;
            else if( bad == 3 ) z.channels = 0;
            else if( bad == 4 ) z.fixedVelocity = 2;
            else if( bad == 5 ) z.transpose = -128;
            else if( bad == 6 ) z.highVelocity = 0.5, z.lowVelocity = 0.7;
            else if( bad == 7 ) z.curve = 17;
            else if( bad == 8 ) z.curve = 16; // the largest valid
            const uint32_t velocity = draw( 4 );
            if( bad > 8 ) z.lowVelocity = double( velocity ) / 8;
        }
        return zones;
    }

    int failures = 0;
    size_t step = 0;
    void differ( const char* what )
    {
        if( ++failures <= 5 ) std::fprintf( stderr, "edit %zu: %s differs\n", step, what );
    }
    bool same( const oscairn_graph_routes* a, const oscairn_graph_routes* b )
    {
        const oscairn_graph_route *x = nullptr, *y = nullptr;
        const uint32_t n = cpp_graph_edits.get( a, &x ), m = rust_graph_edits.get( b, &y );
        if( n != m ) return false;
        for( uint32_t i = 0; i < n; ++i )
            if( std::memcmp( &x[i].from, &y[i].from, sizeof x[i].from ) || std::memcmp( &x[i].to, &y[i].to, sizeof x[i].to ) || x[i].channels != y[i].channels
                || std::memcmp( &x[i].gain, &y[i].gain, sizeof x[i].gain ) || std::memcmp( x[i].live, y[i].live, 4 ) )
                return false;
        return true;
    }
    Digests digests;
    void fold( const oscairn_graph_edits& e, const oscairn_graph_routes* routes )
    {
        const oscairn_graph_route* x = nullptr;
        const uint32_t n = e.get( routes, &x );
        digests.add( n );
        for( uint32_t i = 0; i < n; ++i )
        {
            for( const auto* end : { &x[i].from, &x[i].to } ) { digests.add( end->node ); digests.add( end->port ); digests.add( end->channel ); }
            digests.add( x[i].channels ); digests.add( x[i].gain );
            for( const auto l : x[i].live ) digests.add( l );
        }
    }
}

int main( int argc, char** argv )
{
    bool record; const char* path; int rest;
    if( !digestArgs( argc, argv, record, path, rest ) ) { std::fprintf( stderr, "usage: oscairn-graph-edit-diff-test [record] DIGESTS\n" ); return 2; }
    std::map<int, size_t> codes; // every error reached, and success
    std::map<int, size_t> ops;   // every edit made
    for( int graph = 0; graph < 3000; ++graph )
    {
        randomNodes();
        std::vector<oscairn_graph_port> ins, outs;
        const uint32_t layoutIns = draw( 3 );
        for( uint32_t i = 0; i < layoutIns; ++i ) ins.push_back( { i, 1 + draw( 2 ) } );
        outs.push_back( { 0, 2 } );
        if( chance( 30 ) ) outs.push_back( { 3, 1 } );
        oscairn_graph_routes* c[2] = { cpp_graph_edits.create( ins.data(), uint32_t( ins.size() ), outs.data(), uint32_t( outs.size() ) ),
                                       cpp_graph_edits.create( ins.data(), uint32_t( ins.size() ), outs.data(), uint32_t( outs.size() ) ) };
        oscairn_graph_routes* r[2] = { rust_graph_edits.create( ins.data(), uint32_t( ins.size() ), outs.data(), uint32_t( outs.size() ) ),
                                       rust_graph_edits.create( ins.data(), uint32_t( ins.size() ), outs.data(), uint32_t( outs.size() ) ) };
        for( int k = 0; k < 120; ++k, ++step )
        {
            const int g = chance( 25 ) ? 1 : 0; // the graph edited; the other is the current one ring-out and carry-over read
            const int op = int( draw( 16 ) );
            ++ops[op];
            int a = 0, b = 0;
            uint64_t x = 0, y = 0;
            switch( op )
            {
            case 0: case 1: case 2: {
                std::vector<oscairn_graph_route> batch( 1 + draw( 3 ) );
                for( auto& e : batch ) e = randomRoute();
                if( chance( 60 ) ) for( auto& e : batch ) { if( e.channels == 0 ) e.channels = 1; if( !std::isfinite( e.gain ) || std::abs( e.gain ) > 16 ) e.gain = 0.5; }
                a = cpp_graph_edits.connect( c[g], &facts, batch.data(), uint32_t( batch.size() ) );
                b = rust_graph_edits.connect( r[g], &facts, batch.data(), uint32_t( batch.size() ) );
                break; }
            case 3: { const uint32_t from = anyNode( true ); const uint32_t to = anyNode( false );
                a = cpp_graph_edits.connect_nodes( c[g], &facts, from, to ); b = rust_graph_edits.connect_nodes( r[g], &facts, from, to ); break; }
            case 4: {
                const oscairn_graph_route* data = nullptr;
                const uint32_t n = cpp_graph_edits.get( c[g], &data );
                auto e = n && chance( 70 ) ? data[draw( n )] : randomRoute();
                if( chance( 50 ) ) e.channels = 1 + draw( 2 );
                if( chance( 20 ) ) e.live[0] = uint8_t( draw( 6 ) );
                const bool live = chance( 50 );
                a = cpp_graph_edits.disconnect( c[g], &facts, &e, live ); b = rust_graph_edits.disconnect( r[g], &facts, &e, live ); break; }
            case 5: { const uint32_t from = anyNode( true ); const uint32_t to = anyNode( false );
                cpp_graph_edits.disconnect_nodes( c[g], from, to ); rust_graph_edits.disconnect_nodes( r[g], from, to ); break; }
            case 6: { const uint32_t n = anyNode( true ); cpp_graph_edits.erase_node( c[g], n ); rust_graph_edits.erase_node( r[g], n ); break; }
            case 7: { const uint32_t n = anyNode( true ); cpp_graph_edits.share( c[g], &facts, n ); rust_graph_edits.share( r[g], &facts, n ); break; }
            case 8: {
                const auto live = randomLive();
                const uint32_t from = anyNode( true ); const uint32_t node = anyNode( true );
                a = cpp_graph_edits.ring_out( c[g], &facts, c[1 - g], live.data(), from, node, &x );
                b = rust_graph_edits.ring_out( r[g], &facts, r[1 - g], live.data(), from, node, &y ); break; }
            case 9: {
                const auto live = randomLive();
                std::vector<uint32_t> ids;
                for( const auto& [id, n] : nodes ) if( chance( 50 ) ) ids.push_back( id );
                cpp_graph_edits.carry_over( c[g], c[1 - g], live.data(), ids.data(), uint32_t( ids.size() ) );
                rust_graph_edits.carry_over( r[g], r[1 - g], live.data(), ids.data(), uint32_t( ids.size() ) ); break; }
            case 10: {
                std::vector<uint32_t> a1, a2;
                for( const auto& [id, n] : nodes ) { if( chance( 40 ) ) a1.push_back( id ); if( chance( 40 ) ) a2.push_back( id ); }
                const uint8_t slot = uint8_t( draw( 8 ) );
                cpp_graph_edits.fade_routes( c[g], a1.data(), uint32_t( a1.size() ), a2.data(), uint32_t( a2.size() ), slot );
                rust_graph_edits.fade_routes( r[g], a1.data(), uint32_t( a1.size() ), a2.data(), uint32_t( a2.size() ), slot ); break; }
            case 11: {
                const auto live = randomLive();
                std::vector<uint32_t> list;
                for( const auto& [id, n] : nodes ) if( chance( 40 ) ) list.push_back( id );
                const uint8_t slot = uint8_t( 1 + draw( 7 ) );
                cpp_graph_edits.fade_from( c[g], list.data(), uint32_t( list.size() ), slot, live.data() );
                rust_graph_edits.fade_from( r[g], list.data(), uint32_t( list.size() ), slot, live.data() ); break; }
            case 12: { const uint8_t slot = uint8_t( draw( 6 ) ); cpp_graph_edits.unfade( c[g], slot ); rust_graph_edits.unfade( r[g], slot ); break; }
            case 13: { const uint32_t n = anyNode( true ); const bool older = chance( 50 );
                cpp_graph_edits.drop_ring_out( c[g], n, older ); rust_graph_edits.drop_ring_out( r[g], n, older );
                x = cpp_graph_edits.ring_out_routes( c[g], n ); y = rust_graph_edits.ring_out_routes( r[g], n ); break; }
            case 14: { // facts change under the routes: a node retires, rings out or goes
                const uint32_t n = nodes.empty() ? 99 : 1 + draw( uint32_t( nodes.size() ) );
                const uint32_t what = draw( 3 );
                if( what == 0 ) nodes[n].retiring = !nodes[n].retiring; else if( what == 1 ) nodes[n].ringsOut = !nodes[n].ringsOut; else nodes.erase( n );
                break; }
            default: { // the checks and the keep rules
                const auto zones = randomZones();
                const uint32_t from = anyNode( true ); const uint32_t to = anyNode( false );
                if( chance( 33 ) ) { a = cpp_graph_edits.check_notes( &facts, from, to, zones.data(), uint32_t( zones.size() ) ); b = rust_graph_edits.check_notes( &facts, from, to, zones.data(), uint32_t( zones.size() ) ); }
                else if( chance( 50 ) ) { const uint8_t channel = uint8_t( draw( 19 ) ); a = cpp_graph_edits.check_tap( &facts, from, zones.data(), uint32_t( zones.size() ), channel ); b = rust_graph_edits.check_tap( &facts, from, zones.data(), uint32_t( zones.size() ), channel ); }
                else { const uint8_t root = uint8_t( draw( 14 ) ); const uint16_t scale = uint16_t( draw( 4200 ) ); a = cpp_graph_edits.check_harmony( zones.data(), uint32_t( zones.size() ), root, scale ); b = rust_graph_edits.check_harmony( zones.data(), uint32_t( zones.size() ), root, scale ); }
                std::vector<oscairn_graph_tap> old( draw( 5 ) ), next( draw( 5 ) );
                for( auto* list : { &old, &next } ) for( auto& t : *list ) { t.key = draw( 3 ); t.from = draw( 2 ); t.destination = draw( 2 ); }
                std::vector<int32_t> ka( next.size() ), kb( next.size() );
                cpp_graph_edits.keep_taps( old.data(), uint32_t( old.size() ), next.data(), uint32_t( next.size() ), ka.data() );
                rust_graph_edits.keep_taps( old.data(), uint32_t( old.size() ), next.data(), uint32_t( next.size() ), kb.data() );
                if( ka != kb ) differ( "keep_taps" );
                for( const auto v : ka ) digests.add( v );
                std::vector<std::vector<oscairn::NoteZone>> zoneSets;
                for( int i = 0; i < 3; ++i ) zoneSets.push_back( randomZones() );
                zoneSets.push_back( zoneSets[0] );
                std::vector<oscairn_graph_harmony> hold( draw( 4 ) ), hnext( draw( 4 ) );
                for( auto* list : { &hold, &hnext } ) for( auto& h : *list )
                {
                    h.key = draw( 3 ); h.input = chance( 50 );
                    const auto& z = zoneSets[draw( 4 )];
                    h.zones = z.data(); h.zone_count = uint32_t( z.size() );
                }
                std::vector<int32_t> ha( hnext.size() ), hb( hnext.size() );
                cpp_graph_edits.keep_harmonies( hold.data(), uint32_t( hold.size() ), hnext.data(), uint32_t( hnext.size() ), ha.data() );
                rust_graph_edits.keep_harmonies( hold.data(), uint32_t( hold.size() ), hnext.data(), uint32_t( hnext.size() ), hb.data() );
                if( ha != hb ) differ( "keep_harmonies" );
                for( const auto v : ha ) digests.add( v );
                for( const auto v : ha ) ++codes[100 + ( v >= 0 )];
                break; }
            }
            ++codes[a];
            digests.add( int32_t( a ) ); digests.add( x ); fold( cpp_graph_edits, c[0] ); fold( cpp_graph_edits, c[1] );
            if( a != b ) differ( "an edit's answer" );
            if( x != y ) differ( "a count (routes lost, ring-out routes)" );
            if( x ) ++codes[op == 8 ? 200 : 201];
            if( !same( c[0], r[0] ) || !same( c[1], r[1] ) ) differ( "the routes" );
            if( chance( 2 ) ) // a replacement's routes put back (Graph::replace on failure)
            {
                const oscairn_graph_route* data = nullptr;
                const uint32_t n = cpp_graph_edits.get( c[1 - g], &data );
                const std::vector<oscairn_graph_route> copy( data, data + n );
                cpp_graph_edits.set( c[g], copy.data(), n ); rust_graph_edits.set( r[g], copy.data(), n );
            }
        }
        if( graph % 100 == 0 && !ins.empty() ) // past the route limit: one route each way through different live gains
            for( uint32_t i = 0; i < 4100; ++i, ++step )
            {
                const oscairn_graph_route e{ { input, ins[0].id, 0 }, { output, 0, 0 }, 1, 0.5, { uint8_t( i ), uint8_t( i >> 8 ), 0, 0 } };
                const int a = cpp_graph_edits.connect( c[0], &facts, &e, 1 ), b = rust_graph_edits.connect( r[0], &facts, &e, 1 );
                ++codes[a];
                digests.add( int32_t( a ) );
                if( a != b ) differ( "an edit's answer" );
            }
        if( !same( c[0], r[0] ) ) differ( "the routes" );
        fold( cpp_graph_edits, c[0] );
        for( int i = 0; i < 2; ++i ) { cpp_graph_edits.destroy( c[i] ); rust_graph_edits.destroy( r[i] ); }
        if( graph % 10 == 9 ) digests.end();
    }
    std::printf( "edits:" );
    for( const auto& [op, n] : ops ) std::printf( " %d:%zu", op, n );
    std::printf( "\nanswers:" );
    for( const auto& [code, n] : codes ) std::printf( " %d:%zu", code, n );
    std::printf( "\n" );
    for( int code = OSCAIRN_GRAPH_OK; code <= OSCAIRN_GRAPH_HARMONY; ++code )
        if( codes[code] < 20 ) { std::fprintf( stderr, "the random edits no longer reach answer %d\n", code ); return 1; }
    if( codes[200] < 10 || codes[201] < 10 ) { std::fprintf( stderr, "the random edits no longer lose routes in a ring-out or count ring-out routes\n" ); return 1; }
    if( codes[100] < 20 || codes[101] < 20 ) { std::fprintf( stderr, "the random harmonies no longer both keep and start fresh\n" ); return 1; }
    if( failures ) std::fprintf( stderr, "%d differences\n", failures );
    const int replayed = digests.finish( record, path, "engine-graph-edit-diff" );
    return failures || replayed ? 1 : 0;
}
