// SPDX-License-Identifier: AGPL-3.0-or-later
#pragma once

#include "oscairn/plugin_host.h"
#include "oscairn/note_zone.h"

#include <algorithm>
#include <array>
#include <atomic>
#include <bit>
#include <cmath>
#include <cstdint>
#include <map>
#include <set>
#include <span>
#include <memory>
#include <mutex>
#include <optional>
#include <functional>
#include <string>
#include <thread>
#include <utility>
#include <vector>

struct oscairn_graph_routes;
struct oscairn_graph_notes;
struct oscairn_graph_nodes;
struct oscairn_graph_node;

namespace oscairn
{
    /// Keeps the audio thread out of a block while the control thread changes what blocks use (a
    /// new sample rate). Sequentially consistent: a block either sees the hold and renders silence,
    /// or the hold waits for it to finish. One control thread holds at a time.
    class AudioPause
    {
    public:
        class Block // audio thread, for one block: false while held
        {
        public:
            explicit Block( AudioPause& pause ) noexcept : pause_( pause )
            {
                pause_.inside_.store( true );
                entered_ = !pause_.held_.load();
                if( !entered_ ) pause_.inside_.store( false );
            }
            ~Block() { if( entered_ ) pause_.inside_.store( false ); }
            explicit operator bool() const noexcept { return entered_; }
        private:
            AudioPause& pause_;
            bool entered_ = false;
        };
        class Hold // control thread: no block runs until it goes
        {
        public:
            explicit Hold( AudioPause& pause ) : pause_( pause )
            {
                pause_.held_.store( true );
                while( pause_.inside_.load() ) std::this_thread::yield();
            }
            ~Hold() { pause_.held_.store( false ); }
        private:
            AudioPause& pause_;
        };
    private:
        std::atomic<bool> held_{ false }, inside_{ false };
    };

    struct NoteRoute;
    struct GraphFacts;
    struct LiveGainProbe; // tests: a live-gain request caught half published
    class AudioHelpers;
    using NodeId = uint32_t;

    /// The graph's own endpoints: external audio and note events (keyboard, pads, MIDI) enter
    /// at graphInput; graphOutput exposes the configured playback ports.
    constexpr NodeId graphInput  = 0xFFFFFFFEu;
    constexpr NodeId graphOutput = 0xFFFFFFFFu;

    struct AudioEndpoint
    {
        NodeId node;
        uint32_t port = 0, channel = 0; // stable plugin port ID, channel within that port
        bool operator==(const AudioEndpoint&) const = default;
    };
    struct AudioConnection
    {
        AudioEndpoint from, to;
        uint32_t channels = 1; // contiguous range, contained in each selected port
        double gain = 1;
        // Live gains (Graph::setLiveGain) whose product scales it each block, by slot; 0: none.
        std::array<uint8_t, 4> live{};
        bool operator==(const AudioConnection&) const = default;
    };
    struct AudioLayout
    {
        std::vector<kick::clap::Port> inputs;
        std::vector<kick::clap::Port> outputs{{0,"Main",2,0}};
    };

    /// A graph of plugin nodes with audio and note connections, processed in
    /// dependency order within each block, so a sequencer's notes reach the instruments
    /// it plays in the same block. Audio connected into a node is summed; notes from
    /// several sources are merged in time order. Explicit audio routes preserve independent
    /// ports/channels. Node connections resolve the main bus and center mono into stereo.
    ///
    /// Editing (add, remove, connect, commit) happens on the main thread while the audio
    /// thread keeps processing. commit() compiles the edits into a plan and hands it to
    /// the audio thread without locking; the audio thread hands replaced plans back, and
    /// they are freed on the main thread (by commit() or collect()). Plugins therefore
    /// are always created and destroyed on the main thread, and keep their state when
    /// the graph around them changes.
    class Graph
    {
    public:
        static constexpr uint32_t channels = 2; // default stereo convenience API
        static constexpr uint32_t maxAudioChannels = 256, maxAudioConnections = 4096;

        Graph( double sampleRate, uint32_t maxFrames, ProcessingMode mode = ProcessingMode::Realtime, Lv2BufferLimits lv2Buffers = {}, AudioLayout audio = {} );
        ~Graph();

        Graph( const Graph& )            = delete;
        Graph& operator=( const Graph& ) = delete;

        // Main thread -------------------------------------------------------------

