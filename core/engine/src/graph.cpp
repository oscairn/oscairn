// SPDX-License-Identifier: AGPL-3.0-or-later
#include "oscairn/graph.h"
#include "engine_core.h"
#include "graph_edit.h"
#include "graph_plan.h"
#include "event_channel.h"
#include "PreparedInstrument.h"
#include "AudioHelpers.h"
#include "oscairn/realtime.h"

#include "oscairn/harmony.h"
#include "oscairn/sound_context.h"
#include <oscairn-clap/beat.h>
#include <oscairn-clap/param-target.h>

#include <algorithm>
#include <chrono>
#include <cmath>
#include <cstddef>
#include <numbers>
#include <cstdlib>
#include <cstring>
#include <cstdio>
#include <fstream>
#include <map>
#include <mutex>
#include <set>
#include <stdexcept>
#include <utility>

// The layouts the engine core (engine_core.h) shares with graph.h and note_zone.h; the Rust side asserts its own (lib.rs layouts).
static_assert(sizeof(oscairn_event)==sizeof(kick::clap::Event) && alignof(oscairn_event)==alignof(kick::clap::Event));
static_assert(sizeof(oscairn_zones)==sizeof(oscairn::NoteZones) && offsetof(oscairn_zones,count)==offsetof(oscairn::NoteZones,count));
#define OSCAIRN_SAME(a,b) static_assert(offsetof(oscairn::NoteZone,a)==offsetof(oscairn_zone,b));
OSCAIRN_SAME(lowVelocity,low_velocity) OSCAIRN_SAME(channels,channels) OSCAIRN_SAME(transpose,transpose) OSCAIRN_SAME(curve,curve)
OSCAIRN_SAME(fixedVelocity,fixed_velocity) OSCAIRN_SAME(sources,sources) OSCAIRN_SAME(maxNotes,max_notes) OSCAIRN_SAME(part,part)
OSCAIRN_SAME(reserve,reserve) OSCAIRN_SAME(priority,priority) OSCAIRN_SAME(pedals,pedals) OSCAIRN_SAME(functions,functions)
#undef OSCAIRN_SAME
static_assert(sizeof(oscairn::NoteZone)==sizeof(oscairn_zone));
#define OSCAIRN_SAME(a,b) static_assert(offsetof(oscairn::Graph::Activity,a)==offsetof(oscairn_activity,b));
OSCAIRN_SAME(sounding,sounding) OSCAIRN_SAME(quiet,quiet) OSCAIRN_SAME(age,age) OSCAIRN_SAME(asleep,asleep) OSCAIRN_SAME(rest,rest)
OSCAIRN_SAME(perNote,per_note) OSCAIRN_SAME(seedRest,seed_rest) OSCAIRN_SAME(seedNote,seed_note) OSCAIRN_SAME(stolen,stolen)
OSCAIRN_SAME(hardChokes,hard_chokes) OSCAIRN_SAME(stolenForDevice,stolen_for_device) OSCAIRN_SAME(laneLimit,lane_limit)
OSCAIRN_SAME(laneTook,lane_took) OSCAIRN_SAME(badOutput,bad_output) OSCAIRN_SAME(badRun,bad_run) OSCAIRN_SAME(stranded,stranded)
OSCAIRN_SAME(ownVoices,own_voices) OSCAIRN_SAME(honorsVolume,honors_volume) OSCAIRN_SAME(perNoteScale,per_note_scale)
OSCAIRN_SAME(voiceLimit,voice_limit) OSCAIRN_SAME(overLimit,over_limit) OSCAIRN_SAME(stolenForLoss,faded_for_loss) OSCAIRN_SAME(lostBlocks,lost) OSCAIRN_SAME(stolenForDeadline,faded_for_deadline) OSCAIRN_SAME(unfitBlocks,unfit) OSCAIRN_SAME(importanceMismatch,importance_mismatch) OSCAIRN_SAME(heldOff,held_off)
#undef OSCAIRN_SAME
static_assert(sizeof(oscairn::Graph::Activity)==sizeof(oscairn_activity));

namespace oscairn
{
    // A C callback (engine_core.h) calling `emit` with each event.
    template<class Emit> static bool emitTo(void* emit,const oscairn_event* e) { return (*static_cast<Emit*>(emit))(*reinterpret_cast<const kick::clap::Event*>(e)); }
    static const oscairn_event* coreEvents(const kick::clap::Event* e) { return reinterpret_cast<const oscairn_event*>(e); }
    static oscairn_activity* coreActivity(Graph::Activity* a) { return reinterpret_cast<oscairn_activity*>(a); }

    namespace
    {
        // OSCAIRN_GRAPH_PLAN (graph_plan.h): which planner compiles plans; "both" runs the two and stops at the first plan they differ on.
        enum class Planner { cpp, rust, both };
        Planner planner()
        {
            static const Planner chosen = [] {
                const char* p = std::getenv( "OSCAIRN_GRAPH_PLAN" );
                const std::string s = p ? p : "";
                return s == "rust" ? Planner::rust : s == "both" ? Planner::both : Planner::cpp;
            }();
            return chosen;
        }
        // OSCAIRN_GRAPH_PLAN picks the edits too (graph_edit.h): Rust for rust, C++ for cpp and for both (whose second copy is the Rust).
        const oscairn_graph_edits& edits() { return planner() == Planner::rust ? rust_graph_edits : cpp_graph_edits; }
        // One of the note side's lists (graph_edit.h), valid until its next change.
        template<class T> std::span<const T> listed( uint32_t ( *list )( const oscairn_graph_notes*, const T** ), const oscairn_graph_notes* notes )
        {
            const T* data = nullptr;
            const uint32_t count = list( notes, &data );
            return { data, count };
        }
        const oscairn_graph_note_edits& noteEdits() { return planner() == Planner::rust ? rust_graph_note_edits : cpp_graph_note_edits; }
        const oscairn_graph_node_edits& nodeEdits() { return planner() == Planner::rust ? rust_graph_node_edits : cpp_graph_node_edits; }
        std::span<const oscairn_graph_node> rows( const oscairn_graph_node_edits& e, const oscairn_graph_nodes* t ) { const oscairn_graph_node* d = nullptr; const uint32_t n = e.list( t, &d ); return { d, n }; }
        bool sameNodes( const oscairn_graph_nodes* x, const oscairn_graph_nodes* y )
        {
            const auto a = rows( cpp_graph_node_edits, x ), b = rows( rust_graph_node_edits, y );
            return std::equal( a.begin(), a.end(), b.begin(), b.end(), []( const oscairn_graph_node& m, const oscairn_graph_node& n ) {
                return m.id == n.id && m.retiring == n.retiring && m.audio_inputs == n.audio_inputs && m.audio_outputs == n.audio_outputs && m.group == n.group; } );
        }
        void throwIf( int code )
        {
            static const char* const messages[] = { "", "no such source node", "the source has no audio outputs", "the source has no note outputs",
                "no such destination node", "the destination has no audio inputs", "the destination has no note inputs", "Unknown audio endpoint node",
                "Audio channel range exceeds selected port", "Unknown audio port ID", "Audio route gain must be finite and within -16..16",
                "Audio connection limit exceeded", "invalid or too many note zones", "a MIDI channel is 1 to 16, or 0 for each message's own",
                "invalid harmony: zones, root or scale" };
            if( code ) throw std::invalid_argument( code > 0 && size_t( code ) < std::size( messages ) ? messages[code] : "graph edit failed" );
        }
        std::array<float, Graph::liveGains> liveGainsOf( const Graph& g ) { std::array<float, Graph::liveGains> live; for( uint32_t i = 0; i < live.size(); ++i ) live[i] = g.liveGain( i ); return live; }
        std::vector<oscairn_graph_port> layoutPorts( const std::vector<kick::clap::Port>& ports ) { std::vector<oscairn_graph_port> out; for( const auto& p : ports ) out.push_back( { p.id, p.channels } ); return out; }
        bool sameRoutes( const oscairn_graph_routes* a, const oscairn_graph_routes* b )
        {
            const oscairn_graph_route *x = nullptr, *y = nullptr;
            const uint32_t n = cpp_graph_edits.get( a, &x ), m = rust_graph_edits.get( b, &y );
            auto same = []( const oscairn_graph_route& p, const oscairn_graph_route& q ) {
                return p.from.node == q.from.node && p.from.port == q.from.port && p.from.channel == q.from.channel && p.to.node == q.to.node && p.to.port == q.to.port
                    && p.to.channel == q.to.channel && p.channels == q.channels && std::memcmp( &p.gain, &q.gain, sizeof p.gain ) == 0 && std::memcmp( p.live, q.live, 4 ) == 0; };
            return n == m && std::equal( x, x + n, y, same );
        }
        // The C++ note side (a, and c beside it) against the Rust (b, and d): the same lists, zones bit for bit, and
        // the same ledgers shared the same way, numbered by first appearance across both graphs.
        bool sameNotes( const oscairn_graph_notes* a, const oscairn_graph_notes* b, const oscairn_graph_notes* c = nullptr, const oscairn_graph_notes* d = nullptr )
        {
            std::vector<const void*> ids[2];
            auto id = [&]( int side, const void* p ) { auto& v = ids[side]; const auto it = std::find( v.begin(), v.end(), p ); if( it != v.end() ) return size_t( it - v.begin() ); v.push_back( p ); return v.size() - 1; };
            auto zones = []( const void* x, uint32_t n, const void* y, uint32_t m ) { return n == m && ( !n || std::memcmp( x, y, n * sizeof( NoteZone ) ) == 0 ); };
            for( const auto [x, y] : { std::pair{ a, b }, std::pair{ c, d } } )
            {
                if( !x ) break;
                const oscairn_graph_note *p = nullptr, *q = nullptr;
                const uint32_t n = cpp_graph_note_edits.connections( x, &p ), m = rust_graph_note_edits.connections( y, &q );
                if( n != m ) return false;
                for( uint32_t i = 0; i < n; ++i )
                    if( p[i].from != q[i].from || p[i].to != q[i].to || id( 0, p[i].ledger ) != id( 1, q[i].ledger ) || !zones( p[i].zones, p[i].zone_count, q[i].zones, q[i].zone_count ) ) return false;
                const uint32_t *e = nullptr, *f = nullptr;
                const uint32_t k = cpp_graph_note_edits.draining( x, &e ), l = rust_graph_note_edits.draining( y, &f );
                if( k != l || !std::equal( e, e + 2 * k, f ) ) return false;
                const oscairn_graph_tap_staged *t = nullptr, *u = nullptr;
                const uint32_t tn = cpp_graph_note_edits.taps( x, &t ), tm = rust_graph_note_edits.taps( y, &u );
                if( tn != tm ) return false;
                for( uint32_t i = 0; i < tn; ++i )
                    if( t[i].key != u[i].key || t[i].from != u[i].from || t[i].destination != u[i].destination || t[i].ports != u[i].ports || t[i].channel != u[i].channel
                        || id( 0, t[i].ledger ) != id( 1, u[i].ledger ) || !zones( t[i].zones, t[i].zone_count, u[i].zones, u[i].zone_count ) ) return false;
                const oscairn_graph_harmony_staged *h = nullptr, *g = nullptr;
                const uint32_t hn = cpp_graph_note_edits.harmonies( x, &h ), hm = rust_graph_note_edits.harmonies( y, &g );
                if( hn != hm ) return false;
                for( uint32_t i = 0; i < hn; ++i )
                    if( h[i].key != g[i].key || h[i].input != g[i].input || h[i].root != g[i].root || h[i].scale != g[i].scale || id( 0, h[i].ledger ) != id( 1, g[i].ledger )
                        || !zones( h[i].zones, h[i].zone_count, g[i].zones, g[i].zone_count ) || h[i].node_count != g[i].node_count || !std::equal( h[i].nodes, h[i].nodes + h[i].node_count, g[i].nodes ) )
                        return false;
            }
            return true;
        }
    }

