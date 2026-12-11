// SPDX-License-Identifier: AGPL-3.0-or-later
#pragma once
// RFC 0049 step 1: the graph's staged audio routes and the checks of its edits, as plain data behind a C table of
// operations. Two implementations: the C++ (graph_edit_cpp.cpp, Graph's code moved) and the Rust
// (core/engine/rust/src/edit.rs), chosen with the planner by OSCAIRN_GRAPH_PLAN (both: every edit on both, the
// routes compared after each). What the edits ask of the plugins comes through oscairn_graph_facts. The note side
// and the node table (below) are the same; then the C++ goes.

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

/* The graph's staged note side: its note connections (each with its ledger, an engine core oscairn_route, and its
 * zones), which of them drain, its MIDI taps and its harmonies (each with its ledger, a harmony's with the last
 * harmony sent). Ledgers are shared: by graphs (carry_over, take_notes), by successive notes, and by plans, which
 * hold them (hold) until they are freed. Lists are in order (connections by their ends) and valid until the next
 * change. */
struct oscairn_route;
typedef struct oscairn_graph_notes oscairn_graph_notes;
typedef struct oscairn_graph_hold oscairn_graph_hold;
typedef struct { uint32_t from, to; struct oscairn_route* ledger; const void* zones; uint32_t zone_count; } oscairn_graph_note;
typedef struct
{
    uint32_t key, from; uint64_t destination, ports; uint8_t channel; const void* zones; uint32_t zone_count;
    struct oscairn_route* ledger; /* ignored by set_taps */
} oscairn_graph_tap_staged;
typedef struct
{
    uint32_t key; bool input; uint8_t root; uint16_t scale; const void* zones; uint32_t zone_count; const uint32_t* nodes; uint32_t node_count;
    struct oscairn_route* ledger; void* last; /* oscairn_harmony_t; both ignored by set_harmonies */
} oscairn_graph_harmony_staged;
typedef struct
{
    oscairn_graph_notes* (*create)(void);
    void (*destroy)(oscairn_graph_notes* notes);
    /* A connection made, or its zones replaced (none: every note passes); a new one gets a ledger of `ports`, `clap`
     * and `fade_frames` (rust_core_route_new's). The edits' check_notes comes first. */
    void (*connect)(oscairn_graph_notes* notes, uint32_t from, uint32_t to, const void* zones, uint32_t zone_count, uint32_t ports, uint16_t clap, uint32_t fade_frames);
    void (*disconnect)(oscairn_graph_notes* notes, uint32_t from, uint32_t to); /* its draining mark too */
    void (*set_draining)(oscairn_graph_notes* notes, uint32_t from, uint32_t to, bool draining);
    /* Connections to or from `node` dropped, their draining marks too when `draining` (remove), not (replace). */
    void (*erase_node)(oscairn_graph_notes* notes, uint32_t node, bool draining);
    /* A copy of the connections and zones (save), put back over them, draining marks left (restore). */
    oscairn_graph_notes* (*save)(const oscairn_graph_notes* notes);
    void (*restore)(oscairn_graph_notes* notes, const oscairn_graph_notes* saved);
    /* Graph::carryOver's and takeNotes' note side, from `current`; facts say which nodes retire. */
    void (*carry_over)(oscairn_graph_notes* notes, const oscairn_graph_notes* current, const uint32_t* ids, uint32_t count);
    void (*take_notes)(oscairn_graph_notes* notes, const oscairn_graph_facts* facts, const oscairn_graph_notes* current, uint32_t from, uint32_t node);
    /* Every tap or harmony replaced; `kept` (the edits' keep_taps or keep_harmonies) names whose ledger each keeps. */
    void (*set_taps)(oscairn_graph_notes* notes, const oscairn_graph_tap_staged* taps, uint32_t count, const int32_t* kept);
    void (*set_harmonies)(oscairn_graph_notes* notes, const oscairn_graph_harmony_staged* harmonies, uint32_t count, const int32_t* kept);
    uint32_t (*connections)(const oscairn_graph_notes* notes, const oscairn_graph_note** data);
    uint32_t (*draining)(const oscairn_graph_notes* notes, const uint32_t** pairs); /* from, to; count pairs */
    uint32_t (*taps)(const oscairn_graph_notes* notes, const oscairn_graph_tap_staged** data);
    uint32_t (*harmonies)(const oscairn_graph_notes* notes, const oscairn_graph_harmony_staged** data);
    /* Every ledger the notes name now, kept alive until released (a plan's). */
    oscairn_graph_hold* (*hold)(const oscairn_graph_notes* notes);
    void (*release)(oscairn_graph_hold* hold);
} oscairn_graph_note_edits;

extern const oscairn_graph_note_edits rust_graph_note_edits; /* edit_notes.rs */
extern const oscairn_graph_note_edits cpp_graph_note_edits;  /* graph_notes_cpp.cpp */

/* The graph's node table: each node's data as plain values, in ID order. Its plugin host and the objects the audio
 * thread shares with it (activity, peaks, the effect group's owner) stay in the graph's C++ registry under the same
 * ID. `group` names a node's effect group (the nodes sharing one plugin instance's effects): equal for the same group. */
typedef struct oscairn_graph_node { uint32_t id; bool retiring; uint32_t audio_inputs, audio_outputs; uint64_t group; } oscairn_graph_node;
typedef struct oscairn_graph_nodes oscairn_graph_nodes;
typedef struct
{
    oscairn_graph_nodes* (*create)(void);
    void (*destroy)(oscairn_graph_nodes* nodes);
    void (*put)(oscairn_graph_nodes* nodes, const oscairn_graph_node* node); /* added, or replacing the one under its ID */
    void (*erase)(oscairn_graph_nodes* nodes, uint32_t id);
    void (*set_retiring)(oscairn_graph_nodes* nodes, uint32_t id, bool retiring); /* none there: nothing */
    bool (*get)(const oscairn_graph_nodes* nodes, uint32_t id, oscairn_graph_node* node);
    uint32_t (*list)(const oscairn_graph_nodes* nodes, const oscairn_graph_node** data); /* valid until the next change */
    /* Graph::carryOver's nodes: each of `ids` copied from `current` (all there, none here), not retiring. */
    void (*carry_over)(oscairn_graph_nodes* nodes, const oscairn_graph_nodes* current, const uint32_t* ids, uint32_t count);
    /* The first node in ID order in `id`'s effect group and not in `except`, else `id` (which is there). */
    uint32_t (*effect_source)(const oscairn_graph_nodes* nodes, uint32_t id, const uint32_t* except, uint32_t count);
} oscairn_graph_node_edits;

extern const oscairn_graph_node_edits rust_graph_node_edits; /* edit_nodes.rs */
extern const oscairn_graph_node_edits cpp_graph_node_edits;  /* graph_nodes_cpp.cpp */

#ifdef __cplusplus
}
#endif