        /// Loads a CLAP module or LV2 bundle as a new node. Multiple-plugin LV2 bundles
        /// require pluginId (the URI); CLAP defaults to the module's first plugin.
        /// Throws std::runtime_error on failure. memoryRoom: the bytes the plugin may declare when
        /// it activates (oscairn.memory, RFC 0025); 0: no limit.
        NodeId add( const std::string& path, const std::string& pluginId = {}, uint64_t memoryRoom = 0 );
        /// Validates and commits replacement atomically; failure preserves the current graph. The
        /// node's routes and note edges are removed; rewire, called with the new plugin in place,
        /// connects what it wants before the commit (the Session moves its wires, RFC 0011).
        void replace(NodeId node,const std::string& path,const std::string& pluginId,const std::string& preset,const std::function<void()>& rewire);
        void   remove( NodeId node );
        /// As remove, but the caller keeps the plugin (an instance kept warm, RFC 0021); a plan
        /// still using it holds it too, and its last owner frees it on the main thread.
        std::shared_ptr<PluginHost> release( NodeId node );
        NodeId addEffectContext(NodeId source);
        /// A host already made, such as a plugin's stand-in when it is not here (RFC 0006), or a
        /// SoundContext (sound_context.h): a node playing one sound of an engine several share.
        NodeId add( std::shared_ptr<PluginHost> host );
        /// RFC 0021 slice 3: `node` plays a SoundContext of the instance it held (it was the
        /// engine's first node); its routes from ports the context does not have go. At commit().
        void share( NodeId node, std::shared_ptr<PluginHost> context );
        /// A context of another graph's engine (a replacement taking over a playing engine, RFC 0021).
        NodeId addEffectContext(const Graph& graph, NodeId source);
        /// The first node sharing this one's engine, not counting `except`.
        NodeId effectSource(NodeId node, const std::set<NodeId>& except = {}) const;
        std::unique_ptr<Graph> prepareReplacement() const;
        /// Seamless Performance changes (RFC 0021), on a prepared replacement: `current`'s nodes
        /// `ids` come along under their IDs, retiring. The sound they send to the outputs and to
        /// each other stays; the note connections into them drain through the same routes, so
        /// held notes are still released; nothing else reaches them. The caller removes each once
        /// idle(). Their IDs are below the replacement's, so none is taken.
        void carryOver( const Graph& current, const std::set<NodeId>& ids );
        /// On a prepared replacement, after carryOver and its own note connections: `node` holds the
        /// instance `current`'s `from` holds (a native instrument whose next sounds were prepared in it,
        /// RFC 0021). The notes `from` holds go on through `node`: its connection from graphInput takes
        /// over the old one's ledger, so held notes keep their releases and pedal, and connections from
        /// nodes carried over come along draining.
        void takeNotes( const Graph& current, NodeId from, NodeId node );
        /// A plugin's hidden ring-out output (PluginHost::ringsOut, RFC 0005): the port ID of its four
        /// channels, after its own: 0 and 1 the retiring sounds, 2 and 3 the older ones fading out.
        /// Routes from it are internal: describe() leaves them out, so the Session's wires, graph.get
        /// and saved Performances never see them. A step gets the four channels, and the plugin its
        /// ring-out buffer, only while it has such a route.
        static constexpr uint32_t ringOutPort = 0xFFFFFFFEu;
        static constexpr uint32_t ringOutChannels = 4;
        /// After takeNotes, on the same replacement (RFC 0021): `current`'s routes from `from`'s main
        /// output to nodes carried over (retiring) or to the outputs become routes from `node`'s
        /// ring-out channels 0 and 1, live gains frozen as carryOver freezes them, so its retiring
        /// sounds ring out through the outgoing chain; `from`'s own from channels 0 and 1 (an earlier
        /// change's tail, which the plugin chokes) come along from channels 2 and 3. A route to a node
        /// no longer ringing out (the incoming Performance took it over) is left out and the others
        /// are made; returns how many such routes carried sound. None when `node` does not ring out.
        size_t ringOut( const Graph& current, NodeId from, NodeId node );
        /// Removes `node`'s ring-out routes (once its retiring sounds are gone), or with `older` only
        /// those from channels 2 and 3 (once the older tail has faded); takes effect at commit().
        void dropRingOut( NodeId node, bool older = false );
        /// The routes to the outputs from `nodes` (frozen by carryOver, so naming no live gain) and from the ring-out
        /// channels of `ringing` name live gain `slot`: a Performance change fading the last one's tail (Session::fade).
        void fadeRoutes( const std::set<NodeId>& nodes, const std::set<NodeId>& ringing, uint8_t slot );
        /// The routes from `nodes` to a node not among them or to the outputs name live gain `slot` too (in a free place, else
        /// the last's gain frozen into the route's): a change letting them go fades them before it reads (issue 330). At commit().
        void fadeFrom( const std::set<NodeId>& nodes, uint8_t slot );
        /// No route names live gain `slot` any longer. At commit().
        void unfade( uint8_t slot );
        size_t ringOutRoutes( NodeId node ) const; // the routes ringOut made from `node` and not dropped
        /// A replacement prepared ahead keeps its node IDs: nodes added here meanwhile take later ones.
        void reserveIds( const Graph& prepared ) { nextId_ = std::max( nextId_, prepared.nextId_ ); }
        // Where plugins added from now on resolve sound assets (RFC 0009); must outlive the graph.
        void setAssets(kick::clap::AssetResolver* assets) noexcept { assets_ = assets; }
        // onPublish must not throw; called after successful compilation/allocation, before publication.
        void publishReplacement(Graph& prepared,const std::function<void()>& onPublish);
        // Audio thread: adopt once before Session computes transport for this block.
        bool beginBlock() noexcept; // true: a replacement was adopted
        /// A new sample rate (the audio device's changed): with the audio thread kept out, every
        /// plugin is deactivated and activated again at it (a shared engine once), keeping its
        /// state; its voices and tails go with the activation. Plugins added later load at it. Throws
        /// std::runtime_error naming the plugins that could not follow (the rest did).
        void setSampleRate( double sampleRate );
        double sampleRate() const noexcept { return sampleRate_; }