    // What the edits ask of this graph's nodes (graph_edit.h's facts).
    struct GraphFacts
    {
        static oscairn_graph_facts of( const Graph& g ) { return { const_cast<Graph*>( &g ), exists, ports, mainPorts, ringsOut, channels, retiring, notePorts }; }
        static const Graph& graph( void* c ) { return *static_cast<const Graph*>( c ); }
        static const Graph::Hosted* node( void* c, uint32_t id ) { const auto& n = graph( c ).hosts_; const auto it = n.find( id ); return it == n.end() ? nullptr : &it->second; }
        static bool row( void* c, uint32_t id, oscairn_graph_node& out ) { return nodeEdits().get( graph( c ).nodes_, id, &out ); }
        static bool exists( void* c, uint32_t id ) { return node( c, id ) != nullptr; }
        static uint32_t ports( void* c, uint32_t id, bool outputs, oscairn_graph_port* out, uint32_t capacity )
        {
            const auto* n = node( c, id ); if( !n ) return 0;
            const auto& p = outputs ? n->host->outputPorts() : n->host->inputPorts();
            for( size_t i = 0; i < p.size() && i < capacity; ++i ) out[i] = { p[i].id, p[i].channels };
            return uint32_t( p.size() );
        }
        static uint32_t mainPorts( void* c, uint32_t id, bool input, uint32_t* out, uint32_t capacity )
        {
            const auto* n = node( c, id ); if( !n ) return 0;
            const auto ids = n->host->mainAudioPorts( input );
            std::copy_n( ids.begin(), std::min<size_t>( ids.size(), capacity ), out );
            return uint32_t( ids.size() );
        }
        static bool ringsOut( void* c, uint32_t id ) { const auto* n = node( c, id ); return n && n->host->ringsOut(); }
        static uint32_t channels( void* c, uint32_t id, bool outputs ) { oscairn_graph_node n; return !row( c, id, n ) ? 0 : outputs ? n.audio_outputs : n.audio_inputs; }
        static bool retiring( void* c, uint32_t id ) { oscairn_graph_node n; return row( c, id, n ) && n.retiring; }
        static uint32_t notePorts( void* c, uint32_t id, bool outputs ) { const auto* n = node( c, id ); return !n ? 0 : outputs ? n->host->noteOutputPorts() : n->host->noteInputPorts(); }
    };

    // One edit through the chosen implementation, or both: the same answer and the same routes, or the engine stops.
    template<class Op> auto Graph::edit( Op&& op ) const
    {
        auto result = op( edits(), routes_, false );
        if( routesBoth_ )
        {
            const auto other = op( rust_graph_edits, routesBoth_, true );
            if( !( other == result ) || !sameRoutes( routes_, routesBoth_ ) )
            {
                std::fprintf( stderr, "OSCAIRN_GRAPH_PLAN=both: the Rust and C++ graph edits differ\n" );
                std::abort();
            }
        }
        return result;
    }
    // One note-side edit through the chosen implementation, or both, compared after (current: the other graph it read).
    template<class Op> void Graph::noteEdit( Op&& op )
    {
        op( noteEdits(), notes_, false );
        if( notesBoth_ )
        {
            op( rust_graph_note_edits, notesBoth_, true );
            if( !sameNotes( notes_, notesBoth_ ) )
            {
                std::fprintf( stderr, "OSCAIRN_GRAPH_PLAN=both: the Rust and C++ note edits differ\n" );
                std::abort();
            }
        }
    }
    // One node-table change through the chosen implementation, or both, compared after.
    template<class Op> void Graph::nodeEdit( Op&& op )
    {
        op( nodeEdits(), nodes_, false );
        if( nodesBoth_ )
        {
            op( rust_graph_node_edits, nodesBoth_, true );
            if( !sameNodes( nodes_, nodesBoth_ ) )
            {
                std::fprintf( stderr, "OSCAIRN_GRAPH_PLAN=both: the Rust and C++ node tables differ\n" );
                std::abort();
            }
        }
    }
    oscairn_graph_node Graph::row( NodeId id ) const
    {
        oscairn_graph_node n;
        if( !nodeEdits().get( nodes_, id, &n ) ) throw std::out_of_range( "no such graph node" );
        return n;
    }
    Graph::Node Graph::node( NodeId id ) const
    {
        const auto& h = hosts_.at( id );
        const auto n = row( id );
        return { h.host, n.retiring, h.activity, h.effectGroup, h.peaks, n.audio_inputs, n.audio_outputs };
    }
    void Graph::put( NodeId id, const Node& node )
    {
        hosts_[id] = { node.host, node.activity, node.effectGroup, node.peaks };
        const oscairn_graph_node n{ id, node.retiring, node.audioInputs, node.audioOutputs, uint64_t( reinterpret_cast<uintptr_t>( node.effectGroup.get() ) ) };
        nodeEdit( [&]( const oscairn_graph_node_edits& e, oscairn_graph_nodes* t, bool ) { e.put( t, &n ); } );
    }
    std::vector<AudioConnection> Graph::audioRoutes() const
    {
        const oscairn_graph_route* data = nullptr;
        const uint32_t n = edits().get( routes_, &data );
        const auto* r = reinterpret_cast<const AudioConnection*>( data );
        return { r, r + n };
    }

    /// A compiled graph: nodes in dependency order with everything the audio thread needs
    /// preallocated, so processing never allocates or locks.
    struct Graph::Plan
    {
        uint64_t replacementSerial=0;
        bool rampGains=false; // see commit()
        std::vector<NodeId> grouped; // see Graph::grouped
        // The ledgers its note sources, taps and harmonies name (graph_edit.h's hold); first, so freed after what uses them.
        struct Release { void (*release)(oscairn_graph_hold*); void operator()(oscairn_graph_hold* h) const noexcept { release(h); } };
        std::unique_ptr<oscairn_graph_hold,Release> held{nullptr,{nullptr}};
        struct Harmony { oscairn_route* route; oscairn_harmony_t* last; NoteZones zones; bool input=false; uint8_t root=0; uint16_t scale=1; }; // see setHarmonies
        std::vector<Harmony> harmonies;
        std::vector<Graph::ControlTarget> controls; // see setControlTargets
        struct Step
        {
            std::shared_ptr<PluginHost> host; // keeps the plugin alive while any plan uses it
            NodeId id = 0;
            std::shared_ptr<std::array<std::atomic<float>,Graph::meterChannels>> peaks; // the node's, shared with every plan
            uint32_t                          audioInputs = 0, audioOutputs = 0;
            bool ringOut = false; // the last four of audioOutputs are the plugin's ring-out buffer (Graph::ringOutPort)
            // peers: the routes sharing its part's note limit (NoteZone::part), itself included; channel:
            // into a shared engine's context (RFC 0021 slice 3), the context's MIDI channel, else -1.
            struct NoteSource {int step;oscairn_route* route;NoteZones zones;bool draining=false;std::vector<oscairn_route*> peers;int16_t channel=-1;};
            bool retiring=false;std::shared_ptr<Graph::Activity> activity; // see Graph::setRetiring
            int harmony=-1; // the part's harmony it gets, in Plan::harmonies
            std::vector<NoteSource> noteSources;
            float* const* in=nullptr; float* const* out=nullptr; // its buffers, in the engine core's audio
            std::vector<oscairn_lane_route> routes; // where its param-target lanes go
            bool lanesIn = false; // lanes reach it
            uint32_t lane = 0; // the budget's lane: the thread it renders on (PluginHost::lane)
            bool inProcess = false; // it renders in the engine's process (no PluginHost::lane): within the callback's time
            // RFC 0021 slice 3: a shared engine's step renders its instance for every node playing one
            // of its sounds (a SoundContext): each node's notes come in on its channel, its parameters
            // too, and its output is the instance's bus `offset` on, with its own meter and activity.
            struct Context
            {
                NodeId id = 0; std::shared_ptr<PluginHost> host; SoundContext* sound = nullptr; int16_t channel = 0;
                uint32_t offset = 0, channels = 0;
                std::shared_ptr<std::array<std::atomic<float>,Graph::meterChannels>> peaks; std::shared_ptr<Graph::Activity> activity;
            };
            std::vector<Context> contexts;
            // RFC 0045's plugin groups: a node rendered in its sources' round trip, its audio routes (the engine core's
            // order, first: the channel's first) mixed in the worker; empty for every other step.
            struct Fused { int source; uint32_t from, to; float gain; std::array<uint8_t,4> live; bool first; };
            std::vector<Fused> fused;
        };

        struct Tap { int step; oscairn_route* route; NoteZones zones; uint64_t ports; uint8_t channel; }; // see setMidiTaps; step -1: the input
        std::vector<Tap>               taps;
        std::vector<Step>              steps;
        std::vector<uint32_t> waves; // RFC 0034: where each wave of steps ends; a wave's steps render at the same time
        // Its note routing and shared budget (Graph::setVoiceBudget), its audio, and its block, in the engine core; last,
        // so freed before what they name (the block first).
        struct FreeNotes { void operator()(oscairn_notes* n) const noexcept { rust_core_notes_free(n); } };
        std::unique_ptr<oscairn_notes,FreeNotes> notes;
        struct FreeAudio { void operator()(oscairn_audio* a) const noexcept { rust_core_audio_free(a); } };
        std::unique_ptr<oscairn_audio,FreeAudio> audio;
        struct FreeRun { void operator()(oscairn_run* r) const noexcept { rust_core_run_free(r); } };
        std::unique_ptr<oscairn_run,FreeRun> run;
    };

    //==============================================================================
    void Graph::Retired::push( Plan* p ) noexcept
    {
        const auto head = head_.load( std::memory_order_relaxed );
        slots_[head % slots_.size()] = p;
        head_.store( head + 1, std::memory_order_release );
    }

    Graph::Plan* Graph::Retired::pop() noexcept
    {
        const auto tail = tail_.load( std::memory_order_relaxed );
        if( tail == head_.load( std::memory_order_acquire ) )
            return nullptr;
        Plan* p = slots_[tail % slots_.size()];
        tail_.store( tail + 1, std::memory_order_release );
        return p;
    }

