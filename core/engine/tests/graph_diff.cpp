// SPDX-License-Identifier: AGPL-3.0-or-later
// engine-graph-diff (RFC 0049 step 1): the Rust planner (core/engine/rust/src/plan.rs) against the C++ (graph_cpp.cpp),
// byte for byte, on random graphs (shared engines, plugin groups and riders, ring-out routes, parts sharing a note limit,
// lanes and controls, taps, harmonies, bad routes and cycles), and on the plans recorded from the test suite
// (OSCAIRN_GRAPH_RECORD; the files given as arguments), whose recorded outputs both must give again.
// Usage: oscairn-graph-diff-test [record] DIGESTS [plans files...]; oscairn-graph-diff-test merge OUT FILES... (docs/developer-guide.md)
#include "../src/graph_plan.h"
#include "graph_digests.h"

#include <algorithm>
#include <cstdio>
#include <fstream>
#include <iterator>
#include <map>
#include <set>
#include <string>

using namespace oscairn::graph_plan;

namespace
{
    uint64_t state = 0x9E3779B97F4A7C15ull;
    uint32_t draw( uint32_t n ) // one draw per statement: argument order differs between compilers
    {
        state ^= state << 13; state ^= state >> 7; state ^= state << 17;
        return uint32_t( ( state >> 11 ) % n );
    }
    bool chance( uint32_t percent ) { return draw( 100 ) < percent; }

    std::vector<uint8_t> rust( const std::vector<uint8_t>& in )
    {
        size_t size = 0;
        uint8_t* bytes = rust_graph_plan( in.data(), in.size(), &size );
        if( !bytes ) return { 0xFF };
        std::vector<uint8_t> out( bytes, bytes + size );
        rust_graph_plan_free( bytes, size );
        return out;
    }

