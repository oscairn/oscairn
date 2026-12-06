// SPDX-License-Identifier: AGPL-3.0-or-later
#pragma once
// RFC 0049 step 1: the graph's plan compiler (Graph::compile) as a function of plain data. The graph gathers what it
// plans over (its staged topology and what its plugins say of themselves) into an Input; a planner turns it into an
// Output, which the graph builds its plan from. Two planners: the C++ (graph_cpp.cpp, the old compile moved) and the
// Rust (core/engine/rust/src/plan.rs), chosen by OSCAIRN_GRAPH_PLAN (cpp, rust, or both compared at every commit).
// Both read and write the same bytes (encode/decode below, plan.rs's), which OSCAIRN_GRAPH_RECORD keeps for replay.
// Temporary: the graph's staging moves to Rust next, and the C++ planner is deleted once the Rust is proven.

#include <array>
#include <cstddef>
#include <cstdint>
#include <cstring>
#include <stdexcept>
#include <string>
#include <type_traits>
#include <utility>
#include <vector>

extern "C"
{
    // The Rust planner: `input` encoded, returns the Output encoded (its size in *size), freed by rust_graph_plan_free.
    uint8_t* rust_graph_plan(const uint8_t* input, size_t length, size_t* size);
    void rust_graph_plan_free(uint8_t* output, size_t size);
}

namespace oscairn::graph_plan
{
    constexpr uint32_t graphInput = 0xFFFFFFFEu, graphOutput = 0xFFFFFFFFu, ringOutPort = 0xFFFFFFFEu, ringOutChannels = 4;
    constexpr uint32_t maxGroupRoutes = 64, badChannels = 0xFFFFFFFFu; // PluginHost::maxGroupRoutes; an engine's ports failing countChannels

    // Identities (hosts, effect groups, lanes, note routes) are numbered by first appearance as the graph gathers, so
    // the same graph gives the same bytes in every run. Lane 0 is none: the engine's process.
    struct Port { uint32_t id = 0, channels = 0; };
    struct Param { uint32_t id = 0; double minimum = 0, maximum = 0; bool stepped = false, readonly = false; };
    struct Node
    {
        uint32_t id = 0, host = 0, group = 0;
        bool retiring = false;
        uint32_t audioInputs = 0, audioOutputs = 0; // as the graph holds them
        std::vector<Port> inputs, outputs;          // its host's ports now
        bool ringsOut = false;
        bool context = false; // a SoundContext: its engine (a host identity), bus and channel, and the engine's channels
        uint32_t engine = 0, bus = 0;
        uint16_t channel = 0;
        uint32_t engineInputs = 0, engineOutputs = 0; // badChannels: not valid ports
        std::vector<uint32_t> engineBuses;            // the engine's output ports' channels
        uint32_t lane = 0;                            // of the host it renders on (a context's engine)
        bool groupable = false, late = false;
        std::vector<Param> params; // its host's that lanes target (by ID, in its order)
    };
    struct Endpoint { uint32_t node = 0, port = 0, channel = 0; };
    struct Route { Endpoint from, to; uint32_t channels = 1; double gain = 1; std::array<uint8_t, 4> live{}; };
    struct NoteEdge { uint32_t from = 0, to = 0, route = 0, zones = 0, part = 0; bool draining = false; }; // part: the first zone's
    struct Mapping { uint32_t source = 0, lane = 0, target = 0, param = 0; };
    struct ControlTarget { uint32_t target = 0, param = 0; };
    struct ControlLane { uint32_t source = 0, lane = 0; std::vector<ControlTarget> targets; };
    struct Tap { uint32_t from = 0; };
    struct Harmony { std::vector<uint32_t> nodes; };
    struct Input
    {
        bool ramped = false, workerGroups = false;
        uint8_t workerRest = 0; // worker::WorkerRest
        uint32_t maxFrames = 0, inputChannels = 0, outputChannels = 0;
        std::vector<Port> layoutInputs, layoutOutputs;
        std::vector<Node> nodes; // by ID
        std::vector<Route> routes;
        std::vector<NoteEdge> notes; // by (from, to)
        std::vector<Mapping> mappings; // by (source, lane)
        std::vector<ControlLane> controls; // by (source, lane)
        std::vector<Tap> taps;
        std::vector<Harmony> harmonies;
    };

