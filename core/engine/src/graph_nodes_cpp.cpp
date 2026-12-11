// SPDX-License-Identifier: AGPL-3.0-or-later
// RFC 0049 step 1: the graph's node table (graph_edit.h's oscairn_graph_node_edits) in C++, Graph's nodes_ data moved;
// core/engine/rust/src/edit_nodes.rs is the Rust proven equal to it (engine-graph-nodes-diff, OSCAIRN_GRAPH_PLAN=both).
#include "graph_edit.h"

#include <algorithm>
#include <vector>

struct oscairn_graph_nodes
{
    std::vector<oscairn_graph_node> rows; // in ID order
    std::vector<oscairn_graph_node>::iterator find( uint32_t id ) { return std::lower_bound( rows.begin(), rows.end(), id, []( const oscairn_graph_node& n, uint32_t i ) { return n.id < i; } ); }
    const oscairn_graph_node* at( uint32_t id ) const { auto it = const_cast<oscairn_graph_nodes*>( this )->find( id ); return it != rows.end() && it->id == id ? &*it : nullptr; }
};

namespace
{
    oscairn_graph_nodes* create() { return new oscairn_graph_nodes; }
    void destroy( oscairn_graph_nodes* t ) { delete t; }
    void put( oscairn_graph_nodes* t, const oscairn_graph_node* node )
    {
        const auto it = t->find( node->id );
        if( it != t->rows.end() && it->id == node->id ) *it = *node;
        else t->rows.insert( it, *node );
    }
    void erase( oscairn_graph_nodes* t, uint32_t id ) { if( const auto it = t->find( id ); it != t->rows.end() && it->id == id ) t->rows.erase( it ); }
    void setRetiring( oscairn_graph_nodes* t, uint32_t id, bool retiring ) { if( auto* n = const_cast<oscairn_graph_node*>( t->at( id ) ) ) n->retiring = retiring; }
    bool get( const oscairn_graph_nodes* t, uint32_t id, oscairn_graph_node* out ) { const auto* n = t->at( id ); if( n ) *out = *n; return n != nullptr; }
    uint32_t list( const oscairn_graph_nodes* t, const oscairn_graph_node** data ) { *data = t->rows.data(); return uint32_t( t->rows.size() ); }
    void carryOver( oscairn_graph_nodes* t, const oscairn_graph_nodes* current, const uint32_t* ids, uint32_t count )
    {
        for( uint32_t i = 0; i < count; ++i ) { auto n = *current->at( ids[i] ); n.retiring = false; put( t, &n ); }
    }
    uint32_t effectSource( const oscairn_graph_nodes* t, uint32_t id, const uint32_t* except, uint32_t count )
    {
        const uint64_t group = t->at( id )->group;
        for( const auto& n : t->rows )
            if( n.group == group && std::find( except, except + count, n.id ) == except + count ) return n.id;
        return id;
    }
}

extern "C" const oscairn_graph_node_edits cpp_graph_node_edits = { create, destroy, put, erase, setRetiring, get, list, carryOver, effectSource };