    Input randomInput()
    {
        Input in;
        in.ramped = chance( 20 );
        in.workerGroups = chance( 80 );
        in.workerRest = uint8_t( draw( 3 ) );
        in.maxFrames = chance( 90 ) ? 256 : 16384;
        in.layoutInputs = { { 0, 2 } };
        if( chance( 30 ) ) in.layoutInputs.push_back( { 7, 1 } );
        in.layoutOutputs = { { 0, 2 } };
        if( chance( 30 ) ) in.layoutOutputs.push_back( { 3, 2 } );
        const uint32_t count = draw( 9 );
        const uint32_t engines = 1 + draw( 3 ), hosts = 3 + draw( 12 );
        std::vector<uint32_t> ids;
        uint32_t id = 0;
        for( uint32_t i = 0; i < count; ++i )
        {
            const uint32_t step = 1 + draw( 3 );
            id += step;
            ids.push_back( id );
            Node n;
            n.id = id;
            const uint32_t host = draw( hosts );
            n.host = chance( 85 ) ? 100 + i : host;
            const uint32_t group = draw( 4 );
            n.group = chance( 80 ) ? 200 + i : group;
            n.retiring = chance( 15 );
            const uint32_t ports = draw( 3 );
            for( uint32_t p = 0; p < ports; ++p ) { const uint32_t channels = 1 + draw( 2 ); n.inputs.push_back( { p * 2, channels } ); n.audioInputs += channels; }
            const uint32_t outs = 1 + draw( 2 );
            for( uint32_t p = 0; p < outs; ++p ) { const uint32_t channels = 1 + draw( 2 ); n.outputs.push_back( { p * 3, channels } ); n.audioOutputs += channels; }
            if( chance( 6 ) ) { const uint32_t wide = 63 + draw( 3 ); n.inputs.push_back( { 8, wide } ); n.audioInputs += wide; n.outputs.push_back( { 9, wide } ); n.audioOutputs += wide; } // a group's route limit
            if( chance( 5 ) ) n.audioOutputs += 1; // held channels no longer the host's
            n.ringsOut = chance( 25 );
            n.context = chance( 30 );
            if( n.context )
            {
                n.engine = draw( engines );
                const uint32_t buses = 1 + draw( 3 );
                for( uint32_t b = 0; b < buses; ++b ) { const uint32_t channels = 1 + draw( 2 ); n.engineBuses.push_back( channels ); n.engineOutputs += channels; }
                n.bus = draw( buses );
                if( chance( 2 ) ) n.bus = buses; // past the engine's buses
                n.channel = uint16_t( draw( 16 ) );
                n.engineInputs = 2;
                if( chance( 3 ) ) n.engineInputs = badChannels;
            }
            n.lane = draw( 3 );
            n.groupable = chance( 70 );
            n.late = chance( 30 );
            in.nodes.push_back( std::move( n ) );
        }
        auto oneStep = [&]( uint32_t a, uint32_t b ) { // the same node, or two sounds of one engine
            const Node* x = nullptr; const Node* y = nullptr;
            for( const auto& n : in.nodes ) { if( n.id == a ) x = &n; if( n.id == b ) y = &n; }
            return a == b || ( x && y && x->context && y->context && x->engine == y->engine );
        };
        // Mostly forward edges (from a lower ID), some back: cycles now and then.
        auto node = [&]( bool external, uint32_t end ) {
            if( ids.empty() || ( external && chance( 25 ) ) ) return end;
            const uint32_t k = draw( uint32_t( ids.size() ) );
            return ids[k];
        };
        auto port = [&]( uint32_t n, bool source ) -> std::pair<uint32_t, uint32_t> { // a port and its channels at the endpoint
            if( n == graphInput || n == graphOutput )
            {
                const auto& layout = n == graphInput ? in.layoutInputs : in.layoutOutputs;
                const uint32_t k = draw( uint32_t( layout.size() ) );
                return { layout[k].id, layout[k].channels };
            }
            for( const auto& x : in.nodes ) if( x.id == n )
            {
                if( source && x.ringsOut && chance( 20 ) ) return { ringOutPort, ringOutChannels };
                const auto& ports = source ? x.outputs : x.inputs;
                if( ports.empty() || draw( 1000 ) < 4 ) return { 99, 2 }; // no such port
                const uint32_t k = draw( uint32_t( ports.size() ) );
                return { ports[k].id, ports[k].channels };
            }
            return { 0, 2 };
        };
        const uint32_t routes = draw( 14 );
        for( uint32_t i = 0; i < routes; ++i )
        {
            Route r;
            r.from.node = node( true, graphInput );
            r.to.node = node( true, graphOutput );
            if( draw( 1000 ) < 4 ) r.to.node = 1000; // a node that is not there
            if( r.from.node != graphInput && r.to.node != graphOutput && r.from.node > r.to.node && chance( 97 ) ) std::swap( r.from.node, r.to.node );
            if( oneStep( r.from.node, r.to.node ) && chance( 95 ) ) continue; // one step: a cycle
            const auto [fp, fc] = port( r.from.node, true );
            const auto [tp, tc] = port( r.to.node, false );
            r.from.port = fp; r.to.port = tp;
            r.channels = 1 + draw( 2 );
            const uint32_t fch = draw( fc );
            r.from.channel = fch;
            const uint32_t tch = draw( tc );
            r.to.channel = tch;
            if( chance( 97 ) ) { r.from.channel = 0; r.to.channel = 0; r.channels = std::min( fc, tc ); }
            const uint32_t gain = draw( 33 );
            r.gain = ( double( gain ) - 16 ) / 4;
            for( auto& l : r.live ) { const uint32_t slot = draw( 4 ); l = chance( 30 ) ? uint8_t( slot ) : 0; }
            in.routes.push_back( r );
        }
        std::map<std::pair<uint32_t, uint32_t>, NoteEdge> notes;
        const uint32_t edges = draw( 10 );
        for( uint32_t i = 0; i < edges; ++i )
        {
            NoteEdge e;
            e.from = node( true, graphInput );
            e.to = node( false, 0 );
            if( e.from != graphInput && e.from > e.to && chance( 97 ) ) std::swap( e.from, e.to );
            if( oneStep( e.from, e.to ) && chance( 95 ) ) continue;
            if( e.to == graphInput ) continue;
            const uint32_t route = draw( 20 );
            e.route = chance( 90 ) ? 300 + i : route;
            e.zones = draw( 3 );
            e.part = draw( 3 );
            e.draining = chance( 20 );
            notes[{ e.from, e.to }] = e;
        }
        for( const auto& [key, e] : notes ) in.notes.push_back( e );
        std::map<std::pair<uint32_t, uint32_t>, Mapping> mappings;
        std::map<std::pair<uint32_t, uint32_t>, ControlLane> controls;
        auto targetParams = [&]( uint32_t target ) {
            for( auto& x : in.nodes ) if( x.id == target && x.params.empty() )
            {
                const uint32_t params = 1 + draw( 4 );
                for( uint32_t p = 0; p < params; ++p ) { const bool stepped = chance( 30 ); const bool readonly = chance( 15 ); x.params.push_back( { p, -1.0 * p, 2.0 + p, stepped, readonly } ); }
            }
        };
        const uint32_t lanes = ids.size() > 1 ? draw( 5 ) : 0;
        for( uint32_t i = 0; i < lanes; ++i )
        {
            uint32_t source = node( false, 0 );
            uint32_t target = node( false, 0 );
            if( source == target ) continue;
            if( source > target && chance( 97 ) ) std::swap( source, target );
            targetParams( target );
            const uint32_t lane = draw( 3 );
            const uint32_t param = draw( 5 );
            if( chance( 50 ) ) mappings[{ source, lane }] = { source, lane, target, param };
            else controls[{ source, lane }].targets.push_back( { target, param } );
            controls[{ source, lane }].source = source; controls[{ source, lane }].lane = lane;
        }
        for( const auto& [key, m] : mappings ) in.mappings.push_back( m );
        for( const auto& [key, c] : controls ) if( !c.targets.empty() ) in.controls.push_back( c );
        const uint32_t taps = draw( 3 );
        for( uint32_t i = 0; i < taps; ++i ) { const uint32_t from = node( true, graphInput ); in.taps.push_back( { chance( 5 ) ? 1000 : from } ); }
        const uint32_t harmonies = draw( 3 );
        for( uint32_t i = 0; i < harmonies; ++i )
        {
            Harmony h;
            const uint32_t members = draw( 3 );
            for( uint32_t k = 0; k < members; ++k ) h.nodes.push_back( node( true, 1000 ) );
            in.harmonies.push_back( h );
        }
        return in;
    }