        /// Connections take effect at the next commit(). Throw std::invalid_argument if
        /// the source cannot send or the destination cannot receive that kind of signal.
        void connectAudio( NodeId from, NodeId to );
        /// Explicit port IDs and channel ranges; gains sum without normalization.
        /// Ranges expand to channel pairs, one route per pair and set of live gains (`live`): two ways
        /// between the same channels through different live gains (a part's fader wire and its send to
        /// a bus playing where it does) are two routes, each live. Reconnecting one updates its gain.
        /// disconnectAudio removes the selected pairs regardless of gain and live gains;
        /// disconnectRoute only the pairs with the connection's live gains.
        void connectAudio( const AudioConnection& connection );
        void disconnectAudio( const AudioConnection& connection );
        void disconnectRoute( const AudioConnection& connection );
        /// With zones (at most NoteZones::capacity), only the notes a zone accepts pass, changed
        /// as it says; reconnecting replaces the zones and keeps held notes' releases.
        void connectNotes( NodeId from, NodeId to, const std::vector<NoteZone>& zones = {} );
        /// A draining connection (seamless switching, RFC 0021) passes no new notes; releases,
        /// expressions and the pedal still reach the notes it holds. Takes effect at commit().
        void setDraining( NodeId from, NodeId to, bool draining );
        /// A retiring node is being switched away from: the audio thread counts the notes still
        /// sounding through its connections, how long its output has been silent (below -100 dB)
        /// and whether the plugin said it is asleep. idle() says when it may go: no note sounding,
        /// and asleep or silent for quietFrames; or, with no note held, limitFrames since it began
        /// retiring, whatever it sounds like (a voice that never ends); or heldLimitFrames since,
        /// notes held or not (a stuck key or a lost release). Takes effect at commit().
        void setRetiring( NodeId node, bool retiring );
        bool idle( NodeId node, uint64_t quietFrames, uint64_t limitFrames, uint64_t heldLimitFrames ) const;
        /// Retiring or not: no note sounding through it, and asleep or silent for quietFrames
        /// (free to be taken over by the next Performance, RFC 0021).
        bool silent( NodeId node, uint64_t quietFrames ) const;
        /// A replacement not yet published: the node gets a freshly loaded plugin in place of its
        /// host, keeping its ID and connections (a node whose taken-over instance refused its state).
        void reload( NodeId node, const std::string& path, const std::string& pluginId = {}, uint64_t memoryRoom = 0 );
        /// A node's host replaced where it stands, keeping its ID, activity and connections: a stand-in
        /// for a plugin that refused its saved state (the node's own wires, parts and names hold its ID).
        void setHost( NodeId node, std::shared_ptr<PluginHost> host );
        /// The notes sounding through a node's note connections at its last block (held, or
        /// sustained by the pedal), for measuring its cost per voice (RFC 0025); 0 for a node that
        /// takes no notes, UINT32_MAX for one just set retiring and not yet counted.
        uint32_t sounding( NodeId node ) const;
        /// RFC 0018's shared budget (option B): the microseconds a block the plugins rendering on one
        /// thread (a lane: a worker's or plugin host's audio thread, or the engine's process) may take
        /// in all; 0, the default, for none; below 0, RFC 0045's load guard alone. Either way each lane's
        /// limit is the smaller of the budget and loadMargin of the time its blocks have before they
        /// are missed (a worker's allowance, the deadline under step 6, a period for a lane whose plugins are all a block late,
        /// the callback's time for the engine's process); a lane's notes give way only for its own limit.
        /// Fading starts at 85% of it: before a note passes on, the least audible notes of the lane fade out,
        /// by each node's measured cost per note, and a lane measured past its limit twice in a row fades
        /// more from the next block's start. Every lane's together are held to the budget (with none,
        /// loadMargin of a block) on each audio core (RFC 0025's: all but one): past it twice in a row, notes
        /// fade on the lane where one frees the most time. Notes are choked at once (counted) only when the
        /// lane's estimate passes the time before its block is missed. Any thread.
        void setVoiceBudget( double microseconds ) noexcept { voiceBudget_.store( float( std::isfinite( microseconds ) ? microseconds : 0.0 ), std::memory_order_relaxed ); }
        double voiceBudget() const noexcept { return voiceBudget_.load( std::memory_order_relaxed ); } // as last set; any thread
        /// A node's cost at rest and per note (microseconds a block), from RFC 0025's measurements,
        /// until the audio thread has measured its own. Main thread.
        void seedNoteCost( NodeId node, double rest, double perNote );
        /// A node's cost as the budget sees it (-1: not measured), and the notes it gave up so far: faded for
        /// its lane's limit (stolen), faded for the lanes' total (stolenForDevice), and choked for a block that
        /// would be missed; and its lane's limit and what the lane took in the last block, in microseconds
        /// (0 with no budget). instance: for a node playing a sound of a shared instance, the instance's, which
        /// the budget keeps for all its parts together (its notes, its lane); else the node's own (none for such
        /// a node). Main thread.
        struct NoteCost { double rest = -1, perNote = -1; uint64_t stolen = 0, hardChokes = 0, stolenForDevice = 0; double laneLimit = 0, laneTook = 0; uint64_t stolenForLoss = 0, lostBlocks = 0, stolenForDeadline = 0, unfitBlocks = 0, importanceMismatch = 0, heldOff = 0; };
        NoteCost noteCost( NodeId node, bool instance = false ) const;
        /// The output guard: a node's blocks not heard for a sample not finite or past outputBound (+120 dBFS), in
        /// all and in a row up to its last block; each faded out over 1 ms, the plugin playing on. Any thread.
        /// +120 dBFS, not less: audio ports also carry data (the harmony follower fixture's chords and keys, to about
        /// 120,000); a runaway (2.7e8 seen) is far past it.
        static constexpr float outputBound = 1e6f;
        /// The note-end watchdog: a node silent (below -100 dBFS) this many seconds lets go of the released notes
        /// its plugin never ended with NOTE_END, so they no longer hold slots or count as voices.
        static constexpr double noteEndQuiet = 2;
        struct OutputGuard { uint64_t blocks = 0; uint32_t inARow = 0; };
        OutputGuard outputGuard( NodeId node ) const;
        void disconnectAudio( NodeId from, NodeId to );
        void disconnectNotes( NodeId from, NodeId to );

