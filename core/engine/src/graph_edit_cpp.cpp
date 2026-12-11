// SPDX-License-Identifier: AGPL-3.0-or-later
// The C++ edits (graph_edit.h): Graph's audio-route staging and edit checks as they were, moved over plain data, the
// reference the Rust (core/engine/rust/src/edit.rs) is compared with. Deleted once the Rust is proven (RFC 0049 step 1).
#include "graph_edit.h"
#include "oscairn/graph.h"

#include <algorithm>
#include <cmath>
#include <set>
#include <vector>

using oscairn::AudioConnection;
using oscairn::AudioEndpoint;
using oscairn::graphInput;
using oscairn::graphOutput;
using oscairn::NoteZone;
static_assert( sizeof( AudioConnection ) == sizeof( oscairn_graph_route ) && offsetof( AudioConnection, channels ) == offsetof( oscairn_graph_route, channels )
               && offsetof( AudioConnection, gain ) == offsetof( oscairn_graph_route, gain ) && offsetof( AudioConnection, live ) == offsetof( oscairn_graph_route, live ) );

struct oscairn_graph_routes
{
    std::vector<AudioConnection> routes;
    std::vector<oscairn_graph_port> inputs, outputs; // the graph's layout
    uint32_t inputChannels = 0, outputChannels = 0;
};

namespace
{
    using Routes = oscairn_graph_routes;
    constexpr uint32_t ringOutPort = oscairn::Graph::ringOutPort, ringOutChannels = oscairn::Graph::ringOutChannels;
    struct Fail { int code; };

    std::vector<oscairn_graph_port> portsOf( const oscairn_graph_facts* f, uint32_t node, bool outputs )
    {
        std::vector<oscairn_graph_port> ports( 16 );
        uint32_t n = f->ports( f->context, node, outputs, ports.data(), uint32_t( ports.size() ) );
        if( n > ports.size() ) { ports.resize( n ); n = f->ports( f->context, node, outputs, ports.data(), n ); }
        ports.resize( n );
        return ports;
    }
    std::vector<uint32_t> mainPorts( const oscairn_graph_facts* f, uint32_t node, bool input )
    {
        std::vector<uint32_t> ids( 16 );
        uint32_t n = f->main_ports( f->context, node, input, ids.data(), uint32_t( ids.size() ) );
        if( n > ids.size() ) { ids.resize( n ); n = f->main_ports( f->context, node, input, ids.data(), n ); }
        ids.resize( n );
        return ids;
    }
    int run( auto&& body ) { try { body(); return OSCAIRN_GRAPH_OK; } catch( const Fail& f ) { return f.code; } }

