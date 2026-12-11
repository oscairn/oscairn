// SPDX-License-Identifier: AGPL-3.0-or-later
// engine-graph-nodes-diff (RFC 0049 step 1): the Rust node table (core/engine/rust/src/edit_nodes.rs) against the C++
// (graph_nodes_cpp.cpp) on the same random edit sequences over two tables, as a current graph and its replacement:
// nodes put and replaced, erased, set retiring and back, carried over from the other table, effect sources asked, and
// the two swapped and renewed. After every edit both tables are compared whole, every field, and every answer.
#include "../src/graph_edit.h"
#include "graph_digests.h"

#include <algorithm>
#include <cstdio>
#include <map>
#include <set>
#include <utility>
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
    size_t step = 0;

    bool same( const oscairn_graph_node& a, const oscairn_graph_node& b )
    {
        return a.id == b.id && a.retiring == b.retiring && a.audio_inputs == b.audio_inputs && a.audio_outputs == b.audio_outputs && a.group == b.group;
    }
    void fail( const char* what )
    {
        std::fprintf( stderr, "engine-graph-nodes-diff: %s differ at step %zu\n", what, step );
        std::exit( 1 );
    }
    std::vector<oscairn_graph_node> listOf( const oscairn_graph_node_edits& e, const oscairn_graph_nodes* t )
    {
        const oscairn_graph_node* d = nullptr;
        const uint32_t n = e.list( t, &d );
        return { d, d + n };
    }
    Digests digests;
    void fold( const oscairn_graph_node& n ) { digests.add( n.id ); digests.add( n.retiring ); digests.add( n.audio_inputs ); digests.add( n.audio_outputs ); digests.add( n.group ); }
    void fold( const oscairn_graph_node_edits& e, const oscairn_graph_nodes* t )
    {
        const auto list = listOf( e, t );
        digests.add( uint32_t( list.size() ) );
        for( const auto& n : list ) fold( n );
    }
    void compare( const oscairn_graph_nodes* c, const oscairn_graph_nodes* r )
    {
        const auto a = listOf( cpp_graph_node_edits, c ), b = listOf( rust_graph_node_edits, r );
        if( !std::equal( a.begin(), a.end(), b.begin(), b.end(), same ) ) fail( "tables" );
        for( size_t i = 1; i < a.size(); ++i ) if( a[i - 1].id >= a[i].id ) fail( "the order" );
    }
}

int main( int argc, char** argv )
{
    bool record; const char* path; int rest;
    if( !digestArgs( argc, argv, record, path, rest ) ) { std::fprintf( stderr, "usage: oscairn-graph-nodes-diff-test [record] DIGESTS\n" ); return 2; }
    const auto& C = cpp_graph_node_edits;
    const auto& R = rust_graph_node_edits;
    std::map<int, size_t> ops;
    size_t carried = 0, sources = 0, foreign = 0;
    for( int run = 0; run < 400; ++run )
    {
        oscairn_graph_nodes* c[2] = { C.create(), C.create() };
        oscairn_graph_nodes* r[2] = { R.create(), R.create() };
        for( int k = 0; k < 200; ++k, ++step )
        {
            const int g = chance( 30 ) ? 1 : 0;
            const int op = int( draw( 8 ) );
            ++ops[op];
            switch( op )
            {
            case 0: case 1: { // put: new or replacing, groups often shared
                oscairn_graph_node n{};
                n.id = 1 + draw( 12 ); n.retiring = chance( 20 ); n.audio_inputs = draw( 9 ); n.audio_outputs = draw( 9 );
                const uint64_t high = draw( 3 ); // groups alike in their low 32 bits: all 64 count (they are addresses)
                n.group = high << 32 | ( 1 + draw( 4 ) );
                C.put( c[g], &n ); R.put( r[g], &n );
                break; }
            case 2: { const uint32_t id = 1 + draw( 13 ); C.erase( c[g], id ); R.erase( r[g], id ); break; }
            case 3: { const uint32_t id = 1 + draw( 13 ); const bool on = chance( 50 ); C.set_retiring( c[g], id, on ); R.set_retiring( r[g], id, on ); break; }
            case 4: { // get, there or not
                const uint32_t id = 1 + draw( 13 );
                oscairn_graph_node a{}, b{};
                const bool x = C.get( c[g], id, &a ), y = R.get( r[g], id, &b );
                if( x != y || ( x && ( !same( a, b ) || a.id != id ) ) ) fail( "gets" );
                digests.add( x ); if( x ) fold( a );
                break; }
            case 5: { // carry over from the other table: IDs it has and this one lacks
                const auto from = listOf( C, c[1 - g] );
                std::vector<uint32_t> ids;
                for( const auto& n : from ) { oscairn_graph_node x; if( !C.get( c[g], n.id, &x ) && chance( 50 ) ) ids.push_back( n.id ); }
                carried += ids.size();
                C.carry_over( c[g], c[1 - g], ids.data(), uint32_t( ids.size() ) );
                R.carry_over( r[g], r[1 - g], ids.data(), uint32_t( ids.size() ) );
                break; }
            case 6: { // effect source of a node there, some excepted
                const auto list = listOf( C, c[g] );
                if( list.empty() ) break;
                const uint32_t id = list[draw( uint32_t( list.size() ) )].id;
                std::vector<uint32_t> except;
                for( const auto& n : list ) if( chance( 40 ) ) except.push_back( n.id );
                if( chance( 20 ) ) except.push_back( 1 + draw( 13 ) );
                const uint32_t a = C.effect_source( c[g], id, except.data(), uint32_t( except.size() ) );
                const uint32_t b = R.effect_source( r[g], id, except.data(), uint32_t( except.size() ) );
                if( a != b ) fail( "effect sources" );
                digests.add( a );
                ++sources; foreign += a != id;
                break; }
            case 7: // the replacement published: swapped, the old one freed and renewed
                std::swap( c[0], c[1] ); std::swap( r[0], r[1] );
                if( chance( 50 ) ) { C.destroy( c[1] ); R.destroy( r[1] ); c[1] = C.create(); r[1] = R.create(); }
                break;
            }
            compare( c[0], r[0] ); compare( c[1], r[1] );
            fold( C, c[0] ); fold( C, c[1] );
        }
        for( int i = 0; i < 2; ++i ) { C.destroy( c[i] ); R.destroy( r[i] ); }
        if( run % 4 == 3 ) digests.end();
    }
    if( carried < 1000 || sources < 1000 || foreign < 300 ) { std::fprintf( stderr, "engine-graph-nodes-diff: too little coverage (%zu carried, %zu sources, %zu elsewhere)\n", carried, sources, foreign ); return 1; }
    std::printf( "engine-graph-nodes-diff: %zu steps equal (%zu carried over, %zu effect sources, %zu elsewhere)\n", step, carried, sources, foreign );
    return digests.finish( record, path, "engine-graph-nodes-diff" );
}