    // A file of recorded plans: each an input and its output (or its digest), each a u32 size then its bytes.
    template<class Each> bool readPlans( const char* path, Each each )
    {
        std::ifstream file( path, std::ios::binary );
        const std::vector<uint8_t> bytes( ( std::istreambuf_iterator<char>( file ) ), std::istreambuf_iterator<char>() );
        if( !file.good() && !file.eof() ) { std::fprintf( stderr, "cannot read %s\n", path ); return false; }
        size_t at = 0;
        auto next = [&]( std::vector<uint8_t>& item ) {
            uint32_t size = 0;
            if( bytes.size() - at < 4 ) return false;
            std::memcpy( &size, bytes.data() + at, 4 ); at += 4;
            if( bytes.size() - at < size ) return false;
            item.assign( bytes.begin() + std::ptrdiff_t( at ), bytes.begin() + std::ptrdiff_t( at + size ) ); at += size;
            return true;
        };
        std::vector<uint8_t> in, out;
        while( at < bytes.size() )
        {
            if( !next( in ) || !next( out ) ) { std::fprintf( stderr, "%s: truncated at byte %zu\n", path, at ); return false; }
            each( in, out );
        }
        return true;
    }

    // A plan kept in suite.plans as 8 bytes: FNV-1a over its bytes (every output is longer, so a file may hold either).
    std::vector<uint8_t> digest( const std::vector<uint8_t>& bytes )
    {
        uint64_t h = 0xcbf29ce484222325ull;
        for( const auto b : bytes ) { h ^= b; h *= 0x100000001b3ull; }
        std::vector<uint8_t> out( 8 );
        for( size_t i = 0; i < 8; ++i ) out[i] = uint8_t( h >> ( 8 * i ) );
        return out;
    }
    std::vector<uint8_t> kept( const std::vector<uint8_t>& recorded, std::vector<uint8_t> plan ) { return recorded.size() == 8 ? digest( plan ) : plan; }

    int failures = 0;
    void compare( const std::vector<uint8_t>& in, const std::vector<uint8_t>& cpp, const std::vector<uint8_t>& rs, const char* what, size_t index )
    {
        if( cpp == rs ) return;
        if( ++failures <= 3 )
        {
            std::fprintf( stderr, "%s %zu: the planners differ\n", what, index );
            std::ofstream( "graph-diff-input.bin", std::ios::binary ).write( reinterpret_cast<const char*>( in.data() ), std::streamsize( in.size() ) );
        }
    }
}