    //==============================================================================
    static uint32_t countChannels(const std::vector<kick::clap::Port>& ports)
    {
        uint32_t count=0;std::vector<uint32_t> ids;
        for(const auto& p:ports)
        {
            if(!p.channels || p.channels>Graph::maxAudioChannels-count || std::find(ids.begin(),ids.end(),p.id)!=ids.end())
                throw std::invalid_argument("Invalid audio ports: zero/too many channels or duplicate port ID");
            count+=p.channels;ids.push_back(p.id);
        }
        return count;
    }

    Graph::Graph( double sampleRate, uint32_t maxFrames, ProcessingMode mode, Lv2BufferLimits lv2Buffers, AudioLayout audio )
        : sampleRate_( sampleRate )
        , maxFrames_( maxFrames )
        , mode_( mode )
        , lv2Buffers_( lv2Buffers ), audioLayout_(std::move(audio))
    {
        if(!std::isfinite(sampleRate) || sampleRate<=0 || !maxFrames || maxFrames>1048576)
            throw std::invalid_argument("Invalid graph sample rate or block size");
        inputChannels_=countChannels(audioLayout_.inputs);outputChannels_=countChannels(audioLayout_.outputs);
        for(auto& g:liveTarget_)g.store(1.f,std::memory_order_relaxed);
        liveFrom_.fill(1.f);liveTo_.fill(1.f);
        if(const char* serial=std::getenv("OSCAIRN_GRAPH_SERIAL");serial && *serial && *serial!='0')parallel_.store(false); // RFC 0034, for measuring
        deadlines_=worker::deadlineAllowance();
        if(const char* us=std::getenv("OSCAIRN_DEADLINE_SLACK_US");us && *us)lowSlack_=std::clamp(float(std::atof(us)),0.f,1e6f); // the profile's compute.deadlineSlack
        if(const char* us=std::getenv("OSCAIRN_WORKER_BUDGET_US");us && *us)workerBudgetUs_=float(std::chrono::duration<double,std::micro>(worker::workerAllowance(1,1e6,us)).count()); // 1 frame at 1 MHz: 0.5 us when not a valid override
        if(workerBudgetUs_<1)workerBudgetUs_=0;
        audioCores_=float(std::max(1u,worker::usableCores()-1));
        if(const char* n=std::getenv("OSCAIRN_AUDIO_CORES");n && std::atoi(n)>0)audioCores_=float(std::atoi(n)); // a small device's lanes' total on a desktop, for tests and diagnosis
        helpers_=&AudioHelpers::shared(1e6*maxFrames/sampleRate);
        const auto in=layoutPorts(audioLayout_.inputs),out=layoutPorts(audioLayout_.outputs);
        routes_=edits().create(in.data(),uint32_t(in.size()),out.data(),uint32_t(out.size()));
        if(planner()==Planner::both)routesBoth_=rust_graph_edits.create(in.data(),uint32_t(in.size()),out.data(),uint32_t(out.size()));
        notes_=noteEdits().create();nodes_=nodeEdits().create();
        if(planner()==Planner::both)notesBoth_=rust_graph_note_edits.create();
        if(planner()==Planner::both)nodesBoth_=rust_graph_node_edits.create();
    }

    Graph::~Graph()
    {
        // The audio thread must have stopped calling process().
        delete pending_.exchange( nullptr );
        delete current_;
        collect();
        edits().destroy( routes_ );
        if( routesBoth_ ) rust_graph_edits.destroy( routesBoth_ );
        noteEdits().destroy( notes_ );
        if( notesBoth_ ) rust_graph_note_edits.destroy( notesBoth_ );
        nodeEdits().destroy( nodes_ );
        if( nodesBoth_ ) rust_graph_node_edits.destroy( nodesBoth_ );
    }

    NodeId Graph::add( const std::string& path, const std::string& pluginId, uint64_t memoryRoom )
    {
        if(nextId_>=graphInput)throw std::overflow_error("Graph node IDs exhausted");
        Node node;
        auto loaded=loadPlugin(path,pluginId,sampleRate_,maxFrames_,mode_,lv2Buffers_,memoryRoom);
        node.host = preparedInstrument(std::move(loaded),sampleRate_,maxFrames_,mode_,lv2Buffers_);node.host->setAssets(assets_); // a pool passes it on to the instances it loads later
        node.audioInputs=countChannels(node.host->inputPorts());
        node.audioOutputs=countChannels(node.host->outputPorts());

        const NodeId id = nextId_++;
        put( id, node );
        return id;
    }

    NodeId Graph::add( std::shared_ptr<PluginHost> host )
    {
        if(nextId_>=graphInput)throw std::overflow_error("Graph node IDs exhausted");
        if(!host)throw std::invalid_argument("no plugin host");
        Node node;node.host=std::move(host);
        if(const auto* sound=dynamic_cast<const SoundContext*>(node.host.get()))node.effectGroup=sound->engine()->group;
        node.audioInputs=countChannels(node.host->inputPorts());node.audioOutputs=countChannels(node.host->outputPorts());
        const NodeId id=nextId_++;put(id,node);return id;
    }
    void Graph::share(NodeId id,std::shared_ptr<PluginHost> context)
    {
        auto node=this->node(id);
        const auto* sound=dynamic_cast<const SoundContext*>(context.get());
        if(!sound || sound->engine()->host!=node.host)throw std::invalid_argument("not a sound context of the node's own instance");
        node.host=std::move(context);node.effectGroup=sound->engine()->group;
        node.audioInputs=countChannels(node.host->inputPorts());node.audioOutputs=countChannels(node.host->outputPorts());
        put(id,node);
        edit([&](const oscairn_graph_edits& e,oscairn_graph_routes* r,bool){const auto f=GraphFacts::of(*this);e.share(r,&f,id);return 0;});
    }

    NodeId Graph::addEffectContext(NodeId source) { return addEffectContext(*this, source); }
    NodeId Graph::addEffectContext(const Graph& graph,NodeId source)
    {
        if(nextId_>=graphInput)throw std::overflow_error("Graph node IDs exhausted");
        const auto from=graph.node(source);
        Node node;node.host=from.host->createEffectContext();node.effectGroup=from.effectGroup;
        node.audioInputs=countChannels(node.host->inputPorts());node.audioOutputs=countChannels(node.host->outputPorts());
        const NodeId id=nextId_++;put(id,node);return id;
    }

    NodeId Graph::effectSource(NodeId id,const std::set<NodeId>& except) const {
        row(id); // out_of_range for none
        const std::vector<NodeId> list(except.begin(),except.end());
        uint32_t found=0;
        const_cast<Graph*>(this)->nodeEdit([&](const oscairn_graph_node_edits& e,oscairn_graph_nodes* t,bool second){
            const auto n=e.effect_source(t,id,list.data(),uint32_t(list.size()));
            if(!second)found=n;else if(n!=found){std::fprintf(stderr,"OSCAIRN_GRAPH_PLAN=both: the Rust and C++ node tables differ\n");std::abort();}});
        return found;
    }
    std::unique_ptr<Graph> Graph::prepareReplacement() const {
        auto next=std::make_unique<Graph>(sampleRate_,maxFrames_,mode_,lv2Buffers_,audioLayout_);
        next->nextId_=nextId_;next->assets_=assets_;return next;
    }
    void Graph::carryOver(const Graph& current,const std::set<NodeId>& ids) {
        for(const auto id:ids){if(hosts_.count(id))throw std::logic_error("a carried-over node ID is taken");(void)current.hosts_.at(id);}
        const std::vector<NodeId> list(ids.begin(),ids.end());
        for(const auto id:ids)hosts_[id]=current.hosts_.at(id);
        nodeEdit([&](const oscairn_graph_node_edits& e,oscairn_graph_nodes* t,bool second){e.carry_over(t,second?current.nodesBoth_:current.nodes_,list.data(),uint32_t(list.size()));});
        for(const auto id:ids)setRetiring(id,true);
        nextId_=std::max(nextId_,current.nextId_); // a replacement prepared ahead: the current graph may have added since
        // Their routes come along, live gains frozen (graph_edit.h's carry_over).
        const auto live=liveGainsOf(current);
        edit([&](const oscairn_graph_edits& e,oscairn_graph_routes* r,bool second){e.carry_over(r,second?current.routesBoth_:current.routes_,live.data(),list.data(),uint32_t(list.size()));return 0;});
        noteEdit([&](const oscairn_graph_note_edits& e,oscairn_graph_notes* n,bool second){e.carry_over(n,second?current.notesBoth_:current.notes_,list.data(),uint32_t(list.size()));});
        if(notesBoth_ && !sameNotes(notes_,notesBoth_,current.notes_,current.notesBoth_)){std::fprintf(stderr,"OSCAIRN_GRAPH_PLAN=both: the Rust and C++ note edits differ\n");std::abort();}
    }
    void Graph::takeNotes(const Graph& current,NodeId from,NodeId node) {
        // The input's connection takes over the old ledger (with none, the held notes are released); retiring sources' come along draining.
        noteEdit([&](const oscairn_graph_note_edits& e,oscairn_graph_notes* n,bool second){const auto f=GraphFacts::of(*this);e.take_notes(n,&f,second?current.notesBoth_:current.notes_,from,node);});
        if(notesBoth_ && !sameNotes(notes_,notesBoth_,current.notes_,current.notesBoth_)){std::fprintf(stderr,"OSCAIRN_GRAPH_PLAN=both: the Rust and C++ note edits differ\n");std::abort();}
    }
    size_t Graph::ringOut(const Graph& current,NodeId from,NodeId node) {
        const auto live=liveGainsOf(current);
        const auto [error,lost]=edit([&](const oscairn_graph_edits& e,oscairn_graph_routes* r,bool second){
            const auto f=GraphFacts::of(*this);uint64_t n=0;
            const int code=e.ring_out(r,&f,second?current.routesBoth_:current.routes_,live.data(),from,node,&n);
            return std::pair{code,n};});
        throwIf(error);
        return size_t(lost);
    }
    void Graph::fadeRoutes(const std::set<NodeId>& nodes,const std::set<NodeId>& ringing,uint8_t slot) {
        const std::vector<NodeId> a(nodes.begin(),nodes.end()),b(ringing.begin(),ringing.end());
        edit([&](const oscairn_graph_edits& e,oscairn_graph_routes* r,bool){e.fade_routes(r,a.data(),uint32_t(a.size()),b.data(),uint32_t(b.size()),slot);return 0;});
    }
    void Graph::fadeFrom(const std::set<NodeId>& nodes,uint8_t slot) {
        const auto live=liveGainsOf(*this);const std::vector<NodeId> a(nodes.begin(),nodes.end());
        edit([&](const oscairn_graph_edits& e,oscairn_graph_routes* r,bool){e.fade_from(r,a.data(),uint32_t(a.size()),slot,live.data());return 0;});
    }
    void Graph::unfade(uint8_t slot) { edit([&](const oscairn_graph_edits& e,oscairn_graph_routes* r,bool){e.unfade(r,slot);return 0;}); }
    void Graph::dropRingOut(NodeId node,bool older) { edit([&](const oscairn_graph_edits& e,oscairn_graph_routes* r,bool){e.drop_ring_out(r,node,older);return 0;}); }
    size_t Graph::ringOutRoutes(NodeId node) const { return size_t(edit([&](const oscairn_graph_edits& e,oscairn_graph_routes* r,bool){return e.ring_out_routes(r,node);})); }
    void Graph::publishReplacement(Graph& next,const std::function<void()>& onPublish) {
        if(next.sampleRate_!=sampleRate_ || next.maxFrames_!=maxFrames_ || next.inputChannels_!=inputChannels_ || next.outputChannels_!=outputChannels_)
            throw std::invalid_argument("Replacement device layout mismatch");
        next.replacementSerial_=replacementSerial_+1;
        std::unique_ptr<Plan> plan(next.compile());
        ++plansCompiled_;
        grouped_ = plan->grouped;
        removedHosts_.reserve(removedHosts_.size()+hosts_.size());
        // A host carried over stays in use; listing it here too would keep it alive forever (collect() frees at one owner).
        // So is one taken over under another ID (RFC 0021).
        std::set<const PluginHost*> staying;for(const auto& [id,node]:next.hosts_)staying.insert(node.host.get());
        onPublish(); // caller supplies a nonthrowing metadata/transport commit
        for(const auto& [id,node]:hosts_)if(!staying.count(node.host.get()))removedHosts_.push_back(node.host);
        hosts_.swap(next.hosts_);std::swap(nodes_,next.nodes_);std::swap(nodesBoth_,next.nodesBoth_);std::swap(routes_,next.routes_);std::swap(routesBoth_,next.routesBoth_);std::swap(notes_,next.notes_);std::swap(notesBoth_,next.notesBoth_);paramTargets_.swap(next.paramTargets_);controlTargets_.swap(next.controlTargets_);
        nextId_=next.nextId_;replacementSerial_=next.replacementSerial_;
        notePlanned();
        delete pending_.exchange(plan.release(),std::memory_order_acq_rel);
    }

