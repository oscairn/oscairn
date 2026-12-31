// The engine core's C types (first made by bindgen from the C++ engine's headers, deleted since; kept by hand now).
#![allow(
    non_camel_case_types,
    non_snake_case,
    non_upper_case_globals,
    clippy::all,
    clippy::undocumented_unsafe_blocks,
    unpredictable_function_pointer_comparisons
)]
pub type oscairn_event = crate::event::Event;
pub type oscairn_zones = crate::route::Zones;
pub type oscairn_activity = crate::budget::Activity;
pub type oscairn_block = crate::notes::Timing;
pub type oscairn_voice_budget_note_t = crate::notes::VoiceNote;
pub type oscairn_bus = crate::audio::Bus;
pub type oscairn_peaks = crate::audio::Peaks;
pub type oscairn_route = crate::route::NoteRoute;
pub type oscairn_harmony = crate::run::Harmony;
pub type oscairn_atomic_u32 = core::sync::atomic::AtomicU32;
pub type oscairn_atomic_u64 = core::sync::atomic::AtomicU64;
pub type oscairn_atomic_f64 = core::sync::atomic::AtomicU64;
pub type oscairn_worker_event = crate::event::Event;

pub type clap_beattime = i64;
pub type clap_sectime = i64;
#[repr(C)]
#[derive(Copy, Clone, PartialEq)]
pub struct clap_event_header {
    pub size: u32,
    pub time: u32,
    pub space_id: u16,
    pub type_: u16,
    pub flags: u32,
}
#[allow(clippy::unnecessary_operation, clippy::identity_op)]
const _: () = {
    ["Size of clap_event_header"][::core::mem::size_of::<clap_event_header>() - 16usize];
    ["Alignment of clap_event_header"][::core::mem::align_of::<clap_event_header>() - 4usize];
    ["Offset of field: clap_event_header::size"][::core::mem::offset_of!(clap_event_header, size) - 0usize];
    ["Offset of field: clap_event_header::time"][::core::mem::offset_of!(clap_event_header, time) - 4usize];
    ["Offset of field: clap_event_header::space_id"][::core::mem::offset_of!(clap_event_header, space_id) - 8usize];
    ["Offset of field: clap_event_header::type_"][::core::mem::offset_of!(clap_event_header, type_) - 10usize];
    ["Offset of field: clap_event_header::flags"][::core::mem::offset_of!(clap_event_header, flags) - 12usize];
};
pub type clap_event_header_t = clap_event_header;
#[repr(C)]
#[derive(Copy, Clone, PartialEq)]
pub struct clap_event_transport {
    pub header: clap_event_header_t,
    pub flags: u32,
    pub song_pos_beats: clap_beattime,
    pub song_pos_seconds: clap_sectime,
    pub tempo: f64,
    pub tempo_inc: f64,
    pub loop_start_beats: clap_beattime,
    pub loop_end_beats: clap_beattime,
    pub loop_start_seconds: clap_sectime,
    pub loop_end_seconds: clap_sectime,
    pub bar_start: clap_beattime,
    pub bar_number: i32,
    pub tsig_num: u16,
    pub tsig_denom: u16,
}
#[allow(clippy::unnecessary_operation, clippy::identity_op)]
const _: () = {
    ["Size of clap_event_transport"][::core::mem::size_of::<clap_event_transport>() - 104usize];
    ["Alignment of clap_event_transport"][::core::mem::align_of::<clap_event_transport>() - 8usize];
    ["Offset of field: clap_event_transport::header"][::core::mem::offset_of!(clap_event_transport, header) - 0usize];
    ["Offset of field: clap_event_transport::flags"][::core::mem::offset_of!(clap_event_transport, flags) - 16usize];
    ["Offset of field: clap_event_transport::song_pos_beats"][::core::mem::offset_of!(clap_event_transport, song_pos_beats) - 24usize];
    ["Offset of field: clap_event_transport::song_pos_seconds"][::core::mem::offset_of!(clap_event_transport, song_pos_seconds) - 32usize];
    ["Offset of field: clap_event_transport::tempo"][::core::mem::offset_of!(clap_event_transport, tempo) - 40usize];
    ["Offset of field: clap_event_transport::tempo_inc"][::core::mem::offset_of!(clap_event_transport, tempo_inc) - 48usize];
    ["Offset of field: clap_event_transport::loop_start_beats"][::core::mem::offset_of!(clap_event_transport, loop_start_beats) - 56usize];
    ["Offset of field: clap_event_transport::loop_end_beats"][::core::mem::offset_of!(clap_event_transport, loop_end_beats) - 64usize];
    ["Offset of field: clap_event_transport::loop_start_seconds"][::core::mem::offset_of!(clap_event_transport, loop_start_seconds) - 72usize];
    ["Offset of field: clap_event_transport::loop_end_seconds"][::core::mem::offset_of!(clap_event_transport, loop_end_seconds) - 80usize];
    ["Offset of field: clap_event_transport::bar_start"][::core::mem::offset_of!(clap_event_transport, bar_start) - 88usize];
    ["Offset of field: clap_event_transport::bar_number"][::core::mem::offset_of!(clap_event_transport, bar_number) - 96usize];
    ["Offset of field: clap_event_transport::tsig_num"][::core::mem::offset_of!(clap_event_transport, tsig_num) - 100usize];
    ["Offset of field: clap_event_transport::tsig_denom"][::core::mem::offset_of!(clap_event_transport, tsig_denom) - 102usize];
};
pub type clap_event_transport_t = clap_event_transport;
#[repr(C)]
#[derive(Copy, Clone, PartialEq)]
pub struct oscairn_voice_budget_context {
    pub context: u32,
    pub limit: u32,
    pub reserve: u32,
    pub priority: u8,
    pub flags: u8,
}
#[allow(clippy::unnecessary_operation, clippy::identity_op)]
const _: () = {
    ["Size of oscairn_voice_budget_context"][::core::mem::size_of::<oscairn_voice_budget_context>() - 16usize];
    ["Alignment of oscairn_voice_budget_context"][::core::mem::align_of::<oscairn_voice_budget_context>() - 4usize];
    ["Offset of field: oscairn_voice_budget_context::context"][::core::mem::offset_of!(oscairn_voice_budget_context, context) - 0usize];
    ["Offset of field: oscairn_voice_budget_context::limit"][::core::mem::offset_of!(oscairn_voice_budget_context, limit) - 4usize];
    ["Offset of field: oscairn_voice_budget_context::reserve"][::core::mem::offset_of!(oscairn_voice_budget_context, reserve) - 8usize];
    ["Offset of field: oscairn_voice_budget_context::priority"][::core::mem::offset_of!(oscairn_voice_budget_context, priority) - 12usize];
    ["Offset of field: oscairn_voice_budget_context::flags"][::core::mem::offset_of!(oscairn_voice_budget_context, flags) - 13usize];
};
pub type oscairn_voice_budget_context_t = oscairn_voice_budget_context;
#[repr(C)]
#[derive(Copy, Clone, PartialEq)]
pub struct oscairn_voice_budget_least {
    pub tier: u8,
    pub flags: u8,
    pub age_ms: u16,
    pub level_db: f32,
    pub weight: f32,
}
#[allow(clippy::unnecessary_operation, clippy::identity_op)]
const _: () = {
    ["Size of oscairn_voice_budget_least"][::core::mem::size_of::<oscairn_voice_budget_least>() - 12usize];
    ["Alignment of oscairn_voice_budget_least"][::core::mem::align_of::<oscairn_voice_budget_least>() - 4usize];
    ["Offset of field: oscairn_voice_budget_least::tier"][::core::mem::offset_of!(oscairn_voice_budget_least, tier) - 0usize];
    ["Offset of field: oscairn_voice_budget_least::flags"][::core::mem::offset_of!(oscairn_voice_budget_least, flags) - 1usize];
    ["Offset of field: oscairn_voice_budget_least::age_ms"][::core::mem::offset_of!(oscairn_voice_budget_least, age_ms) - 2usize];
    ["Offset of field: oscairn_voice_budget_least::level_db"][::core::mem::offset_of!(oscairn_voice_budget_least, level_db) - 4usize];
    ["Offset of field: oscairn_voice_budget_least::weight"][::core::mem::offset_of!(oscairn_voice_budget_least, weight) - 8usize];
};
pub type oscairn_voice_budget_least_t = oscairn_voice_budget_least;
#[repr(C)]
#[derive(Copy, Clone, PartialEq)]
pub struct oscairn_voice_budget_importance {
    pub context: u32,
    pub voices: u16,
    pub count: u16,
    pub weight: f32,
    pub least: [oscairn_voice_budget_least_t; 16usize],
}
#[allow(clippy::unnecessary_operation, clippy::identity_op)]
const _: () = {
    ["Size of oscairn_voice_budget_importance"][::core::mem::size_of::<oscairn_voice_budget_importance>() - 204usize];
    ["Alignment of oscairn_voice_budget_importance"][::core::mem::align_of::<oscairn_voice_budget_importance>() - 4usize];
    ["Offset of field: oscairn_voice_budget_importance::context"][::core::mem::offset_of!(oscairn_voice_budget_importance, context) - 0usize];
    ["Offset of field: oscairn_voice_budget_importance::voices"][::core::mem::offset_of!(oscairn_voice_budget_importance, voices) - 4usize];
    ["Offset of field: oscairn_voice_budget_importance::count"][::core::mem::offset_of!(oscairn_voice_budget_importance, count) - 6usize];
    ["Offset of field: oscairn_voice_budget_importance::weight"][::core::mem::offset_of!(oscairn_voice_budget_importance, weight) - 8usize];
    ["Offset of field: oscairn_voice_budget_importance::least"][::core::mem::offset_of!(oscairn_voice_budget_importance, least) - 12usize];
};
pub type oscairn_voice_budget_importance_t = oscairn_voice_budget_importance;
pub type oscairn_emit = ::core::option::Option<unsafe extern "C-unwind" fn(context: *mut ::core::ffi::c_void, event: *const oscairn_event) -> bool>;
/// A note connection into a step: its ledger, zones (copied), the routes sharing its part's note limit (itself among
/// them; none: it counts alone), the MIDI channel of the shared engine's context it plays (else -1), whether it is
/// draining (RFC 0021), and the step its events come from (-1: the graph's input).
#[repr(C)]
#[derive(Copy, Clone, PartialEq)]
pub struct oscairn_source {
    pub route: *mut oscairn_route,
    pub zones: *const oscairn_zones,
    pub peers: *const *mut oscairn_route,
    pub peer_count: u32,
    pub channel: i16,
    pub draining: bool,
    pub from: i32,
}
#[allow(clippy::unnecessary_operation, clippy::identity_op)]
const _: () = {
    ["Size of oscairn_source"][::core::mem::size_of::<oscairn_source>() - 40usize];
    ["Alignment of oscairn_source"][::core::mem::align_of::<oscairn_source>() - 8usize];
    ["Offset of field: oscairn_source::route"][::core::mem::offset_of!(oscairn_source, route) - 0usize];
    ["Offset of field: oscairn_source::zones"][::core::mem::offset_of!(oscairn_source, zones) - 8usize];
    ["Offset of field: oscairn_source::peers"][::core::mem::offset_of!(oscairn_source, peers) - 16usize];
    ["Offset of field: oscairn_source::peer_count"][::core::mem::offset_of!(oscairn_source, peer_count) - 24usize];
    ["Offset of field: oscairn_source::channel"][::core::mem::offset_of!(oscairn_source, channel) - 28usize];
    ["Offset of field: oscairn_source::draining"][::core::mem::offset_of!(oscairn_source, draining) - 30usize];
    ["Offset of field: oscairn_source::from"][::core::mem::offset_of!(oscairn_source, from) - 32usize];
};
#[repr(C)]
#[derive(Copy, Clone, PartialEq)]
pub struct oscairn_context {
    pub channel: i16,
    pub activity: *mut oscairn_activity,
    pub id: u32,
}
#[allow(clippy::unnecessary_operation, clippy::identity_op)]
const _: () = {
    ["Size of oscairn_context"][::core::mem::size_of::<oscairn_context>() - 24usize];
    ["Alignment of oscairn_context"][::core::mem::align_of::<oscairn_context>() - 8usize];
    ["Offset of field: oscairn_context::channel"][::core::mem::offset_of!(oscairn_context, channel) - 0usize];
    ["Offset of field: oscairn_context::activity"][::core::mem::offset_of!(oscairn_context, activity) - 8usize];
    ["Offset of field: oscairn_context::id"][::core::mem::offset_of!(oscairn_context, id) - 16usize];
};
/// Where one of a step's parameter-target lanes goes (Graph::mapParamTarget, setControlTargets): the target step and
/// parameter and its range; the target's note connection from this step that per-note lane events address (-1: none); a
/// shared engine's context's channel (-1: none); a control (an index into the run's controls, -1: a plain mapping); whether
/// its events arrive run.rs's LANE_DELAY late, the target rendering before the lane's step.
#[repr(C)]
#[derive(Copy, Clone, PartialEq)]
pub struct oscairn_lane_route {
    pub lane: u32,
    pub target: i32,
    pub param: u32,
    pub minimum: f64,
    pub maximum: f64,
    pub stepped: bool,
    pub notes: i16,
    pub channel: i16,
    pub control: i32,
    pub delayed: bool,
}
#[allow(clippy::unnecessary_operation, clippy::identity_op)]
const _: () = {
    ["Size of oscairn_lane_route"][::core::mem::size_of::<oscairn_lane_route>() - 48usize];
    ["Alignment of oscairn_lane_route"][::core::mem::align_of::<oscairn_lane_route>() - 8usize];
    ["Offset of field: oscairn_lane_route::lane"][::core::mem::offset_of!(oscairn_lane_route, lane) - 0usize];
    ["Offset of field: oscairn_lane_route::target"][::core::mem::offset_of!(oscairn_lane_route, target) - 4usize];
    ["Offset of field: oscairn_lane_route::param"][::core::mem::offset_of!(oscairn_lane_route, param) - 8usize];
    ["Offset of field: oscairn_lane_route::minimum"][::core::mem::offset_of!(oscairn_lane_route, minimum) - 16usize];
    ["Offset of field: oscairn_lane_route::maximum"][::core::mem::offset_of!(oscairn_lane_route, maximum) - 24usize];
    ["Offset of field: oscairn_lane_route::stepped"][::core::mem::offset_of!(oscairn_lane_route, stepped) - 32usize];
    ["Offset of field: oscairn_lane_route::notes"][::core::mem::offset_of!(oscairn_lane_route, notes) - 34usize];
    ["Offset of field: oscairn_lane_route::channel"][::core::mem::offset_of!(oscairn_lane_route, channel) - 36usize];
    ["Offset of field: oscairn_lane_route::control"][::core::mem::offset_of!(oscairn_lane_route, control) - 40usize];
    ["Offset of field: oscairn_lane_route::delayed"][::core::mem::offset_of!(oscairn_lane_route, delayed) - 44usize];
};
#[repr(C)]
#[derive(Copy, Clone, PartialEq)]
pub struct oscairn_link {
    pub step: u32,
    pub gain: f32,
}
#[allow(clippy::unnecessary_operation, clippy::identity_op)]
const _: () = {
    ["Size of oscairn_link"][::core::mem::size_of::<oscairn_link>() - 8usize];
    ["Alignment of oscairn_link"][::core::mem::align_of::<oscairn_link>() - 4usize];
    ["Offset of field: oscairn_link::step"][::core::mem::offset_of!(oscairn_link, step) - 0usize];
    ["Offset of field: oscairn_link::gain"][::core::mem::offset_of!(oscairn_link, gain) - 4usize];
};
/// A step of the plan, in plan order: its node's activity, its note connections and contexts, and its budget lane: the
/// thread it renders on; in_process: in the engine's process (the callback's time); late_lane: every plugin on its lane
/// renders a block late (a period's time); next: the later steps its audio goes to.
#[repr(C)]
#[derive(Copy, Clone, PartialEq)]
pub struct oscairn_step {
    pub activity: *mut oscairn_activity,
    pub sources: *const oscairn_source,
    pub source_count: u32,
    pub contexts: *const oscairn_context,
    pub context_count: u32,
    pub lane: u32,
    pub in_process: bool,
    pub late_lane: bool,
    pub next: *const oscairn_link,
    pub next_count: u32,
    /// For the run alone: its plugin (an identity) and node; the part's harmony it gets (an index into the run's
    /// harmonies, -1: none); its lanes' routes; whether lanes reach it; whether its plugin may be rested at all under the
    /// rest policy (decided once per plan: a step that may not skips the rest check).
    pub host: *const ::core::ffi::c_void,
    pub id: u32,
    pub harmony: i32,
    pub lane_routes: *const oscairn_lane_route,
    pub lane_route_count: u32,
    pub lanes_in: bool,
    pub may_rest: bool,
}
#[allow(clippy::unnecessary_operation, clippy::identity_op)]
const _: () = {
    ["Size of oscairn_step"][::core::mem::size_of::<oscairn_step>() - 96usize];
    ["Alignment of oscairn_step"][::core::mem::align_of::<oscairn_step>() - 8usize];
    ["Offset of field: oscairn_step::activity"][::core::mem::offset_of!(oscairn_step, activity) - 0usize];
    ["Offset of field: oscairn_step::sources"][::core::mem::offset_of!(oscairn_step, sources) - 8usize];
    ["Offset of field: oscairn_step::source_count"][::core::mem::offset_of!(oscairn_step, source_count) - 16usize];
    ["Offset of field: oscairn_step::contexts"][::core::mem::offset_of!(oscairn_step, contexts) - 24usize];
    ["Offset of field: oscairn_step::context_count"][::core::mem::offset_of!(oscairn_step, context_count) - 32usize];
    ["Offset of field: oscairn_step::lane"][::core::mem::offset_of!(oscairn_step, lane) - 36usize];
    ["Offset of field: oscairn_step::in_process"][::core::mem::offset_of!(oscairn_step, in_process) - 40usize];
    ["Offset of field: oscairn_step::late_lane"][::core::mem::offset_of!(oscairn_step, late_lane) - 41usize];
    ["Offset of field: oscairn_step::next"][::core::mem::offset_of!(oscairn_step, next) - 48usize];
    ["Offset of field: oscairn_step::next_count"][::core::mem::offset_of!(oscairn_step, next_count) - 56usize];
    ["Offset of field: oscairn_step::host"][::core::mem::offset_of!(oscairn_step, host) - 64usize];
    ["Offset of field: oscairn_step::id"][::core::mem::offset_of!(oscairn_step, id) - 72usize];
    ["Offset of field: oscairn_step::harmony"][::core::mem::offset_of!(oscairn_step, harmony) - 76usize];
    ["Offset of field: oscairn_step::lane_routes"][::core::mem::offset_of!(oscairn_step, lane_routes) - 80usize];
    ["Offset of field: oscairn_step::lane_route_count"][::core::mem::offset_of!(oscairn_step, lane_route_count) - 88usize];
    ["Offset of field: oscairn_step::lanes_in"][::core::mem::offset_of!(oscairn_step, lanes_in) - 92usize];
    ["Offset of field: oscairn_step::may_rest"][::core::mem::offset_of!(oscairn_step, may_rest) - 93usize];
};
/// What a step's plugin made of its block: the microseconds it took; whether it rendered, whether its notes are gone (a
/// lost block, or its host reset it), and whether its block was late or silenced (a worker past its allowance); its
/// oscairn.voice-budget report (read when the budget counts its notes and it rendered); the events it sent (its
/// NOTE_ENDs); draft 2's importance report, a list per context (RFC 0046), and the step's contexts' sound IDs by index,
/// which the lists name; its worker thread's CPU time in that block and its wait to be woken for it, in microseconds (RFC
/// 0046 step 4; 0 or below: unknown, as in the engine's process).
#[repr(C)]
#[derive(Copy, Clone, PartialEq)]
pub struct oscairn_finish {
    pub took: f32,
    pub processed: bool,
    pub reset: bool,
    pub missed: bool,
    pub own_voices: bool,
    pub honors_volume: bool,
    pub voices: u32,
    pub voice_cost: f64,
    pub notes: *const oscairn_voice_budget_note_t,
    pub note_count: u32,
    pub sent: *const oscairn_event,
    pub sent_count: u32,
    pub importance: *const oscairn_voice_budget_importance_t,
    pub importance_count: u32,
    pub contexts: *const u32,
    pub context_count: u32,
    pub cpu: f32,
    pub wait: f32,
}
#[allow(clippy::unnecessary_operation, clippy::identity_op)]
const _: () = {
    ["Size of oscairn_finish"][::core::mem::size_of::<oscairn_finish>() - 96usize];
    ["Alignment of oscairn_finish"][::core::mem::align_of::<oscairn_finish>() - 8usize];
    ["Offset of field: oscairn_finish::took"][::core::mem::offset_of!(oscairn_finish, took) - 0usize];
    ["Offset of field: oscairn_finish::processed"][::core::mem::offset_of!(oscairn_finish, processed) - 4usize];
    ["Offset of field: oscairn_finish::reset"][::core::mem::offset_of!(oscairn_finish, reset) - 5usize];
    ["Offset of field: oscairn_finish::missed"][::core::mem::offset_of!(oscairn_finish, missed) - 6usize];
    ["Offset of field: oscairn_finish::own_voices"][::core::mem::offset_of!(oscairn_finish, own_voices) - 7usize];
    ["Offset of field: oscairn_finish::honors_volume"][::core::mem::offset_of!(oscairn_finish, honors_volume) - 8usize];
    ["Offset of field: oscairn_finish::voices"][::core::mem::offset_of!(oscairn_finish, voices) - 12usize];
    ["Offset of field: oscairn_finish::voice_cost"][::core::mem::offset_of!(oscairn_finish, voice_cost) - 16usize];
    ["Offset of field: oscairn_finish::notes"][::core::mem::offset_of!(oscairn_finish, notes) - 24usize];
    ["Offset of field: oscairn_finish::note_count"][::core::mem::offset_of!(oscairn_finish, note_count) - 32usize];
    ["Offset of field: oscairn_finish::sent"][::core::mem::offset_of!(oscairn_finish, sent) - 40usize];
    ["Offset of field: oscairn_finish::sent_count"][::core::mem::offset_of!(oscairn_finish, sent_count) - 48usize];
    ["Offset of field: oscairn_finish::importance"][::core::mem::offset_of!(oscairn_finish, importance) - 56usize];
    ["Offset of field: oscairn_finish::importance_count"][::core::mem::offset_of!(oscairn_finish, importance_count) - 64usize];
    ["Offset of field: oscairn_finish::contexts"][::core::mem::offset_of!(oscairn_finish, contexts) - 72usize];
    ["Offset of field: oscairn_finish::context_count"][::core::mem::offset_of!(oscairn_finish, context_count) - 80usize];
    ["Offset of field: oscairn_finish::cpu"][::core::mem::offset_of!(oscairn_finish, cpu) - 84usize];
    ["Offset of field: oscairn_finish::wait"][::core::mem::offset_of!(oscairn_finish, wait) - 88usize];
};
/// A plan's audio (oscairn_audio): its buffers, the audio connections into its steps and the graph's outputs, the output
/// guard, meters and the activity counters a step's sound keeps. A connection reads channel `from` of step `source`'s
/// outputs (-1: the external input) into channel `to`, at `gain`, scaled by the live gains its slots name (0: none;
/// Graph::setLiveGain).
#[repr(C)]
#[derive(Copy, Clone, PartialEq)]
pub struct oscairn_audio_route {
    pub source: i32,
    pub from: u32,
    pub to: u32,
    pub gain: f32,
    pub live: [u8; 4usize],
}
#[allow(clippy::unnecessary_operation, clippy::identity_op)]
const _: () = {
    ["Size of oscairn_audio_route"][::core::mem::size_of::<oscairn_audio_route>() - 20usize];
    ["Alignment of oscairn_audio_route"][::core::mem::align_of::<oscairn_audio_route>() - 4usize];
    ["Offset of field: oscairn_audio_route::source"][::core::mem::offset_of!(oscairn_audio_route, source) - 0usize];
    ["Offset of field: oscairn_audio_route::from"][::core::mem::offset_of!(oscairn_audio_route, from) - 4usize];
    ["Offset of field: oscairn_audio_route::to"][::core::mem::offset_of!(oscairn_audio_route, to) - 8usize];
    ["Offset of field: oscairn_audio_route::gain"][::core::mem::offset_of!(oscairn_audio_route, gain) - 12usize];
    ["Offset of field: oscairn_audio_route::live"][::core::mem::offset_of!(oscairn_audio_route, live) - 16usize];
};
/// A step, in plan order: its plugin (an identity: a played change's gains ramp between plans), its channels in and out,
/// how many of those out its own meter shows (from the first), its meter and activity (either may be null), the
/// connections into it and its sound contexts' buses.
#[repr(C)]
#[derive(Copy, Clone, PartialEq)]
pub struct oscairn_audio_step {
    pub host: *const ::core::ffi::c_void,
    pub inputs: u32,
    pub outputs: u32,
    pub metered: u32,
    pub peaks: *mut oscairn_peaks,
    pub activity: *mut oscairn_activity,
    pub routes: *const oscairn_audio_route,
    pub route_count: u32,
    pub buses: *const oscairn_bus,
    pub bus_count: u32,
}
#[allow(clippy::unnecessary_operation, clippy::identity_op)]
const _: () = {
    ["Size of oscairn_audio_step"][::core::mem::size_of::<oscairn_audio_step>() - 72usize];
    ["Alignment of oscairn_audio_step"][::core::mem::align_of::<oscairn_audio_step>() - 8usize];
    ["Offset of field: oscairn_audio_step::host"][::core::mem::offset_of!(oscairn_audio_step, host) - 0usize];
    ["Offset of field: oscairn_audio_step::inputs"][::core::mem::offset_of!(oscairn_audio_step, inputs) - 8usize];
    ["Offset of field: oscairn_audio_step::outputs"][::core::mem::offset_of!(oscairn_audio_step, outputs) - 12usize];
    ["Offset of field: oscairn_audio_step::metered"][::core::mem::offset_of!(oscairn_audio_step, metered) - 16usize];
    ["Offset of field: oscairn_audio_step::peaks"][::core::mem::offset_of!(oscairn_audio_step, peaks) - 24usize];
    ["Offset of field: oscairn_audio_step::activity"][::core::mem::offset_of!(oscairn_audio_step, activity) - 32usize];
    ["Offset of field: oscairn_audio_step::routes"][::core::mem::offset_of!(oscairn_audio_step, routes) - 40usize];
    ["Offset of field: oscairn_audio_step::route_count"][::core::mem::offset_of!(oscairn_audio_step, route_count) - 48usize];
    ["Offset of field: oscairn_audio_step::buses"][::core::mem::offset_of!(oscairn_audio_step, buses) - 56usize];
    ["Offset of field: oscairn_audio_step::bus_count"][::core::mem::offset_of!(oscairn_audio_step, bus_count) - 64usize];
};
/// Graph::ControlCurve and ControlTarget, field for field (the path's curves, from the control down).
#[repr(C)]
#[derive(Copy, Clone, PartialEq)]
pub struct oscairn_curve {
    pub kind: u8,
    pub start: f64,
    pub end: f64,
    pub shift: f64,
    pub low: f64,
    pub high: f64,
    pub exponent: f64,
    /// a Table's, copied by run_new
    pub points: *const f64,
    pub point_count: u32,
}
#[allow(clippy::unnecessary_operation, clippy::identity_op)]
const _: () = {
    ["Size of oscairn_curve"][::core::mem::size_of::<oscairn_curve>() - 72usize];
    ["Alignment of oscairn_curve"][::core::mem::align_of::<oscairn_curve>() - 8usize];
    ["Offset of field: oscairn_curve::kind"][::core::mem::offset_of!(oscairn_curve, kind) - 0usize];
    ["Offset of field: oscairn_curve::start"][::core::mem::offset_of!(oscairn_curve, start) - 8usize];
    ["Offset of field: oscairn_curve::end"][::core::mem::offset_of!(oscairn_curve, end) - 16usize];
    ["Offset of field: oscairn_curve::shift"][::core::mem::offset_of!(oscairn_curve, shift) - 24usize];
    ["Offset of field: oscairn_curve::low"][::core::mem::offset_of!(oscairn_curve, low) - 32usize];
    ["Offset of field: oscairn_curve::high"][::core::mem::offset_of!(oscairn_curve, high) - 40usize];
    ["Offset of field: oscairn_curve::exponent"][::core::mem::offset_of!(oscairn_curve, exponent) - 48usize];
    ["Offset of field: oscairn_curve::points"][::core::mem::offset_of!(oscairn_curve, points) - 56usize];
    ["Offset of field: oscairn_curve::point_count"][::core::mem::offset_of!(oscairn_curve, point_count) - 64usize];
};
#[repr(C)]
#[derive(Copy, Clone, PartialEq)]
pub struct oscairn_control {
    pub path: *const oscairn_curve,
    pub count: u32,
    pub origin: f64,
    pub modulate: bool,
}
#[allow(clippy::unnecessary_operation, clippy::identity_op)]
const _: () = {
    ["Size of oscairn_control"][::core::mem::size_of::<oscairn_control>() - 32usize];
    ["Alignment of oscairn_control"][::core::mem::align_of::<oscairn_control>() - 8usize];
    ["Offset of field: oscairn_control::path"][::core::mem::offset_of!(oscairn_control, path) - 0usize];
    ["Offset of field: oscairn_control::count"][::core::mem::offset_of!(oscairn_control, count) - 8usize];
    ["Offset of field: oscairn_control::origin"][::core::mem::offset_of!(oscairn_control, origin) - 16usize];
    ["Offset of field: oscairn_control::modulate"][::core::mem::offset_of!(oscairn_control, modulate) - 24usize];
};
/// A part's harmony (Graph::setHarmonies): its keys' ledger and zones, whether its input's notes play into it, the key
/// and scale, and the last harmony sent (the caller's, kept across plans).
#[repr(C)]
#[derive(Copy, Clone, PartialEq)]
pub struct oscairn_harmony_source {
    pub route: *mut oscairn_route,
    pub zones: *const oscairn_zones,
    pub input: bool,
    pub root: u8,
    pub scale: u16,
    pub last: *mut oscairn_harmony,
    /// Its part's ID and its nodes: an input event for one part (#985) reaches only that part's.
    pub key: u32,
    pub node_count: u32,
    pub nodes: *const u32,
}
#[allow(clippy::unnecessary_operation, clippy::identity_op)]
const _: () = {
    ["Size of oscairn_harmony_source"][::core::mem::size_of::<oscairn_harmony_source>() - 48usize];
    ["Alignment of oscairn_harmony_source"][::core::mem::align_of::<oscairn_harmony_source>() - 8usize];
    ["Offset of field: oscairn_harmony_source::route"][::core::mem::offset_of!(oscairn_harmony_source, route) - 0usize];
    ["Offset of field: oscairn_harmony_source::zones"][::core::mem::offset_of!(oscairn_harmony_source, zones) - 8usize];
    ["Offset of field: oscairn_harmony_source::input"][::core::mem::offset_of!(oscairn_harmony_source, input) - 16usize];
    ["Offset of field: oscairn_harmony_source::root"][::core::mem::offset_of!(oscairn_harmony_source, root) - 17usize];
    ["Offset of field: oscairn_harmony_source::scale"][::core::mem::offset_of!(oscairn_harmony_source, scale) - 18usize];
    ["Offset of field: oscairn_harmony_source::last"][::core::mem::offset_of!(oscairn_harmony_source, last) - 24usize];
    ["Offset of field: oscairn_harmony_source::key"][::core::mem::offset_of!(oscairn_harmony_source, key) - 32usize];
    ["Offset of field: oscairn_harmony_source::node_count"][::core::mem::offset_of!(oscairn_harmony_source, node_count) - 36usize];
    ["Offset of field: oscairn_harmony_source::nodes"][::core::mem::offset_of!(oscairn_harmony_source, nodes) - 40usize];
};
/// A MIDI tap (Graph::setMidiTaps): from a step's notes (-1: the input), its ledger and zones, ports and channel.
#[repr(C)]
#[derive(Copy, Clone, PartialEq)]
pub struct oscairn_tap {
    pub step: i32,
    pub route: *mut oscairn_route,
    pub zones: *const oscairn_zones,
    pub ports: u64,
    pub channel: u8,
    /// Its part's ID: an input event for another part (#985) is not sent.
    pub key: u32,
}
#[allow(clippy::unnecessary_operation, clippy::identity_op)]
const _: () = {
    ["Size of oscairn_tap"][::core::mem::size_of::<oscairn_tap>() - 40usize];
    ["Alignment of oscairn_tap"][::core::mem::align_of::<oscairn_tap>() - 8usize];
    ["Offset of field: oscairn_tap::step"][::core::mem::offset_of!(oscairn_tap, step) - 0usize];
    ["Offset of field: oscairn_tap::route"][::core::mem::offset_of!(oscairn_tap, route) - 8usize];
    ["Offset of field: oscairn_tap::zones"][::core::mem::offset_of!(oscairn_tap, zones) - 16usize];
    ["Offset of field: oscairn_tap::ports"][::core::mem::offset_of!(oscairn_tap, ports) - 24usize];
    ["Offset of field: oscairn_tap::channel"][::core::mem::offset_of!(oscairn_tap, channel) - 32usize];
    ["Offset of field: oscairn_tap::key"][::core::mem::offset_of!(oscairn_tap, key) - 36usize];
};
/// Graph::MidiMessage
#[repr(C)]
#[derive(Copy, Clone, PartialEq)]
pub struct oscairn_midi {
    pub time: u32,
    pub ports: u64,
    pub size: u8,
    pub bytes: [u8; 3usize],
}
#[allow(clippy::unnecessary_operation, clippy::identity_op)]
const _: () = {
    ["Size of oscairn_midi"][::core::mem::size_of::<oscairn_midi>() - 24usize];
    ["Alignment of oscairn_midi"][::core::mem::align_of::<oscairn_midi>() - 8usize];
    ["Offset of field: oscairn_midi::time"][::core::mem::offset_of!(oscairn_midi, time) - 0usize];
    ["Offset of field: oscairn_midi::ports"][::core::mem::offset_of!(oscairn_midi, ports) - 8usize];
    ["Offset of field: oscairn_midi::size"][::core::mem::offset_of!(oscairn_midi, size) - 16usize];
    ["Offset of field: oscairn_midi::bytes"][::core::mem::offset_of!(oscairn_midi, bytes) - 17usize];
};
#[repr(C)]
pub struct oscairn_param {
    pub node: u32,
    pub event: oscairn_event,
}
#[allow(clippy::unnecessary_operation, clippy::identity_op)]
const _: () = {
    ["Size of oscairn_param"][::core::mem::size_of::<oscairn_param>() - 72usize];
    ["Alignment of oscairn_param"][::core::mem::align_of::<oscairn_param>() - 8usize];
    ["Offset of field: oscairn_param::node"][::core::mem::offset_of!(oscairn_param, node) - 0usize];
    ["Offset of field: oscairn_param::event"][::core::mem::offset_of!(oscairn_param, event) - 8usize];
};
pub type oscairn_job = ::core::option::Option<unsafe extern "C-unwind" fn(context: *mut ::core::ffi::c_void, index: u32)>;
/// The plugins, for the run: each call names a step; `context` is passed back. Graph::process's calls on PluginHost, a
/// SoundContext and the Listener, one each, the clock (steady_clock nanoseconds), the worker deadline (realtime.h), and
/// the audio helpers (render runs on them; nothing else does).
#[repr(C)]
#[derive(Copy, Clone, PartialEq)]
pub struct oscairn_plugins {
    pub context: *mut ::core::ffi::c_void,
    pub sent: ::core::option::Option<unsafe extern "C-unwind" fn(context: *mut ::core::ffi::c_void, step: u32, count: *mut u32) -> *const oscairn_event>,
    pub start: ::core::option::Option<unsafe extern "C-unwind" fn(context: *mut ::core::ffi::c_void, step: u32, events: *const oscairn_event, count: u32) -> bool>,
    pub render: ::core::option::Option<unsafe extern "C-unwind" fn(context: *mut ::core::ffi::c_void, step: u32, events: *const oscairn_event, count: u32) -> bool>,
    pub finish: ::core::option::Option<unsafe extern "C-unwind" fn(context: *mut ::core::ffi::c_void, step: u32) -> bool>,
    pub late: ::core::option::Option<unsafe extern "C-unwind" fn(context: *mut ::core::ffi::c_void, step: u32) -> bool>,
    pub panic: ::core::option::Option<unsafe extern "C-unwind" fn(context: *mut ::core::ffi::c_void, step: u32)>,
    pub kept: ::core::option::Option<unsafe extern "C-unwind" fn(context: *mut ::core::ffi::c_void, step: u32) -> bool>,
    pub was_reset: ::core::option::Option<unsafe extern "C-unwind" fn(context: *mut ::core::ffi::c_void, step: u32) -> bool>,
    pub asleep: ::core::option::Option<unsafe extern "C-unwind" fn(context: *mut ::core::ffi::c_void, step: u32) -> bool>,
    pub own_voices: ::core::option::Option<unsafe extern "C-unwind" fn(context: *mut ::core::ffi::c_void, step: u32) -> bool>,
    pub honors_volume: ::core::option::Option<unsafe extern "C-unwind" fn(context: *mut ::core::ffi::c_void, step: u32) -> bool>,
    pub missed: ::core::option::Option<unsafe extern "C-unwind" fn(context: *mut ::core::ffi::c_void, step: u32) -> u64>,
    pub took: ::core::option::Option<unsafe extern "C-unwind" fn(context: *mut ::core::ffi::c_void, step: u32) -> f64>,
    pub voices: ::core::option::Option<
        unsafe extern "C-unwind" fn(
            context: *mut ::core::ffi::c_void,
            step: u32,
            cost: *mut f64,
            notes: *mut *const oscairn_voice_budget_note_t,
            count: *mut u32,
        ) -> u32,
    >,
    /// PluginHost::importanceReport
    pub importance:
        ::core::option::Option<unsafe extern "C-unwind" fn(context: *mut ::core::ffi::c_void, step: u32, lists: *mut *const oscairn_voice_budget_importance_t) -> u32>,
    pub set_limits: ::core::option::Option<
        unsafe extern "C-unwind" fn(context: *mut ::core::ffi::c_void, step: u32, limit: u32, contexts: *const oscairn_voice_budget_context_t, count: u32),
    >,
    pub sound: ::core::option::Option<unsafe extern "C-unwind" fn(context: *mut ::core::ffi::c_void, step: u32, context_index: u32) -> u32>,
    pub parameters: ::core::option::Option<
        unsafe extern "C-unwind" fn(context: *mut ::core::ffi::c_void, step: u32, context_index: u32, emit: oscairn_emit, emit_context: *mut ::core::ffi::c_void),
    >,
    pub listen:
        ::core::option::Option<unsafe extern "C-unwind" fn(context: *mut ::core::ffi::c_void, node: u32, events: *const oscairn_event, count: u32, sent: bool)>,
    pub now: ::core::option::Option<unsafe extern "C-unwind" fn(context: *mut ::core::ffi::c_void) -> i64>,
    pub deadline: ::core::option::Option<unsafe extern "C-unwind" fn(context: *mut ::core::ffi::c_void, at: i64, only: bool)>,
    pub helpers:
        ::core::option::Option<unsafe extern "C-unwind" fn(context: *mut ::core::ffi::c_void, count: u32, job: oscairn_job, job_context: *mut ::core::ffi::c_void)>,
    /// PluginHost::rest: slept through uncalled
    pub rest: ::core::option::Option<unsafe extern "C-unwind" fn(context: *mut ::core::ffi::c_void, step: u32, frames: u32) -> bool>,
    /// PluginHost::blockTimes: its wait to run, its CPU time (us, 0 or below unknown)
    pub waited: ::core::option::Option<unsafe extern "C-unwind" fn(context: *mut ::core::ffi::c_void, step: u32, cpu: *mut f32) -> f32>,
}
#[allow(clippy::unnecessary_operation, clippy::identity_op)]
const _: () = {
    ["Size of oscairn_plugins"][::core::mem::size_of::<oscairn_plugins>() - 200usize];
    ["Alignment of oscairn_plugins"][::core::mem::align_of::<oscairn_plugins>() - 8usize];
    ["Offset of field: oscairn_plugins::context"][::core::mem::offset_of!(oscairn_plugins, context) - 0usize];
    ["Offset of field: oscairn_plugins::sent"][::core::mem::offset_of!(oscairn_plugins, sent) - 8usize];
    ["Offset of field: oscairn_plugins::start"][::core::mem::offset_of!(oscairn_plugins, start) - 16usize];
    ["Offset of field: oscairn_plugins::render"][::core::mem::offset_of!(oscairn_plugins, render) - 24usize];
    ["Offset of field: oscairn_plugins::finish"][::core::mem::offset_of!(oscairn_plugins, finish) - 32usize];
    ["Offset of field: oscairn_plugins::late"][::core::mem::offset_of!(oscairn_plugins, late) - 40usize];
    ["Offset of field: oscairn_plugins::panic"][::core::mem::offset_of!(oscairn_plugins, panic) - 48usize];
    ["Offset of field: oscairn_plugins::kept"][::core::mem::offset_of!(oscairn_plugins, kept) - 56usize];
    ["Offset of field: oscairn_plugins::was_reset"][::core::mem::offset_of!(oscairn_plugins, was_reset) - 64usize];
    ["Offset of field: oscairn_plugins::asleep"][::core::mem::offset_of!(oscairn_plugins, asleep) - 72usize];
    ["Offset of field: oscairn_plugins::own_voices"][::core::mem::offset_of!(oscairn_plugins, own_voices) - 80usize];
    ["Offset of field: oscairn_plugins::honors_volume"][::core::mem::offset_of!(oscairn_plugins, honors_volume) - 88usize];
    ["Offset of field: oscairn_plugins::missed"][::core::mem::offset_of!(oscairn_plugins, missed) - 96usize];
    ["Offset of field: oscairn_plugins::took"][::core::mem::offset_of!(oscairn_plugins, took) - 104usize];
    ["Offset of field: oscairn_plugins::voices"][::core::mem::offset_of!(oscairn_plugins, voices) - 112usize];
    ["Offset of field: oscairn_plugins::importance"][::core::mem::offset_of!(oscairn_plugins, importance) - 120usize];
    ["Offset of field: oscairn_plugins::set_limits"][::core::mem::offset_of!(oscairn_plugins, set_limits) - 128usize];
    ["Offset of field: oscairn_plugins::sound"][::core::mem::offset_of!(oscairn_plugins, sound) - 136usize];
    ["Offset of field: oscairn_plugins::parameters"][::core::mem::offset_of!(oscairn_plugins, parameters) - 144usize];
    ["Offset of field: oscairn_plugins::listen"][::core::mem::offset_of!(oscairn_plugins, listen) - 152usize];
    ["Offset of field: oscairn_plugins::now"][::core::mem::offset_of!(oscairn_plugins, now) - 160usize];
    ["Offset of field: oscairn_plugins::deadline"][::core::mem::offset_of!(oscairn_plugins, deadline) - 168usize];
    ["Offset of field: oscairn_plugins::helpers"][::core::mem::offset_of!(oscairn_plugins, helpers) - 176usize];
    ["Offset of field: oscairn_plugins::rest"][::core::mem::offset_of!(oscairn_plugins, rest) - 184usize];
    ["Offset of field: oscairn_plugins::waited"][::core::mem::offset_of!(oscairn_plugins, waited) - 192usize];
};
/// One block for the run: the graph's audio in and out, frames, and the output guard's fade (frames); its events (each's
/// tag in tags, which may be null) and the queued parameters; the beat event; recovery asked for the input's notes or
/// all; whether a listener listens and the plan renders wave by wave (else step by step on this thread); the budget's
/// timing; the callback's deadline (nanoseconds, 0: none) and whether waves wait to it (RFC 0045 step 6); what the
/// helpers must be saved to be worth waking; the live gains; the graph's note IDs, event drops (an atomic) and MIDI out
/// (count in and out); transport_wake: the transport moved (kick::clap::TransportWatch).
#[repr(C)]
pub struct oscairn_run_block {
    pub inputs: *const *const f32,
    pub ni: u32,
    pub outputs: *const *mut f32,
    pub no: u32,
    pub frames: u32,
    pub fade: u32,
    pub events: *const oscairn_event,
    pub count: u32,
    pub tags: *const u8,
    pub targets: *const u32,
    pub params: *const oscairn_param,
    pub param_count: u32,
    pub beat: *const oscairn_event,
    pub panic_input: bool,
    pub panic_notes: bool,
    pub listening: bool,
    pub parallel: bool,
    pub deadlines: bool,
    pub transport_wake: bool,
    pub timing: oscairn_block,
    pub deadline: i64,
    pub worth: f32,
    pub live_from: *const f32,
    pub live_to: *const f32,
    pub live_set: *const f32,
    pub next_id: *mut u32,
    pub drops: *mut u64,
    pub midi: *mut oscairn_midi,
    pub midi_count: *mut u32,
    pub gone: u64,
}
#[allow(clippy::unnecessary_operation, clippy::identity_op)]
const _: () = {
    ["Size of oscairn_run_block"][::core::mem::size_of::<oscairn_run_block>() - 224usize];
    ["Alignment of oscairn_run_block"][::core::mem::align_of::<oscairn_run_block>() - 8usize];
    ["Offset of field: oscairn_run_block::inputs"][::core::mem::offset_of!(oscairn_run_block, inputs) - 0usize];
    ["Offset of field: oscairn_run_block::ni"][::core::mem::offset_of!(oscairn_run_block, ni) - 8usize];
    ["Offset of field: oscairn_run_block::outputs"][::core::mem::offset_of!(oscairn_run_block, outputs) - 16usize];
    ["Offset of field: oscairn_run_block::no"][::core::mem::offset_of!(oscairn_run_block, no) - 24usize];
    ["Offset of field: oscairn_run_block::frames"][::core::mem::offset_of!(oscairn_run_block, frames) - 28usize];
    ["Offset of field: oscairn_run_block::fade"][::core::mem::offset_of!(oscairn_run_block, fade) - 32usize];
    ["Offset of field: oscairn_run_block::events"][::core::mem::offset_of!(oscairn_run_block, events) - 40usize];
    ["Offset of field: oscairn_run_block::count"][::core::mem::offset_of!(oscairn_run_block, count) - 48usize];
    ["Offset of field: oscairn_run_block::tags"][::core::mem::offset_of!(oscairn_run_block, tags) - 56usize];
    ["Offset of field: oscairn_run_block::targets"][::core::mem::offset_of!(oscairn_run_block, targets) - 64usize];
    ["Offset of field: oscairn_run_block::params"][::core::mem::offset_of!(oscairn_run_block, params) - 72usize];
    ["Offset of field: oscairn_run_block::param_count"][::core::mem::offset_of!(oscairn_run_block, param_count) - 80usize];
    ["Offset of field: oscairn_run_block::beat"][::core::mem::offset_of!(oscairn_run_block, beat) - 88usize];
    ["Offset of field: oscairn_run_block::panic_input"][::core::mem::offset_of!(oscairn_run_block, panic_input) - 96usize];
    ["Offset of field: oscairn_run_block::panic_notes"][::core::mem::offset_of!(oscairn_run_block, panic_notes) - 97usize];
    ["Offset of field: oscairn_run_block::listening"][::core::mem::offset_of!(oscairn_run_block, listening) - 98usize];
    ["Offset of field: oscairn_run_block::parallel"][::core::mem::offset_of!(oscairn_run_block, parallel) - 99usize];
    ["Offset of field: oscairn_run_block::deadlines"][::core::mem::offset_of!(oscairn_run_block, deadlines) - 100usize];
    ["Offset of field: oscairn_run_block::transport_wake"][::core::mem::offset_of!(oscairn_run_block, transport_wake) - 101usize];
    ["Offset of field: oscairn_run_block::timing"][::core::mem::offset_of!(oscairn_run_block, timing) - 104usize];
    ["Offset of field: oscairn_run_block::deadline"][::core::mem::offset_of!(oscairn_run_block, deadline) - 144usize];
    ["Offset of field: oscairn_run_block::worth"][::core::mem::offset_of!(oscairn_run_block, worth) - 152usize];
    ["Offset of field: oscairn_run_block::live_from"][::core::mem::offset_of!(oscairn_run_block, live_from) - 160usize];
    ["Offset of field: oscairn_run_block::live_to"][::core::mem::offset_of!(oscairn_run_block, live_to) - 168usize];
    ["Offset of field: oscairn_run_block::live_set"][::core::mem::offset_of!(oscairn_run_block, live_set) - 176usize];
    ["Offset of field: oscairn_run_block::next_id"][::core::mem::offset_of!(oscairn_run_block, next_id) - 184usize];
    ["Offset of field: oscairn_run_block::drops"][::core::mem::offset_of!(oscairn_run_block, drops) - 192usize];
    ["Offset of field: oscairn_run_block::midi"][::core::mem::offset_of!(oscairn_run_block, midi) - 200usize];
    ["Offset of field: oscairn_run_block::midi_count"][::core::mem::offset_of!(oscairn_run_block, midi_count) - 208usize];
    ["Offset of field: oscairn_run_block::gone"][::core::mem::offset_of!(oscairn_run_block, gone) - 216usize];
};
pub const OSCAIRN_WORKER_MAX_EVENTS: _bindgen_ty_23 = 1057;
pub const OSCAIRN_WORKER_MAX_OUTPUT_EVENTS: _bindgen_ty_23 = 1024;
pub const OSCAIRN_WORKER_MAX_PARAMETERS: _bindgen_ty_23 = 4096;
pub const OSCAIRN_WORKER_MAX_VOICE_NOTES: _bindgen_ty_23 = 512;
pub const OSCAIRN_WORKER_MAX_FUSED: _bindgen_ty_23 = 64;
pub type _bindgen_ty_23 = ::core::ffi::c_uint;
/// RFC 0045's plugin groups: one audio route into a node from another node of its worker, mixed in the worker before the
/// node renders, as the engine's audio core mixes it (audio_cpp.cpp's mix): the source's output channel `from` (after the
/// output guard) into this node's input channel `to`, times gain, and with live, the block's live gain product ramped
/// from start to end; first: the channel's first route, which writes rather than adds. published: the source was not
/// rendered this block, its output written by the engine.
#[repr(C)]
#[derive(Copy, Clone, PartialEq)]
pub struct oscairn_worker_fused {
    pub node: u32,
    pub from: u32,
    pub to: u32,
    pub live: u32,
    pub first: u32,
    pub published: u32,
    pub gain: f32,
    pub start: f32,
    pub end: f32,
}
#[allow(clippy::unnecessary_operation, clippy::identity_op)]
const _: () = {
    ["Size of oscairn_worker_fused"][::core::mem::size_of::<oscairn_worker_fused>() - 36usize];
    ["Alignment of oscairn_worker_fused"][::core::mem::align_of::<oscairn_worker_fused>() - 4usize];
    ["Offset of field: oscairn_worker_fused::node"][::core::mem::offset_of!(oscairn_worker_fused, node) - 0usize];
    ["Offset of field: oscairn_worker_fused::from"][::core::mem::offset_of!(oscairn_worker_fused, from) - 4usize];
    ["Offset of field: oscairn_worker_fused::to"][::core::mem::offset_of!(oscairn_worker_fused, to) - 8usize];
    ["Offset of field: oscairn_worker_fused::live"][::core::mem::offset_of!(oscairn_worker_fused, live) - 12usize];
    ["Offset of field: oscairn_worker_fused::first"][::core::mem::offset_of!(oscairn_worker_fused, first) - 16usize];
    ["Offset of field: oscairn_worker_fused::published"][::core::mem::offset_of!(oscairn_worker_fused, published) - 20usize];
    ["Offset of field: oscairn_worker_fused::gain"][::core::mem::offset_of!(oscairn_worker_fused, gain) - 24usize];
    ["Offset of field: oscairn_worker_fused::start"][::core::mem::offset_of!(oscairn_worker_fused, start) - 28usize];
    ["Offset of field: oscairn_worker_fused::end"][::core::mem::offset_of!(oscairn_worker_fused, end) - 32usize];
};
/// Header of the block shared per node; audio follows it (planar floats, inputs then outputs, maxFrames each), then the
/// SysEx pools. request and done carry block sequence numbers; the engine writes everything before request, the worker
/// after done.
#[repr(C)]
#[repr(align(64))]
pub struct oscairn_worker_shared {
    /// the block 64-aligned, as each hot word
    pub request: oscairn_atomic_u32,
    pub __bindgen_padding_0: [u32; 15usize],
    pub done: oscairn_atomic_u32,
    pub __bindgen_padding_1: [u32; 15usize],
    pub panic: oscairn_atomic_u32,
    /// the signal that is ending the worker, set as it dies
    pub crashed: oscairn_atomic_u32,
    /// the plugin said, in the last block, that it is asleep (CLAP_PROCESS_SLEEP)
    pub asleep: oscairn_atomic_u32,
    /// The worker's: asleep after its last block with nothing pending but input (PluginHost::restful), and a wake pending
    /// since (a request_process, command, select, choke or panic reached the plugin; PluginHost::mirrorWake). The
    /// engine's, with each request: the blocks it left the plugin asleep uncalled since the last, and their frames.
    pub restful: oscairn_atomic_u32,
    pub wake: oscairn_atomic_u32,
    pub restedBlocks: u32,
    pub restedFrames: u32,
    /// The engine's: its thread is (about to be) asleep on done, so the worker wakes it; otherwise the worker makes no
    /// system call to hand a block back (RFC 0045, plugin hosts).
    pub waiting: oscairn_atomic_u32,
    pub frames: u32,
    pub eventCount: u32,
    pub hasTransport: u32,
    pub ok: u32,
    pub outputCount: u32,
    pub inputChannels: u32,
    pub outputChannels: u32,
    pub maxFrames: u32,
    pub parameterCount: u32,
    /// outputChannels ends with ringOutChannels (4 for a plugin with a ring-out buffer, RFC 0005, else 0); ringOut: this
    /// block's caller asked for them.
    pub ringOutChannels: u32,
    pub ringOut: u32,
    /// the worker's: the plugin was reset in the last block (wasReset); nonzero is true
    pub reset: u32,
    /// The engine's, with each request (RFC 0045): how long, in nanoseconds, the worker's audio thread may spin around
    /// the next block's expected hand-over instead of sleeping until it; 0: sleep (spinWindow, realtime.h).
    pub spinNs: u32,
    pub sampleRate: f64,
    pub transport: clap_event_transport_t,
    /// oscairn.voice-budget (RFC 0018). The engine's: when setLimits, the limits the plugin takes before this block. The
    /// worker's: what the plugin reported after it, which the engine bounds.
    pub setLimits: u32,
    pub voiceLimit: u32,
    pub voiceContextCount: u32,
    pub voiceContexts: [oscairn_voice_budget_context_t; 16usize],
    /// importanceCount: draft 2's importance report (RFC 0046), a list per context in importance; beside the counts the
    /// engine reads every block, so a block with none (at rest) reads no line of the lists.
    pub activeVoices: u32,
    pub voiceNoteCount: u32,
    pub importanceCount: u32,
    pub voiceCost: f64,
    pub voiceNotes: [oscairn_voice_budget_note_t; 512usize],
    pub importance: [oscairn_voice_budget_importance_t; 16usize],
    pub outputDrops: oscairn_atomic_u64,
    pub blocks: oscairn_atomic_u64,
    pub droppedEvents: oscairn_atomic_u64,
    pub processErrors: oscairn_atomic_u64,
    pub deadlineMisses: oscairn_atomic_u64,
    pub controlSilences: oscairn_atomic_u64,
    pub idleBlocks: oscairn_atomic_u64,
    pub lastMicroseconds: oscairn_atomic_f64,
    pub maximumMicroseconds: oscairn_atomic_f64,
    /// the audio thread's CPU time for its blocks so far
    pub cpuMicroseconds: oscairn_atomic_f64,
    /// The worker's, for the timing report: when its audio thread ran for the last block and when it was done with it, in
    /// steady_clock nanoseconds (the clock is the system's, the same in both processes); the CPU time its audio thread
    /// used between the two (CLOCK_THREAD_CPUTIME_ID), in nanoseconds; and its audio thread's page faults and involuntary
    /// context switches so far (Linux).
    pub wokeAt: i64,
    pub doneAt: i64,
    pub cpuNs: i64,
    pub minorFaults: oscairn_atomic_u64,
    pub majorFaults: oscairn_atomic_u64,
    pub involuntarySwitches: oscairn_atomic_u64,
    pub events: [oscairn_worker_event; 1057usize],
    pub outputs: [oscairn_worker_event; 1024usize],
    pub parameterValues: [oscairn_atomic_f64; 4096usize],
    /// The events' and outputs' SysEx bytes (see worker/mod.rs), after the audio, at these offsets from the block's
    /// start; 0: none, for a plugin that cannot receive (send) SysEx (PluginHost::takesSysex), whose SysEx is then
    /// dropped and counted on the engine's side (sysexDrops) and in its host (dropped).
    pub inputPool: u32,
    pub outputPool: u32,
    /// The engine's, with each request (RFC 0045's plugin groups): the routes from other nodes of the worker its input is
    /// mixed from in the worker (0: the input planes as the engine wrote them); and, moved each time the engine writes
    /// this node's output itself (a source not rendered this block), a count the worker runs its output guard by.
    pub fusedCount: u32,
    pub published: u32,
    pub fused: [oscairn_worker_fused; 64usize],
    /// outputChannels includes contextBusChannels (2 per stereo context output bus, draft 5, else 0) between the
    /// CLAP ports and ringOutChannels; contextOutputs: this block's caller asked for them.
    pub contextBusChannels: u32,
    pub contextOutputs: u32,
}
#[allow(clippy::unnecessary_operation, clippy::identity_op)]
const _: () = {
    ["Size of oscairn_worker_shared"][::core::mem::size_of::<oscairn_worker_shared>() - 182528usize];
    ["Alignment of oscairn_worker_shared"][::core::mem::align_of::<oscairn_worker_shared>() - 64usize];
    ["Offset of field: oscairn_worker_shared::request"][::core::mem::offset_of!(oscairn_worker_shared, request) - 0usize];
    ["Offset of field: oscairn_worker_shared::done"][::core::mem::offset_of!(oscairn_worker_shared, done) - 64usize];
    ["Offset of field: oscairn_worker_shared::panic"][::core::mem::offset_of!(oscairn_worker_shared, panic) - 128usize];
    ["Offset of field: oscairn_worker_shared::crashed"][::core::mem::offset_of!(oscairn_worker_shared, crashed) - 132usize];
    ["Offset of field: oscairn_worker_shared::asleep"][::core::mem::offset_of!(oscairn_worker_shared, asleep) - 136usize];
    ["Offset of field: oscairn_worker_shared::restful"][::core::mem::offset_of!(oscairn_worker_shared, restful) - 140usize];
    ["Offset of field: oscairn_worker_shared::wake"][::core::mem::offset_of!(oscairn_worker_shared, wake) - 144usize];
    ["Offset of field: oscairn_worker_shared::restedBlocks"][::core::mem::offset_of!(oscairn_worker_shared, restedBlocks) - 148usize];
    ["Offset of field: oscairn_worker_shared::restedFrames"][::core::mem::offset_of!(oscairn_worker_shared, restedFrames) - 152usize];
    ["Offset of field: oscairn_worker_shared::waiting"][::core::mem::offset_of!(oscairn_worker_shared, waiting) - 156usize];
    ["Offset of field: oscairn_worker_shared::frames"][::core::mem::offset_of!(oscairn_worker_shared, frames) - 160usize];
    ["Offset of field: oscairn_worker_shared::eventCount"][::core::mem::offset_of!(oscairn_worker_shared, eventCount) - 164usize];
    ["Offset of field: oscairn_worker_shared::hasTransport"][::core::mem::offset_of!(oscairn_worker_shared, hasTransport) - 168usize];
    ["Offset of field: oscairn_worker_shared::ok"][::core::mem::offset_of!(oscairn_worker_shared, ok) - 172usize];
    ["Offset of field: oscairn_worker_shared::outputCount"][::core::mem::offset_of!(oscairn_worker_shared, outputCount) - 176usize];
    ["Offset of field: oscairn_worker_shared::inputChannels"][::core::mem::offset_of!(oscairn_worker_shared, inputChannels) - 180usize];
    ["Offset of field: oscairn_worker_shared::outputChannels"][::core::mem::offset_of!(oscairn_worker_shared, outputChannels) - 184usize];
    ["Offset of field: oscairn_worker_shared::maxFrames"][::core::mem::offset_of!(oscairn_worker_shared, maxFrames) - 188usize];
    ["Offset of field: oscairn_worker_shared::parameterCount"][::core::mem::offset_of!(oscairn_worker_shared, parameterCount) - 192usize];
    ["Offset of field: oscairn_worker_shared::ringOutChannels"][::core::mem::offset_of!(oscairn_worker_shared, ringOutChannels) - 196usize];
    ["Offset of field: oscairn_worker_shared::ringOut"][::core::mem::offset_of!(oscairn_worker_shared, ringOut) - 200usize];
    ["Offset of field: oscairn_worker_shared::reset"][::core::mem::offset_of!(oscairn_worker_shared, reset) - 204usize];
    ["Offset of field: oscairn_worker_shared::spinNs"][::core::mem::offset_of!(oscairn_worker_shared, spinNs) - 208usize];
    ["Offset of field: oscairn_worker_shared::sampleRate"][::core::mem::offset_of!(oscairn_worker_shared, sampleRate) - 216usize];
    ["Offset of field: oscairn_worker_shared::transport"][::core::mem::offset_of!(oscairn_worker_shared, transport) - 224usize];
    ["Offset of field: oscairn_worker_shared::setLimits"][::core::mem::offset_of!(oscairn_worker_shared, setLimits) - 328usize];
    ["Offset of field: oscairn_worker_shared::voiceLimit"][::core::mem::offset_of!(oscairn_worker_shared, voiceLimit) - 332usize];
    ["Offset of field: oscairn_worker_shared::voiceContextCount"][::core::mem::offset_of!(oscairn_worker_shared, voiceContextCount) - 336usize];
    ["Offset of field: oscairn_worker_shared::voiceContexts"][::core::mem::offset_of!(oscairn_worker_shared, voiceContexts) - 340usize];
    ["Offset of field: oscairn_worker_shared::activeVoices"][::core::mem::offset_of!(oscairn_worker_shared, activeVoices) - 596usize];
    ["Offset of field: oscairn_worker_shared::voiceNoteCount"][::core::mem::offset_of!(oscairn_worker_shared, voiceNoteCount) - 600usize];
    ["Offset of field: oscairn_worker_shared::importanceCount"][::core::mem::offset_of!(oscairn_worker_shared, importanceCount) - 604usize];
    ["Offset of field: oscairn_worker_shared::voiceCost"][::core::mem::offset_of!(oscairn_worker_shared, voiceCost) - 608usize];
    ["Offset of field: oscairn_worker_shared::voiceNotes"][::core::mem::offset_of!(oscairn_worker_shared, voiceNotes) - 616usize];
    ["Offset of field: oscairn_worker_shared::importance"][::core::mem::offset_of!(oscairn_worker_shared, importance) - 10856usize];
    ["Offset of field: oscairn_worker_shared::outputDrops"][::core::mem::offset_of!(oscairn_worker_shared, outputDrops) - 14120usize];
    ["Offset of field: oscairn_worker_shared::blocks"][::core::mem::offset_of!(oscairn_worker_shared, blocks) - 14128usize];
    ["Offset of field: oscairn_worker_shared::droppedEvents"][::core::mem::offset_of!(oscairn_worker_shared, droppedEvents) - 14136usize];
    ["Offset of field: oscairn_worker_shared::processErrors"][::core::mem::offset_of!(oscairn_worker_shared, processErrors) - 14144usize];
    ["Offset of field: oscairn_worker_shared::deadlineMisses"][::core::mem::offset_of!(oscairn_worker_shared, deadlineMisses) - 14152usize];
    ["Offset of field: oscairn_worker_shared::controlSilences"][::core::mem::offset_of!(oscairn_worker_shared, controlSilences) - 14160usize];
    ["Offset of field: oscairn_worker_shared::idleBlocks"][::core::mem::offset_of!(oscairn_worker_shared, idleBlocks) - 14168usize];
    ["Offset of field: oscairn_worker_shared::lastMicroseconds"][::core::mem::offset_of!(oscairn_worker_shared, lastMicroseconds) - 14176usize];
    ["Offset of field: oscairn_worker_shared::maximumMicroseconds"][::core::mem::offset_of!(oscairn_worker_shared, maximumMicroseconds) - 14184usize];
    ["Offset of field: oscairn_worker_shared::cpuMicroseconds"][::core::mem::offset_of!(oscairn_worker_shared, cpuMicroseconds) - 14192usize];
    ["Offset of field: oscairn_worker_shared::wokeAt"][::core::mem::offset_of!(oscairn_worker_shared, wokeAt) - 14200usize];
    ["Offset of field: oscairn_worker_shared::doneAt"][::core::mem::offset_of!(oscairn_worker_shared, doneAt) - 14208usize];
    ["Offset of field: oscairn_worker_shared::cpuNs"][::core::mem::offset_of!(oscairn_worker_shared, cpuNs) - 14216usize];
    ["Offset of field: oscairn_worker_shared::minorFaults"][::core::mem::offset_of!(oscairn_worker_shared, minorFaults) - 14224usize];
    ["Offset of field: oscairn_worker_shared::majorFaults"][::core::mem::offset_of!(oscairn_worker_shared, majorFaults) - 14232usize];
    ["Offset of field: oscairn_worker_shared::involuntarySwitches"][::core::mem::offset_of!(oscairn_worker_shared, involuntarySwitches) - 14240usize];
    ["Offset of field: oscairn_worker_shared::events"][::core::mem::offset_of!(oscairn_worker_shared, events) - 14248usize];
    ["Offset of field: oscairn_worker_shared::outputs"][::core::mem::offset_of!(oscairn_worker_shared, outputs) - 81896usize];
    ["Offset of field: oscairn_worker_shared::parameterValues"][::core::mem::offset_of!(oscairn_worker_shared, parameterValues) - 147432usize];
    ["Offset of field: oscairn_worker_shared::inputPool"][::core::mem::offset_of!(oscairn_worker_shared, inputPool) - 180200usize];
    ["Offset of field: oscairn_worker_shared::outputPool"][::core::mem::offset_of!(oscairn_worker_shared, outputPool) - 180204usize];
    ["Offset of field: oscairn_worker_shared::fusedCount"][::core::mem::offset_of!(oscairn_worker_shared, fusedCount) - 180208usize];
    ["Offset of field: oscairn_worker_shared::published"][::core::mem::offset_of!(oscairn_worker_shared, published) - 180212usize];
    ["Offset of field: oscairn_worker_shared::fused"][::core::mem::offset_of!(oscairn_worker_shared, fused) - 180216usize];
    ["Offset of field: oscairn_worker_shared::contextBusChannels"][::core::mem::offset_of!(oscairn_worker_shared, contextBusChannels) - 182520usize];
    ["Offset of field: oscairn_worker_shared::contextOutputs"][::core::mem::offset_of!(oscairn_worker_shared, contextOutputs) - 182524usize];
};
/// A worker process's one doorbell (RFC 0045, plugin hosts): its single audio thread sleeps on ring, which the engine
/// moves after handing any of its nodes a block, and then renders every node with a request pending, in node order. The
/// engine makes the wake-up system call only while the worker says it sleeps. rendering and serving name the node the
/// audio thread renders and the node the control thread serves (UINT32_MAX: none), read by the engine after a hang to
/// tell which plugin it was; faulted, set by the crash handler, the one the thread that crashed was in (its rendering or
/// serving; UINT32_MAX for none, or a thread of the plugins' own). The worker may write anything, so the engine only
/// looks the index up among its own nodes.
#[repr(C)]
#[repr(align(64))]
pub struct oscairn_worker_doorbell {
    pub ring: oscairn_atomic_u32,
    pub sleeping: oscairn_atomic_u32,
    pub __bindgen_padding_0: [u32; 14usize],
    pub rendering: oscairn_atomic_u32,
    pub __bindgen_padding_1: [u32; 15usize],
    pub serving: oscairn_atomic_u32,
    pub __bindgen_padding_2: [u32; 15usize],
    pub faulted: oscairn_atomic_u32,
}
#[allow(clippy::unnecessary_operation, clippy::identity_op)]
const _: () = {
    ["Size of oscairn_worker_doorbell"][::core::mem::size_of::<oscairn_worker_doorbell>() - 256usize];
    ["Alignment of oscairn_worker_doorbell"][::core::mem::align_of::<oscairn_worker_doorbell>() - 64usize];
    ["Offset of field: oscairn_worker_doorbell::ring"][::core::mem::offset_of!(oscairn_worker_doorbell, ring) - 0usize];
    ["Offset of field: oscairn_worker_doorbell::sleeping"][::core::mem::offset_of!(oscairn_worker_doorbell, sleeping) - 4usize];
    ["Offset of field: oscairn_worker_doorbell::rendering"][::core::mem::offset_of!(oscairn_worker_doorbell, rendering) - 64usize];
    ["Offset of field: oscairn_worker_doorbell::serving"][::core::mem::offset_of!(oscairn_worker_doorbell, serving) - 128usize];
    ["Offset of field: oscairn_worker_doorbell::faulted"][::core::mem::offset_of!(oscairn_worker_doorbell, faulted) - 192usize];
};
pub const oscairn_worker_op_OSCAIRN_WORKER_INIT: oscairn_worker_op = 1;
pub const oscairn_worker_op_OSCAIRN_WORKER_SERVICE: oscairn_worker_op = 2;
pub const oscairn_worker_op_OSCAIRN_WORKER_SET_PARAMETER: oscairn_worker_op = 3;
pub const oscairn_worker_op_OSCAIRN_WORKER_GESTURE: oscairn_worker_op = 4;
pub const oscairn_worker_op_OSCAIRN_WORKER_PARAMETER_TEXT: oscairn_worker_op = 5;
pub const oscairn_worker_op_OSCAIRN_WORKER_SAVE_STATE: oscairn_worker_op = 6;
pub const oscairn_worker_op_OSCAIRN_WORKER_LOAD_STATE: oscairn_worker_op = 7;
pub const oscairn_worker_op_OSCAIRN_WORKER_SHUTDOWN: oscairn_worker_op = 8;
pub const oscairn_worker_op_OSCAIRN_WORKER_CREATE_EFFECT_CONTEXT: oscairn_worker_op = 9;
pub const oscairn_worker_op_OSCAIRN_WORKER_DESTROY_NODE: oscairn_worker_op = 10;
pub const oscairn_worker_op_OSCAIRN_WORKER_EFFECT_RESOURCES: oscairn_worker_op = 11;
pub const oscairn_worker_op_OSCAIRN_WORKER_SOUND_CONTEXTS: oscairn_worker_op = 12;
pub const oscairn_worker_op_OSCAIRN_WORKER_PREPARE_SOUND: oscairn_worker_op = 13;
pub const oscairn_worker_op_OSCAIRN_WORKER_SELECT_SOUND: oscairn_worker_op = 14;
pub const oscairn_worker_op_OSCAIRN_WORKER_DISCARD_SOUND: oscairn_worker_op = 15;
pub const oscairn_worker_op_OSCAIRN_WORKER_SAVE_SNAPSHOT: oscairn_worker_op = 16;
pub const oscairn_worker_op_OSCAIRN_WORKER_LOAD_SNAPSHOT: oscairn_worker_op = 17;
pub const oscairn_worker_op_OSCAIRN_WORKER_ASSET_DEPENDENCIES: oscairn_worker_op = 18;
pub const oscairn_worker_op_OSCAIRN_WORKER_LOAD_PRESET: oscairn_worker_op = 19;
pub const oscairn_worker_op_OSCAIRN_WORKER_MEMORY: oscairn_worker_op = 20;
pub const oscairn_worker_op_OSCAIRN_WORKER_SET_MEMORY_ROOM: oscairn_worker_op = 21;
pub const oscairn_worker_op_OSCAIRN_WORKER_WINDOW: oscairn_worker_op = 22;
pub const oscairn_worker_op_OSCAIRN_WORKER_RESET: oscairn_worker_op = 23;
pub const oscairn_worker_op_OSCAIRN_WORKER_PREPARE_SNAPSHOT: oscairn_worker_op = 24;
pub const oscairn_worker_op_OSCAIRN_WORKER_CHOKE_RETIRING: oscairn_worker_op = 25;
pub const oscairn_worker_op_OSCAIRN_WORKER_SAVE_SOUND: oscairn_worker_op = 26;
pub const oscairn_worker_op_OSCAIRN_WORKER_SOUND_VALUES: oscairn_worker_op = 27;
pub const oscairn_worker_op_OSCAIRN_WORKER_RECONFIGURE: oscairn_worker_op = 28;
pub const oscairn_worker_op_OSCAIRN_WORKER_LOAD: oscairn_worker_op = 29;
pub const oscairn_worker_op_OSCAIRN_WORKER_ACTIVE_OUTPUTS: oscairn_worker_op = 30;
pub const oscairn_worker_op_OSCAIRN_WORKER_EVENT: oscairn_worker_op = 31;
pub const oscairn_worker_op_OSCAIRN_WORKER_SET_ITEM: oscairn_worker_op = 32;
pub const oscairn_worker_op_OSCAIRN_WORKER_GET_ITEM: oscairn_worker_op = 33;
pub const oscairn_worker_op_OSCAIRN_WORKER_HAS_ITEM_CHOICE: oscairn_worker_op = 34;
pub const oscairn_worker_op_OSCAIRN_WORKER_WIDGET_FEED: oscairn_worker_op = 35;
pub const oscairn_worker_op_OSCAIRN_WORKER_UI_CHANNELS: oscairn_worker_op = 36;
pub const oscairn_worker_op_OSCAIRN_WORKER_UI_READ: oscairn_worker_op = 37;
pub const oscairn_worker_op_OSCAIRN_WORKER_UI_SEND: oscairn_worker_op = 38;
pub type oscairn_worker_op = ::core::ffi::c_uint;
pub const oscairn_worker_reply_OSCAIRN_WORKER_FAILED: oscairn_worker_reply = 0;
pub const oscairn_worker_reply_OSCAIRN_WORKER_DONE: oscairn_worker_reply = 1;
pub const oscairn_worker_reply_OSCAIRN_WORKER_RESOLVE_ASSET: oscairn_worker_reply = 2;
pub const oscairn_worker_reply_OSCAIRN_WORKER_RESERVE: oscairn_worker_reply = 3;
pub const oscairn_worker_reply_OSCAIRN_WORKER_INVALID: oscairn_worker_reply = 4;
pub const oscairn_worker_reply_OSCAIRN_WORKER_CREATE_ASSET: oscairn_worker_reply = 5;
pub const oscairn_worker_reply_OSCAIRN_WORKER_LIBRARY_ROOT: oscairn_worker_reply = 6;
pub const oscairn_worker_reply_OSCAIRN_WORKER_RESOLVE_SAMPLE: oscairn_worker_reply = 7;
pub const oscairn_worker_reply_OSCAIRN_WORKER_ITEMS: oscairn_worker_reply = 8;
pub type oscairn_worker_reply = ::core::ffi::c_uint;