    void checkSource( const Routes& g, const oscairn_graph_facts* f, uint32_t from, bool audio )
    {
        if( from == graphInput && ( !audio || g.inputChannels ) )
            return;
        if( !f->exists( f->context, from ) )
            throw Fail{ OSCAIRN_GRAPH_NO_SOURCE };
        if( audio ? f->channels( f->context, from, true ) == 0 : f->note_ports( f->context, from, true ) == 0 )
            throw Fail{ audio ? OSCAIRN_GRAPH_SOURCE_NO_AUDIO : OSCAIRN_GRAPH_SOURCE_NO_NOTES };
    }
    void checkDestination( const Routes& g, const oscairn_graph_facts* f, uint32_t to, bool audio )
    {
        if( to == graphOutput && audio && g.outputChannels )
            return;
        if( !f->exists( f->context, to ) )
            throw Fail{ OSCAIRN_GRAPH_NO_DESTINATION };
        if( audio ? f->channels( f->context, to, false ) == 0 : f->note_ports( f->context, to, false ) == 0 )
            throw Fail{ audio ? OSCAIRN_GRAPH_DESTINATION_NO_AUDIO : OSCAIRN_GRAPH_DESTINATION_NO_NOTES };
    }
    uint32_t resolve( const Routes& g, const oscairn_graph_facts* f, const AudioEndpoint& e, bool source, uint32_t count )
    {
        std::vector<oscairn_graph_port> nodePorts;
        const std::vector<oscairn_graph_port>* ports = nullptr;
        if( source && e.node == graphInput ) ports = &g.inputs;
        else if( !source && e.node == graphOutput ) ports = &g.outputs;
        else
        {
            if( !f->exists( f->context, e.node ) ) throw Fail{ OSCAIRN_GRAPH_UNKNOWN_ENDPOINT };
            nodePorts = portsOf( f, e.node, source ); ports = &nodePorts;
            if( source && e.port == ringOutPort && f->rings_out( f->context, e.node ) )
            {
                if( !count || e.channel >= ringOutChannels || count > ringOutChannels - e.channel ) throw Fail{ OSCAIRN_GRAPH_CHANNEL_RANGE };
                return f->channels( f->context, e.node, true ) + e.channel;
            }
        }
        uint32_t offset = 0;
        for( const auto& p : *ports )
        {
            if( p.id == e.port )
            {
                if( !count || e.channel >= p.channels || count > p.channels - e.channel ) throw Fail{ OSCAIRN_GRAPH_CHANNEL_RANGE };
                return offset + e.channel;
            }
            offset += p.channels;
        }
        throw Fail{ OSCAIRN_GRAPH_UNKNOWN_PORT };
    }
    void connectBatch( Routes& g, const oscairn_graph_facts* f, const std::vector<AudioConnection>& connections )
    {
        // Stage the whole operation locally: invalid ranges or limits cannot leave
        // half of a mono-to-stereo connection in the editable graph.
        auto next = g.routes;
        for( const auto& c : connections )
        {
            resolve( g, f, c.from, true, c.channels ); resolve( g, f, c.to, false, c.channels );
            if( !std::isfinite( c.gain ) || std::abs( c.gain ) > 16 )
                throw Fail{ OSCAIRN_GRAPH_GAIN };
            for( uint32_t i = 0; i < c.channels; ++i )
            {
                AudioConnection channel = c; channel.channels = 1; channel.from.channel += i; channel.to.channel += i;
                auto existing = std::find_if( next.begin(), next.end(), [&]( const auto& r ) { return r.from == channel.from && r.to == channel.to && r.live == channel.live; } );
                if( existing != next.end() ) existing->gain = c.gain;
                else
                {
                    if( next.size() == oscairn::Graph::maxAudioConnections ) throw Fail{ OSCAIRN_GRAPH_ROUTE_LIMIT };
                    next.push_back( channel );
                }
            }
        }
        g.routes.swap( next );
    }
    bool zonesValid( const void* zones, uint32_t count )
    {
        const auto* z = static_cast<const NoteZone*>( zones );
        return count <= oscairn::NoteZones::capacity && std::all_of( z, z + count, []( const NoteZone& x ) { return x.valid(); } );
    }
    float liveAt( const float* live, uint8_t slot ) { return live[slot]; } // Graph::liveGain: every slot of a uint8_t is below 256