        /// Routes a plugin's oscairn.param-target lane (oscairn-clap/param-target.h) to a
        /// parameter of another node, replacing any earlier mapping of that lane. The target
        /// is processed after the source, and the lane's events reach it in the same block
        /// as standard CLAP parameter events: global locks before notes, explicit per-note locks
        /// after notes at the same sample (through the corresponding note connection). Takes effect
        /// at the next commit(). Throws std::invalid_argument for unknown nodes, a parameter
        /// the target does not have or cannot change, or source == target.
        void mapParamTarget( NodeId source, uint32_t lane, NodeId target, clap_id param );
        void unmapParamTarget( NodeId source, uint32_t lane );

        /// RFC 0011's control tree, flattened for a lane that drives a control: one curve on the way
        /// from the control to a parameter. Kinds as MacroTarget::Curve (Db: evenly in decibels from
        /// `low` to `high`; Power: to `exponent`; Table: through `points`, 2 or more spread evenly).
        /// A value v in 0..1 goes on as clamp(shift + point(v)).
        struct ControlCurve
        {
            enum class Kind : uint8_t { Linear, Exponential, Logarithmic, SCurve, Db, Power, Table } kind = Kind::Linear;
            double start = 0, end = 1, shift = 0, low = -96, high = 0, exponent = 2;
            std::vector<double> points;
            double shape( double x ) const noexcept; // the curve, 0..1 to 0..1 (a table's to -1..1)
            double point( double x ) const noexcept { return std::fma( end - start, shape( x ), start ); } // fused by name: the Rust run's mul_add, whatever the compiler does
            double next( double x ) const noexcept { return std::clamp( shift + point( x ), 0.0, 1.0 ); }
            bool operator==( const ControlCurve& ) const = default;
        };
        /// A lane's control reaching one parameter: `path` goes from the control down, the control
        /// targets between, then the parameter's own. The lane gives the control its value: a SET
        /// event's value, or a MODULATE event's amount added to `origin`, the control's own value,
        /// clamped to 0..1. Delivery is the target's: an absolute one (`modulate` false) gets a
        /// CLAP_EVENT_PARAM_VALUE of the path's result, its last curve's shift holding the rest of
        /// the summing rule (the base and every other control's offset there), so the result is the
        /// parameter's value as a fraction of its range; a relative one gets a CLAP_EVENT_PARAM_MOD
        /// of it, the last curve unclamped, its shift -0.5 plus the other relative targets' offsets
        /// on that parameter (the modulation's sum, around the parameter's own value, which stays
        /// where it is).
        struct ControlTarget
        {
            NodeId target = 0; clap_id param = 0;
            std::vector<ControlCurve> path;
            double origin = 0;
            bool modulate = false;
            bool operator==( const ControlTarget& ) const = default;
        };
        /// Replaces every lane's control targets (the Session's control tree, flattened): each lane's
        /// events go to all of its targets, at their sample, in the same block, as mapParamTarget's do,
        /// beside any mapping of that lane. Targets on nodes or parameters that are gone are left out.
        /// Takes effect at the next commit().
        using ControlTargets = std::map<std::pair<NodeId, uint32_t>, std::vector<ControlTarget>>;
        void setControlTargets( ControlTargets targets );
        const ControlTargets& controlTargets() const noexcept { return controlTargets_; }

        /// RFC 0012 step 1: MIDI for external outputs. A tap copies what a node sends from its note
        /// outputs (notes, pressure and MIDI channel messages), or what enters at graphInput through
        /// `zones` (as a note connection's), to the outputs in `ports` (a bit per output number), on
        /// `channel` (1..16; 0 keeps each message's own). `key` is the caller's (a part's ID): a tap
        /// kept under the same key, source, ports and channel keeps its held notes; a tap removed,
        /// or one whose ports or channel moved, sends note offs for them (and a sustain pedal's
        /// release) with the old settings. Replaces every tap; takes effect at commit().
        /// Throws std::invalid_argument for a source that sends no notes, bad zones or a channel past 16.
        struct MidiTap
        {
            uint32_t key = 0;
            NodeId from = graphInput;
            std::vector<NoteZone> zones;
            uint64_t ports = 0;
            uint8_t channel = 0;
            // What the part chose (its rules and channel). While it stays the same, the tap keeps its
            // held notes even when its ports change, so a device renumbered under it gets their offs.
            uint64_t destination = 0;
            bool operator==(const MidiTap&) const = default;
        };
        void setMidiTaps( std::vector<MidiTap> taps );
        std::vector<MidiTap> midiTaps() const;
        /// RFC 0033: a part's harmony (oscairn-clap/harmony.h): its key and scale (`root`, and
        /// `scale` as pitch classes above it, bit 0 the root), and the chord held at its input:
        /// the keys that pass `zones` from graphInput, when `input` is set. Every node in `nodes`
        /// gets oscairn.harmony events: the harmony at sample 0 of each block, and each change at
        /// the sample of the note that made it, before that note (its host passes on only
        /// changes, to plugins that asked). `key` is the caller's (a part's ID): a harmony kept
        /// under the same key keeps the keys it holds, unless its `input` or `zones` changed —
        /// then its releases could be lost, and it starts with none. Replaces every harmony;
        /// takes effect at
        /// commit(). Throws std::invalid_argument for bad zones, a root past 11 or a scale without
        /// its root.
        struct Harmony
        {
            uint32_t key = 0;
            std::vector<NodeId> nodes;
            bool input = false;
            std::vector<NoteZone> zones;
            uint8_t root = 0;
            uint16_t scale = 1;
        };
        void setHarmonies( std::vector<Harmony> harmonies );
        /// One MIDI 1.0 message for external outputs, `time` samples into its block.
        struct MidiMessage { uint32_t time = 0; uint64_t ports = 0; uint8_t size = 0; std::array<uint8_t, 3> bytes{}; };
        static constexpr uint32_t maxMidiOut = 1024;
        /// Audio thread: the taps' messages since clearMidiOut(), each tap's in time order; past
        /// maxMidiOut they are dropped and counted in eventDrops().
        std::span<const MidiMessage> midiOut() const noexcept { return { midiOut_.data(), midiOutCount_ }; }
        void clearMidiOut() noexcept { midiOutCount_ = 0; }

