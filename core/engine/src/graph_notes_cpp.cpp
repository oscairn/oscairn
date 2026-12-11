// SPDX-License-Identifier: AGPL-3.0-or-later
// The C++ note side (graph_edit.h's oscairn_graph_note_edits): Graph's note connections, draining marks, taps and
// harmonies as they were, moved over plain data, the reference the Rust (core/engine/rust/src/edit_notes.rs) is compared
// with. Deleted once the Rust is proven (RFC 0049 step 1).
#include "graph_edit.h"
#include "engine_core.h"
#include "oscairn/graph.h"
#include <oscairn-clap/harmony.h>

#include <map>
#include <memory>
#include <set>
#include <vector>

using oscairn::graphInput;
using oscairn::NoteZone;

namespace
{
    // One audio-thread ledger per note connection, in the engine core; shared by successive compiled plans.
    // ports: its note ports, MIDI's notes on every one; clap: a bit for each taking CLAP notes.
    struct NoteRoute
    {
        oscairn_route* const ledger;
        explicit NoteRoute( uint32_t ports, uint16_t clap = 0, uint32_t fadeFrames = 0 ) : ledger( rust_core_route_new( ports, clap, fadeFrames ) ) {}
        ~NoteRoute() { rust_core_route_free( ledger ); }
        NoteRoute( const NoteRoute& ) = delete;
        NoteRoute& operator=( const NoteRoute& ) = delete;
    };
    // A harmony's input (setHarmonies): the notes through its zones, and the last harmony sent.
    struct HeldKeys { NoteRoute route{ 16u }; oscairn_harmony_t last{}; };
    using Edge = std::pair<uint32_t, uint32_t>;
    std::vector<NoteZone> zonesOf( const void* zones, uint32_t count ) { const auto* z = static_cast<const NoteZone*>( zones ); return { z, z + count }; }
}

struct oscairn_graph_notes
{
    std::map<Edge, std::shared_ptr<NoteRoute>> edges;
    std::map<Edge, std::vector<NoteZone>> zones;
    std::set<Edge> draining;
    struct Tap { oscairn_graph_tap_staged tap; std::vector<NoteZone> zones; std::shared_ptr<NoteRoute> route; };
    std::vector<Tap> taps;
    struct Harmony { oscairn_graph_harmony_staged harmony; std::vector<NoteZone> zones; std::vector<uint32_t> nodes; std::shared_ptr<HeldKeys> held; };
    std::vector<Harmony> harmonies;
    // What the lists hand out, made again after each change.
    std::vector<oscairn_graph_note> list;
    std::vector<uint32_t> drainingList;
    std::vector<oscairn_graph_tap_staged> tapList;
    std::vector<oscairn_graph_harmony_staged> harmonyList;
    void listed()
    {
        list.clear();
        for( const auto& [edge, route] : edges )
        {
            const auto z = zones.find( edge );
            list.push_back( { edge.first, edge.second, route->ledger, z == zones.end() ? nullptr : z->second.data(), z == zones.end() ? 0u : uint32_t( z->second.size() ) } );
        }
        drainingList.clear();
        for( const auto& [from, to] : draining ) { drainingList.push_back( from ); drainingList.push_back( to ); }
        tapList.clear();
        for( auto& t : taps ) { auto s = t.tap; s.zones = t.zones.data(); s.zone_count = uint32_t( t.zones.size() ); s.ledger = t.route->ledger; tapList.push_back( s ); }
        harmonyList.clear();
        for( auto& h : harmonies )
        {
            auto s = h.harmony; s.zones = h.zones.data(); s.zone_count = uint32_t( h.zones.size() ); s.nodes = h.nodes.data(); s.node_count = uint32_t( h.nodes.size() );
            s.ledger = h.held->route.ledger; s.last = &h.held->last; harmonyList.push_back( s );
        }
    }
};
struct oscairn_graph_hold { std::vector<std::shared_ptr<const void>> kept; };