    void Graph::replace(NodeId id,const std::string& path,const std::string& pluginId,const std::string& preset,const std::function<void()>& rewire)
    {
        const auto old=node(id);
        for(const auto& [from,to]:paramTargets_)
            if(from.first==id || to.first==id)throw std::invalid_argument("Remove parameter mappings on this node before replacing its plugin");
        Node next;
        auto loaded=loadPlugin(path,pluginId,sampleRate_,maxFrames_,mode_,lv2Buffers_);loaded->setAssets(assets_);
        if(!preset.empty())loaded->loadPreset(preset);
        next.host=preparedInstrument(std::move(loaded),sampleRate_,maxFrames_,mode_,lv2Buffers_);next.host->setAssets(assets_);
        next.audioInputs=countChannels(next.host->inputPorts());next.audioOutputs=countChannels(next.host->outputPorts());
        const auto routes=audioRoutes();
        struct Saved { const oscairn_graph_note_edits* e; oscairn_graph_notes* n; ~Saved() { if( n ) e->destroy( n ); } };
        const Saved notes{&noteEdits(),noteEdits().save(notes_)},notesBoth{&rust_graph_note_edits,notesBoth_?rust_graph_note_edits.save(notesBoth_):nullptr};
        edit([&](const oscairn_graph_edits& e,oscairn_graph_routes* r,bool){e.erase_node(r,id);return 0;});
        noteEdit([&](const oscairn_graph_note_edits& e,oscairn_graph_notes* n,bool){e.erase_node(n,id,false);});
        put(id,next);
        try
        {
            rewire();
            std::unique_ptr<Plan> plan(compile());
            removedHosts_.push_back(old.host);
            collect();delete pending_.exchange(plan.release(),std::memory_order_acq_rel);
        }
        catch(...){
            put(id,old);
            noteEdit([&](const oscairn_graph_note_edits& e,oscairn_graph_notes* n,bool second){e.restore(n,second?notesBoth.n:notes.n);});
            edit([&](const oscairn_graph_edits& e,oscairn_graph_routes* r,bool){e.set(r,reinterpret_cast<const oscairn_graph_route*>(routes.data()),uint32_t(routes.size()));return 0;});
            throw;}
    }

    void Graph::restore( NodeId id, const Node& node )
    {
        if(!id || id >= graphInput || !node.host) throw std::invalid_argument("invalid node to restore");
        if(hosts_.count(id)) remove(id);
        put(id, node);
        nextId_ = std::max(nextId_, id + 1);
    }

    void Graph::remove( NodeId node )
    {
        if(auto it=hosts_.find(node);it!=hosts_.end())removedHosts_.push_back(it->second.host);
        hosts_.erase( node );
        nodeEdit([&](const oscairn_graph_node_edits& e,oscairn_graph_nodes* t,bool){e.erase(t,node);});
        edit([&](const oscairn_graph_edits& e,oscairn_graph_routes* r,bool){e.erase_node(r,node);return 0;});
        for( auto it = paramTargets_.begin(); it != paramTargets_.end(); )
            it = ( it->first.first == node || it->second.first == node ) ? paramTargets_.erase( it ) : std::next( it );
        for( auto it = controlTargets_.begin(); it != controlTargets_.end(); )
        {
            std::erase_if( it->second, [&]( const ControlTarget& t ) { return t.target == node; } );
            it = it->first.first == node || it->second.empty() ? controlTargets_.erase( it ) : std::next( it );
        }
        noteEdit([&](const oscairn_graph_note_edits& e,oscairn_graph_notes* n,bool){e.erase_node(n,node,true);});
    }

    std::shared_ptr<PluginHost> Graph::release( NodeId node )
    {
        auto host=hosts_.at(node).host;
        remove(node);removedHosts_.pop_back();
        return host;
    }

    void Graph::connectAudio( NodeId from, NodeId to )
    {
        throwIf(edit([&](const oscairn_graph_edits& e,oscairn_graph_routes* r,bool){const auto f=GraphFacts::of(*this);return e.connect_nodes(r,&f,from,to);}));
    }
    void Graph::connectAudio(const AudioConnection& c)
    {
        throwIf(edit([&](const oscairn_graph_edits& e,oscairn_graph_routes* r,bool){const auto f=GraphFacts::of(*this);return e.connect(r,&f,reinterpret_cast<const oscairn_graph_route*>(&c),1);}));
    }
    void Graph::disconnectAudio(const AudioConnection& c)
    {
        throwIf(edit([&](const oscairn_graph_edits& e,oscairn_graph_routes* r,bool){const auto f=GraphFacts::of(*this);return e.disconnect(r,&f,reinterpret_cast<const oscairn_graph_route*>(&c),false);}));
    }
    void Graph::disconnectRoute(const AudioConnection& c)
    {
        throwIf(edit([&](const oscairn_graph_edits& e,oscairn_graph_routes* r,bool){const auto f=GraphFacts::of(*this);return e.disconnect(r,&f,reinterpret_cast<const oscairn_graph_route*>(&c),true);}));
    }

    void Graph::connectNotes( NodeId from, NodeId to, const std::vector<NoteZone>& zones )
    {
        throwIf(edit([&](const oscairn_graph_edits& e,oscairn_graph_routes*,bool){const auto f=GraphFacts::of(*this);return e.check_notes(&f,from,to,zones.data(),uint32_t(zones.size()));}));
        // A new connection's ledger: the destination's note ports and which take CLAP notes, and RFC 0018's 5 ms steal fade.
        const auto& h=host(to);uint16_t clap=0;
        for(uint32_t p=0;p<16;++p)clap|=uint16_t(h.usesClapNotes(p))<<p;
        const uint32_t ports=h.noteInputPorts(),fade=uint32_t(sampleRate_*.005);
        noteEdit([&](const oscairn_graph_note_edits& e,oscairn_graph_notes* n,bool){e.connect(n,from,to,zones.data(),uint32_t(zones.size()),ports,clap,fade);});
    }

    void Graph::disconnectAudio( NodeId from, NodeId to )
    {
        edit( [&]( const oscairn_graph_edits& e, oscairn_graph_routes* r, bool ) { e.disconnect_nodes( r, from, to ); return 0; } );
    }

    void Graph::disconnectNotes( NodeId from, NodeId to )
    {
        noteEdit([&](const oscairn_graph_note_edits& e,oscairn_graph_notes* n,bool){e.disconnect(n,from,to);});
    }

    void Graph::setMidiTaps( std::vector<MidiTap> taps )
    {
        for(const auto& t:taps)
            throwIf(edit([&](const oscairn_graph_edits& e,oscairn_graph_routes*,bool){const auto f=GraphFacts::of(*this);return e.check_tap(&f,t.from,t.zones.data(),uint32_t(t.zones.size()),t.channel);}));
        // A tap whose chosen destination changed is a different tap: the old route is gone, and
        // beginBlock sends its held notes' offs with the old ports and channel.
        std::vector<oscairn_graph_tap> old,next;
        for(const auto& t:listed(noteEdits().taps,notes_))old.push_back({t.key,t.from,t.destination});
        std::vector<oscairn_graph_tap_staged> set;
        for(const auto& t:taps){next.push_back({t.key,t.from,t.destination});set.push_back({t.key,t.from,t.destination,t.ports,t.channel,t.zones.data(),uint32_t(t.zones.size()),nullptr});}
        const auto kept=edit([&](const oscairn_graph_edits& e,oscairn_graph_routes*,bool){std::vector<int32_t> k(next.size());e.keep_taps(old.data(),uint32_t(old.size()),next.data(),uint32_t(next.size()),k.data());return k;});
        noteEdit([&](const oscairn_graph_note_edits& e,oscairn_graph_notes* n,bool){e.set_taps(n,set.data(),uint32_t(set.size()),kept.data());});
    }

    void Graph::setHarmonies( std::vector<Harmony> harmonies )
    {
        for(const auto& h:harmonies)
            throwIf(edit([&](const oscairn_graph_edits& e,oscairn_graph_routes*,bool){return e.check_harmony(h.zones.data(),uint32_t(h.zones.size()),h.root,h.scale);}));
        std::vector<oscairn_graph_harmony> old,next;
        for(const auto& h:listed(noteEdits().harmonies,notes_))old.push_back({h.key,h.input,h.zones,h.zone_count});
        std::vector<oscairn_graph_harmony_staged> set;
        for(const auto& h:harmonies){next.push_back({h.key,h.input,h.zones.data(),uint32_t(h.zones.size())});set.push_back({h.key,h.input,h.root,h.scale,h.zones.data(),uint32_t(h.zones.size()),h.nodes.data(),uint32_t(h.nodes.size()),nullptr,nullptr});}
        // Held keys are routed through the old input and zones: if either changed, they start fresh (graph_edit.h's keep_harmonies).
        const auto kept=edit([&](const oscairn_graph_edits& e,oscairn_graph_routes*,bool){std::vector<int32_t> k(next.size());e.keep_harmonies(old.data(),uint32_t(old.size()),next.data(),uint32_t(next.size()),k.data());return k;});
        noteEdit([&](const oscairn_graph_note_edits& e,oscairn_graph_notes* n,bool){e.set_harmonies(n,set.data(),uint32_t(set.size()),kept.data());});
    }