    struct AudioRoute { int32_t source = 0; uint32_t from = 0, to = 0; float gain = 0; std::array<uint8_t, 4> live{}; }; // oscairn_audio_route
    struct Context { uint32_t node = 0; int16_t channel = 0; uint32_t offset = 0, channels = 0; };
    struct NoteSource { int32_t step = 0; uint32_t edge = 0; bool draining = false; std::vector<uint32_t> peers; int16_t channel = -1; }; // edges: Input::notes
    struct LaneRoute { uint32_t lane = 0; int32_t target = 0; uint32_t param = 0; double minimum = 0, maximum = 0; bool stepped = false; int16_t notes = -1, channel = -1; int32_t control = -1; };
    struct Fused { int32_t source = 0; uint32_t from = 0, to = 0; float gain = 0; std::array<uint8_t, 4> live{}; bool first = false; };
    struct Link { uint32_t step = 0; float gain = 0; };
    struct Step
    {
        uint32_t node = 0;
        bool shared = false; // a shared engine's step: its host, activity and channels are the engine's
        uint32_t audioInputs = 0, audioOutputs = 0;
        bool ringOut = false;
        std::vector<Context> contexts;
        std::vector<NoteSource> notes;
        int32_t harmony = -1;
        std::vector<LaneRoute> routes;
        bool lanesIn = false;
        uint32_t lane = 0;
        bool inProcess = false, late = false, mayRest = false;
        std::vector<Fused> fused;
        std::vector<AudioRoute> sources; // the audio connections into it
        std::vector<Link> next;
    };
    struct PlanTap { uint32_t tap = 0; int32_t step = 0; };
    struct ControlAt { uint32_t lane = 0, target = 0; }; // Input::controls[lane].targets[target]
    struct Output
    {
        // 0: planned; else what Graph::compile threw: 1 std::runtime_error, 2 std::invalid_argument, 3 std::out_of_range.
        uint8_t error = 0;
        std::string message;
        std::vector<uint32_t> costs; // the engines (host identities) whose shared costs it made, in order; none after a cycle
        std::vector<Step> steps;
        std::vector<uint32_t> waves, grouped;
        std::vector<AudioRoute> outputs;
        std::vector<PlanTap> taps;
        std::vector<ControlAt> controls; // the controls the lane routes name, in order
        uint32_t lanes = 0;
    };

    Output planCpp( const Input& input ); // graph_cpp.cpp