    Routes* create( const oscairn_graph_port* inputs, uint32_t ni, const oscairn_graph_port* outputs, uint32_t no )
    {
        auto* g = new Routes;
        g->inputs.assign( inputs, inputs + ni ); g->outputs.assign( outputs, outputs + no );
        for( const auto& p : g->inputs ) g->inputChannels += p.channels;
        for( const auto& p : g->outputs ) g->outputChannels += p.channels;
        return g;
    }
    void destroy( Routes* g ) { delete g; }
    uint32_t get( const Routes* g, const oscairn_graph_route** data )
    {
        *data = reinterpret_cast<const oscairn_graph_route*>( g->routes.data() );
        return uint32_t( g->routes.size() );
    }
    void set( Routes* g, const oscairn_graph_route* data, uint32_t count )
    {
        const auto* r = reinterpret_cast<const AudioConnection*>( data );
        g->routes.assign( r, r + count );
    }
    int connect( Routes* g, const oscairn_graph_facts* f, const oscairn_graph_route* in, uint32_t count )
    {
        const auto* r = reinterpret_cast<const AudioConnection*>( in );
        return run( [&] { connectBatch( *g, f, std::vector<AudioConnection>( r, r + count ) ); } );
    }
    int connectNodes( Routes* g, const oscairn_graph_facts* f, uint32_t from, uint32_t to )
    {
        return run( [&] {
            checkSource( *g, f, from, true );
            checkDestination( *g, f, to, true );
            auto mainChannels = [&]( uint32_t node, bool input ) {
                const bool external = node == graphInput || node == graphOutput;
                const auto ports = external ? ( input ? g->outputs : g->inputs ) : portsOf( f, node, !input );
                const auto ids = external ? std::vector<uint32_t>{ ports.front().id } : mainPorts( f, node, input );
                std::vector<AudioEndpoint> result;
                for( auto id : ids ) for( const auto& p : ports ) if( p.id == id )
                    for( uint32_t c = 0; c < p.channels; ++c ) result.push_back( { node, id, c } );
                return result;
            };
            const auto source = mainChannels( from, false ), destination = mainChannels( to, true );
            std::vector<AudioConnection> connections;
            const auto count = source.size() == 1 && destination.size() == 2 ? 2 : std::min( source.size(), destination.size() );
            for( size_t i = 0; i < count; ++i ) connections.push_back( { source[std::min( i, source.size() - 1 )], destination[i] } );
            connectBatch( *g, f, connections );
        } );
    }
    int disconnect( Routes* g, const oscairn_graph_facts* f, const oscairn_graph_route* in, bool sameLive )
    {
        const auto& c = *reinterpret_cast<const AudioConnection*>( in );
        return run( [&] {
            resolve( *g, f, c.from, true, c.channels ); resolve( *g, f, c.to, false, c.channels );
            std::erase_if( g->routes, [&]( const AudioConnection& r ) {
                return r.from.node == c.from.node && r.to.node == c.to.node && ( !sameLive || r.live == c.live ) &&
                    r.from.port == c.from.port && r.to.port == c.to.port &&
                    r.from.channel >= c.from.channel && r.from.channel - c.from.channel < c.channels &&
                    r.to.channel >= c.to.channel && r.to.channel - c.to.channel == r.from.channel - c.from.channel;
            } );
        } );
    }
    void disconnectNodes( Routes* g, uint32_t from, uint32_t to )
    {
        std::erase_if( g->routes, [&]( const AudioConnection& c ) { return c.from.node == from && c.to.node == to; } );
    }
    void eraseNode( Routes* g, uint32_t node )
    {
        std::erase_if( g->routes, [&]( const auto& e ) { return e.from.node == node || e.to.node == node; } );
    }
    void share( Routes* g, const oscairn_graph_facts* f, uint32_t id )
    {
        const auto ports = portsOf( f, id, true );
        std::erase_if( g->routes, [&]( const auto& r ) { return ( r.from.node == id && std::none_of( ports.begin(), ports.end(), [&]( const auto& p ) { return p.id == r.from.port; } ) ) || r.to.node == id; } );
    }
    int ringOut( Routes* g, const oscairn_graph_facts* f, const Routes* current, const float* currentLive, uint32_t from, uint32_t node, uint64_t* lostOut )
    {
        *lostOut = 0;
        if( !f->exists( f->context, node ) || !f->rings_out( f->context, node ) ) return OSCAIRN_GRAPH_OK;
        const auto mains = mainPorts( f, node, false ); if( mains.empty() ) return OSCAIRN_GRAPH_OK;
        std::vector<AudioConnection> routes; uint64_t lost = 0;
        for( auto r : current->routes )
        {
            if( r.from.node != from || r.from.port != mains.front() || r.from.channel >= 2 ) continue;
            for( auto& slot : r.live ) { r.gain *= liveAt( currentLive, slot ); slot = 0; }
            // No longer the outgoing chain (taken over): left out, the others ring; one that carries nothing is no loss.
            if( r.to.node != graphOutput && ( !f->exists( f->context, r.to.node ) || !f->retiring( f->context, r.to.node ) ) ) { if( r.gain != 0 ) ++lost; continue; }
            r.from = { node, ringOutPort, r.from.channel };
            // Ways through different live gains, frozen, are one route: their gains summed (connecting both would keep the last).
            const auto same = std::find_if( routes.begin(), routes.end(), [&]( const auto& x ) { return x.from == r.from && x.to == r.to && x.channels == r.channels; } );
            if( same != routes.end() ) same->gain += r.gain; else routes.push_back( r );
        }
        for( auto r : current->routes ) // the earlier tail, fading out through its own chain
            if( r.from.node == from && r.from.port == ringOutPort && r.from.channel < 2 && ( r.to.node == graphOutput || f->exists( f->context, r.to.node ) ) )
                { r.from = { node, ringOutPort, r.from.channel + 2 }; routes.push_back( r ); }
        const int error = run( [&] { connectBatch( *g, f, routes ); } );
        if( !error ) *lostOut = lost;
        return error;
    }
    void carryOver( Routes* g, const Routes* current, const float* currentLive, const uint32_t* idList, uint32_t count )
    {
        const std::set<uint32_t> ids( idList, idList + count );
        // Their live gains are frozen at what they are now: the slots are the next Performance's. Routes between the same
        // channels through different live gains become one, their gains summed.
        for( auto r : current->routes ) if( ids.count( r.from.node ) && ( ids.count( r.to.node ) || r.to.node == graphOutput ) ) {
            for( auto& slot : r.live ) { r.gain *= liveAt( currentLive, slot ); slot = 0; }
            const auto same = std::find_if( g->routes.begin(), g->routes.end(), [&]( const auto& x ) { return x.from == r.from && x.to == r.to && x.channels == r.channels && x.live == r.live; } );
            if( same != g->routes.end() ) same->gain += r.gain; else g->routes.push_back( r ); }
    }
    void fadeRoutes( Routes* g, const uint32_t* n, uint32_t nn, const uint32_t* ring, uint32_t nr, uint8_t slot )
    {
        const std::set<uint32_t> nodes( n, n + nn ), ringing( ring, ring + nr );
        for( auto& r : g->routes ) if( r.to.node == graphOutput && ( r.from.port == ringOutPort ? ringing.count( r.from.node ) != 0 : nodes.count( r.from.node ) != 0 ) ) r.live[0] = slot;
    }
    void fadeFrom( Routes* g, const uint32_t* n, uint32_t count, uint8_t slot, const float* live )
    {
        const std::set<uint32_t> nodes( n, n + count );
        for( auto& r : g->routes ) if( nodes.count( r.from.node ) && !nodes.count( r.to.node ) && std::find( r.live.begin(), r.live.end(), slot ) == r.live.end() ) {
            auto at = std::find( r.live.begin(), r.live.end(), uint8_t( 0 ) );
            if( at == r.live.end() ) { at = r.live.end() - 1; r.gain *= liveAt( live, *at ); }
            *at = slot; }
    }
    void unfade( Routes* g, uint8_t slot ) { for( auto& r : g->routes ) for( auto& x : r.live ) if( x == slot ) x = 0; }
    void dropRingOut( Routes* g, uint32_t node, bool older ) { std::erase_if( g->routes, [&]( const auto& r ) { return r.from.node == node && r.from.port == ringOutPort && ( !older || r.from.channel >= 2 ); } ); }
    uint64_t ringOutRoutes( const Routes* g, uint32_t node ) { return uint64_t( std::count_if( g->routes.begin(), g->routes.end(), [&]( const auto& r ) { return r.from.node == node && r.from.port == ringOutPort; } ) ); }
    int checkNotes( const oscairn_graph_facts* f, uint32_t from, uint32_t to, const void* zones, uint32_t count )
    {
        const Routes none;
        return run( [&] {
            checkSource( none, f, from, false );
            checkDestination( none, f, to, false );
            if( !zonesValid( zones, count ) ) throw Fail{ OSCAIRN_GRAPH_ZONES };
        } );
    }
    int checkTap( const oscairn_graph_facts* f, uint32_t from, const void* zones, uint32_t count, uint8_t channel )
    {
        const Routes none;
        return run( [&] {
            checkSource( none, f, from, false );
            if( !zonesValid( zones, count ) ) throw Fail{ OSCAIRN_GRAPH_ZONES };
            if( channel > 16 ) throw Fail{ OSCAIRN_GRAPH_MIDI_CHANNEL };
        } );
    }
    int checkHarmony( const void* zones, uint32_t count, uint8_t root, uint16_t scale )
    {
        return !zonesValid( zones, count ) || root > 11 || scale >= 4096 || !( scale & 1 ) ? OSCAIRN_GRAPH_HARMONY : OSCAIRN_GRAPH_OK;
    }
    void keepTaps( const oscairn_graph_tap* old, uint32_t no, const oscairn_graph_tap* next, uint32_t nn, int32_t* kept )
    {
        // A tap whose chosen destination changed is a different tap: the old route is gone, and
        // beginBlock sends its held notes' offs with the old ports and channel.
        for( uint32_t i = 0; i < nn; ++i )
        {
            const auto& t = next[i];
            const auto k = std::find_if( old, old + no, [&]( const auto& o ) { return o.key == t.key && o.from == t.from && o.destination == t.destination; } );
            kept[i] = k != old + no && std::none_of( kept, kept + i, [&]( int32_t x ) { return x == k - old; } ) ? int32_t( k - old ) : -1;
        }
    }
    void keepHarmonies( const oscairn_graph_harmony* old, uint32_t no, const oscairn_graph_harmony* next, uint32_t nn, int32_t* kept )
    {
        auto zones = []( const oscairn_graph_harmony& h ) { const auto* z = static_cast<const NoteZone*>( h.zones ); return std::vector<NoteZone>( z, z + h.zone_count ); };
        for( uint32_t i = 0; i < nn; ++i )
        {
            const auto& h = next[i];
            const auto k = std::find_if( old, old + no, [&]( const auto& o ) { return o.key == h.key; } );
            // Held keys are routed through the old input and zones: if either changed, later
            // releases may never reach them, so start fresh (a lost release is a lost chord).
            const bool same = k != old + no && k->input == h.input && zones( *k ) == zones( h );
            kept[i] = same ? int32_t( k - old ) : -1;
        }
    }
}

extern "C" const oscairn_graph_edits cpp_graph_edits{ create, destroy, get, set, connect, connectNodes, disconnect, disconnectNodes, eraseNode, share, ringOut, carryOver,
                                                     fadeRoutes, fadeFrom, unfade, dropRingOut, ringOutRoutes, checkNotes, checkTap, checkHarmony, keepTaps, keepHarmonies };