    std::vector<Graph::MidiTap> Graph::midiTaps() const
    {
        std::vector<MidiTap> out;
        for(const auto& t:listed(noteEdits().taps,notes_)){const auto* z=static_cast<const NoteZone*>(t.zones);out.push_back({t.key,t.from,{z,z+t.zone_count},t.ports,t.channel,t.destination});}
        return out;
    }

    void Graph::setDraining( NodeId from, NodeId to, bool draining )
    {
        noteEdit([&](const oscairn_graph_note_edits& e,oscairn_graph_notes* n,bool){e.set_draining(n,from,to,draining);});
    }

    void Graph::setRetiring( NodeId node, bool retiring )
    {
        auto& h=hosts_.at(node);
        if(retiring==row(node).retiring)return;
        nodeEdit([&](const oscairn_graph_node_edits& e,oscairn_graph_nodes* t,bool){e.set_retiring(t,node,retiring);});
        // Counting starts afresh; the audio thread takes the flag with the next plan.
        h.activity=std::make_shared<Activity>();
        h.activity->sounding.store(UINT32_MAX,std::memory_order_relaxed); // not idle until it has been counted
    }

    void Graph::seedNoteCost( NodeId node, double rest, double perNote )
    {
        auto& a=*hosts_.at(node).activity;
        a.seedRest.store(float(rest),std::memory_order_relaxed);a.seedNote.store(float(perNote),std::memory_order_relaxed);
    }
    const Graph::Activity* Graph::instanceActivity( NodeId node ) const
    {
        const auto it=hosts_.find(node);
        if(it==hosts_.end())return nullptr;
        if(const auto* sound=dynamic_cast<const SoundContext*>(it->second.host.get()))
            if(const auto e=engineCosts_.find(sound->engine()->host.get());e!=engineCosts_.end())return e->second.get();
        return it->second.activity.get();
    }
    Graph::NoteCost Graph::noteCost( NodeId node, bool instance ) const
    {
        const auto it=hosts_.find(node);
        const auto* found=it==hosts_.end()?nullptr:instance?instanceActivity(node):it->second.activity.get();
        if(!found)return {};
        const auto& a=*found;
        return {a.rest.load(std::memory_order_relaxed),a.perNote.load(std::memory_order_relaxed),a.stolen.load(std::memory_order_relaxed),a.hardChokes.load(std::memory_order_relaxed),
                a.stolenForDevice.load(std::memory_order_relaxed),a.laneLimit.load(std::memory_order_relaxed),a.laneTook.load(std::memory_order_relaxed),
                a.stolenForLoss.load(std::memory_order_relaxed),a.lostBlocks.load(std::memory_order_relaxed),a.stolenForDeadline.load(std::memory_order_relaxed),
                a.unfitBlocks.load(std::memory_order_relaxed),a.importanceMismatch.load(std::memory_order_relaxed),a.heldOff.load(std::memory_order_relaxed)};
    }
    Graph::OutputGuard Graph::outputGuard( NodeId node ) const
    {
        const auto it=hosts_.find(node);
        if(it==hosts_.end() || !it->second.activity)return {};
        return {it->second.activity->badOutput.load(std::memory_order_relaxed),it->second.activity->badRun.load(std::memory_order_relaxed)};
    }
    uint32_t Graph::sounding( NodeId node ) const
    {
        const auto it=hosts_.find(node);
        return it==hosts_.end() || !it->second.activity ? UINT32_MAX : it->second.activity->sounding.load(std::memory_order_relaxed);
    }
    bool Graph::silent( NodeId node, uint64_t quietFrames ) const
    {
        const auto& a=*hosts_.at(node).activity;
        return !a.sounding.load(std::memory_order_relaxed) && (a.asleep.load(std::memory_order_relaxed) || a.quiet.load(std::memory_order_relaxed)>=quietFrames);
    }
    void Graph::reload( NodeId id, const std::string& path, const std::string& pluginId, uint64_t memoryRoom )
    {
        auto node=this->node(id);
        auto loaded=loadPlugin(path,pluginId,sampleRate_,maxFrames_,mode_,lv2Buffers_,memoryRoom);
        node.host=preparedInstrument(std::move(loaded),sampleRate_,maxFrames_,mode_,lv2Buffers_);node.host->setAssets(assets_);
        node.audioInputs=countChannels(node.host->inputPorts());node.audioOutputs=countChannels(node.host->outputPorts());
        put(id,node);
    }
    void Graph::setHost( NodeId id, std::shared_ptr<PluginHost> host )
    {
        auto node=this->node(id);
        if(!host)throw std::invalid_argument("no plugin host");
        node.host=std::move(host);
        node.audioInputs=countChannels(node.host->inputPorts());node.audioOutputs=countChannels(node.host->outputPorts());
        put(id,node);
    }
    bool Graph::idle( NodeId node, uint64_t quietFrames, uint64_t limitFrames, uint64_t heldLimitFrames ) const
    {
        const auto& a=*hosts_.at(node).activity;
        const auto age=a.age.load(std::memory_order_relaxed);
        if(age>=heldLimitFrames)return true;
        if(a.sounding.load(std::memory_order_relaxed))return false;
        return a.asleep.load(std::memory_order_relaxed) || a.quiet.load(std::memory_order_relaxed)>=quietFrames || age>=limitFrames;
    }

    void Graph::mapParamTarget( NodeId source, uint32_t lane, NodeId target, clap_id param )
    {
        if( !hosts_.count( source ) || !hosts_.count( target ) || source == target )
            throw std::invalid_argument( "a parameter mapping needs two different nodes" );
        const auto& params = hosts_.at( target ).host->parameters();
        const auto  found  = std::find_if( params.begin(), params.end(), [&]( const kick::clap::Parameter& p ) { return p.id == param; } );
        if( found == params.end() || ( found->flags & CLAP_PARAM_IS_READONLY ) )
            throw std::invalid_argument( "the target has no such parameter, or it is read-only" );
        paramTargets_[{ source, lane }] = { target, param };
    }

    void Graph::unmapParamTarget( NodeId source, uint32_t lane )
    {
        paramTargets_.erase( { source, lane } );
    }

    double Graph::ControlCurve::shape( double value ) const noexcept
    {
        const double x = std::clamp( value, 0.0, 1.0 );
        switch( kind )
        {
        case Kind::Linear: break;
        case Kind::Exponential: return ( std::exp( 4 * x ) - 1 ) / ( std::exp( 4.0 ) - 1 );
        case Kind::Logarithmic: return std::log1p( ( std::exp( 4.0 ) - 1 ) * x ) / 4;
        case Kind::SCurve: return x * x * ( 3 - 2 * x );
        // exp, not pow( 10, y ): clang turns that into exp10 from -O1 up, which rounds differently from pow; the Rust run does the same sum.
        case Kind::Db: return x > 0 ? std::exp( std::fma( high - low, x, low ) / 20 * std::numbers::ln10 ) : 0;
        case Kind::Power: return std::pow( x, exponent );
        }
        return x;
    }

    void Graph::setControlTargets( ControlTargets targets )
    {
        // Only what can be compiled: a source and targets in the graph, and no lane driving its own node.
        for( auto it = targets.begin(); it != targets.end(); )
        {
            std::erase_if( it->second, [&]( const ControlTarget& t ) { return !hosts_.count( t.target ) || t.target == it->first.first || t.path.empty(); } );
            it = !hosts_.count( it->first.first ) || it->second.empty() ? targets.erase( it ) : std::next( it );
        }
        controlTargets_ = std::move( targets );
    }

    const PluginHost& Graph::host( NodeId node ) const
    {
        return *hosts_.at( node ).host;
    }

    PluginHost& Graph::host( NodeId node )
    {
        return *hosts_.at( node ).host;
    }

    Graph::Description Graph::describe() const
    {
        Description result;
        for( const auto& [id,node] : hosts_ )
            result.nodes.push_back({id,node.host->descriptor(),node.host->inputPorts(),node.host->outputPorts(),
                                    node.host->noteInputPorts(),node.host->noteOutputPorts()});
        for(const auto& r:audioRoutes())if(r.from.port!=ringOutPort)result.audioRoutes.push_back(r); // internal: see ringOutPort
        result.audioLayout=audioLayout_;
        for(const auto& c:listed(noteEdits().connections,notes_)){
            result.notes.emplace_back(c.from,c.to);
            if(c.zone_count){const auto* z=static_cast<const NoteZone*>(c.zones);result.noteZones[{c.from,c.to}].assign(z,z+c.zone_count);}}
        const uint32_t* draining=nullptr;const uint32_t drainingCount=noteEdits().draining(notes_,&draining);
        for(uint32_t i=0;i<drainingCount;++i)result.draining.emplace(draining[2*i],draining[2*i+1]);
        result.mappings = mappings();
        return result;
    }

    std::vector<Graph::Mapping> Graph::mappings() const
    {
        std::vector<Mapping> result;
        for( const auto& [from,to] : paramTargets_ )
            result.push_back({from.first,from.second,to.first,to.second});
        return result;
    }

    namespace
    {
        std::vector<uint8_t> planRust( const std::vector<uint8_t>& input )
        {
            size_t size = 0;
            uint8_t* bytes = rust_graph_plan( input.data(), input.size(), &size );
            if( !bytes ) throw std::runtime_error( "graph plan: the Rust planner refused its input" );
            std::vector<uint8_t> out( bytes, bytes + size );
            rust_graph_plan_free( bytes, size );
            return out;
        }
        // OSCAIRN_GRAPH_RECORD names a folder: each process appends every plan's input and output (each a u32 size, then its
        // bytes) to <folder>/<pid>-<n>.plans, for engine-graph-diff's replay.
        const char* recording() { static const char* folder = std::getenv( "OSCAIRN_GRAPH_RECORD" ); return folder && *folder ? folder : nullptr; }
        void record( const std::vector<uint8_t>& input, const std::vector<uint8_t>& output )
        {
            static std::mutex lock;
            const std::lock_guard hold( lock );
            static std::ofstream file = [] {
                const auto stamp = std::chrono::steady_clock::now().time_since_epoch().count();
                return std::ofstream( std::string( recording() ) + "/" + std::to_string( stamp ) + "-" + std::to_string( std::rand() ) + ".plans", std::ios::binary );
            }();
            for( const auto* bytes : { &input, &output } )
            {
                const uint32_t size = uint32_t( bytes->size() );
                file.write( reinterpret_cast<const char*>( &size ), sizeof size ).write( reinterpret_cast<const char*>( bytes->data() ), std::streamsize( size ) );
            }
            file.flush();
        }
        graph_plan::Output planWith( const graph_plan::Input& input )
        {
            const auto which = planner();
            if( which == Planner::cpp && !recording() ) return graph_plan::planCpp( input );
            const auto in = graph_plan::encode( input );
            std::vector<uint8_t> out;
            if( which == Planner::rust ) out = planRust( in );
            else
            {
                out = graph_plan::encode( graph_plan::planCpp( input ) );
                if( which == Planner::both && planRust( in ) != out )
                {
                    std::ofstream( "graph-plan-mismatch.bin", std::ios::binary ).write( reinterpret_cast<const char*>( in.data() ), std::streamsize( in.size() ) );
                    std::fprintf( stderr, "OSCAIRN_GRAPH_PLAN=both: the Rust and C++ planners differ; the input is in graph-plan-mismatch.bin\n" );
                    std::abort();
                }
            }
            if( recording() ) record( in, out );
            return graph_plan::decode<graph_plan::Output>( out.data(), out.size() );
        }
        uint32_t countOrBad( const std::vector<kick::clap::Port>& ports )
        {
            try { return countChannels( ports ); }
            catch( const std::invalid_argument& ) { return graph_plan::badChannels; }
        }
    }

