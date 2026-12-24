/* SPDX-License-Identifier: AGPL-3.0-or-later */
/* The Rust worker host's calls (core/engine/rust/src/worker_host/ffi.rs; #23 stage 2), for its C++ face
 * (rust_worker_host.cpp), which is a PluginHost over them while the engine and the Session are C++, and goes with the C++
 * Session. A node is the Rust host's; the face frees it. A call that can fail returns false (or -1, or null) and leaves its
 * failure for oscairn_worker_host_error. Strings cross as bytes and a length; bytes come back through a keep callback. */
#pragma once
#include "oscairn/plugin_host.h"
#include <stddef.h>
#include <stdint.h>

extern "C" {
typedef struct oscairn_worker_node oscairn_worker_node;
typedef void (*oscairn_worker_keep)(void* to, const char* bytes, size_t size);
/* What the face lends the Rust host: a node's WorkerTiming (which: 0 roundTrip, 1 collect, 2 wake, 3 run, 4 cpu), its
 * counters (0 handed, 1 copied, 2 wakes, 3 sleeps; null outside OSCAIRN_COST_COUNTERS), and a worker's asset request
 * answered whole by the AssetResolver set (the request's bytes, its first its kind; user: the one the worker runs as,
 * whose files alone it may make assets of, 0 the engine's own). */
typedef struct oscairn_worker_host_calls
{
    void (*record)(void* timing, uint32_t which, int64_t ns, int64_t at, int64_t cpu);
    uint32_t (*starts)(void* timing);
    void (*warm_up)(void* timing);
    void (*count)(void* timing, uint32_t which, uint64_t n);
    void (*answer)(void* assets, uint32_t user, const char* request, size_t size, oscairn_worker_keep keep, void* to);
} oscairn_worker_host_calls;
/* PluginHost::GroupRoute, its source the node of the face it names. */
typedef struct oscairn_worker_group_route
{
    const oscairn_worker_node* source;
    const float* const* source_outputs;
    uint32_t source_channels, from, to;
    float gain, start, end;
    bool live, first;
} oscairn_worker_group_route;

const char* oscairn_worker_host_error(int* kind); /* kind: 0 runtime_error, 1 invalid_argument */
void oscairn_worker_host_init(const oscairn_worker_host_calls* calls);
oscairn_worker_node* oscairn_worker_host_load(const char* program, size_t program_size, const char* path, size_t path_size, const char* id, size_t id_size,
                                              double rate, uint32_t frames, bool offline, uint64_t memory_limit, uint64_t memory_room,
                                              uint32_t hosts, bool chain, bool own, const char* group, size_t group_size, bool alone,
                                              const void* assets); /* placement + optional oscairn_clap_assets, copied; null: none */
void oscairn_worker_host_bind(const oscairn_worker_node* node, void* timing);
void oscairn_worker_host_free(oscairn_worker_node* node);
void oscairn_worker_host_description(const oscairn_worker_node* node, oscairn_worker_keep keep, void* to);
bool oscairn_worker_host_parameters(const oscairn_worker_node* node, oscairn_worker_keep keep, void* to);
uint64_t oscairn_worker_host_parameter_revision(const oscairn_worker_node* node);
uint64_t oscairn_worker_host_value_revision(const oscairn_worker_node* node);
void oscairn_worker_host_service(const oscairn_worker_node* node);
void oscairn_worker_host_panic(const oscairn_worker_node* node);
bool oscairn_worker_host_asleep(const oscairn_worker_node* node);
bool oscairn_worker_host_was_reset(const oscairn_worker_node* node);
bool oscairn_worker_host_events_kept(const oscairn_worker_node* node);
bool oscairn_worker_host_handed(const oscairn_worker_node* node);
bool oscairn_worker_host_one_block_late(const oscairn_worker_node* node);
double oscairn_worker_host_cpu_seconds(const oscairn_worker_node* node);
uint64_t oscairn_worker_host_resident_bytes(const oscairn_worker_node* node);
int64_t oscairn_worker_host_worker_pid(const oscairn_worker_node* node);
const void* oscairn_worker_host_lane(const oscairn_worker_node* node);
void oscairn_worker_host_failure(const oscairn_worker_node* node, oscairn_worker_keep keep, void* to);
bool oscairn_worker_host_save_state(const oscairn_worker_node* node, const char* directory, size_t size);
bool oscairn_worker_host_load_state(const oscairn_worker_node* node, const char* directory, size_t size);
bool oscairn_worker_host_save_snapshot(const oscairn_worker_node* node, const char* directory, size_t size);
bool oscairn_worker_host_load_snapshot(const oscairn_worker_node* node, const char* directory, size_t size);
bool oscairn_worker_host_load_preset(const oscairn_worker_node* node, const char* uri, size_t size);
oscairn_worker_node* oscairn_worker_host_create_effect_context(const oscairn_worker_node* node);
int oscairn_worker_host_effect_resources(const oscairn_worker_node* node, oscairn_effect_resources_t* out); /* 1, 0 none, -1 failed */
int oscairn_worker_host_declared_memory(const oscairn_worker_node* node, oscairn_memory_t* out);            /* as effect_resources */
bool oscairn_worker_host_set_memory_room(const oscairn_worker_node* node, uint64_t bytes);
void oscairn_worker_host_set_active_outputs(const oscairn_worker_node* node, uint64_t ports);
bool oscairn_worker_host_sound_contexts(const oscairn_worker_node* node, void (*each)(void*, const oscairn_sound_context_info_t*), void* to);
bool oscairn_worker_host_prepare_sound(const oscairn_worker_node* node, const char* name, size_t name_size, const oscairn_sound_parameter_t* values, uint32_t count,
                                       const char* state, size_t state_size, const char* preset, size_t preset_size, const char* sfz, size_t sfz_size,
                                       const char* library, size_t library_size, const char* directory, size_t directory_size, uint32_t* id);
int oscairn_worker_host_select_sound(const oscairn_worker_node* node, uint32_t id, int16_t channel); /* 1 true, 0 false, -1 failed */
int oscairn_worker_host_discard_sound(const oscairn_worker_node* node, uint32_t id, bool cut_tail);
int oscairn_worker_host_choke_retiring(const oscairn_worker_node* node);
int oscairn_worker_host_reset(const oscairn_worker_node* node);
bool oscairn_worker_host_save_sound(const oscairn_worker_node* node, uint32_t id, const char* directory, size_t size);
bool oscairn_worker_host_sound_values(const oscairn_worker_node* node, uint32_t id, void (*each)(void*, const oscairn_sound_parameter_t*), void* to);
bool oscairn_worker_host_prepare_snapshot(const oscairn_worker_node* node, const char* directory, size_t size, uint32_t* ids /* 16 */);
void oscairn_worker_host_set_assets(const oscairn_worker_node* node, const void* assets); /* an oscairn_clap_assets (clap_host.h), copied; null: none */
bool oscairn_worker_host_asset_dependencies(const oscairn_worker_node* node,
                                            void (*each)(void*, const char*, size_t, const char*, size_t, const char*, size_t, bool), void* to);
bool oscairn_worker_host_has_item_choice(const oscairn_worker_node* node);
bool oscairn_worker_host_set_item(const oscairn_worker_node* node, const char* picker, size_t picker_size,
                                  const char* type, size_t type_size, const oscairn_item_t* item);
int oscairn_worker_host_get_item(const oscairn_worker_node* node, const char* picker, size_t picker_size,
                                 char id[65], char sha256[65]);
int oscairn_worker_host_widget_feed(const oscairn_worker_node* node, const char* name, size_t name_size, const uint32_t* known,
                                    uint32_t* revision, float* values, uint32_t* count); /* as rust_clap_widget_feed; 0 too when it did not answer in time */
bool oscairn_worker_host_show_window(const oscairn_worker_node* node, bool show, const char* title, size_t size);
bool oscairn_worker_host_reconfigure(const oscairn_worker_node* node, double rate, uint32_t frames);
double oscairn_worker_host_parameter_value(const oscairn_worker_node* node, uint32_t id);
bool oscairn_worker_host_parameter_text(const oscairn_worker_node* node, uint32_t id, double value, oscairn_worker_keep keep, void* to);
bool oscairn_worker_host_set_parameter(const oscairn_worker_node* node, uint32_t id, double value);
bool oscairn_worker_host_send_event(const oscairn_worker_node* node, const kick::clap::Event* event);
bool oscairn_worker_host_parameter_gesture(const oscairn_worker_node* node, uint32_t id, bool begin);
bool oscairn_worker_host_pop_output(const oscairn_worker_node* node, kick::clap::Event* event);
const kick::clap::Event* oscairn_worker_host_output_events(const oscairn_worker_node* node, uint32_t* count);
void oscairn_worker_host_set_voice_limits(const oscairn_worker_node* node, uint32_t limit, const oscairn_voice_budget_context_t* contexts, uint32_t count);
uint32_t oscairn_worker_host_voice_report(const oscairn_worker_node* node, double* cost, const oscairn_voice_budget_note_t** notes, uint32_t* count);
uint32_t oscairn_worker_host_importance_report(const oscairn_worker_node* node, const oscairn_voice_budget_importance_t** lists);
bool oscairn_worker_host_rest(const oscairn_worker_node* node, uint32_t frames);
bool oscairn_worker_host_block_times(const oscairn_worker_node* node, float* cpu, float* wait);
void oscairn_worker_host_input_events(const oscairn_worker_node* node, bool reset, uint64_t* total, uint64_t* largest);
void oscairn_worker_host_statistics(const oscairn_worker_node* node, kick::clap::Statistics* out);
uint64_t oscairn_worker_host_missed_blocks(const oscairn_worker_node* node);
double oscairn_worker_host_block_microseconds(const oscairn_worker_node* node);
uint64_t oscairn_worker_host_output_event_drops(const oscairn_worker_node* node);
/* The audio path, each with the calling thread's workerDeadline (steady_clock nanoseconds, 0 for none) and workerDeadlineOnly. */
bool oscairn_worker_host_process(const oscairn_worker_node* node, const float* const* inputs, uint32_t ni, float* const* outputs, uint32_t no, uint32_t frames,
                                 const kick::clap::Event* events, uint32_t count, const clap_event_transport_t* transport, int64_t deadline, bool only);
bool oscairn_worker_host_start_process(const oscairn_worker_node* node, const float* const* inputs, uint32_t ni, float* const* outputs, uint32_t no, uint32_t frames,
                                       const kick::clap::Event* events, uint32_t count, const clap_event_transport_t* transport, int64_t deadline, bool only);
bool oscairn_worker_host_finish_process(const oscairn_worker_node* node, int64_t deadline, bool only);
bool oscairn_worker_host_start_grouped(const oscairn_worker_node* node, const oscairn_worker_group_route* routes, uint32_t n, const float* const* inputs, uint32_t ni,
                                       float* const* outputs, uint32_t no, uint32_t frames, const kick::clap::Event* events, uint32_t count,
                                       const clap_event_transport_t* transport, int64_t deadline, bool only);

uint64_t oscairn_worker_host_requests(void);
uint64_t oscairn_worker_host_failures(void);
uint64_t oscairn_worker_host_reply_bound(uint64_t ms); /* this thread's; returns the one before */
void oscairn_worker_host_set_service_interval(int64_t ms);
int64_t oscairn_worker_host_service_interval(void);
void oscairn_worker_host_set_plugin_cost(const char* id, size_t size, double share);
size_t oscairn_worker_host_check_workers(void);
void oscairn_worker_host_prestart(const char* program, size_t size, double rate, uint32_t frames, uint64_t memory_limit, bool chain, size_t count);
#ifdef _WIN32
void oscairn_worker_host_apply_memory_policy(int32_t oom_score_adj, oscairn_worker_keep keep, void* to); /* applyMemoryPolicy: what it could not do */
#endif
void oscairn_worker_host_drop_spares(void);
void oscairn_worker_host_plugin_hosts(void (*each)(void*, int64_t pid, bool pooled, double cost), void (*each_plugin)(void*, const char*, size_t), void* to);
}