        /// The node's plugin host. Its control API (parameters, service()) belongs to the
        /// main thread; setParameter is safe while the graph is processing.
        const PluginHost& host( NodeId node ) const;
        PluginHost&       host( NodeId node );
        bool                    contains( NodeId node ) const { return hosts_.count( node ) != 0; }

        struct NodeInfo
        {
            NodeId id;
            kick::clap::Descriptor plugin;
            std::vector<kick::clap::Port> inputs, outputs;
            uint32_t noteInputs, noteOutputs;
        };
        struct Mapping { NodeId source; uint32_t lane; NodeId target; uint32_t param; };
        struct Description
        {
            std::vector<NodeInfo> nodes;
            std::vector<std::pair<NodeId,NodeId>> notes;
            std::map<std::pair<NodeId,NodeId>,std::vector<NoteZone>> noteZones; // connections with zones
            std::set<std::pair<NodeId,NodeId>> draining; // note connections draining (setDraining)
            std::vector<Mapping> mappings;
            std::vector<AudioConnection> audioRoutes;
            AudioLayout audioLayout;
        };
        /// Control-thread copy of staged topology; audio changes only at commit().
        Description describe() const;
        std::vector<Mapping> mappings() const; // describe().mappings alone, without the rest of the description

        /// Compiles the current nodes and connections and hands them to the audio thread.
        /// Throws std::runtime_error if the connections form a cycle (nothing changes then).
        /// rampGains: a route in both plans ramps to its new gain over 5 ms instead of stepping, a new
        /// one ramps in from 0 and one taken out ramps to 0, for changes that are played (a control
        /// swept, a plugin switched off) rather than edited.
        void commit(bool rampGains = false);
        /// A played change's routes taken out go at a later commit, and until then the nodes its ramps
        /// reach form no plugin group (the rest keep theirs). settled: false once that ramp is over,
        /// until a commit settles it.
        bool settled() const noexcept { return !settleAt_ || frames_.load( std::memory_order_relaxed ) < settleAt_; }

        /// Plans compiled so far (commit() and publishReplacement()), for tests.
        uint64_t plansCompiled() const noexcept { return plansCompiled_; }

        /// Live gains: a fixed table of gains the audio thread reads once per block, so a fader
        /// moves without compiling a plan. A route naming slots (AudioConnection::live) is scaled
        /// by their product, ramped across each block from the last block's. Slot 0 is none;
        /// every slot starts at 1. Any thread; never waits. The table belongs to this graph and
        /// stays across publishReplacement().
        static constexpr uint32_t liveGains = 256;
        static constexpr uint32_t liveRampUnchanged = UINT32_MAX; // a request's code: none pending
        static constexpr uint32_t liveRampJump = UINT32_MAX - 1;   // the next block starts at the target
        /// ramp false: the next block starts at the new gain (a slot just given to a part).
        void setLiveGain( uint32_t slot, float gain, bool ramp = true ) noexcept
        {
            if( !slot || slot >= liveGains ) return;
            // A jump not yet taken stays one: a part given a fresh slot then moved before the audio thread saw it.
            publishLive( slot, gain, ramp ? 0 : liveRampJump, true );
        }
        /// Ramp a slot linearly from `from` to `to` over `frames` audio samples on the audio thread
        /// (independent of control-thread scheduling), in whole blocks: the ramp lands on `to` at the
        /// end of the block its last sample falls in. 0 frames is a one-block ramp from where the slot
        /// stands. Any thread; never waits. Target, length and kind are one atomic word, so the audio
        /// thread sees the old request or the whole new one; two ramps racing on one slot may mix
        /// their `from`s (any of them a smooth start).
        void rampLiveGain( uint32_t slot, float from, float to, uint32_t frames ) noexcept
        {
            if( !slot || slot >= liveGains ) return;
            liveRampFrom_[slot].store( from, std::memory_order_relaxed ); // published by the word's release
            publishLive( slot, to, std::min( frames, liveRampJump - 1 ), false );
        }
        float liveGain( uint32_t slot ) const noexcept { return slot < liveGains ? liveTargetOf( live_[slot].load( std::memory_order_relaxed ) ) : 1.f; }
        /// Audio thread, during or after process(): a slot's gain at this block's start and end, as
        /// routes ramp it (a recording's post-fader tap follows the same ramp).
        float liveGainFrom( uint32_t slot ) const noexcept { return slot < liveGains ? liveFrom_[slot] : 1.f; }
        float liveGainTo( uint32_t slot ) const noexcept { return slot < liveGains ? liveTo_[slot] : 1.f; }