    Graph::Plan* Graph::compile(bool ramped) const
    {
        // What the planner plans over (graph_plan.h): the staged topology and what the plugins say of themselves, with
        // hosts, effect groups, lanes and note routes numbered by first appearance. Kept per thread across compiles, so
        // its vectors keep their room: a played change commits at the control rate.
        thread_local graph_plan::Input in;
        thread_local std::vector<const void*> hostIds, groupIds, laneIds, routeIds;
        hostIds.clear(); groupIds.clear(); laneIds.assign( 1, nullptr ); routeIds.clear();
        auto id = []( std::vector<const void*>& ids, const void* p ) {
            const auto it = std::find( ids.begin(), ids.end(), p );
            if( it != ids.end() ) return uint32_t( it - ids.begin() );
            ids.push_back( p );
            return uint32_t( ids.size() - 1 ); };
        auto hostAt = []( uint32_t n ) { return static_cast<const PluginHost*>( hostIds[n] ); };
        in.ramped = ramped; in.maxFrames = maxFrames_; in.workerGroups = worker::workerGroups(); in.workerRest = uint8_t( worker::workerRest() );
        in.inputChannels = inputChannels_; in.outputChannels = outputChannels_;
        auto ports = []( std::vector<graph_plan::Port>& to, const std::vector<kick::clap::Port>& from ) { to.clear(); for( const auto& p : from ) to.push_back( { p.id, p.channels } ); };
        ports( in.layoutInputs, audioLayout_.inputs ); ports( in.layoutOutputs, audioLayout_.outputs );
        thread_local std::vector<std::pair<NodeId, clap_id>> targets; // the parameters lanes target, sorted
        targets.clear();
        for( const auto& [from, to] : paramTargets_ ) targets.push_back( to );
        for( const auto& [from, list] : controlTargets_ ) for( const auto& t : list ) targets.emplace_back( t.target, t.param );
        std::sort( targets.begin(), targets.end() );
        const auto table = rows( nodeEdits(), nodes_ );
        in.nodes.resize( table.size() );
        auto n = in.nodes.begin();
        for( const auto& row : table )
        {
            const auto nodeId = row.id; const auto& node = hosts_.at( nodeId );
            n->id = nodeId; n->host = id( hostIds, node.host.get() ); n->group = id( groupIds, reinterpret_cast<const void*>( uintptr_t( row.group ) ) ); n->retiring = row.retiring;
            n->audioInputs = row.audio_inputs; n->audioOutputs = row.audio_outputs;
            ports( n->inputs, node.host->inputPorts() ); ports( n->outputs, node.host->outputPorts() ); n->ringsOut = node.host->ringsOut();
            n->context = false; n->engine = n->bus = n->engineInputs = n->engineOutputs = 0; n->channel = 0; n->engineBuses.clear();
            const PluginHost* renders = node.host.get();
            if( const auto* sound = dynamic_cast<const SoundContext*>( node.host.get() ) )
            {
                const auto& engine = sound->engine()->host;
                n->context = true; n->engine = id( hostIds, engine.get() ); n->bus = sound->bus(); n->channel = sound->channel();
                n->engineInputs = countOrBad( engine->inputPorts() ); n->engineOutputs = countOrBad( engine->outputPorts() );
                for( const auto& p : engine->outputPorts() ) n->engineBuses.push_back( p.channels );
                renders = engine.get();
            }
            n->lane = id( laneIds, renders->lane() ); n->groupable = renders->groupable(); n->late = renders->oneBlockLate();
            n->params.clear();
            if( const auto t = std::lower_bound( targets.begin(), targets.end(), std::pair<NodeId, clap_id>{ nodeId, 0 } ); t != targets.end() && t->first == nodeId )
                for( const auto& p : node.host->parameters() )
                    if( std::binary_search( t, targets.end(), std::pair<NodeId, clap_id>{ nodeId, p.id } ) ) // only those a lane targets: found by ID, in the host's order
                        n->params.push_back( { p.id, p.minimum, p.maximum, ( p.flags & CLAP_PARAM_IS_STEPPED ) != 0, ( p.flags & CLAP_PARAM_IS_READONLY ) != 0 } );
            ++n;
        }
        in.routes.clear();
        const oscairn_graph_route* staged = nullptr;
        const uint32_t stagedCount = edits().get( routes_, &staged );
        for( const auto& r : std::span( staged, stagedCount ) ) in.routes.push_back( { { r.from.node, r.from.port, r.from.channel }, { r.to.node, r.to.port, r.to.channel }, r.channels, r.gain, { r.live[0], r.live[1], r.live[2], r.live[3] } } );
        const auto edges = listed( noteEdits().connections, notes_ );
        const uint32_t* drainingData = nullptr;
        const uint32_t drainingCount = noteEdits().draining( notes_, &drainingData );
        const auto drainingPairs = std::span( reinterpret_cast<const std::array<uint32_t, 2>*>( drainingData ), drainingCount );
        in.notes.clear();
        for( const auto& edge : edges )
        {
            const auto* zones = static_cast<const NoteZone*>( edge.zones );
            const bool drains = std::binary_search( drainingPairs.begin(), drainingPairs.end(), std::array<uint32_t, 2>{ edge.from, edge.to } );
            in.notes.push_back( { edge.from, edge.to, id( routeIds, edge.ledger ), edge.zone_count, edge.zone_count ? zones[0].part : 0, drains } );
        }
        in.mappings.clear();
        for( const auto& [from, to] : paramTargets_ ) in.mappings.push_back( { from.first, from.second, to.first, to.second } );
        thread_local std::vector<const std::vector<ControlTarget>*> controlLanes;
        controlLanes.clear(); in.controls.resize( controlTargets_.size() );
        auto c = in.controls.begin();
        for( const auto& [from, list] : controlTargets_ )
        {
            c->source = from.first; c->lane = from.second; c->targets.clear();
            for( const auto& t : list ) c->targets.push_back( { t.target, t.param } );
            ++c;
            controlLanes.push_back( &list );
        }
        const auto tapList = listed( noteEdits().taps, notes_ );
        in.taps.clear();
        for( const auto& tap : tapList ) in.taps.push_back( { tap.from } );
        const auto harmonyList = listed( noteEdits().harmonies, notes_ );
        in.harmonies.resize( harmonyList.size() );
        auto h = in.harmonies.begin();
        for( const auto& harmony : harmonyList ) ( h++ )->nodes.assign( harmony.nodes, harmony.nodes + harmony.node_count );

        const auto out = planWith( in );
        if( out.error != 1 ) // past the cycle check: each shared engine's cost as the budget measures it is kept across plans
        {
            std::set<const PluginHost*> leads;
            for( const auto& n : in.nodes ) if( n.context ) leads.insert( hostAt( n.engine ) );
            for( auto it = engineCosts_.begin(); it != engineCosts_.end(); ) it = leads.count( it->first ) ? std::next( it ) : engineCosts_.erase( it );
            for( const auto engine : out.costs ) if( auto& cost = engineCosts_[hostAt( engine )]; !cost ) cost = std::make_shared<Activity>();
        }
        switch( out.error )
        {
        case 0: break;
        case 1: throw std::runtime_error( out.message );
        case 2: throw std::invalid_argument( out.message );
        default: throw std::out_of_range( out.message );
        }

        auto plan = std::make_unique<Plan>();
        plan->held = { noteEdits().hold( notes_ ), { noteEdits().release } };
        plan->replacementSerial=replacementSerial_;
        plan->grouped.assign( out.grouped.begin(), out.grouped.end() );
        plan->waves = out.waves;
        // The planner's routes, lane routes and links are the engine core's own layouts, handed to it as they are.
        static_assert( sizeof( graph_plan::AudioRoute ) == sizeof( oscairn_audio_route ) && offsetof( graph_plan::AudioRoute, gain ) == offsetof( oscairn_audio_route, gain )
                       && offsetof( graph_plan::AudioRoute, live ) == offsetof( oscairn_audio_route, live ) );
        static_assert( sizeof( graph_plan::Link ) == sizeof( oscairn_link ) && offsetof( graph_plan::Link, gain ) == offsetof( oscairn_link, gain ) );
        static_assert( sizeof( graph_plan::LaneRoute ) == sizeof( oscairn_lane_route ) && offsetof( graph_plan::LaneRoute, minimum ) == offsetof( oscairn_lane_route, minimum )
                       && offsetof( graph_plan::LaneRoute, stepped ) == offsetof( oscairn_lane_route, stepped ) && offsetof( graph_plan::LaneRoute, notes ) == offsetof( oscairn_lane_route, notes )
                       && offsetof( graph_plan::LaneRoute, channel ) == offsetof( oscairn_lane_route, channel ) && offsetof( graph_plan::LaneRoute, control ) == offsetof( oscairn_lane_route, control ) );
        auto audioRoutes = []( const std::vector<graph_plan::AudioRoute>& r ) { return reinterpret_cast<const oscairn_audio_route*>( r.data() ); };
        for( const auto& s : out.steps )
        {
            const auto& node = hosts_.at( s.node );
            Plan::Step step;
            step.host = node.host; step.id = s.node; step.peaks = node.peaks; step.retiring = row( s.node ).retiring; step.activity = node.activity;
            step.audioInputs = s.audioInputs; step.audioOutputs = s.audioOutputs; step.ringOut = s.ringOut;
            if( s.shared )
            {
                const auto& engine = dynamic_cast<const SoundContext&>( *node.host ).engine()->host;
                step.host = engine; step.peaks = nullptr; step.activity = engineCosts_.at( engine.get() );
                for( const auto& c : s.contexts )
                {
                    const auto& n = hosts_.at( c.node );
                    auto* context = const_cast<SoundContext*>( dynamic_cast<const SoundContext*>( n.host.get() ) );
                    step.contexts.push_back( { c.node, n.host, context, c.channel, c.offset, c.channels, n.peaks, n.activity } );
                }
            }
            for( const auto& ns : s.notes )
            {
                const auto& edge = edges[ns.edge];
                NoteZones zones;
                zones.count = edge.zone_count; std::copy_n( static_cast<const NoteZone*>( edge.zones ), edge.zone_count, zones.zones.begin() );
                Plan::Step::NoteSource source{ ns.step, edge.ledger, zones, ns.draining, {}, ns.channel };
                for( const auto p : ns.peers ) source.peers.push_back( edges[p].ledger );
                step.noteSources.push_back( std::move( source ) );
            }
            step.harmony = s.harmony;
            step.routes.assign( reinterpret_cast<const oscairn_lane_route*>( s.routes.data() ), reinterpret_cast<const oscairn_lane_route*>( s.routes.data() + s.routes.size() ) );
            step.lanesIn = s.lanesIn; step.lane = s.lane; step.inProcess = s.inProcess;
            for( const auto& f : s.fused ) step.fused.push_back( { f.source, f.from, f.to, f.gain, f.live, f.first } );
            plan->steps.push_back( std::move( step ) );
        }
        for( const auto& t : out.taps )
        {
            const auto& tap = tapList[t.tap];
            Plan::Tap p{ t.step, tap.ledger, {}, tap.ports, tap.channel };
            p.zones.count = tap.zone_count; std::copy_n( static_cast<const NoteZone*>( tap.zones ), tap.zone_count, p.zones.zones.begin() );
            plan->taps.push_back( std::move( p ) );
        }
        for( const auto& harmony : harmonyList )
        {
            Plan::Harmony h{ harmony.ledger, static_cast<oscairn_harmony_t*>( harmony.last ), {}, harmony.input, harmony.root, harmony.scale };
            h.zones.count = harmony.zone_count; std::copy_n( static_cast<const NoteZone*>( harmony.zones ), harmony.zone_count, h.zones.zones.begin() );
            plan->harmonies.push_back( std::move( h ) );
        }
        for( const auto& c : out.controls ) plan->controls.push_back( ( *controlLanes[c.lane] )[c.target] );
        std::vector<std::vector<oscairn_source>> sources(plan->steps.size());
        std::vector<std::vector<oscairn_context>> contexts(plan->steps.size());
        {
            using Peaks=oscairn_peaks*;
            std::vector<std::vector<oscairn_bus>> buses(plan->steps.size());
            std::vector<oscairn_audio_step> steps;
            for(size_t i=0;i<plan->steps.size();++i)
            {
                auto& step=plan->steps[i];
                for(const auto& c:step.contexts)buses[i].push_back({c.offset,c.channels,reinterpret_cast<Peaks>(c.peaks.get()),coreActivity(c.activity.get())});
                steps.push_back({step.host.get(),step.audioInputs,step.audioOutputs,step.audioOutputs-(step.ringOut?Graph::ringOutChannels:0u),reinterpret_cast<Peaks>(step.peaks.get()),
                                 coreActivity(step.activity.get()),audioRoutes(out.steps[i].sources),uint32_t(out.steps[i].sources.size()),buses[i].data(),uint32_t(buses[i].size())});
            }
            plan->audio.reset(rust_core_audio_new(steps.data(),uint32_t(steps.size()),audioRoutes(out.outputs),uint32_t(out.outputs.size()),inputChannels_,outputChannels_,maxFrames_));
        }
        for(size_t i=0;i<plan->steps.size();++i)
        {
            auto& step=plan->steps[i];
            step.in=rust_core_audio_buffers(plan->audio.get(),int32_t(i),false);step.out=rust_core_audio_buffers(plan->audio.get(),int32_t(i),true);
        }
        // The notes, then the block around them (the steps' parts only it reads besides).
        std::vector<oscairn_step> steps;
        for(size_t i=0;i<plan->steps.size();++i)
        {
            auto& step=plan->steps[i];
            for(auto& s:step.noteSources)sources[i].push_back({s.route,reinterpret_cast<const oscairn_zones*>(&s.zones),s.peers.data(),uint32_t(s.peers.size()),s.channel,s.draining,s.step});
            for(auto& c:step.contexts)contexts[i].push_back({c.channel,coreActivity(c.activity.get()),c.id});
            steps.push_back({coreActivity(step.activity.get()),sources[i].data(),uint32_t(sources[i].size()),contexts[i].data(),uint32_t(contexts[i].size()),step.lane,step.inProcess,out.steps[i].late,
                             reinterpret_cast<const oscairn_link*>(out.steps[i].next.data()),uint32_t(out.steps[i].next.size()),step.host.get(),step.id,step.harmony,step.routes.data(),uint32_t(step.routes.size()),step.lanesIn,
                             out.steps[i].mayRest});
        }
        const auto budgeted=std::make_unique<bool[]>(steps.size());
        plan->notes.reset(rust_core_notes_new(steps.data(),uint32_t(steps.size()),out.lanes,budgeted.get()));
        std::vector<oscairn_harmony_source> harmonies;
        for(auto& h:plan->harmonies)harmonies.push_back({h.route,reinterpret_cast<const oscairn_zones*>(&h.zones),h.input,h.root,h.scale,reinterpret_cast<oscairn_harmony*>(h.last)});
        std::vector<oscairn_tap> taps;
        for(auto& t:plan->taps)taps.push_back({t.step,t.route,reinterpret_cast<const oscairn_zones*>(&t.zones),t.ports,t.channel});
        std::vector<oscairn_control> controls;
        static_assert(sizeof(ControlCurve)==sizeof(oscairn_curve) && offsetof(ControlCurve,start)==offsetof(oscairn_curve,start) && offsetof(ControlCurve,exponent)==offsetof(oscairn_curve,exponent));
        for(auto& c:plan->controls)controls.push_back({reinterpret_cast<const oscairn_curve*>(c.path.data()),uint32_t(c.path.size()),c.origin,c.modulate});
        plan->run.reset(rust_core_run_new(plan->notes.get(),plan->audio.get(),steps.data(),budgeted.get(),uint32_t(steps.size()),plan->waves.data(),uint32_t(plan->waves.size()),
                                              harmonies.data(),uint32_t(harmonies.size()),taps.data(),uint32_t(taps.size()),controls.data(),uint32_t(controls.size())));
        return plan.release();
    }

