// SPDX-License-Identifier: AGPL-3.0-or-later
// The C++ planner (graph_plan.h): Graph::compile's planning as it was, moved over plain data, the reference the Rust
// planner (core/engine/rust/src/plan.rs) is compared with. Deleted once the Rust is proven (RFC 0049 step 1).
#include "graph_plan.h"

#include <algorithm>
#include <cmath>
#include <map>
#include <optional>
#include <set>

namespace oscairn::graph_plan
{
    namespace
    {
        [[noreturn]] void outOfRange() { throw std::out_of_range( "graph plan: no such node, port or step" ); }

        void plan( const Input& in, Output& out )
        {
            std::map<uint32_t, const Node*> nodes;
            for( const auto& n : in.nodes ) nodes[n.id] = &n;
            auto has = [&]( uint32_t id ) { return nodes.count( id ) != 0; };
            auto at = [&]( uint32_t id ) -> const Node& { const auto it = nodes.find( id ); if( it == nodes.end() ) outOfRange(); return *it->second; };
            // RFC 0021 slice 3: the nodes playing sounds of one shared engine are one step, its first
            // node's (the lead); every edge to or from any of them is the lead's.
            std::map<uint32_t, uint32_t> leads;
            std::map<uint32_t, uint32_t> lead;
            for( const auto& n : in.nodes )
                if( n.context )
                    lead[n.id] = leads.emplace( n.engine, n.id ).first->second;
            auto leadOf = [&]( uint32_t id ) { const auto it = lead.find( id ); return it == lead.end() ? id : it->second; };
            // Dependency order (Kahn's algorithm), lowest node ID first among ready nodes so
            // the order is stable.
            std::map<uint32_t, int> indegree;
            for( const auto& n : in.nodes )
                if( leadOf( n.id ) == n.id )
                    indegree[n.id] = 0;
            auto internal = [&]( const std::pair<uint32_t, uint32_t>& e ) { return has( e.first ) && has( e.second ); };
            auto led = [&]( uint32_t from, uint32_t to ) { return std::pair{ has( from ) ? leadOf( from ) : from, has( to ) ? leadOf( to ) : to }; };
            std::vector<std::pair<uint32_t, uint32_t>> noteDependencies;
            for( const auto& e : in.notes ) noteDependencies.push_back( led( e.from, e.to ) );
            std::vector<std::pair<uint32_t, uint32_t>> audioDependencies;
            for( const auto& e : in.routes ) audioDependencies.push_back( led( e.from.node, e.to.node ) );
            std::vector<std::pair<uint32_t, uint32_t>> mappingEdges;
            for( const auto& m : in.mappings ) mappingEdges.push_back( led( m.source, m.target ) );
            for( const auto& c : in.controls )
                for( const auto& t : c.targets )
                    mappingEdges.push_back( led( c.source, t.target ) );
            const std::vector<std::pair<uint32_t, uint32_t>>* const all[] = { &audioDependencies, &noteDependencies, &mappingEdges };
            for( const auto* edges : all )
                for( const auto& e : *edges )
                    if( internal( e ) )
                        ++indegree[e.second];

            std::vector<uint32_t> order;
            while( order.size() < indegree.size() )
            {
                auto ready = std::find_if( indegree.begin(), indegree.end(), []( const auto& d ) { return d.second == 0; } );
                if( ready == indegree.end() )
                    throw std::runtime_error( "the graph's connections form a cycle" );
                const uint32_t id = ready->first;
                ready->second     = -1; // done
                order.push_back( id );
                for( const auto* edges : all )
                    for( const auto& e : *edges )
                        if( e.first == id && internal( e ) )
                            --indegree[e.second];
            }
            // RFC 0034: waves; RFC 0045's plugin groups (see Graph::compile).
            std::map<uint32_t, uint32_t> wave, floors;
            std::map<uint32_t, uint32_t> groupOf; // a groupable node's group, by its first node
            const bool grouping = !in.ramped && in.maxFrames <= 8192 && in.workerGroups;
            auto groupable = [&]( uint32_t id ) {
                const auto& n = at( id );
                return n.groupable && n.lane && !n.retiring
                    && std::none_of( in.routes.begin(), in.routes.end(), [&]( const auto& r ) { return ( leadOf( r.from.node ) == id && r.from.port == ringOutPort ) || ( r.to.node == id && r.to.port == ringOutPort ); } ); };
            auto waveAt = [&]( uint32_t id ) { const auto it = wave.find( id ); if( it == wave.end() ) outOfRange(); return it->second; };
            auto waves = [&] {
                wave.clear(); groupOf.clear();
                for( size_t i = 0; i < order.size(); ++i )
                {
                    uint32_t w = 0;
                    if( const auto f = floors.find( order[i] ); f != floors.end() ) w = f->second;
                    for( const auto* edges : all )
                        for( const auto& e : *edges )
                            if( e.second == order[i] && internal( e ) )
                                w = std::max( w, waveAt( e.first ) + 1 );
                    uint32_t apart = 0; // one past the waves of earlier nodes sharing its engine
                    for( size_t j = 0; j < i; ++j )
                        if( at( order[j] ).group == at( order[i] ).group || at( order[j] ).host == at( order[i] ).host )
                            apart = std::max( apart, waveAt( order[j] ) + 1 );
                    w = std::max( w, apart );
                    if( grouping && groupable( order[i] ) )
                    {
                        groupOf[order[i]] = order[i];
                        std::optional<uint32_t> group;
                        bool joins = true;
                        for( const auto& e : audioDependencies )
                            if( e.second == order[i] )
                            {
                                const auto g = groupOf.find( e.first );
                                if( !internal( e ) || g == groupOf.end() || ( group && *group != g->second ) || at( e.first ).lane != at( order[i] ).lane ) { joins = false; break; }
                                group = g->second;
                            }
                        uint32_t routes = 0;
                        for( const auto& r : in.routes ) if( r.to.node == order[i] ) routes += r.channels;
                        if( joins && group && routes <= maxGroupRoutes )
                        {
                            const uint32_t w0 = waveAt( *group );
                            for( const auto* edges : { &noteDependencies, &mappingEdges } )
                                for( const auto& e : *edges )
                                    if( e.second == order[i] && internal( e ) && waveAt( e.first ) >= w0 ) joins = false;
                            if( joins && apart <= w0 ) { w = w0; groupOf[order[i]] = *group; }
                        }
                    }
                    wave[order[i]] = w;
                }
            };
            waves();
            std::vector<std::pair<uint32_t, uint32_t>> riders; // a node fed by nothing, and a node of its process's group whose wave it rides
            auto fed = [&]( uint32_t id ) {
                auto into = [&]( const std::vector<std::pair<uint32_t, uint32_t>>& edges ) { return std::any_of( edges.begin(), edges.end(), [&]( const auto& e ) { return e.second == id; } ); };
                return into( audioDependencies ) || into( noteDependencies ) || into( mappingEdges ); };
            if( grouping )
                for( const uint32_t id : order )
                {
                    if( !groupable( id ) || fed( id ) ) continue;
                    std::optional<uint32_t> anchor;
                    bool alone = true;
                    for( const uint32_t x : order )
                    {
                        if( x == id || !groupable( x ) || !fed( x ) || at( x ).lane != at( id ).lane ) continue;
                        if( waveAt( x ) == waveAt( id ) ) alone = false;
                        if( waveAt( x ) > waveAt( id ) && ( !anchor || waveAt( x ) < waveAt( *anchor ) ) ) anchor = x;
                    }
                    if( alone && anchor ) { floors[id] = waveAt( *anchor ); riders.push_back( { id, *anchor } ); }
                }
            if( !floors.empty() ) waves();
            std::stable_sort( order.begin(), order.end(), [&]( uint32_t a, uint32_t b ) { return waveAt( a ) < waveAt( b ); } );

            std::map<uint32_t, int> stepOf;
            std::map<uint32_t, std::pair<int16_t, uint32_t>> contextOf; // a context's channel and its bus's first channel
            auto& steps = out.steps;
            std::vector<bool> late; // each step's host renders a block late
            for( const uint32_t id : order )
            {
                const auto& node = at( id );
                Step step;
                step.node         = id;
                step.audioInputs  = node.audioInputs;
                step.audioOutputs = node.audioOutputs;
                if( node.context )
                {
                    step.shared = true;
                    out.costs.push_back( node.engine );
                    if( node.engineInputs == badChannels || node.engineOutputs == badChannels )
                        throw std::invalid_argument( "Invalid audio ports: zero/too many channels or duplicate port ID" );
                    step.audioInputs = node.engineInputs; step.audioOutputs = node.engineOutputs;
                    for( const auto& [other, l] : lead )
                    {
                        if( l != id ) continue;
                        const auto& n = at( other );
                        if( n.bus >= node.engineBuses.size() ) outOfRange();
                        uint32_t offset = 0;
                        for( uint32_t i = 0; i < n.bus; ++i ) offset += node.engineBuses[i];
                        step.contexts.push_back( { other, int16_t( n.channel ), offset, node.engineBuses[n.bus] } );
                        contextOf[other] = { int16_t( n.channel ), offset };
                        stepOf[other] = int( steps.size() );
                    }
                }
                // The ring-out buffer's four channels, after the node's own, while it is routed.
                step.ringOut = std::any_of( in.routes.begin(), in.routes.end(), [&]( const auto& r ) { return r.from.node == id && r.from.port == ringOutPort; } );
                if( step.ringOut ) step.audioOutputs += ringOutChannels;
                stepOf[id] = int( steps.size() );
                if( !steps.empty() && waveAt( id ) != waveAt( steps.back().node ) ) out.waves.push_back( uint32_t( steps.size() ) );
                late.push_back( node.late );
                steps.push_back( std::move( step ) );
            }
            if( !steps.empty() ) out.waves.push_back( uint32_t( steps.size() ) );
            auto stepAt = [&]( uint32_t id ) { const auto it = stepOf.find( id ); if( it == stepOf.end() ) outOfRange(); return it->second; };
            auto resolve = [&]( const Endpoint& e, bool source, uint32_t count ) -> uint32_t {
                const std::vector<Port>* ports = nullptr;
                if( source && e.node == graphInput ) ports = &in.layoutInputs;
                else if( !source && e.node == graphOutput ) ports = &in.layoutOutputs;
                else
                {
                    const auto it = nodes.find( e.node );
                    if( it == nodes.end() ) throw std::invalid_argument( "Unknown audio endpoint node" );
                    ports = source ? &it->second->outputs : &it->second->inputs;
                    if( source && e.port == ringOutPort && it->second->ringsOut )
                    {
                        if( !count || e.channel >= ringOutChannels || count > ringOutChannels - e.channel ) throw std::invalid_argument( "Audio channel range exceeds selected port" );
                        return it->second->audioOutputs + e.channel;
                    }
                }
                uint32_t offset = 0;
                for( const auto& p : *ports )
                {
                    if( p.id == e.port )
                    {
                        if( !count || e.channel >= p.channels || count > p.channels - e.channel ) throw std::invalid_argument( "Audio channel range exceeds selected port" );
                        return offset + e.channel;
                    }
                    offset += p.channels;
                }
                throw std::invalid_argument( "Unknown audio port ID" );
            };
            auto route = [&]( uint32_t from, uint32_t source, uint32_t to, uint32_t dest, float gain, const std::array<uint8_t, 4>& live ) {
                if( const auto c = contextOf.find( from ); c != contextOf.end() ) source += c->second.second; // its bus on the instance
                const AudioRoute r{ from == graphInput ? -1 : stepAt( from ), source, dest, gain, live };
                ( to == graphOutput ? out.outputs : steps[size_t( stepAt( to ) )].sources ).push_back( r );
            };
            for( const auto& c : in.routes )
            {
                const auto from = resolve( c.from, true, c.channels ), to = resolve( c.to, false, c.channels );
                for( uint32_t i = 0; i < c.channels; ++i ) route( c.from.node, from + i, c.to.node, to + i, static_cast<float>( c.gain ), c.live );
            }
            for( auto& step : steps )
                if( const auto g = groupOf.find( step.node ); g != groupOf.end() && g->second != g->first )
                {
                    std::vector<bool> written( step.audioInputs );
                    for( const auto& r : step.sources )
                    {
                        const bool first = r.to < written.size() && !written[r.to];
                        if( r.to < written.size() ) written[r.to] = true;
                        step.fused.push_back( { r.source, r.from, r.to, r.gain, r.live, first } );
                    }
                    out.grouped.push_back( step.node );
                }
            for( const auto& [id, anchor] : riders ) if( waveAt( id ) == waveAt( anchor ) ) out.grouped.push_back( id );
            for( uint32_t k = 0; k < in.notes.size(); ++k )
            {
                const auto& e = in.notes[k];
                if( !has( e.to ) || ( e.from != graphInput && !has( e.from ) ) )
                    continue;
                const auto c = contextOf.find( e.to );
                steps[size_t( stepOf[e.to] )].notes.push_back( { e.from == graphInput ? -1 : stepOf[e.from], k, e.draining, {}, c == contextOf.end() ? int16_t( -1 ) : c->second.first } );
            }
            // A part's connections share its note limit: each knows the others (none draining).
            auto part = [&]( const NoteSource& s ) { const auto& e = in.notes[s.edge]; return e.zones ? e.part : 0u; };
            for( auto& step : steps ) for( auto& source : step.notes ) if( part( source ) && !source.draining )
                for( const auto& other : steps ) for( const auto& o : other.notes )
                    if( in.notes[o.edge].zones && part( o ) == part( source ) && !o.draining ) source.peers.push_back( o.edge );
            // The budget's lanes (RFC 0045): the steps rendering on one thread share one.
            std::map<uint32_t, uint32_t> lanes;
            for( auto& step : steps ) { const auto lane = at( step.node ).lane; step.inProcess = !lane; step.lane = lanes.emplace( lane, uint32_t( lanes.size() ) ).first->second; }
            for( size_t i = 0; i < steps.size(); ++i ) for( const auto& r : steps[i].sources ) if( r.source >= 0 )
            {
                auto& links = steps[size_t( r.source )].next;
                auto it = std::find_if( links.begin(), links.end(), [&]( const Link& l ) { return l.step == i; } );
                if( it == links.end() ) links.push_back( { uint32_t( i ), std::abs( r.gain ) } ); else it->gain = std::max( it->gain, std::abs( r.gain ) );
            }
            for( uint32_t k = 0; k < in.taps.size(); ++k )
            {
                const auto from = in.taps[k].from;
                if( from != graphInput && !has( from ) ) continue; // removed since
                out.taps.push_back( { k, from == graphInput ? -1 : stepAt( from ) } );
            }
            for( uint32_t k = 0; k < in.harmonies.size(); ++k )
                for( const auto node : in.harmonies[k].nodes ) if( const auto s = stepOf.find( node ); s != stepOf.end() ) steps[size_t( s->second )].harmony = int32_t( k );

            // The note connection a lane's per-note events address: the target's from the lane's node, if any.
            std::map<std::pair<uint32_t, uint32_t>, uint32_t> edgeAt;
            for( uint32_t k = 0; k < in.notes.size(); ++k ) edgeAt[{ in.notes[k].from, in.notes[k].to }] = k;
            auto noteSourceOf = [&]( const Step& target, std::pair<uint32_t, uint32_t> edge ) -> int16_t {
                const auto e = edgeAt.find( edge );
                for( size_t i = 0; e != edgeAt.end() && i < target.notes.size(); ++i ) if( in.notes[target.notes[i].edge].route == in.notes[e->second].route ) return int16_t( i );
                return -1; };
            auto findParam = [&]( uint32_t node, uint32_t id ) -> const Param* {
                const auto& params = at( node ).params;
                const auto p = std::find_if( params.begin(), params.end(), [&]( const Param& q ) { return q.id == id; } );
                return p == params.end() ? nullptr : &*p; };
            for( const auto& m : in.mappings )
            {
                const auto* p = findParam( m.target, m.param );
                if( !p ) continue; // the plugin no longer has it
                auto& source = steps[size_t( stepOf[m.source] )];
                auto& target = steps[size_t( stepOf[m.target] )];
                const auto c = contextOf.find( m.target );
                source.routes.push_back( { m.lane, stepOf[m.target], m.param, p->minimum, p->maximum, p->stepped, -1, c == contextOf.end() ? int16_t( -1 ) : c->second.first, -1 } );
                source.routes.back().notes = noteSourceOf( target, { m.source, m.target } );
                target.lanesIn = true;
            }
            for( uint32_t g = 0; g < in.controls.size(); ++g )
                for( uint32_t k = 0; k < in.controls[g].targets.size(); ++k )
                {
                    const auto& from = in.controls[g];
                    const auto& t = from.targets[k];
                    const auto* p = findParam( t.target, t.param );
                    if( !p || p->readonly ) continue;
                    auto& source = steps[size_t( stepOf[from.source] )];
                    auto& target = steps[size_t( stepOf[t.target] )];
                    const auto c = contextOf.find( t.target );
                    source.routes.push_back( { from.lane, stepOf[t.target], t.param, p->minimum, p->maximum, p->stepped, -1, c == contextOf.end() ? int16_t( -1 ) : c->second.first, int32_t( out.controls.size() ) } );
                    out.controls.push_back( { g, k } );
                    source.routes.back().notes = noteSourceOf( target, { from.source, t.target } );
                    target.lanesIn = true;
                }
            // A step can be played (never rested under OSCAIRN_WORKER_REST=disabled) when a note can reach it (a note connection not
            // draining, from the input or a step that can be played), audio comes from the input or such a step, lanes reach it,
            // or nothing comes into it at all (it sounds on its own). Steps come after their sources.
            std::vector<bool> playable( steps.size() );
            for( size_t i = 0; i < steps.size(); ++i )
            {
                const auto& s = steps[i];
                const auto can = [&]( int from ) { return from < 0 || size_t( from ) >= i || playable[size_t( from )]; };
                playable[i] = s.lanesIn || ( s.notes.empty() && s.sources.empty() )
                    || std::any_of( s.notes.begin(), s.notes.end(), [&]( const NoteSource& n ) { return !n.draining && can( n.step ); } )
                    || std::any_of( s.sources.begin(), s.sources.end(), [&]( const AudioRoute& r ) { return can( r.source ); } );
            }
            // A period only for a lane every plugin of which is a block late: one on time beside them must be done within the allowance.
            for( size_t i = 0; i < steps.size(); ++i )
            {
                auto& step = steps[i];
                step.late = true;
                for( size_t j = 0; j < steps.size(); ++j ) if( steps[j].lane == step.lane && !late[j] ) step.late = false;
                step.mayRest = in.workerRest == 1 /* all */ || ( in.workerRest == 0 /* disabled */ && !playable[i] );
            }
            out.lanes = uint32_t( lanes.size() );
        }
    }

    Output planCpp( const Input& input )
    {
        Output out;
        auto fail = [&]( uint8_t error, const char* message ) { auto costs = std::move( out.costs ); out = {}; out.error = error; out.message = message; if( error != 1 ) out.costs = std::move( costs ); };
        try { plan( input, out ); }
        catch( const std::out_of_range& e ) { fail( 3, e.what() ); }
        catch( const std::invalid_argument& e ) { fail( 2, e.what() ); }
        catch( const std::runtime_error& e ) { fail( 1, e.what() ); }
        return out;
    }
}