int main( int argc, char** argv )
{
    if( argc > 2 && std::string( argv[1] ) == "merge" ) // merge OUT FILES...: each distinct input once, with its output's digest
    {
        std::set<std::vector<uint8_t>> seen;
        std::ofstream out( argv[2], std::ios::binary );
        for( int a = 3; a < argc; ++a )
            if( !readPlans( argv[a], [&]( const std::vector<uint8_t>& in, const std::vector<uint8_t>& plan ) {
                    if( !seen.insert( in ).second ) return;
                    const auto digested = digest( plan );
                    for( const auto* bytes : { &in, &digested } )
                    {
                        const uint32_t size = uint32_t( bytes->size() );
                        out.write( reinterpret_cast<const char*>( &size ), 4 ).write( reinterpret_cast<const char*>( bytes->data() ), std::streamsize( size ) );
                    } } ) )
                return 1;
        std::printf( "%zu distinct plans\n", seen.size() );
        return out.good() ? 0 : 1;
    }
    bool record; const char* path; int rest;
    if( !digestArgs( argc, argv, record, path, rest ) ) { std::fprintf( stderr, "usage: oscairn-graph-diff-test [record] DIGESTS [plans files...]\n" ); return 2; }
    Digests digests; // each plan's bytes, a line per built graph and per 1000 random graphs
    auto fold = [&]( const std::vector<uint8_t>& plan ) { digests.add( uint32_t( plan.size() ) ); digests.bytes( plan.data(), plan.size() ); };
    // Two rules the random graphs reach too seldom, built by hand: a group's route limit taken at exactly its 64 channels,
    // and a lane's per-note events addressing the first of the target's connections that shares its ledger.
    {
        auto node = []( uint32_t id, uint32_t channels ) {
            Node n; n.id = id; n.host = id; n.group = id; n.lane = 1; n.groupable = true;
            n.inputs = n.outputs = { { 0, channels } }; n.audioInputs = n.audioOutputs = channels;
            return n; };
        Input in;
        in.workerGroups = true; in.maxFrames = 256; in.layoutInputs = in.layoutOutputs = { { 0, 2 } };
        in.nodes = { node( 1, 64 ), node( 2, 64 ), node( 3, 2 ) };
        in.nodes[2].params = { { 5, 0, 1, false, false } };
        in.routes.push_back( { { 1, 0, 0 }, { 2, 0, 0 }, 64, 1, {} } );
        in.notes = { { 1, 3, 7, 0, 0, false }, { 2, 3, 7, 0, 0, false } }; // one ledger for both (as takeNotes can leave)
        in.mappings = { { 2, 0, 3, 5 } };
        const auto out = planCpp( in );
        const auto bytes = encode( in );
        compare( bytes, encode( out ), rust( bytes ), "built graph", 0 );
        fold( encode( out ) ); digests.end();
        const auto lane = std::find_if( out.steps.begin(), out.steps.end(), []( const Step& s ) { return s.node == 2; } );
        if( out.grouped != std::vector<uint32_t>{ 2 } || lane == out.steps.end() || lane->routes.size() != 1 || lane->routes[0].notes != 0 )
        {
            std::fprintf( stderr, "built graph: node 2 should join node 1's group, and the lane address the target's first connection\n" );
            return 1;
        }
    }

    // Random graphs, with what they reached counted: the generator must keep reaching every rule.
    size_t planned = 0, cycles = 0, invalid = 0, ranges = 0, grouped = 0, fused = 0, contexts = 0, peers = 0, laneNotes = 0, controls = 0, taps = 0, harmonies = 0, rests = 0, late = 0, ringOuts = 0;
    for( size_t i = 0; i < 200000; ++i )
    {
        const auto input = randomInput();
        const auto in = encode( input );
        const auto out = planCpp( input );
        compare( in, encode( out ), rust( in ), "random graph", i );
        fold( encode( out ) );
        if( i % 1000 == 999 ) digests.end();
        if( out.error == 1 ) ++cycles;
        else if( out.error == 2 ) ++invalid;
        else if( out.error == 3 ) ++ranges;
        else ++planned;
        grouped += !out.grouped.empty();
        controls += !out.controls.empty();
        taps += !out.taps.empty();
        for( const auto& s : out.steps )
        {
            fused += !s.fused.empty(); contexts += !s.contexts.empty(); harmonies += s.harmony >= 0; rests += s.mayRest; late += s.late; ringOuts += s.ringOut;
            for( const auto& n : s.notes ) peers += !n.peers.empty();
            for( const auto& r : s.routes ) laneNotes += r.notes >= 0;
        }
    }
    std::printf( "random graphs: %zu planned, %zu cycles, %zu invalid, %zu out of range; with groups %zu, fused steps %zu, shared steps %zu, "
                 "peers %zu, lanes to notes %zu, controls %zu, taps %zu, harmonies %zu, resting %zu, late %zu, ring-out %zu\n",
                 planned, cycles, invalid, ranges, grouped, fused, contexts, peers, laneNotes, controls, taps, harmonies, rests, late, ringOuts );
    for( const size_t reached : { planned, cycles, invalid, ranges, grouped, fused, contexts, peers, laneNotes, controls, taps, harmonies, rests, late, ringOuts } )
        if( reached < 20 ) { std::fprintf( stderr, "the random graphs no longer reach every rule\n" ); return 1; }

    // The recorded plans: each input's recorded output, from both.
    size_t recorded = 0;
    for( int a = rest; a < argc; ++a )
        if( !readPlans( argv[a], [&]( const std::vector<uint8_t>& in, const std::vector<uint8_t>& out ) {
                compare( in, out, kept( out, encode( planCpp( decode<Input>( in.data(), in.size() ) ) ) ), "recorded plan (C++)", recorded );
                compare( in, out, kept( out, rust( in ) ), "recorded plan (Rust)", recorded );
                ++recorded; } ) )
            return 1;
    std::printf( "recorded plans: %zu\n", recorded );
    if( failures ) std::fprintf( stderr, "%d differences\n", failures );
    const int replayed = digests.finish( record, path, "engine-graph-diff" );
    return failures || replayed ? 1 : 0;
}