        /// A parameter's new value, plain and within its range, for the node's plugin at sample 0
        /// of the next block, among the events the graph hands it (as parameter-target lanes'
        /// are), not through its host's command queue: a controller's move from a MIDI thread
        /// while the control thread is busy. Dropped when the node is not in the plan then. Any
        /// thread but the audio thread; senders take a lock the audio thread never does. False
        /// when the queue is full.
        static constexpr uint32_t queuedParameters = 256;
        bool queueParameter( NodeId node, uint32_t param, double value ) noexcept;
        /// The same for a parameter's CLAP modulation (CLAP_EVENT_PARAM_MOD): its amount, plain,
        /// on top of the parameter's own value, which stays as it is (RFC 0011's relative targets).
        bool queueModulation( NodeId node, uint32_t param, double amount ) noexcept;
        /// Whether the node, with the plugin it has now, is in the last plan committed or published
        /// (control thread): what is queued for it reaches it.
        bool planned( NodeId node ) const;
        /// RFC 0045's plugin groups: whether the node renders in the round trip of the nodes its audio comes from (fed by
        /// nothing, of a group of its own process), in the last plan committed or published (control thread).
        bool grouped( NodeId node ) const;

        /// Frees plans the audio thread has finished with.
        void collect();
        /// Removed plugins not freed yet: those an audio plan or undo still owns (control thread).
        size_t heldRemoved() const noexcept { return removedHosts_.size(); }
        /// Service staged nodes and removed nodes still owned by an audio plan.
        void service();
        uint64_t eventDrops() const noexcept { return eventDrops_.load(std::memory_order_relaxed); }
        /// Meters measure a node's first `meterChannels` audio output channels, in port order.
        static constexpr uint32_t meterChannels = 16;
        using Peaks = std::array<float, meterChannels>;
        /// Control thread: the largest absolute sample on each of a node's audio output channels
        /// since the last call (for meters); zeros for an unknown node.
        Peaks takePeaks( NodeId node ) noexcept;

        // Audio thread ------------------------------------------------------------

        /// Renders `frames` (at most maxFrames) into `outputs[0..1]`. `events` enter at
        /// graphInput, with times relative to the start of the block. Every node also gets the
        /// free-running beat (oscairn-clap/beat.h, RFC 0032) at sample 0: it starts at 0 with
        /// the graph and moves on at the transport's tempo (120 BPM without one), playing or
        /// stopped, through replacements (publishReplacement).
        bool process( float* const* outputs, uint32_t frames, const clap_event_transport_t* transport,
                      const kick::clap::Event* events = nullptr, uint32_t eventCount = 0 ) noexcept;

        /// Planar channels in external port order. Missing input channels are silent;
        /// all configured outputs must have storage. Extra outputs are cleared.
        /// Buffers may alias: external inputs are copied before any output is cleared.
        /// `sources`, when given, says where each event came from (note_zone.h).
        bool process( const float* const* inputs, uint32_t inputChannels,
                      float* const* outputs, uint32_t outputChannels, uint32_t frames,
                      const clap_event_transport_t* transport,
                      const kick::clap::Event* events = nullptr, uint32_t eventCount = 0, bool adopt = true,
                      const uint8_t* sources = nullptr ) noexcept;
        /// RFC 0034: nodes that do not depend on each other render at the same time (plugins in
        /// workers each in its own; the rest on the audio helpers), with exactly the result of
        /// rendering them one after another. False renders them one after another (for tests and
        /// measurements; OSCAIRN_GRAPH_SERIAL=1 starts every graph so). Any thread; takes effect at
        /// the next block.
        void setParallel( bool parallel ) noexcept { parallel_.store( parallel, std::memory_order_relaxed ); }
        void panicInput() noexcept { panicInput_=true; } // audio thread only
        // Audio thread only: the player's Panic. Every plugin that takes notes is reset, those behind
        // a note effect too, whose voices the effect may no longer hold a note to end.
        void panicNotes() noexcept { panicNotes_=true; }
        /// Audio thread, after process(): this block's samples of one of a node's audio output
        /// channels (in port order), or of an external input channel for graphInput; null when the
        /// node is not in the plan or has no such channel. Recording reads its taps here (RFC 0020).
        const float* audioOutput( NodeId node, uint32_t channel ) const noexcept;
        /// Told, on the audio thread during process(), the events each node receives in this block
        /// (in time order, after zones) and those it sent (emitted). Must not block or allocate.
        struct Listener
        {
            virtual void events( NodeId node, const kick::clap::Event* events, uint32_t count, bool emitted ) noexcept = 0;
        protected:
            ~Listener() = default;
        };
        void setListener( Listener* listener ) noexcept { listener_.store( listener, std::memory_order_release ); } // control thread; null: none
        uint32_t inputChannels() const noexcept { return inputChannels_; }
        uint32_t outputChannels() const noexcept { return outputChannels_; }