    void Graph::commit(bool rampGains)
    {
        Plan* plan = compile(rampGains); // throws on a cycle, before anything changes
        ++plansCompiled_;
        grouped_ = plan->grouped;
        plan->rampGains = rampGains;
        collect();
        notePlanned();
        delete pending_.exchange( plan, std::memory_order_acq_rel ); // a plan the audio thread never took
    }

    bool Graph::grouped( NodeId node ) const { return std::find( grouped_.begin(), grouped_.end(), node ) != grouped_.end(); }

    bool Graph::planned( NodeId node ) const
    {
        const auto p = planned_.find( node );
        const auto n = hosts_.find( node );
        return p != planned_.end() && n != hosts_.end() && p->second == n->second.host.get();
    }

    void Graph::collect()
    {
        while( Plan* p = retired_.pop() )
            delete p;
        // A host is let go once only this list holds it. It may be listed twice (removed, put back by an undo,
        // removed again): each entry is a count of the list's own.
        std::map<const PluginHost*,long> listed;
        for(const auto& host:removedHosts_)++listed[host.get()];
        std::set<const PluginHost*> alone; // decided before erasing: the counts change as entries go
        for(const auto& host:removedHosts_)if(host.use_count()==listed.at(host.get()))alone.insert(host.get());
        std::erase_if(removedHosts_,[&](const auto& host){return alone.count(host.get())!=0;});
    }

    void Graph::service()
    {
        collect();
        for(const auto& [id,node]:hosts_)node.host->service();
        for(const auto& host:removedHosts_)host->service();
    }

    void Graph::setSampleRate( double rate )
    {
        if( !( rate > 0 ) || !std::isfinite( rate ) ) throw std::invalid_argument( "A sample rate must be positive" );
        if( rate == sampleRate_ ) return;
        const AudioPause::Hold hold( pause_ );
        std::set<PluginHost*> done;
        std::string failed;
        auto follow = [&]( PluginHost* host ) {
            if( auto* context = dynamic_cast<SoundContext*>( host ) ) host = context->engine()->host.get(); // the engine it shares, once
            if( !done.insert( host ).second ) return;
            try { host->reconfigure( rate, maxFrames_ ); }
            catch( const std::exception& e ) { failed += ( failed.empty() ? "" : "; " ) + host->descriptor().name + ": " + e.what(); }
        };
        for( auto& [id, node] : hosts_ ) follow( node.host.get() );
        for( auto& host : removedHosts_ ) follow( host.get() ); // the plan playing may hold them until the next commit
        sampleRate_ = rate;
        if( !failed.empty() ) throw std::runtime_error( "Not at the new sample rate: " + failed );
    }

    bool Graph::beginBlock() noexcept {
        // Adopt the newest plan, retiring the current one, if there is room to retire it.
        if( !current_ || !retired_.full() )
            if( Plan* plan = pending_.exchange( nullptr, std::memory_order_acq_rel ) )
            {
                const bool replacement=!current_?plan->replacementSerial!=0:current_->replacementSerial!=plan->replacementSerial;
                if( current_ ) {
                    // Retired connections' releases, stranded plugins, taps gone, a played change's gains (the engine core).
                    rust_core_run_adopt(plan->run.get(),current_->run.get(),plan->rampGains,std::max<uint32_t>(1,uint32_t(sampleRate_*.005)),
                                            reinterpret_cast<oscairn_midi*>(midiOut_.data()),&midiOutCount_,reinterpret_cast<uint64_t*>(&eventDrops_));
                    retired_.push( current_ );
                }
                current_ = plan;
                return replacement;
            }
        return {};
    }

    bool Graph::queueParameter( NodeId node, uint32_t param, double value ) noexcept { return queue( { node, param, value, false } ); }
    bool Graph::queueModulation( NodeId node, uint32_t param, double amount ) noexcept { return queue( { node, param, amount, true } ); }

    bool Graph::queue( const QueuedParameter& q ) noexcept
    {
        std::lock_guard lock( queueLock_ );
        const auto head = queueHead_.load( std::memory_order_relaxed );
        if( head - queueTail_.load( std::memory_order_acquire ) == queued_.size() ) return false;
        queued_[head % queued_.size()] = q;
        queueHead_.store( head + 1, std::memory_order_release );
        return true;
    }

    Graph::Peaks Graph::takePeaks( NodeId node ) noexcept
    {
        Peaks out{};
        if( const auto it = hosts_.find( node ); it != hosts_.end() )
            for( uint32_t c = 0; c < meterChannels; ++c ) out[c] = ( *it->second.peaks )[c].exchange( 0.f, std::memory_order_relaxed );
        return out;
    }

    bool Graph::process( float* const* outputs, uint32_t frames, const clap_event_transport_t* transport,
                         const kick::clap::Event* events, uint32_t eventCount ) noexcept
    {
        return process(nullptr,0,outputs,channels,frames,transport,events,eventCount);
    }