    // The bytes: little-endian, a vector as its u32 count then its items, a string as its length then its bytes.
    struct Writer
    {
        std::vector<uint8_t> bytes;
        template<class T> void raw( T v ) { uint8_t b[sizeof( T )]; std::memcpy( b, &v, sizeof( T ) ); bytes.insert( bytes.end(), b, b + sizeof( T ) ); }
    };
    struct Reader
    {
        const uint8_t* at; const uint8_t* end;
        template<class T> void raw( T& v )
        {
            if( size_t( end - at ) < sizeof( T ) ) throw std::runtime_error( "graph plan: truncated" );
            std::memcpy( &v, at, sizeof( T ) ); at += sizeof( T );
        }
    };
    static_assert( sizeof( float ) == 4 && sizeof( double ) == 8 );
    inline void io( Writer& w, bool& v ) { w.raw( uint8_t( v ) ); }
    inline void io( Reader& r, bool& v ) { uint8_t b; r.raw( b ); v = b != 0; }
    template<class IO, class T> std::enable_if_t<std::is_arithmetic_v<T>> io( IO& s, T& v ) { s.raw( v ); }
    inline void io( Writer& w, std::string& v ) { w.raw( uint32_t( v.size() ) ); w.bytes.insert( w.bytes.end(), v.begin(), v.end() ); }
    inline void io( Reader& r, std::string& v )
    {
        uint32_t n; r.raw( n );
        if( size_t( r.end - r.at ) < n ) throw std::runtime_error( "graph plan: truncated" );
        v.assign( reinterpret_cast<const char*>( r.at ), n ); r.at += n;
    }
    template<class IO, class T, size_t N> void io( IO& s, std::array<T, N>& v ) { for( auto& x : v ) io( s, x ); }
    template<class T> void io( Writer& w, std::vector<T>& v ) { w.raw( uint32_t( v.size() ) ); for( auto& x : v ) io( w, x ); }
    template<class T> void io( Reader& r, std::vector<T>& v )
    {
        uint32_t n; r.raw( n );
        if( size_t( r.end - r.at ) < n ) throw std::runtime_error( "graph plan: truncated" ); // every item is a byte or more
        v.resize( n ); for( auto& x : v ) io( r, x );
    }
    template<class IO, class... T> void fields( IO& s, T&... v ) { ( io( s, v ), ... ); }
    template<class IO> void io( IO& s, Port& v ) { fields( s, v.id, v.channels ); }
    template<class IO> void io( IO& s, Param& v ) { fields( s, v.id, v.minimum, v.maximum, v.stepped, v.readonly ); }
    template<class IO> void io( IO& s, Node& v )
    {
        fields( s, v.id, v.host, v.group, v.retiring, v.audioInputs, v.audioOutputs, v.inputs, v.outputs, v.ringsOut, v.context, v.engine, v.bus,
                v.channel, v.engineInputs, v.engineOutputs, v.engineBuses, v.lane, v.groupable, v.late, v.params );
    }
    template<class IO> void io( IO& s, Endpoint& v ) { fields( s, v.node, v.port, v.channel ); }
    template<class IO> void io( IO& s, Route& v ) { fields( s, v.from, v.to, v.channels, v.gain, v.live ); }
    template<class IO> void io( IO& s, NoteEdge& v ) { fields( s, v.from, v.to, v.route, v.zones, v.part, v.draining ); }
    template<class IO> void io( IO& s, Mapping& v ) { fields( s, v.source, v.lane, v.target, v.param ); }
    template<class IO> void io( IO& s, ControlTarget& v ) { fields( s, v.target, v.param ); }
    template<class IO> void io( IO& s, ControlLane& v ) { fields( s, v.source, v.lane, v.targets ); }
    template<class IO> void io( IO& s, Tap& v ) { fields( s, v.from ); }
    template<class IO> void io( IO& s, Harmony& v ) { fields( s, v.nodes ); }
    template<class IO> void io( IO& s, Input& v )
    {
        fields( s, v.ramped, v.workerGroups, v.workerRest, v.maxFrames, v.inputChannels, v.outputChannels, v.layoutInputs, v.layoutOutputs, v.nodes,
                v.routes, v.notes, v.mappings, v.controls, v.taps, v.harmonies );
    }
    template<class IO> void io( IO& s, AudioRoute& v ) { fields( s, v.source, v.from, v.to, v.gain, v.live ); }
    template<class IO> void io( IO& s, Context& v ) { fields( s, v.node, v.channel, v.offset, v.channels ); }
    template<class IO> void io( IO& s, NoteSource& v ) { fields( s, v.step, v.edge, v.draining, v.peers, v.channel ); }
    template<class IO> void io( IO& s, LaneRoute& v ) { fields( s, v.lane, v.target, v.param, v.minimum, v.maximum, v.stepped, v.notes, v.channel, v.control ); }
    template<class IO> void io( IO& s, Fused& v ) { fields( s, v.source, v.from, v.to, v.gain, v.live, v.first ); }
    template<class IO> void io( IO& s, Link& v ) { fields( s, v.step, v.gain ); }
    template<class IO> void io( IO& s, Step& v )
    {
        fields( s, v.node, v.shared, v.audioInputs, v.audioOutputs, v.ringOut, v.contexts, v.notes, v.harmony, v.routes, v.lanesIn, v.lane, v.inProcess,
                v.late, v.mayRest, v.fused, v.sources, v.next );
    }
    template<class IO> void io( IO& s, PlanTap& v ) { fields( s, v.tap, v.step ); }
    template<class IO> void io( IO& s, ControlAt& v ) { fields( s, v.lane, v.target ); }
    template<class IO> void io( IO& s, Output& v ) { fields( s, v.error, v.message, v.costs, v.steps, v.waves, v.grouped, v.outputs, v.taps, v.controls, v.lanes ); }

    template<class T> std::vector<uint8_t> encode( const T& value ) { Writer w; io( w, const_cast<T&>( value ) ); return std::move( w.bytes ); }
    template<class T> T decode( const uint8_t* data, size_t size )
    {
        Reader r{ data, data + size }; T value; io( r, value );
        if( r.at != r.end ) throw std::runtime_error( "graph plan: trailing bytes" );
        return value;
    }
}
