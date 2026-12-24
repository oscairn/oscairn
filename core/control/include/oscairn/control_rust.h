// SPDX-License-Identifier: AGPL-3.0-or-later
#pragma once
// The Rust control layer's C seam (core/control/rust/src/capi.rs) for the C++ engine host built with OSCAIRN_CONTROL=rust
// (RFC 0049 step 4): the Session and the LocalServer, only what the host calls. Every call is the control thread's but
// oscairn_session_audio_process_with, the audio thread's. `error` and `size`: a buffer for why a call failed.
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#ifdef __cplusplus
extern "C" {
#endif
typedef struct OscairnSession OscairnSession;
typedef struct OscairnSessionAudio OscairnSessionAudio;
typedef struct OscairnServer OscairnServer;
typedef struct OscairnControllerMidi OscairnControllerMidi;

/// An audio layout's port: kick::clap::Port's ID, channels and name.
typedef struct OscairnPort { uint32_t id, channels; const char* name; } OscairnPort;
/// Session::MidiClockEvent's layout.
typedef struct OscairnClock { uint8_t status; int64_t sampleTime; uint16_t songPosition; } OscairnClock;
/// Graph::MidiMessage's layout: a message for the hardware MIDI outputs whose numbers are bits of `ports`.
typedef struct OscairnMidi { uint32_t time; uint64_t ports; uint8_t size; uint8_t bytes[3]; } OscairnMidi;
/// A MIDI input or output the host has (MidiEndpoint): kind 0 built in, 1 port, 2 USB, 3 network.
typedef struct OscairnEndpoint { uint32_t kind; uint8_t source; const char* name; uint32_t port; } OscairnEndpoint;
/// What the host says of itself (Session::setHostStatus); `notice` empty or null for none.
typedef struct OscairnHostStatus
{
    const OscairnEndpoint* inputs; uint32_t inputCount;
    const OscairnEndpoint* outputs; uint32_t outputCount;
    bool audioReady; const char* audioDevice; double sampleRate; uint32_t bufferSize; double cpuLoad;
    uint64_t audioUnderruns, audioDeviceList, midiPortList, midiEventDrops;
    const char* notice;
} OscairnHostStatus;
/// A panel lamp (Control::Lamp): `number` and `level` -1 and `hasColor` false for none.
typedef struct OscairnLamp { const char* control; int32_t number; bool on; int32_t level; bool hasColor; uint8_t color[3]; } OscairnLamp;
/// The panel's lamps: 1 into `unknown` for each lamp the panel has not, the count sent into `sent`; whether supported.
typedef bool ( *OscairnLampCall )( void* context, const OscairnLamp* lamps, size_t count, uint8_t* unknown, uint32_t* sent );
/// A host call answering in JSON: the answer (cut to `size`) into `reply`, its length returned; {"error":TEXT} to refuse.
typedef size_t ( *OscairnJsonCall )( void* context, const char* request, char* reply, size_t size );

/// The session with the audio layout (no outputs: a stereo main) and the startup Performance from the plugins in `plugins`;
/// `worker` and `scan` the plugins' helpers (empty: the environment's). Null if it fails.
OscairnSession* oscairn_session_new( double rate, uint32_t frames, const OscairnPort* inputs, uint32_t inputCount, const OscairnPort* outputs, uint32_t outputCount,
                                     const char* plugins, const char* worker, const char* scan, char* error, size_t size );
void oscairn_session_free( OscairnSession* session );
/// The audio side, once; freed after the audio thread's last process().
OscairnSessionAudio* oscairn_session_take_audio( OscairnSession* session );
void oscairn_session_audio_free( OscairnSessionAudio* audio );
bool oscairn_session_service( OscairnSession* session, char* error, size_t size );
void oscairn_session_set_playing( OscairnSession* session, bool playing );
/// Session::process, the audio thread's: `events` are kick::clap::Event (64 bytes each), `sources` one each or null.
bool oscairn_session_audio_process_with( OscairnSessionAudio* audio, const float* const* inputs, uint32_t inputCount, float* const* outputs, uint32_t outputCount,
                                         uint32_t frames, const void* events, uint32_t count, const uint8_t* sources, const OscairnClock* clocks, uint32_t clockCount );
/// The last block's MIDI for hardware outputs, in time order (Session::midiOutput); audio thread.
size_t oscairn_session_audio_midi_output( const OscairnSessionAudio* audio, const OscairnMidi** messages );
void oscairn_session_audio_panic_input( OscairnSessionAudio* audio );
/// engine.timing's callback times (Session::blockTimes): its start and end and its period, steady_clock nanoseconds; audio thread.
void oscairn_session_audio_block_times( OscairnSessionAudio* audio, int64_t start, int64_t end, int64_t period );
/// realtime.h's callbackDeadline for the next process calls (steady_clock nanoseconds, 0 none); audio thread.
void oscairn_session_audio_set_deadline( OscairnSessionAudio* audio, int64_t at );
/// Session::audioStarted: the device (re)started; any thread.
void oscairn_session_audio_started( const OscairnSession* session );
/// The controller input's MIDI handle, for the MIDI threads (Session::controllerMidi): push allocates nothing, never waits on a lock.
OscairnControllerMidi* oscairn_session_controller_midi( const OscairnSession* session );
void oscairn_controller_midi_free( OscairnControllerMidi* midi );
bool oscairn_controller_midi_push( const OscairnControllerMidi* midi, uint8_t source, const uint8_t* bytes, size_t size );
/// Null `wake`: none, and once this returns the last one is not called again.
void oscairn_session_set_controller_wake( OscairnSession* session, void ( *wake )( void* ), void* context );
/// The host's sound asset store for the session's plugins: `table` an oscairn_clap_assets (clap_host.h; copied) a plugin in
/// this process calls, `answer` what answers a worker's asset request from the table's context (plugin_host.h's
/// lendAssets gives both). Null `table`: none. The store outlives the session.
void oscairn_session_set_assets( OscairnSession* session, const void* table,
                                 void ( *answer )( void* assets, uint32_t user, const char* request, size_t size, void ( *keep )( void* to, const char* bytes, size_t size ), void* to ) );
void oscairn_session_service_controllers( OscairnSession* session );
/// Session::controllerControl: kind 0 absolute, 1 relative, 2 switch; with `navigation`, action 0 move, 1 confirm, 2 cancel, 3 step, 4 apps.
bool oscairn_session_controller_control( OscairnSession* session, const char* control, uint32_t kind, double value, bool navigation, uint32_t action, int32_t pane, int32_t steps );
bool oscairn_session_pad( OscairnSession* session, uint32_t index, bool on, double velocity );
bool oscairn_session_set_sample_rate( OscairnSession* session, double rate, char* error, size_t size );
void oscairn_session_set_host_status( OscairnSession* session, const OscairnHostStatus* status );
/// setControllers (`host` false) or setHostControllers (true) as JSON {"groups","ports","ignored"}; groups as controllers.set
/// takes them with "jump", "follows" and "rest" (null: unsprung).
bool oscairn_session_set_controllers( OscairnSession* session, const char* json, bool host, char* error, size_t size );
/// A JSON-RPC request answered as an unrestricted client's; false if it was an error.
bool oscairn_session_request( OscairnSession* session, const char* request, char* reply, size_t size );
void oscairn_session_set_lamp_host( OscairnSession* session, OscairnLampCall set, void* context );
/// audio.devices ({} to list) and audio.set (the setting) answered as audio.devices answers.
void oscairn_session_set_audio_host( OscairnSession* session, OscairnJsonCall call, void* context );
/// controllers.inputs ({"list":true}), choose ({"choose","profiles"}) and ignore ({"ignore","ignored"}), answered {"inputs":[...]}.
void oscairn_session_set_controller_host( OscairnSession* session, OscairnJsonCall call, void* context );

OscairnServer* oscairn_server_new( void );
void oscairn_server_free( OscairnServer* server );
bool oscairn_server_listen( OscairnServer* server, const char* path, char* error, size_t size );
#ifdef _WIN32
typedef uintptr_t OscairnSocket; // a SOCKET
#else
typedef int OscairnSocket;
#endif
/// The server takes `socket` (one end of a socket pair) and closes it, also when it refuses it (false).
bool oscairn_server_adopt( OscairnServer* server, OscairnSocket socket );
/// `wake(context)` from the server's thread when a request comes; the loop then calls oscairn_server_poll.
bool oscairn_server_watch( OscairnServer* server, void ( *wake )( void* ), void* context );
void oscairn_server_poll( OscairnServer* server, OscairnSession* session, uint64_t now );
bool oscairn_server_released( const OscairnServer* server );
#ifdef __cplusplus
}
#endif