        /// A node as the graph holds it. A copy keeps the plugin alive, with its state, so a
        /// removed or replaced node can be restored under its ID (for undo).
        struct Activity // see setRetiring
        {
            std::atomic<uint32_t> sounding{0}; std::atomic<uint64_t> quiet{0}, age{0}; std::atomic<bool> asleep{false};
            // RFC 0018's shared budget: the node's cost in microseconds a block, at rest and per live
            // note, smoothed by the audio thread (-1 until measured; RFC 0025's measurements, seeded,
            // stand in until then), and the notes it gave up: faded out, and choked at the hard limit.
            std::atomic<float> rest{-1}, perNote{-1}, seedRest{-1}, seedNote{-1};
            std::atomic<uint64_t> stolen{0}, hardChokes{0}, stolenForDevice{0};
            std::atomic<float> laneLimit{0}, laneTook{0}; // its lane's, at its last block (NoteCost)
            std::atomic<uint64_t> badOutput{0}; std::atomic<uint32_t> badRun{0}; // see outputGuard
            // Its plugin left the plan holding notes no release reached; audio thread (Graph::beginBlock).
            std::atomic<bool> stranded{false};
            // Audio thread, from a plugin with oscairn.voice-budget (step 4): it gives up its own
            // voices, so perNote is per voice and a note costs perNoteScale of them (its voices per
            // note); and whether it said it honors the volume expression the host's fade uses.
            // overLimit: the blocks running it has sounded more voices than its limit; past
            // overLimitBlocks (a fade's time and more) it is not keeping within it, and the host
            // gives up its notes as any plugin's.
            bool ownVoices = false, honorsVolume = false;
            float perNoteScale = 1;
            uint32_t voiceLimit = 0, overLimit = 0;
            static constexpr uint32_t overLimitBlocks = 16;
            // RFC 0045's guard (the Rust engine core): notes given up while blocks on its lane or after it were lost,
            // its own blocks lost (late or silenced), notes given up as the callback's time ran out, and blocks lost on its
            // lane with every part there down to its last voice (the chain after it cannot fit). Its layout is
            // engine_core.h's oscairn_activity.
            std::atomic<uint64_t> stolenForLoss{0}, lostBlocks{0}, stolenForDeadline{0}, unfitBlocks{0};
            // RFC 0046: a context of its plugin (draft 2) found sounding more voices than the cap the budget gave it, by
            // the order it listed, two reports on: the plugin did not keep to its own report.
            std::atomic<uint64_t> importanceMismatch{0};
            // RFC 0046 step 4: blocks its lane was over its time only by waiting for a core (its thread's CPU time within
            // its limit, or a long wait to be woken): the device's time was short, not its thread's.
            std::atomic<uint64_t> heldOff{0};
        };
        struct Node
        {
            std::shared_ptr<PluginHost> host;
            bool retiring=false;
            std::shared_ptr<Activity> activity=std::make_shared<Activity>();
            std::shared_ptr<char> effectGroup=std::make_shared<char>();
            std::shared_ptr<std::array<std::atomic<float>,meterChannels>> peaks=std::make_shared<std::array<std::atomic<float>,meterChannels>>(); // see takePeaks
            uint32_t                          audioInputs = 0, audioOutputs = 0; // channels
        };
        Node node( NodeId id ) const;
        /// Staged like add: puts a held node back under its ID, replacing (and retiring) any node
        /// there now; the node's connections are the caller's to make again.
        void restore( NodeId id, const Node& node );

    private:
        struct Plan;
        std::vector<std::shared_ptr<PluginHost>> removedHosts_; // control thread ownership until plan retirement
        std::atomic<uint64_t> eventDrops_{0};

        /// Plans retired by the audio thread, waiting to be freed on the main thread.
        /// Single producer (audio thread), single consumer (main thread).
        class Retired
        {
        public:
            bool  full() const noexcept { return head_.load( std::memory_order_acquire ) - tail_.load( std::memory_order_acquire ) == slots_.size(); }
            void  push( Plan* p ) noexcept;
            Plan* pop() noexcept;

        private:
            std::array<Plan*, 16> slots_{};
            std::atomic<size_t>   head_{ 0 }, tail_{ 0 };
        };

        Plan* compile() const; // a node a played change's ramp reaches forms no plugin group (graph_edit.h's ramping)
        // The staged audio routes and the edits' checks (graph_edit.h, RFC 0049). Facts answers them for this graph.
        oscairn_graph_routes* routes_ = nullptr;
        // The staged note side likewise (graph_edit.h's note edits): connections with their ledgers and zones, draining
        // marks, taps and harmonies.
        oscairn_graph_notes* notes_ = nullptr;
        friend struct GraphFacts;
        friend struct LiveGainProbe;
        template<class Op> auto edit( Op&& op ) const;
        template<class Op> void noteEdit( Op&& op );
        std::vector<AudioConnection> audioRoutes() const;

        double   sampleRate_;
        uint32_t maxFrames_;
        ProcessingMode mode_;
        Lv2BufferLimits lv2Buffers_;
        kick::clap::AssetResolver* assets_ = nullptr;
        AudioLayout audioLayout_;
    public:
        const AudioLayout& audioLayout() const noexcept { return audioLayout_; }
    private:
        uint32_t inputChannels_=0, outputChannels_=0;
        NodeId   nextId_ = 1;
        uint64_t replacementSerial_=0;