    bool Graph::process(const float* const* inputs,uint32_t ni,float* const* outputs,uint32_t no,uint32_t frames,
                        const clap_event_transport_t* transport,const kick::clap::Event* events,uint32_t eventCount,bool adopt,const uint8_t* sources) noexcept
    {
        auto clear=[&]{if(outputs)for(uint32_t c=0;c<no;++c)if(outputs[c])std::fill_n(outputs[c],frames,0.f);};
        if(!frames || frames>maxFrames_ || ni>maxAudioChannels || no>maxAudioChannels || (ni && !inputs) ||
           (no && !outputs) || no<outputChannels_ || (eventCount && !events) || eventCount>kick::clap::Host::maxBlockEvents)
        {clear();return false;}
        for(uint32_t c=0;c<outputChannels_;++c)if(!outputs[c]){clear();return false;}
        const AudioPause::Block block(pause_);
        if(!block){clear();return true;} // setSampleRate is reactivating the plugins
        if(adopt)beginBlock();

        const bool panicInput=std::exchange(panicInput_,false),panicNotes=std::exchange(panicNotes_,false);
        auto* const listener=listener_.load(std::memory_order_acquire);
        // Live gains for this block: each slot ramps from where the last block left it.
        for(uint32_t i=1;i<liveGains;++i)
        {
            const bool jump=liveJump_[i].load(std::memory_order_relaxed) && liveJump_[i].exchange(false,std::memory_order_acquire);
            const float to=liveTarget_[i].load(std::memory_order_relaxed);
            liveFrom_[i]=jump?to:liveTo_[i];liveTo_[i]=to;
        }
        // Parameter values queued since the last block (queueParameter), for their nodes' steps.
        blockParameterCount_=0;
        for(auto tail=queueTail_.load(std::memory_order_relaxed),head=queueHead_.load(std::memory_order_acquire);tail!=head;++tail)
        {
            const auto& q=queued_[tail%queued_.size()];
            if(q.modulation)
            {
                clap_event_param_mod_t m{};
                m.header={sizeof(m),0,CLAP_CORE_EVENT_SPACE_ID,CLAP_EVENT_PARAM_MOD,CLAP_EVENT_IS_LIVE};
                m.param_id=q.param;m.note_id=-1;m.port_index=m.channel=m.key=-1;m.amount=q.value;
                blockParameters_[blockParameterCount_++]={q.node,kick::clap::Event::from(m)};
            }
            else
            {
                clap_event_param_value_t v{};
                v.header={sizeof(v),0,CLAP_CORE_EVENT_SPACE_ID,CLAP_EVENT_PARAM_VALUE,CLAP_EVENT_IS_LIVE};
                v.param_id=q.param;v.note_id=-1;v.port_index=v.channel=v.key=-1;v.value=q.value;
                blockParameters_[blockParameterCount_++]={q.node,kick::clap::Event::from(v)};
            }
            queueTail_.store(tail+1,std::memory_order_release);
        }
        Plan* plan = current_;
        if(!plan){clear();return true;}
        // RFC 0032: the free-running beat (oscairn-clap/beat.h), the same for every node this block.
        const double tempo=transport && (transport->flags&CLAP_TRANSPORT_HAS_TEMPO) && std::isfinite(transport->tempo) && transport->tempo>0?transport->tempo:120.0;
        oscairn_event_beat_t beat{};
        beat.header={sizeof(beat),0,kick::clap::Host::beatSpace,OSCAIRN_EVENT_BEAT,0};
        beat.beats=clap_beattime(std::llround(freeBeats_*double(CLAP_BEATTIME_FACTOR)));
        beat.tempo=tempo;
        const auto beatEvent=kick::clap::Event::from(beat);
        freeBeats_+=frames/sampleRate_*tempo/60.0;
        // The block in the engine core (engine_core.h's run_block); the plugins, a sound context's parameters, the
        // listener, the clock, the worker deadline (realtime.h) and the audio helpers through these calls.
        struct Calls
        {
            Plan* plan; uint32_t frames; const clap_event_transport_t* transport; Listener* listener; AudioHelpers* helpers; const float* liveFrom; const float* liveTo;
            static Calls& of(void* c) { return *static_cast<Calls*>(c); }
            static Plan::Step& step(void* c,uint32_t s) { return of(c).plan->steps[s]; }
            static PluginHost& host(void* c,uint32_t s) { return *step(c,s).host; }
            static const kick::clap::Event* events(const oscairn_event* e) { return reinterpret_cast<const kick::clap::Event*>(e); }
            // RFC 0045's plugin groups: a step rendered in its sources' round trip, handed its routes with the block's live
            // gain products, as the core's mix takes them.
            static bool start(void* c,uint32_t s,const oscairn_event* e,uint32_t n)
            {
                auto& st=step(c,s);auto& cx=of(c);
                if(st.fused.empty())return st.host->startProcess(st.in,st.audioInputs,st.out,st.audioOutputs,cx.frames,events(e),n,cx.transport);
                std::array<PluginHost::GroupRoute,PluginHost::maxGroupRoutes> routes;
                const uint32_t count=uint32_t(std::min(st.fused.size(),routes.size()));
                for(uint32_t i=0;i<count;++i)
                {
                    const auto& f=st.fused[i];const auto& source=cx.plan->steps[size_t(f.source)];
                    float start=1,end=1;
                    for(const auto slot:f.live)if(slot){start*=cx.liveFrom[slot];end*=cx.liveTo[slot];}
                    routes[i]={source.host.get(),source.out,source.audioOutputs,f.from,f.to,f.gain,start,end,f.live[0]!=0,f.first};
                }
                return st.host->startGrouped(routes.data(),count,st.in,st.audioInputs,st.out,st.audioOutputs,cx.frames,events(e),n,cx.transport);
            }
            // Never rested while a source was handed this block: its input in the engine is not that block's yet.
            static bool handedSource(void* c,uint32_t s)
            {
                const auto& st=step(c,s);
                return std::any_of(st.fused.begin(),st.fused.end(),[&](const Plan::Step::Fused& f){return of(c).plan->steps[size_t(f.source)].host->handed();});
            }
        } calls{plan,frames,transport,listener,helpers_,liveFrom_.data(),liveTo_.data()};
        using C=Calls;
        static const oscairn_plugins table{nullptr,
            [](void* c,uint32_t s,uint32_t* n){return coreEvents(C::host(c,s).outputEvents(*n));},
            [](void* c,uint32_t s,const oscairn_event* e,uint32_t n){return C::start(c,s,e,n);},
            [](void* c,uint32_t s,const oscairn_event* e,uint32_t n){auto& st=C::step(c,s);return st.host->process(st.in,st.audioInputs,st.out,st.audioOutputs,C::of(c).frames,C::events(e),n,C::of(c).transport);},
            [](void* c,uint32_t s){return C::host(c,s).finishProcess();},
            [](void* c,uint32_t s){return C::host(c,s).oneBlockLate();},
            [](void* c,uint32_t s){C::host(c,s).panic();},
            [](void* c,uint32_t s){return C::host(c,s).eventsKept();},
            [](void* c,uint32_t s){return C::host(c,s).wasReset();},
            [](void* c,uint32_t s){return C::host(c,s).asleep();},
            [](void* c,uint32_t s){return C::host(c,s).voiceBudget();},
            [](void* c,uint32_t s){return C::host(c,s).honorsVolume();},
            [](void* c,uint32_t s){return C::host(c,s).missedBlocks();},
            [](void* c,uint32_t s){return C::host(c,s).blockMicroseconds();},
            [](void* c,uint32_t s,double* cost,const oscairn_voice_budget_note_t** notes,uint32_t* n){return C::host(c,s).voiceReport(*cost,*notes,*n);},
            [](void* c,uint32_t s,const oscairn_voice_budget_importance_t** lists){return C::host(c,s).importanceReport(*lists);},
            [](void* c,uint32_t s,uint32_t limit,const oscairn_voice_budget_context_t* parts,uint32_t n){C::host(c,s).setVoiceLimits(limit,parts,n);},
            [](void* c,uint32_t s,uint32_t k){return C::step(c,s).contexts[k].sound->sound();},
            [](void* c,uint32_t s,uint32_t k,oscairn_emit emit,void* e){C::step(c,s).contexts[k].sound->takeParameters([&](const kick::clap::Event& x){emit(e,coreEvents(&x));});},
            [](void* c,uint32_t node,const oscairn_event* e,uint32_t n,bool sent){C::of(c).listener->events(node,C::events(e),n,sent);},
            [](void*){return int64_t(std::chrono::steady_clock::now().time_since_epoch().count());},
            [](void*,int64_t at,bool only){worker::workerDeadline=std::chrono::steady_clock::time_point(std::chrono::steady_clock::duration(at));worker::workerDeadlineOnly=only;},
            [](void* c,uint32_t n,oscairn_job job,void* context){C::of(c).helpers->run(n,reinterpret_cast<AudioHelpers::Job>(job),context);},
            [](void* c,uint32_t s,uint32_t frames){return !C::handedSource(c,s) && C::host(c,s).rest(frames);},
            [](void* c,uint32_t s,float* cpu){float wait=-1;C::host(c,s).blockTimes(*cpu,wait);return wait;}};
        static_assert(std::is_same_v<std::chrono::steady_clock::duration,std::chrono::nanoseconds>);
        oscairn_plugins plugins=table;plugins.context=&calls;
        const float period=float(frames/sampleRate_*1e6),deadline=period*float(1-worker::mixingReserve);
        const auto callbackEnds=worker::callbackDeadline;
        const oscairn_run_block run{inputs,ni,outputs,no,frames,std::max(1u,uint32_t(sampleRate_*.001)),coreEvents(events),eventCount,sources,
            reinterpret_cast<const oscairn_param*>(blockParameters_.data()),blockParameterCount_,coreEvents(&beatEvent),panicInput,panicNotes,listener!=nullptr,
            parallel_.load(std::memory_order_relaxed),deadlines_,transport_.changed(transport,frames,sampleRate_),
            {voiceBudget_.load(std::memory_order_relaxed),period,deadline,deadlines_?deadline:workerBudgetUs_>0?workerBudgetUs_:period/2,audioCores_,uint64_t(noteEndQuiet*sampleRate_),lowSlack_},
            int64_t(callbackEnds.time_since_epoch().count()),helpers_->worth(),liveFrom_.data(),liveTo_.data(),&nextNoteId_,reinterpret_cast<uint64_t*>(&eventDrops_),
            reinterpret_cast<oscairn_midi*>(midiOut_.data()),&midiOutCount_};
        return rust_core_run_block(plan->run.get(),&run,&plugins);
    }

    const float* Graph::audioOutput(NodeId node,uint32_t channel) const noexcept
    {
        const Plan* plan=current_;
        if(!plan)return nullptr;
        if(node==graphInput)return channel<inputChannels_?rust_core_audio_buffers(plan->audio.get(),-1,false)[channel]:nullptr;
        for(const auto& step:plan->steps)
        {
            if(step.id==node && step.contexts.empty())return channel<step.audioOutputs?step.out[channel]:nullptr;
            for(const auto& c:step.contexts)if(c.id==node)return channel<c.channels?step.out[c.offset+channel]:nullptr;
        }
        return nullptr;
    }
}