namespace
{
    using Notes = oscairn_graph_notes;
    Notes* create() { auto* n = new Notes; n->listed(); return n; }
    void destroy( Notes* n ) { delete n; }
    void connect( Notes* n, uint32_t from, uint32_t to, const void* zones, uint32_t count, uint32_t ports, uint16_t clap, uint32_t fadeFrames )
    {
        const Edge key{ from, to };
        if( !n->edges.contains( key ) ) n->edges.emplace( key, std::make_shared<NoteRoute>( ports, clap, fadeFrames ) );
        if( !count ) n->zones.erase( key ); else n->zones[key] = zonesOf( zones, count );
        n->listed();
    }
    void disconnect( Notes* n, uint32_t from, uint32_t to ) { n->edges.erase( { from, to } ); n->zones.erase( { from, to } ); n->draining.erase( { from, to } ); n->listed(); }
    void setDraining( Notes* n, uint32_t from, uint32_t to, bool draining )
    {
        if( draining ) n->draining.insert( { from, to } ); else n->draining.erase( { from, to } );
        n->listed();
    }
    void eraseNode( Notes* n, uint32_t node, bool draining )
    {
        auto touches = [&]( const Edge& e ) { return e.first == node || e.second == node; };
        std::erase_if( n->edges, [&]( const auto& e ) { return touches( e.first ); } );
        std::erase_if( n->zones, [&]( const auto& e ) { return touches( e.first ); } );
        if( draining ) std::erase_if( n->draining, touches );
        n->listed();
    }
    Notes* save( const Notes* n ) { auto* s = new Notes; s->edges = n->edges; s->zones = n->zones; s->listed(); return s; }
    void restore( Notes* n, const Notes* s ) { n->edges = s->edges; n->zones = s->zones; n->listed(); }
    void carryOver( Notes* n, const Notes* current, const uint32_t* ids, uint32_t count )
    {
        const std::set<uint32_t> carried( ids, ids + count );
        for( const auto& [edge, route] : current->edges )
            if( carried.count( edge.second ) && ( carried.count( edge.first ) || edge.first == graphInput ) )
            {
                n->edges.emplace( edge, route ); n->draining.insert( edge );
                if( const auto z = current->zones.find( edge ); z != current->zones.end() ) n->zones[edge] = z->second;
            }
        n->listed();
    }
    void takeNotes( Notes* n, const oscairn_graph_facts* f, const Notes* current, uint32_t from, uint32_t node )
    {
        for( const auto& [edge, route] : current->edges )
        {
            if( edge.second != from ) continue;
            const Edge key{ edge.first, node };
            if( edge.first == graphInput ) { if( auto it = n->edges.find( key ); it != n->edges.end() ) it->second = route; continue; } // with none, they are released
            if( !f->retiring( f->context, edge.first ) || n->edges.contains( key ) ) continue;
            n->edges.emplace( key, route ); n->draining.insert( key );
            if( const auto z = current->zones.find( edge ); z != current->zones.end() ) n->zones[key] = z->second;
        }
        n->listed();
    }
    void setTaps( Notes* n, const oscairn_graph_tap_staged* taps, uint32_t count, const int32_t* kept )
    {
        std::vector<Notes::Tap> taken;
        for( uint32_t i = 0; i < count; ++i )
            taken.push_back( { taps[i], zonesOf( taps[i].zones, taps[i].zone_count ), kept[i] >= 0 ? n->taps[size_t( kept[i] )].route : std::make_shared<NoteRoute>( 16u ) } );
        n->taps.swap( taken );
        n->listed();
    }
    void setHarmonies( Notes* n, const oscairn_graph_harmony_staged* harmonies, uint32_t count, const int32_t* kept )
    {
        std::vector<Notes::Harmony> taken;
        for( uint32_t i = 0; i < count; ++i )
        {
            const auto& h = harmonies[i];
            taken.push_back( { h, zonesOf( h.zones, h.zone_count ), { h.nodes, h.nodes + h.node_count }, kept[i] >= 0 ? n->harmonies[size_t( kept[i] )].held : std::make_shared<HeldKeys>() } );
        }
        n->harmonies.swap( taken );
        n->listed();
    }
    uint32_t connections( const Notes* n, const oscairn_graph_note** data ) { *data = n->list.data(); return uint32_t( n->list.size() ); }
    uint32_t draining( const Notes* n, const uint32_t** pairs ) { *pairs = n->drainingList.data(); return uint32_t( n->drainingList.size() / 2 ); }
    uint32_t tapsOf( const Notes* n, const oscairn_graph_tap_staged** data ) { *data = n->tapList.data(); return uint32_t( n->tapList.size() ); }
    uint32_t harmoniesOf( const Notes* n, const oscairn_graph_harmony_staged** data ) { *data = n->harmonyList.data(); return uint32_t( n->harmonyList.size() ); }
    oscairn_graph_hold* hold( const Notes* n )
    {
        auto* h = new oscairn_graph_hold;
        for( const auto& [edge, route] : n->edges ) h->kept.push_back( route );
        for( const auto& t : n->taps ) h->kept.push_back( t.route );
        for( const auto& m : n->harmonies ) h->kept.push_back( m.held );
        return h;
    }
    void release( oscairn_graph_hold* h ) { delete h; }
}

extern "C" const oscairn_graph_note_edits cpp_graph_note_edits{ create, destroy, connect, disconnect, setDraining, eraseNode, save, restore, carryOver, takeNotes,
                                                               setTaps, setHarmonies, connections, draining, tapsOf, harmoniesOf, hold, release };