        // The node table (graph_edit.h's node edits, RFC 0049): each node's data. The C++ objects stay in hosts_, keyed alike.
        oscairn_graph_nodes* nodes_ = nullptr;
        struct Hosted
        {
            std::shared_ptr<PluginHost> host;
            std::shared_ptr<Activity> activity;
            std::shared_ptr<char> effectGroup; // its address is the table's group
            std::shared_ptr<std::array<std::atomic<float>,meterChannels>> peaks;
        };
        std::map<NodeId, Hosted>              hosts_;
        void put( NodeId id, const Node& node ); // into the table and hosts_
        template<class Op> void nodeEdit( Op&& op );
        struct oscairn_graph_node row( NodeId id ) const; // throws std::out_of_range for none
        // RFC 0021 slice 3: each shared engine's cost as the budget measures it, kept across plans.
        mutable std::map<const PluginHost*, std::shared_ptr<Activity>> engineCosts_;
        const Activity* instanceActivity( NodeId node ) const; // a sound context's shared instance's, else the node's own; null for none
        // shortcut: after 2^31 notes recreate the graph; add safe ID recycling for longer lifetimes.
        uint32_t nextNoteId_=0; // audio thread; IDs are never reused within this graph
        std::map<std::pair<NodeId, uint32_t>, std::pair<NodeId, clap_id>> paramTargets_; // (source, lane) -> (target, param)
        ControlTargets controlTargets_; // see setControlTargets

        std::array<MidiMessage, maxMidiOut> midiOut_{}; // audio thread
        uint32_t midiOutCount_ = 0;
        std::atomic<Plan*> pending_{ nullptr };
        AudioPause pause_; // see setSampleRate
        std::atomic<Listener*> listener_{ nullptr };
        bool panicInput_=false,panicNotes_=false;
        std::atomic<bool> parallel_{ true }; // see setParallel
        bool deadlines_ = false; // RFC 0045 step 6 (OSCAIRN_WORKER_DEADLINE): each wave's workers wait to its deadline, not their allowance
        float workerBudgetUs_ = 0; // OSCAIRN_WORKER_BUDGET_US as workerAllowance reads it; 0: half the period
        float lowSlack_ = 0;       // RFC 0045's guard (OSCAIRN_DEADLINE_SLACK_US): the callback's slack at or under which notes give way
        float audioCores_ = 1;     // RFC 0025's audio cores (usableCores() - 1, at least one), for the lanes' total (setVoiceBudget)
        std::atomic<float> voiceBudget_{ 0 }; // see setVoiceBudget
        AudioHelpers* helpers_ = nullptr; // RFC 0034: renders a wave's plugins in this process
        double freeBeats_ = 0; // audio thread: oscairn.beat's position at the next block's start
        kick::clap::TransportWatch transport_; // audio thread: whether the transport moved, which wakes a plugin asleep
        Plan*              current_ = nullptr; // audio thread only
        Retired            retired_;
        uint64_t plansCompiled_ = 0; // control thread
        uint64_t settleAt_ = 0; // control thread: the frame a played change's ramp is over by, or 0 (see settled)
        std::atomic<uint64_t> frames_{ 0 }; // the frames processed, written by the audio thread alone
        uint32_t rampFrames() const noexcept { return std::max<uint32_t>( 1, uint32_t( sampleRate_ * .005 ) ); } // a played change's ramp, 5 ms
        std::map<NodeId, const PluginHost*> planned_; // control thread: see planned()
        std::vector<NodeId> grouped_; // control thread: see grouped()
        void notePlanned() { planned_.clear(); for( const auto& [id, node] : hosts_ ) planned_[id] = node.host.get(); }
        // Each slot's request: the target's float bits low, the code high (liveRampUnchanged: taken; 0: one-block ramp;
        // liveRampJump; else a ramp over that many frames from liveRampFrom_). Set to 1, taken, by the constructor.
        std::array<std::atomic<uint64_t>, liveGains> live_;
        static_assert( std::atomic<uint64_t>::is_always_lock_free, "the audio thread takes live-gain requests without a lock" );
        std::array<std::atomic<float>, liveGains> liveRampFrom_{};   // see rampLiveGain
        static uint64_t liveWord( float target, uint32_t code ) noexcept { return uint64_t( code ) << 32 | std::bit_cast<uint32_t>( target ); }
        static float liveTargetOf( uint64_t word ) noexcept { return std::bit_cast<float>( uint32_t( word ) ); }
        void publishLive( uint32_t slot, float target, uint32_t code, bool keepJump ) noexcept
        {
            auto& w = live_[slot];
            for( uint64_t was = w.load( std::memory_order_relaxed );; )
                if( w.compare_exchange_weak( was, liveWord( target, keepJump && uint32_t( was >> 32 ) == liveRampJump ? liveRampJump : code ),
                                             std::memory_order_release, std::memory_order_relaxed ) )
                    return;
        }
        std::array<float, liveGains> liveFrom_{}, liveTo_{};    // audio thread: each slot at the last block's start and this one's
        std::array<uint32_t, liveGains> liveRemaining_{};            // audio thread: frames left in an active multi-block ramp
        struct QueuedParameter { NodeId node = 0; uint32_t param = 0; double value = 0; bool modulation = false; }; // see queueParameter, queueModulation
        bool queue( const QueuedParameter& q ) noexcept;
        std::mutex queueLock_; // the senders'
        std::array<QueuedParameter, queuedParameters> queued_{};
        std::atomic<uint32_t> queueHead_{ 0 }, queueTail_{ 0 };
        std::array<std::pair<NodeId, kick::clap::Event>, queuedParameters> blockParameters_{}; // audio thread: this block's
        uint32_t blockParameterCount_ = 0;
    };
}
