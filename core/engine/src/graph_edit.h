// SPDX-License-Identifier: AGPL-3.0-or-later
#pragma once
// RFC 0049 step 1: the graph's staged audio routes and the checks of its edits, as plain data behind a C table of
// operations. Two implementations: the C++ (graph_edit_cpp.cpp, Graph's code moved) and the Rust
// (core/engine/rust/src/edit.rs), chosen with the planner by OSCAIRN_GRAPH_PLAN (both: every edit on both, the
// routes compared after each). What the edits ask of the plugins comes through oscairn_graph_facts. Temporary: the
// note connections and the node table follow, then the C++ goes.

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct { uint32_t node, port, channel; } oscairn_graph_endpoint;
/* An audio route (oscairn::AudioConnection's layout): a channel range, its gain and the live gains scaling it. */
typedef struct { oscairn_graph_endpoint from, to; uint32_t channels; double gain; uint8_t live[4]; } oscairn_graph_route;
typedef struct { uint32_t id, channels; } oscairn_graph_port;

/* What an edit asks of the graph's nodes, answered by the graph: whether a node is there; its audio ports (outputs or
 * inputs) written up to `capacity`, how many it has returned; its main audio ports' IDs likewise; whether it rings out;
 * its channels as the graph holds them; whether it is retiring; its note ports. */
typedef struct
{
    void* context;
    bool (*exists)(void* context, uint32_t node);
    uint32_t (*ports)(void* context, uint32_t node, bool outputs, oscairn_graph_port* ports, uint32_t capacity);
    uint32_t (*main_ports)(void* context, uint32_t node, bool input, uint32_t* ids, uint32_t capacity);
    bool (*rings_out)(void* context, uint32_t node);
    uint32_t (*channels)(void* context, uint32_t node, bool outputs);
    bool (*retiring)(void* context, uint32_t node);
    uint32_t (*note_ports)(void* context, uint32_t node, bool outputs);
} oscairn_graph_facts;

/* A MIDI tap or a harmony as the keep rules see it (Graph::setMidiTaps, setHarmonies). */
typedef struct { uint32_t key, from; uint64_t destination; } oscairn_graph_tap;
typedef struct { uint32_t key; bool input; const void* zones; uint32_t zone_count; } oscairn_graph_harmony;

/* The errors an edit gives (std::invalid_argument's messages, graph.cpp's editError): 0 none. */
enum
{
    OSCAIRN_GRAPH_OK = 0, OSCAIRN_GRAPH_NO_SOURCE, OSCAIRN_GRAPH_SOURCE_NO_AUDIO, OSCAIRN_GRAPH_SOURCE_NO_NOTES, OSCAIRN_GRAPH_NO_DESTINATION,
    OSCAIRN_GRAPH_DESTINATION_NO_AUDIO, OSCAIRN_GRAPH_DESTINATION_NO_NOTES, OSCAIRN_GRAPH_UNKNOWN_ENDPOINT, OSCAIRN_GRAPH_CHANNEL_RANGE,
    OSCAIRN_GRAPH_UNKNOWN_PORT, OSCAIRN_GRAPH_GAIN, OSCAIRN_GRAPH_ROUTE_LIMIT, OSCAIRN_GRAPH_ZONES, OSCAIRN_GRAPH_MIDI_CHANNEL, OSCAIRN_GRAPH_HARMONY
};

typedef struct oscairn_graph_routes oscairn_graph_routes;
/* One implementation's operations; each graph holds its own routes. `live` is a graph's 256 live gains as set. */
typedef struct
{
    oscairn_graph_routes* (*create)(const oscairn_graph_port* inputs, uint32_t input_count, const oscairn_graph_port* outputs, uint32_t output_count);
    void (*destroy)(oscairn_graph_routes* routes);
    uint32_t (*get)(const oscairn_graph_routes* routes, const oscairn_graph_route** data); /* valid until the next change */
    void (*set)(oscairn_graph_routes* routes, const oscairn_graph_route* data, uint32_t count);
    int (*connect)(oscairn_graph_routes* routes, const oscairn_graph_facts* facts, const oscairn_graph_route* routes_in, uint32_t count);
    int (*connect_nodes)(oscairn_graph_routes* routes, const oscairn_graph_facts* facts, uint32_t from, uint32_t to);
    int (*disconnect)(oscairn_graph_routes* routes, const oscairn_graph_facts* facts, const oscairn_graph_route* route, bool same_live);
    void (*disconnect_nodes)(oscairn_graph_routes* routes, uint32_t from, uint32_t to);
    void (*erase_node)(oscairn_graph_routes* routes, uint32_t node);
    void (*share)(oscairn_graph_routes* routes, const oscairn_graph_facts* facts, uint32_t node);
    int (*ring_out)(oscairn_graph_routes* routes, const oscairn_graph_facts* facts, const oscairn_graph_routes* current, const float* current_live,
                    uint32_t from, uint32_t node, uint64_t* lost);
    void (*carry_over)(oscairn_graph_routes* routes, const oscairn_graph_routes* current, const float* current_live, const uint32_t* ids, uint32_t count);
    void (*fade_routes)(oscairn_graph_routes* routes, const uint32_t* nodes, uint32_t node_count, const uint32_t* ringing, uint32_t ringing_count, uint8_t slot);
    void (*fade_from)(oscairn_graph_routes* routes, const uint32_t* nodes, uint32_t count, uint8_t slot, const float* live);
    void (*unfade)(oscairn_graph_routes* routes, uint8_t slot);
    void (*drop_ring_out)(oscairn_graph_routes* routes, uint32_t node, bool older);
    uint64_t (*ring_out_routes)(const oscairn_graph_routes* routes, uint32_t node);
    /* The checks of a note connection's ends and zones (oscairn_zone, NoteZone's layout), of MIDI taps and of harmonies. */
    int (*check_notes)(const oscairn_graph_facts* facts, uint32_t from, uint32_t to, const void* zones, uint32_t zone_count);
    int (*check_tap)(const oscairn_graph_facts* facts, uint32_t from, const void* zones, uint32_t zone_count, uint8_t channel);
    int (*check_harmony)(const void* zones, uint32_t zone_count, uint8_t root, uint16_t scale);
    /* Which old tap or harmony each new one keeps the held notes of (its index), or -1 for fresh ones, into `kept`. */
    void (*keep_taps)(const oscairn_graph_tap* old, uint32_t old_count, const oscairn_graph_tap* next, uint32_t next_count, int32_t* kept);
    void (*keep_harmonies)(const oscairn_graph_harmony* old, uint32_t old_count, const oscairn_graph_harmony* next, uint32_t next_count, int32_t* kept);
} oscairn_graph_edits;

extern const oscairn_graph_edits rust_graph_edits; /* edit.rs */
extern const oscairn_graph_edits cpp_graph_edits;  /* graph_edit_cpp.cpp */

#ifdef __cplusplus
}
#endif
