// SPDX-License-Identifier: AGPL-3.0-or-later
#include "oscairn/session.h"
#include "oscairn/controller_input.h"
#include "oscairn/sound_context.h"

#include "oscairn/library.h"
#include "oscairn/midi_input.h"
#include "sheredom/json.h"
#include "JsonInput.h"

#include <atomic> // DIAG
#include <thread> // DIAG
#include <chrono> // DIAG
#include <algorithm>
#include <bit>
#include <chrono>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <fstream>
#include <optional>
#include <ctime>
#include <iterator>
#include <cmath>
#include <stdexcept>

extern std::atomic<const char*> oscairn_diag_phase; // DIAG #23: temporary
namespace oscairn
{
    thread_local std::timed_mutex* LoadWindow::gate=nullptr;
    thread_local int LoadWindow::open_=0;
    LoadWindow::LoadWindow(){if(gate && !open_++)gate->unlock();}
    LoadWindow::~LoadWindow(){if(gate && !--open_)gate->lock();}

    namespace
    {
        // An audio wire leaving another output of the node than its main ones (a ports split's lane, a
        // wire drawn in Routing): such a node never shares its instance, as when a Performance opens,
        // so a port of one instance is a lane or a sound's bus, never both.
        bool offMain( const std::vector<Wire>& wires, NodeId node, const PluginHost& host )
        {
            const auto main = host.mainAudioPorts(false);
            return std::any_of(wires.begin(), wires.end(), [&](const Wire& w) { return w.kind == WireKind::Audio && w.from == node && std::find(main.begin(), main.end(), w.fromPort) == main.end(); });
        }
    }

    Session::Session( double sampleRate, uint32_t maxFrames, Lv2BufferLimits lv2Buffers, AudioLayout audio )
        : sampleRate_( sampleRate ), maxFrames_( maxFrames ), graph_( sampleRate, maxFrames, ProcessingMode::Realtime, lv2Buffers, std::move(audio) ), transport_( sampleRate ), recorder_( sampleRate, maxFrames )
    {
        if( !std::isfinite( sampleRate ) || sampleRate <= 0 || maxFrames == 0 )
            throw std::invalid_argument( "session needs a positive sample rate and block size" );
        if( const char* guard = std::getenv( "OSCAIRN_LOAD_GUARD" ); guard && !std::strcmp( guard, "off" ) ) loadGuard_ = false;
        graph_.setAssets( &assets_ );
        graph_.setListener( &recorder_ );
        controllers_ = std::make_unique<ControllerInput>( *this );
        transport_.setPlaying( false );
        // The capture buffer setting the last engine chose, beside the other persistent settings
        // (issue #19): the rings are not armed here, the host arms what it plays; this only says
        // what capture.buffer answers and what a capture can read once set.
        const auto saved = dataHome() / "capture-buffer";
        double kept = 0; std::ifstream( saved ) >> kept;
        const auto choices = captureBufferChoices();
        if( std::find( choices.begin(), choices.end(), kept ) != choices.end() ) captureBuffer_ = kept;
        // The keep-tempo setting the last engine saved (issue #471), beside the other persistent settings.
        { std::ifstream in( dataHome() / "keep-tempo" ); int flag = 0; in >> flag; keepTempo_ = flag != 0; }
        baseline_ = std::make_shared<const Model>( model() );
        // RFC 0043: a library move or undo a crash cut short is finished or rolled back before anything reads the library.
        try { recoverVersionMoves(); } catch( const std::exception& e ) { std::fprintf( stderr, "oscairn: kept moves not settled: %s\n", e.what() ); }
    }

    Session::~Session()
    {
        { std::lock_guard lock( releaseMutex_ ); releaseStop_ = true; }
        releaseWake_.notify_one();
        if( releaser_.joinable() ) releaser_.join();
        graph_.setListener( nullptr ); if( budget_.cpu > 0 ) saveMeasurements(); armPressure( false );
    }

    // RFC 0021: an instrument whose plugin plays in this Performance already, on an instance it can
    // share that has room, plays a new sound of that instance instead of loading one.
    NodeId Session::add( const std::string& name, const std::string& path, const std::string& pluginId )
    {
        if( const auto source = sharingSource(path, pluginId) ) return shareInstrument(name, *source);
        return addInstance(name, path, pluginId);
    }

    // shortcut: an empty pluginId matches any plugin of the bundle at path (a bundle's first is the one loaded); compare with the bundle's first plugin if a shareable plugin ever comes in a bundle of several.
    std::optional<NodeId> Session::sharingSource( const std::string& path, const std::string& pluginId ) const
    {
        std::error_code e;
        if( !sharesParts() ) return std::nullopt; // RFC 0045: apart unless OSCAIRN_SHARING=memory
        for( const auto& [n, name] : nodes_ )
        {
            const auto host = graph_.node(n).host;
            const auto& d = host->descriptor();
            if( (!pluginId.empty() && d.id != pluginId) || (d.path != path && !std::filesystem::equivalent(d.path, path, e)) ) continue;
            if( const auto* c = dynamic_cast<const SoundContext*>(host.get()) ) { if( SoundContext::room(*c->engine()) ) return n; }
            else if( const auto engine = SoundContext::lead(host); engine && SoundContext::room(*engine) && !offMain(wires_, n, *host) ) return n;
        }
        return std::nullopt;
    }

    // The engine a node plays on: its own, or, for a plain instance that can share, a new one with
    // the node as its first node on channel 1 and the main output, where it plays already, so its
    // wires stay. None where it cannot share.
    std::shared_ptr<SoundContext::Engine> Session::lead( NodeId node )
    {
        const auto host = graph_.node(node).host;
        if( const auto* c = dynamic_cast<const SoundContext*>(host.get()) ) return c->engine();
        auto engine = SoundContext::lead(host);
        if( !engine || offMain(wires_, node, *host) ) return nullptr;
        if( const auto l = loaded_.find(node); l != loaded_.end() ) engine->build = l->second.build;
        graph_.share(node, std::make_shared<SoundContext>(engine, 0, 0, std::nullopt)); // its sound as its channel 1 selects it
        loaded_.erase(node); // no longer an instance another Performance may take over
        staged_ = true;
        return engine;
    }

    // With a budget (RFC 0025), a plugin that would take the Performance past it is refused and
    // unloaded again; what this process grew by while an in-process plugin loaded is its memory.
    NodeId Session::addInstance( const std::string& name, const std::string& path, const std::string& pluginId )
    {
        if( !name.empty() && std::any_of(nodes_.begin(),nodes_.end(),[&](const auto& n){ return n.second == name; }) )
            throw std::invalid_argument( "duplicate node name: " + name );
        const auto before = budget_.cpu > 0 ? residentBytes() : 0;
        const auto id = graph_.add( path, pluginId, memoryRoom() ); // one declaring more than is left is refused before it activates
        nodes_.emplace( id, name );
        if( budget_.cpu > 0 )
        {
            if( const auto after = residentBytes(); after > before ) loadedBytes_[id] = after - before;
            if( const auto e = estimate(); !e.fits || e.uncertain ) // uncertain figures open a Performance, never add past the budget
            {
                const auto plugin = graph_.host(id).descriptor().name;
                dropNode(id);
                throw std::invalid_argument( "adding " + (name.empty() ? plugin : name) + ": the Performance " + tooMuch(e) );
            }
            evictOpportunistic(); // committed memory grew
        }
        for( const auto& p : graph_.host(id).parameters() ) observed_[{id,p.id}] = graph_.host(id).parameterValue(p.id);
        staged_ = true;
        return id;
    }

    NodeId Session::addEffectContext(const std::string& name,NodeId source)
    {
        if( !name.empty() && std::any_of(nodes_.begin(),nodes_.end(),[&](const auto& n){ return n.second == name; }) )
            throw std::invalid_argument( "duplicate node name: " + name );
        // A context declaring more than the budget leaves is refused before it activates (RFC 0025).
        auto& engine = graph_.host(source);
        const auto room = memoryRoom();
        if( room ) engine.setMemoryRoom(room);
        NodeId id;
        try { id = graph_.addEffectContext(source); } catch(...) { if( room ) engine.setMemoryRoom(0); throw; }
        if( room ) engine.setMemoryRoom(0);
        nodes_.emplace( id, name );
        if( budget_.cpu > 0 )
            if( const auto e = estimate(); !e.fits || e.uncertain ) // uncertain figures open a Performance, never add past the budget
            {
                dropNode(id);
                throw std::invalid_argument( "adding " + (name.empty() ? graph_.host(source).descriptor().name : name) + ": the Performance " + tooMuch(e) );
            }
        for( const auto& p : graph_.host(id).parameters() ) observed_[{id,p.id}] = graph_.host(id).parameterValue(p.id);
        staged_ = true;
        return id;
    }

    // RFC 0021 slice 3: a part's instrument on an instance another part plays, with a sound, MIDI
    // channel and output bus of its own. A source playing alone becomes the engine's first node: its
    // sound on channel 1 and on the main output, where it plays already, so its wires stay. With no
    // room, another engine of the plugin's in this Performance that has some, else a new instance,
    // the first node of an engine of its own (the spill).
    NodeId Session::shareInstrument(const std::string& name,NodeId source)
    {
        if( !name.empty() && std::any_of(nodes_.begin(),nodes_.end(),[&](const auto& n){ return n.second == name; }) )
            throw std::invalid_argument( "duplicate node name: " + name );
        if( !hasNode(source) ) throw std::invalid_argument( "no node " + std::to_string(source) );
        auto first = [&](NodeId node) {
            if( !lead(node) )
                throw std::runtime_error( graph_.host(node).descriptor().name + " cannot share its instance: it needs native sound contexts, an output bus parameter, sounds saved on their own and one sound on every channel" );
        };
        first(source);
        const auto& plugin = graph_.host(source).descriptor();
        auto engine = dynamic_cast<const SoundContext&>(graph_.host(source)).engine();
        if( !SoundContext::room(*engine) )
        {
            engine = nullptr;
            for( const auto& [n, x] : nodes_ )
                if( const auto* c = dynamic_cast<const SoundContext*>(&graph_.host(n)); c && !leaving_.count(n) && c->descriptor().id == plugin.id && c->descriptor().path == plugin.path && SoundContext::room(*c->engine()) )
                    { engine = c->engine(); break; }
        }
        if( !engine ) { const auto id = addInstance(name, plugin.path, plugin.id); first(id); return id; }
        uint16_t channel = 0; while( engine->channels >> channel & 1 ) ++channel;
        uint32_t bus = 0; while( engine->buses >> bus & 1 ) ++bus;
        const auto room = memoryRoom(); // RFC 0025: its sound may take what the budget leaves
        if( room ) engine->host->setMemoryRoom(room);
        uint32_t sound;
        try { sound = engine->host->prepareSound(name.empty() ? plugin.name : name, {{engine->busParameter, double(bus)}}); } catch(...) { if( room ) engine->host->setMemoryRoom(0); throw; }
        if( room ) engine->host->setMemoryRoom(0);
        std::shared_ptr<SoundContext> context;
        try { context = std::make_shared<SoundContext>(engine, channel, bus, sound); } catch(...) { engine->host->discardSound(sound); throw; }
        const auto id = graph_.add(context);
        nodes_.emplace( id, name );
        for( const auto& p : context->parameters() ) observed_[{id,p.id}] = context->parameterValue(p.id);
        staged_ = true;
        return id;
    }

    NodeId Session::nodeId( const std::string& name ) const
    {
        const auto it = std::find_if(nodes_.begin(),nodes_.end(),[&](const auto& n){ return !name.empty() && n.second == name; });
        if( it == nodes_.end() )
            throw std::invalid_argument( "no node " + name );
        return it->first;
    }

    bool Session::hasParameter( NodeId node, uint32_t param ) const
    {
        if( !graph_.contains( node ) )
            return false;
        const auto& all = graph_.host( node ).parameters();
        return std::any_of( all.begin(), all.end(), [param]( const auto& p ) { return p.id == param; } );
    }

    const kick::clap::Parameter& Session::findParameter( NodeId node, uint32_t param ) const
    {
        if( !graph_.contains( node ) )
            throw std::invalid_argument( "no node " + std::to_string( node ) );
        for( const auto& p : graph_.host( node ).parameters() )
            if( p.id == param )
                return p;
        throw std::invalid_argument( "no parameter " + std::to_string( param ) + " on node " + std::to_string( node ) );
    }

    Control::ParamInfo Session::describe( const kick::clap::Parameter& p )
    {
        return { p.id, p.name, p.minimum, p.maximum, p.defaultValue, ( p.flags & CLAP_PARAM_IS_STEPPED ) != 0, p.flags, p.module, p.widget, p.priority, p.rangeHigh, p.group, p.role, p.view, p.field, p.index, p.algorithms, p.seconds };
    }

    std::vector<Control::ParamInfo> Session::parameters( NodeId node ) const
    {
        if( !graph_.contains( node ) )
            throw std::invalid_argument( "no node " + std::to_string( node ) );
        std::vector<ParamInfo> result;
        for( const auto& p : graph_.host( node ).parameters() )
            result.push_back( describe( p ) );
        return result;
    }

    Control::ParamInfo Session::parameterInfo( NodeId node, uint32_t param ) const
    {
        return describe( findParameter( node, param ) );
    }

    double Session::parameter( NodeId node, uint32_t param ) const
    {
        findParameter( node, param );
        if( const auto it = pending_.find({node,param}); it != pending_.end() )
            for( auto command = it->second.rbegin(); command != it->second.rend(); ++command )
                if( command->kind == ChangeKind::Value ) return command->value;
        return graph_.host( node ).parameterValue( param );
    }

    std::string Session::parameterText( NodeId node, uint32_t param, double value ) const
    {
        findParameter( node, param );
        if( !std::isfinite( value ) )
            throw std::invalid_argument( "parameter value must be finite" );
        return graph_.host( node ).parameterText( param, value );
    }

    bool Session::applyParameter( NodeId node, uint32_t param, double value, double* applied, bool bounded )
    {
        const auto& p = findParameter( node, param );
        if( !std::isfinite( value ) || ( p.flags & CLAP_PARAM_IS_READONLY ) != 0 )
            throw std::invalid_argument( "parameter value must be finite and parameter writable" );
        value = std::clamp(value,p.minimum,p.maximum);
        if( p.flags & CLAP_PARAM_IS_STEPPED ) value = std::trunc(value);
        if( applied ) *applied = value;
        return queue(node,param,ChangeKind::Value,value,bounded);
    }

    void Session::setTempo( double bpm )
    {
        if( !std::isfinite( bpm ) || bpm < 1.0 || bpm > 1000.0 )
            throw std::invalid_argument( "tempo must be between 1 and 1000 BPM" );
        publishRamp( 0, 0, Transport::TempoCurve::Linear ); // an instant change: no ramp waits for it
        tempo_.store( bpm );
    }

    void Session::rampTempo( double bpm, double length, Transport::TempoCurve curve )
    {
        if( !std::isfinite( bpm ) || bpm < 1.0 || bpm > 1000.0 )
            throw std::invalid_argument( "tempo must be between 1 and 1000 BPM" );
        if( !std::isfinite( length ) || length == 0.0 )
            throw std::invalid_argument( "a tempo ramp needs a length of seconds or beats" );
        publishRamp( bpm, length, curve ); // whole before the tempo it is for
        tempo_.store( bpm );
    }

    // A seqlock with one writer, the control thread: odd while the fields change, so the audio
    // thread never takes a target with another request's length or curve.
    void Session::publishRamp( double target, double length, Transport::TempoCurve curve ) noexcept
    {
        const auto seq = rampSeq_.load( std::memory_order_relaxed );
        rampSeq_.store( seq + 1, std::memory_order_relaxed );
        std::atomic_thread_fence( std::memory_order_release );
        rampTarget_.store( target, std::memory_order_relaxed );
        rampLength_.store( length, std::memory_order_relaxed );
        rampCurve_.store( (int)curve, std::memory_order_relaxed );
        rampSeq_.store( seq + 2, std::memory_order_release );
    }

    Control::TransportState Session::transportState() const
    {
        return { statusPlaying_.load(), statusTempo_.load(), statusBeat_.load(), clockOutputs_ };
    }

    bool Session::note( bool on, int key, double velocity, int channel, const std::string& input )
    {
        if( key < 0 || key > 127 || channel < 0 || channel > 15 || !std::isfinite( velocity ) || velocity < 0 || velocity > 1 )
            throw std::invalid_argument( "invalid note key, channel or velocity" );
        on = on && velocity > 0;
        uint8_t source = builtInSource;
        if( !input.empty() )
        {
            const auto& inputs = hostStatus_.midiInputs;
            const auto it = std::find_if( inputs.begin(), inputs.end(), [&]( const MidiEndpoint& e ) { return e.name == input; } );
            if( it != inputs.end() ) source = it->source;
            else if( on ) throw std::invalid_argument( "no MIDI input named " + input );
            else source = untaggedSource; // gone since its note on: the release reaches every zone
        }
        return enqueue( kick::clap::Event::note( on, key, velocity, 0, channel ), source );
    }

    bool Session::controller( int controller, int value, int channel, const std::string& input )
    {
        if( controller < 0 || controller > 119 || value < 0 || value > 127 || channel < 0 || channel > 15 )
            throw std::invalid_argument( "invalid controller, value or channel" );
        uint8_t source = builtInSource;
        if( !input.empty() )
        {
            const auto& inputs = hostStatus_.midiInputs;
            const auto it = std::find_if( inputs.begin(), inputs.end(), [&]( const MidiEndpoint& e ) { return e.name == input; } );
            if( it == inputs.end() ) throw std::invalid_argument( "no MIDI input named " + input );
            source = it->source;
        }
        return enqueue( kick::clap::Event::midi( uint8_t( 0xb0 | channel ), uint8_t( controller ), uint8_t( value ) ), source );
    }

    bool Session::pitchBend( int value, int channel )
    {
        if( value < 0 || value > 16383 || channel < 0 || channel > 15 ) throw std::invalid_argument( "invalid pitch bend or channel" );
        return enqueue( kick::clap::Event::midi( uint8_t( 0xe0 | channel ), uint8_t( value & 0x7f ), uint8_t( value >> 7 ) ), builtInSource );
    }

    bool Session::channelPressure( int value, int channel )
    {
        if( value < 0 || value > 127 || channel < 0 || channel > 15 ) throw std::invalid_argument( "invalid pressure or channel" );
        return enqueue( kick::clap::Event::midi( uint8_t( 0xd0 | channel ), uint8_t( value ), 0 ), builtInSource );
    }

    // Channel aftertouch made of key pressure (a source's 0xA0, or the pressure expression midiToClap makes of it): a key's pressure
    // becomes its channel's, the highest of that channel's keys', sent only when that changes. A note's end clears its key.
    // shortcut: one table across sources and ports, and a key released while pressed leaves the channel's value until the next pressure; per source if two poly keyboards share a channel.
    bool Session::foldPressure( kick::clap::Event& event ) noexcept
    {
        const auto* h = event.header();
        if( h->space_id != CLAP_CORE_EVENT_SPACE_ID ) return true;
        int port = 0, channel = -1, key = -1, value = 0;
        if( h->type == CLAP_EVENT_NOTE_EXPRESSION )
        {
            const auto& x = *reinterpret_cast<const clap_event_note_expression_t*>( h );
            if( x.expression_id != CLAP_NOTE_EXPRESSION_PRESSURE || x.key < 0 ) return true;
            port = x.port_index; channel = x.channel; key = x.key; value = int( std::lround( std::clamp( x.value, 0.0, 1.0 ) * 127 ) );
        }
        else if( h->type == CLAP_EVENT_MIDI )
        {
            const auto& m = *reinterpret_cast<const clap_event_midi_t*>( h );
            const int kind = m.data[0] & 0xf0;
            if( kind == 0x80 || ( kind == 0x90 && m.data[2] == 0 ) ) { keyPressure_[m.data[0] & 15][m.data[1] & 127] = 0; return true; }
            if( kind != 0xa0 ) return true;
            port = m.port_index; channel = m.data[0] & 15; key = m.data[1] & 127; value = m.data[2] & 127;
        }
        else if( h->type == CLAP_EVENT_NOTE_OFF || h->type == CLAP_EVENT_NOTE_CHOKE )
        {
            const auto& n = *reinterpret_cast<const clap_event_note_t*>( h );
            if( n.channel >= 0 && n.channel < 16 && n.key >= 0 && n.key < 128 ) keyPressure_[size_t( n.channel )][size_t( n.key )] = 0;
            return true;
        }
        else return true;
        if( channel < 0 || channel > 15 || key > 127 ) return true;
        auto& keys = keyPressure_[size_t( channel )];
        keys[size_t( key )] = uint8_t( value );
        const uint8_t top = *std::max_element( keys.begin(), keys.end() );
        if( top == pressureSent_[size_t( channel )] ) return false;
        pressureSent_[size_t( channel )] = top;
        const uint8_t bytes[2]{ uint8_t( 0xd0 | channel ), top };
        return midiToClap( bytes, 2, h->time, event, int16_t( port ) );
    }

    bool Session::enqueue( const kick::clap::Event& event, uint8_t source )
    {
        const std::lock_guard lock( enqueueLock_ ); // one producer at a time: the UI, the protocol, a panel's pedal
        const auto head = noteHead_.load( std::memory_order_relaxed );
        if( head - noteTail_.load( std::memory_order_acquire ) == notes_.size() )
        {
            droppedNotes_.fetch_add( 1 );
            panic_.store( true, std::memory_order_release );
            return false;
        }
        notes_[head % notes_.size()] = event;
        noteSources_[head % notes_.size()] = source;
        noteHead_.store( head + 1, std::memory_order_release );
        return true;
    }

    // Audio thread: a note entering the graph from a source, on or off in that source's keys.
    void Session::holdKeys( const kick::clap::Event& event, uint8_t source ) noexcept
    {
        if( source >= maxSources && source != untaggedSource ) return;
        const auto* h = event.header();
        if( h->space_id != CLAP_CORE_EVENT_SPACE_ID ) return;
        int key = -1;
        bool on = false;
        if( ( h->type == CLAP_EVENT_NOTE_ON || h->type == CLAP_EVENT_NOTE_OFF || h->type == CLAP_EVENT_NOTE_CHOKE ) && h->size == sizeof( clap_event_note_t ) )
            { key = reinterpret_cast<const clap_event_note_t*>( h )->key; on = h->type == CLAP_EVENT_NOTE_ON; }
        else if( h->type == CLAP_EVENT_MIDI && h->size == sizeof( clap_event_midi_t ) )
        {
            const auto& m = *reinterpret_cast<const clap_event_midi_t*>( h );
            const auto kind = m.data[0] & 0xf0;
            if( kind != 0x90 && kind != 0x80 ) return;
            key = m.data[1]; on = kind == 0x90 && m.data[2] > 0;
        }
        if( key < 0 || key > 127 ) return;
        const auto bit = uint64_t( 1 ) << ( key & 63 );
        if( source == untaggedSource ) // a release reaching every zone (its input gone) lets go of the key on every source
        {
            if( !on ) for( size_t s = 0; s < maxSources; ++s ) heldKeys_[s * 2 + size_t( key >> 6 )].fetch_and( ~bit, std::memory_order_relaxed );
            return;
        }
        auto& word = heldKeys_[size_t( source ) * 2 + size_t( key >> 6 )];
        if( on ) word.fetch_or( bit, std::memory_order_relaxed );
        else word.fetch_and( ~bit, std::memory_order_relaxed );
    }

    void Session::setPadMap( const PadMap& map )
    {
        if( !map.valid() ) throw std::invalid_argument( "invalid pad map" );
        padMap_ = map; // held pads keep the notes they started
    }

    bool Session::pad( uint32_t index, bool on, double velocity, int channel )
    {
        if( index >= PadMap::pads || channel < 0 || channel > 15 || !std::isfinite( velocity ) || velocity < 0 || velocity > 1 )
            throw std::invalid_argument( "invalid pad, channel or velocity" );
        auto& held = heldPads_[index];
        bool ok = true;
        if( held.key >= 0 ) { ok = note( false, held.key, 0, held.channel ); held.key = -1; } // a release, or a press without one
        if( !on ) return ok;
        const auto& a = padMap_.assignments[padMap_.bank][index];
        held = { a.note, int8_t( a.channel >= 0 ? a.channel : channel ), a.pressure };
        return note( true, a.note, a.velocity > 0 ? a.velocity : velocity, held.channel ) && ok;
    }

    bool Session::padPressure( uint32_t index, double pressure )
    {
        if( index >= PadMap::pads || !std::isfinite( pressure ) || pressure < 0 || pressure > 1 ) throw std::invalid_argument( "invalid pad or pressure" );
        const auto& held = heldPads_[index];
        if( held.key < 0 || held.pressure == PadAssignment::Pressure::None ) return true;
        const auto value = uint8_t( std::lround( pressure * 127 ) );
        return enqueue( held.pressure == PadAssignment::Pressure::Poly ? kick::clap::Event::midi( 0xa0 | held.channel, uint8_t( held.key ), value )
                                                                        : kick::clap::Event::midi( 0xd0 | held.channel, value, 0 ) );
    }

    Control::GraphState Session::graphState() const
    {
        std::set<NodeId> ringing;
        std::set_difference(disabled_.begin(), disabled_.end(), rungOut_.begin(), rungOut_.end(), std::inserter(ringing, ringing.end()));
        auto topology = graph_.describe();
        if(!leaving_.empty())
        {
            // The last Performance's plugins ringing out are not part of this one (RFC 0021).
            auto gone = [&](NodeId n) { return leaving_.count(n) != 0; };
            std::erase_if(topology.nodes, [&](const auto& n) { return gone(n.id); });
            std::erase_if(topology.notes, [&](const auto& e) { return gone(e.first) || gone(e.second); });
            std::erase_if(topology.noteZones, [&](const auto& e) { return gone(e.first.first) || gone(e.first.second); });
            std::erase_if(topology.draining, [&](const auto& e) { return gone(e.first) || gone(e.second); });
            std::erase_if(topology.audioRoutes, [&](const auto& r) { return gone(r.from.node) || gone(r.to.node); });
        }
        std::map<NodeId,uint64_t> revisions;
        for(const auto& n : topology.nodes)
        {
            const auto host = graph_.node(n.id).host; auto& known = infoRevisions_[n.id];
            if(known.host.owner_before(host) || host.owner_before(known.host) || known.seen != host->parameterRevision())
                known = {host, host->parameterRevision(), nextInfoRevision()};
            revisions[n.id] = known.revision;
        }
        std::erase_if(infoRevisions_, [&](const auto& k) { return !revisions.count(k.first); });
        std::map<NodeId,GraphState::Shared> shared;
        for(const auto& n : topology.nodes)
            if(const auto* c = dynamic_cast<const SoundContext*>(&graph_.host(n.id))) shared[n.id] = {graph_.effectSource(n.id, leaving_), c->channel(), c->bus()};
        return {topology,nodes_,revision_,staged_,parts_,wires_,scenes_,untouched_,scene_,macros_,disabled_,ringing,masterLevel_,masterPan_,roles_,std::move(revisions),std::move(shared)};
    }

    // Revisions are given only up to a reservation kept in the data folder, so the next engine
    // starts past every one this one gave, even if the clock has gone back since.
    uint64_t Session::nextInfoRevision() const
    {
        if(infoRevision_ >= infoReserved_)
        {
            const auto file = dataHome() / "parameter-revision";
            uint64_t saved = 0;
            std::ifstream(file) >> saved;
            const auto clock = uint64_t(std::chrono::duration_cast<std::chrono::microseconds>(std::chrono::system_clock::now().time_since_epoch()).count());
            infoRevision_ = std::max({infoRevision_, saved, clock});
            infoReserved_ = infoRevision_ + (uint64_t(1) << 24);
            try { writeAtomically(file, std::to_string(infoReserved_) + "\n"); }
            catch(const std::exception& e) { std::fprintf(stderr, "oscairn: parameter revisions counted from the clock alone: %s\n", e.what()); }
        }
        return ++infoRevision_;
    }

    void Session::saveState(NodeId node,const std::string& directory)
    {
        auto& host=graph_.host(node);
        service();
        for(const auto& [address,commands]:pending_)if(address.first==node && !commands.empty())
            throw std::runtime_error("Parameter edits are still pending; retry state export after processing");
        host.saveState(directory);
    }

    Control::Sounds Session::sounds(NodeId node) const
    {
        const auto& host=graph_.host(node);Sounds result{host.soundContextCapacity(),{},host.soundContextMode()};
        for(const auto& c:host.soundContexts())result.contexts.push_back({c.id,c.name,c.selected_channels,c.active_voices,c.idle});
        return result;
    }

    Control::SessionStatus Session::sessionStatus() const
    {
        auto result = hostStatus_;
        result.graphEventDrops=graph_.eventDrops();
        if(result.sampleRate == 0) result.sampleRate = sampleRate_;
        if(result.bufferSize == 0) result.bufferSize = maxFrames_;
        for(const auto& [node,name] : nodes_)
        {
            const auto& host = graph_.host(node);
            const auto st = host.statistics();
            result.deadlineMisses += st.deadlineMisses; result.lateBlocks += st.lateBlocks; result.silentBlocks += st.silentBlocks;
            if(auto why = host.failure(); !why.empty()) result.failures.push_back({node, name, std::move(why)});
            // The output guard: a plugin whose every block for a quarter second was not heard has failed, though it plays on.
            else if(const auto g = graph_.outputGuard(node); double(g.inARow) * maxFrames_ >= .25 * sampleRate_)
                result.failures.push_back({node, name, "Plugin output out of range: " + std::to_string(g.inARow) + " blocks in a row not finite or past +120 dBFS, silenced"});
            result.badOutputBlocks += graph_.outputGuard(node).blocks;
            if(const auto cpu = host.cpuSeconds(); cpu > 0)
            {
                // Since it was loaded, or taken over by this Performance (RFC 0045's resident instances).
                const auto base = reusedBase_.count(&host) ? reusedBase_.at(&host) : kick::clap::Statistics{};
                result.workers.push_back({node, name, cpu, host.residentBytes(), st.lastMicroseconds, st.maximumMicroseconds, st.allowanceMicroseconds,
                                          st.lateBlocks - std::min(base.lateBlocks, st.lateBlocks), st.silentBlocks - std::min(base.silentBlocks, st.silentBlocks)});
            }
        }
        result.notices.insert(result.notices.end(), notices_.begin(), notices_.end()); // the host's (the audio device's) first
        result.refusedLoads = refusedLoads_; result.refusal = refusal_; result.ringOut = ringOut_;
        // RFC 0043: a plugin played at two or more versions at once, each a library of its own (a stand-in plays nothing).
        {
            std::map<std::pair<std::string, std::string>, std::set<std::string, decltype(&assets::older)>> played;
            for(const auto& [node, name] : nodes_)
                if(const auto& h = graph_.host(node); h.failure().empty())
                    played.try_emplace({std::filesystem::path(h.descriptor().path).extension() == ".lv2" ? "lv2" : "clap", h.descriptor().id}, &assets::older).first->second.insert(h.descriptor().version);
            for(const auto& [plugin, versions] : played)
                if(versions.size() > 1) result.mixedVersions.push_back({plugin.first, plugin.second, {versions.begin(), versions.end()}});
        }
        for( size_t source = 0; source < maxSources; ++source )
        {
            Control::SessionStatus::HeldNotes held{ uint8_t( source ), {} };
            for( size_t w = 0; w < 2; ++w )
                for( auto bits = heldKeys_[source * 2 + w].load( std::memory_order_relaxed ); bits; bits &= bits - 1 )
                    held.keys.push_back( uint8_t( w * 64 + size_t( std::countr_zero( bits ) ) ) );
            if( !held.keys.empty() ) result.heldNotes.push_back( std::move( held ) );
        }
        return result;
    }

    Control::Timing Session::engineTiming(bool reset)
    {
        Timing t{callbackTiming_.read(), latenessTiming_.read(), {}};
        // Each worker once, under the first node rendering through it, with the parts of every node that does.
        std::vector<std::pair<PluginHost*, std::vector<NodeId>>> workers;
        for(const auto& [node,name] : nodes_)
            for(auto* w : graph_.host(node).workers())
            {
                auto at = std::find_if(workers.begin(), workers.end(), [&](const auto& x) { return x.first == w; });
                if(at == workers.end()) at = workers.insert(workers.end(), {w, {}});
                at->second.push_back(node);
            }
        for(const auto& [host, served] : workers)
        {
            auto* r = host->workerTiming();
            // The counts from the last reset (from the call, not the next block as the histograms).
            const auto st = host->statistics();
            const auto base = timingBase_.count(host) ? timingBase_[host] : kick::clap::Statistics{};
            auto since = [](uint64_t now, uint64_t then) { return now - std::min(then, now); };
            t.workers.push_back({served.front(), nodes_.at(served.front()), r->roundTrip.read(), st.allowanceMicroseconds, since(st.lateBlocks, base.lateBlocks), since(st.silentBlocks, base.silentBlocks),
                                 r->collect.read(), r->wake.read(), r->run.read(), since(st.busyBlocks, base.busyBlocks), since(st.missPanics, base.missPanics),
                                 since(st.minorFaults, base.minorFaults), since(st.majorFaults, base.majorFaults), r->cpu.read(), since(st.involuntarySwitches, base.involuntarySwitches), {}});
            for(const auto& p : parts_)
                if(const auto in = nodesOf(p); std::any_of(served.begin(), served.end(), [&](NodeId n) { return in.count(n); })) t.workers.back().parts.push_back(p.name);
            auto& guard = t.workers.back().guard;
            // A shared instance's guard is the instance's, for all its parts: counted once, not per sound.
            std::set<const PluginHost*> instances;
            for(const auto n : served)
            {
                const auto* sound = dynamic_cast<const SoundContext*>(&graph_.host(n));
                if(sound && !instances.insert(sound->engine()->host.get()).second) continue;
                const auto c = graph_.noteCost(n, true);
                guard.limit = std::max(guard.limit, c.laneLimit); guard.took = std::max(guard.took, c.laneTook);
                guard.faded += c.stolen; guard.fadedForTotal += c.stolenForDevice; guard.choked += c.hardChokes; guard.fadedForLoss += c.stolenForLoss; guard.lost += c.lostBlocks; guard.fadedForDeadline += c.stolenForDeadline; guard.unfit += c.unfitBlocks; guard.importanceMismatch += c.importanceMismatch; guard.heldOff += c.heldOff;
            }
            t.workers.back().called = since(st.calledBlocks, base.calledBlocks); t.workers.back().rested = since(st.restedBlocks, base.restedBlocks); t.workers.back().asleep = host->asleep();
            t.workers.back().controlSilences = since(st.controlSilences, base.controlSilences);
            {
                const auto e = host->inputEvents(reset);
                t.workers.back().events = since(e.total, eventsBase_.count(host) ? eventsBase_[host] : 0); t.workers.back().mostEvents = e.largest;
                if(reset) eventsBase_[host] = e.total;
            }
            if(reset) { r->reset(); timingBase_[host] = st; }
        }
        // A worker gone may leave its address to a new one: its counts go with it.
        std::erase_if(eventsBase_, [&](const auto& b) { return std::none_of(workers.begin(), workers.end(), [&](const auto& w) { return w.first == b.first; }); });
        std::erase_if(timingBase_, [&](const auto& b) { return std::none_of(workers.begin(), workers.end(), [&](const auto& w) { return w.first == b.first; }); });
        if(reset) { callbackTiming_.reset(); latenessTiming_.reset(); }
        // Each instance once: a node's workers (its own, its prepared instances, its shared engine's), else the node's
        // host (a shared engine's in the engine's process), with the layout's nodes, parts and worker (control.h).
        std::map<const PluginHost*, size_t> seen;
        std::map<const void*, std::string> lanes;
        auto instance = [&](PluginHost& h, bool inUse, double idle) -> Timing::Instance& {
            const auto [at, fresh] = seen.emplace(&h, t.instances.size());
            if(fresh)
            {
                std::string worker = "engine";
                if(h.inWorker()) { auto& w = lanes[h.lane()]; if(w.empty()) w = "w" + std::to_string(lanes.size()); worker = w; }
                t.instances.push_back({h.descriptor().id, h.residentBytes(), inUse, idle, {}, {}, worker});
            }
            return t.instances[at->second];
        };
        std::set<NodeId> playing(leaving_); for(const auto& [node, name] : nodes_) playing.insert(node);
        for(const auto node : playing)
            if(graph_.contains(node))
            {
                auto* h = &graph_.host(node);
                if(const auto* c = dynamic_cast<const SoundContext*>(h)) h = c->engine()->host.get();
                auto w = h->workers();
                if(w.empty()) w = {h};
                for(auto* x : w)
                {
                    auto& i = instance(*x, true, 0);
                    const auto name = nodes_.find(node);
                    if(name == nodes_.end()) continue; // ringing out: not the open Performance's
                    i.nodes.push_back(name->second.empty() ? h->descriptor().name : name->second);
                    for(const auto& p : parts_)
                        if(nodesOf(p).count(node) && std::find(i.parts.begin(), i.parts.end(), p.name) == i.parts.end()) i.parts.push_back(p.name);
                }
            }
        const auto now = std::chrono::steady_clock::now();
        for(const auto& w : warm_) instance(*w.host, false, std::chrono::duration<double>(now - w.idle).count());
        if(const char* cores = std::getenv("OSCAIRN_AUDIO_THREAD_CORES")) t.cores = cores;
        t.open = lastOpen_;
        t.open.callbackRead = phaseMaxNs_[0].load(std::memory_order_relaxed) / 1e3; t.open.callbackPublish = phaseMaxNs_[1].load(std::memory_order_relaxed) / 1e3; t.open.callbackAfter = phaseMaxNs_[2].load(std::memory_order_relaxed) / 1e3;
        return t;
    }

    void Session::blockTimes(int64_t start, int64_t end, int64_t period) noexcept
    {
        callbackTiming_.record(end - start, start);
        if(const auto phase = openPhase_.load(std::memory_order_acquire); phase >= 1 && phase <= 3)
        {
            auto& most = phaseMaxNs_[phase - 1];
            if(end - start > most.load(std::memory_order_relaxed)) most.store(end - start, std::memory_order_relaxed);
            if(phase == 3 && ++afterBlocks_ >= BlockTiming::warmupBlocks) { uint32_t was = 3; openPhase_.compare_exchange_strong(was, 0, std::memory_order_acq_rel); }
            else if(phase != 3) afterBlocks_ = 0;
        }
        if(audioStarted_.load(std::memory_order_acquire)) { audioStarted_.store(false, std::memory_order_relaxed); lastStart_ = 0; }
        if(lastStart_) latenessTiming_.record(start - (lastStart_ + period), start);
        lastStart_ = start;
    }

    void Session::replace(NodeId node,const std::string& path,const std::string& pluginId,const std::string& preset)
    {
        if(staged_)throw std::invalid_argument("Finish pending graph edits before replacing a plugin");
        if(!graph_.contains(node))throw std::invalid_argument("Unknown node");
        if(path.empty() || pluginId.empty())throw std::invalid_argument("Plugin replacement requires an installation path and stable plugin ID");
        // Wires move to the new plugin's ports in the same roles; any that no longer fit stay,
        // unconnected (RFC 0011), so the replacement is never refused for its wiring.
        const auto& old=graph_.host(node);
        const auto inputs=old.inputPorts(),outputs=old.outputPorts();
        auto mains=[&](bool input){try{return old.mainAudioPorts(input);}catch(const std::exception&){return std::vector<uint32_t>{};}};
        const auto mainIn=mains(true),mainOut=mains(false);
        auto parts=parts_;auto wires=wires_;
        try{graph_.replace(node,path,pluginId,preset,[&]{remapPorts(node,inputs,outputs,mainIn,mainOut);compileWires();graph_.setMidiTaps(midiTaps(graph_,parts_,wires_));graph_.setHarmonies(harmonies(parts_,key_));});}
        catch(...){parts_.swap(parts);wires_.swap(wires);throw;}
        if(disabled_.count(node))graph_.setRetiring(node,true); // the new plugin is off too
        for(auto it=pending_.begin();it!=pending_.end();)
            if(it->first.first==node){commandCount_-=it->second.size();it=pending_.erase(it);}else ++it;
        std::erase_if(observed_,[&](const auto& entry){return entry.first.first==node;});
        outputDrops_.erase(node);parameterRevisions_.erase(node);valueRevisions_.erase(node);++revision_;publish(ChangeKind::Graph);
    }

    // Removes a node from the graph and the Session's records of it; its wires are the caller's.
    void Session::dropNode( NodeId node )
    {
        graph_.remove(node);
        nodes_.erase(node); roles_.erase(node);
        disabled_.erase(node); rungOut_.erase(node); loadedBytes_.erase(node);
        std::erase_if(untouched_, [&](const SceneParameter& at) { return at.node == node; });
        outputDrops_.erase(node); parameterRevisions_.erase(node); valueRevisions_.erase(node);
        for( auto it = pending_.begin(); it != pending_.end(); )
            if( it->first.first == node ) { commandCount_ -= it->second.size(); it = pending_.erase(it); }
            else ++it;
        std::erase_if(observed_,[&](const auto& entry){ return entry.first.first == node; });
    }

    void Session::commit()
    {
        // Only levels and mutes changed since the last commit: their live gains have them already.
        // A control driven by a lane follows the tree as it is now (RFC 0011's flattening).
        const bool controls = stageControls();
        const bool live = std::exchange( liveEdit_, false ) && !staged_ && !controls, mute = std::exchange( liveMute_, false );
        if( !live ) graph_.commit(std::exchange(rampGains_, false));
        staged_ = false;
        syncModulation(); // after the plan, so a new plugin has it from its first block
        // Levels moved live reach clients as values (controls.changed), with no graph to read
        // again; a mute changes what the views show of the wires, so it is a graph change.
        if( !live || mute ) { ++revision_; publish(ChangeKind::Graph); }
        record(); // the edits up to a commit are one step
    }

    void Session::clearHistory()
    {
        undo_.clear(); redo_.clear(); mergeable_ = false;
        floor_ = saved_ = ++serial_;
        baseline_ = std::make_shared<const Model>(model());
    }

    void Session::publish( ChangeKind kind, NodeId node, uint32_t param, double value, bool plugin )
    {
        if( history_.size() == historyCapacity ) history_.pop_front();
        history_.push_back({++sequence_,kind,node,param,value,plugin});
    }

    Control::Changes Session::changesAfter( uint64_t sequence ) const
    {
        Changes result{sequence_,false,{}};
        result.lost = sequence > sequence_ || (!history_.empty() && sequence < history_.front().sequence - 1);
        for( const auto& change : history_ ) if( change.sequence > sequence ) result.events.push_back(change);
        return result;
    }

    bool Session::queue( NodeId node, uint32_t param, ChangeKind kind, double value, bool bounded )
    {
        const Address address{node,param};
        auto it = pending_.find(address);
        if( kind == ChangeKind::Value && it != pending_.end() && !it->second.empty() && it->second.back().kind == kind )
            it->second.back().value = value;
        else
        {
            if( bounded && commandCount_ >= commandCapacity ) return false;
            pending_[address].push_back({kind,value});
            ++commandCount_;
        }
        publish(kind,node,param,value);
        return true;
    }

    bool Session::parameterGesture( NodeId node, uint32_t param, bool begin )
    {
        if( findParameter(node,param).flags & CLAP_PARAM_IS_READONLY )
            throw std::invalid_argument("parameter is read-only");
        return queue(node,param,begin ? ChangeKind::GestureBegin : ChangeKind::GestureEnd,0);
    }

    void Session::setControllers( const std::vector<ControlGroup>& groups, const std::vector<ControllerPort>& ports )
    {
        if( groups.size() > 64 || ports.size() > 64 ) throw std::invalid_argument( "at most 64 control groups and 64 ports" );
        groups_ = groups; ports_ = ports;
        setHostControllers( hostGroups_, hostPorts_, hostIgnored_ );
    }
    void Session::setHostControllers( std::vector<ControlGroup> groups, std::vector<ControllerPort> ports, std::vector<std::string> ignored )
    {
        hostGroups_ = std::move( groups ); hostPorts_ = std::move( ports );
        auto allGroups = groups_; allGroups.insert( allGroups.end(), hostGroups_.begin(), hostGroups_.end() );
        auto allPorts = ports_; allPorts.insert( allPorts.end(), hostPorts_.begin(), hostPorts_.end() );
        std::vector<PartInput> heard;
        for( const auto& p : parts_ ) heard.push_back( inputFor( p, assignments_ ) );
        controllers_->set( std::move( allGroups ), std::move( allPorts ) );
        bool changed = false; // which controllers a Sound's assignment replaces follows the groups' functions
        for( size_t i = 0; i < parts_.size(); ++i ) changed = changed || !( inputFor( parts_[i], assignments_ ) == heard[i] );
        if( changed ) { buildParts(); syncWires(); }
        if( ignored != hostIgnored_ ) { hostIgnored_ = std::move( ignored ); applyIgnored(); }
    }
    void Session::setControlView( const ControlView& view ) { controllers_->view( view ); }
    Control::ControllerState Session::controllerState() const { return controllers_->state(); }
    Control::SurfaceView Session::controllerSurface() const { return controllers_->surface(); }
    Control::LiveValues Session::liveValues() const
    {
        LiveValues v;
        for( const auto& m : macros_ ) v.controls.push_back( {m.id, m.value} );
        for( const auto& p : parts_ ) v.parts.push_back( {p.id, p.level, p.mute, p.pan} );
        v.masterLevel = masterLevel_; v.masterPan = masterPan_;
        return v;
    }
    void Session::controllerMidi( uint8_t source, const uint8_t* bytes, size_t size ) noexcept { controllers_->midi( source, bytes, size ); }
    bool Session::controllerControl( const std::string& control, ControlInput input ) noexcept
    {
        if( control == "play" || control == "stop" ) // on the press, as the app's Play and Stop; a release plays nothing
        {
            const bool press = input.kind == ControlInput::Kind::Switch && input.value >= .5;
            if( press ) setPlaying( control == "play" );
            return press;
        }
        if( control == "record" ) // the press toggles a take (service() does it, on the control thread); a release does nothing
        {
            const bool press = input.kind == ControlInput::Kind::Switch && input.value >= .5;
            if( press ) recordPressed_.store( true, std::memory_order_release );
            return press;
        }
        return controllers_->control( control, input );
    }
    bool Session::controllerControl( const std::string& control, ControlInput input, const Navigation& navigation ) noexcept
    {
        if( control == "play" || control == "stop" || control == "record" ) return controllerControl( control, input );
        return controllers_->control( control, input, navigation );
    }
    void Session::setControllerWake( std::function<void()> wake ) { controllers_->setWake( std::move( wake ) ); }
    void Session::serviceControllers() { controllers_->service(); sendParameters(); }

    void Session::service()
    {
        oscairn_diag_phase="session:controllers_service";
        controllers_->service(); // first: what the controls played reaches the model before anything reads it
        oscairn_diag_phase="session:ifstopped_.exchangef";
        if( stopped_.exchange( false, std::memory_order_acquire ) ) stopNoteEffects();
        oscairn_diag_phase="session:ifrecordPressed_.excha";
        if( recordPressed_.exchange( false, std::memory_order_acquire ) ) // as the Recordings app's button: a take of the default taps, or the one recording ends
            try { if( const auto take = recorder_.recording() ) recordStop( take ); else recordStart(); }
            catch( const std::exception& e ) { std::fprintf( stderr, "oscairn: the record button: %s\n", e.what() ); }
        oscairn_diag_phase="session:graph_.service";
        graph_.service();
        oscairn_diag_phase="session:tendResidentsinst";
        tendResidents(); // instances kept warm: serviced once a second, let go when stale or when memory runs short
        oscairn_diag_phase="session:ifprepared_prepared";
        if( prepared_ ) prepared_->next->service(); // its plugins' main-thread callbacks while it waits
        oscairn_diag_phase="session:forconstautoppre";
        for( const auto& p : preparedMore_ ) p->next->service(); // the further prepared entries' too (issue 475)
        oscairn_diag_phase="session:fadeachangeover";
        fade(); // a change over the CPU budget: the last Performance's tail fading out fast
        oscairn_diag_phase="session:ringOut";
        ringOut();
        oscairn_diag_phase="session:retireSoundsRFC";
        retireSounds(); // RFC 0021: outgoing sounds beside the incoming ones go once idle
        oscairn_diag_phase="session:meter";
        meter();
        oscairn_diag_phase="session:recorder_.service";
        recorder_.service();
        // The panel's record button lamp (issue 345): follows a take the record button toggles
        // (recorder_.recording()), off when it ends any way (a stop, an error, a set length) and
        // once on startup, so one left lit by an engine before a restart goes off. A device whose
        // panel map has no "record" lamp reports it unknown and sends nothing.
        oscairn_diag_phase="session:ifconstboolrecording";
        if( const bool recording = recorder_.recording() != 0; !recordLampSeen_ || recording != recordLamp_ )
        {
            recordLampSeen_ = true;
            recordLamp_ = recording;
            setLamps( { Control::Lamp{ "record", {}, recording } } );
        }
        oscairn_diag_phase="session:advancePreinstall";
        advancePreinstall(); // RFC 0031: the packages that come with the release, one job at a time
        // Each live take's taps follow the wires: a fader moved, a plugin replaced, a Performance
        // changed. A take that no longer feeds rings of its own is dropped from the list.
        oscairn_diag_phase="session:ifrecordTaps_.empty";
        if( ( !recordTaps_.empty() || !retroTaps_.empty() ) && ( revision_ != recordRevision_ || wires_ != recordWires_ ) )
        {
            std::erase_if( recordTaps_, [&]( const auto& t ) { return !recorder_.update( t.first, compileTaps( t.second, false ) ); } );
            if( !retroTaps_.empty() ) recorder_.updateRetro( compileTaps( retroTaps_, false ) );
            recordRevision_ = revision_; recordWires_ = wires_;
        }
        oscairn_diag_phase="session:measure";
        measure();
        oscairn_diag_phase="session:pollPressure";
        pollPressure();
        oscairn_diag_phase="session:ifstaged_record";
        if( !staged_ ) record(); // changes that need no commit (scenes, controls, pads) are steps too
        oscairn_diag_phase="session:advanceScenes";
        advanceScenes();
        oscairn_diag_phase="session:forconstautonoden";
        for( const auto& [node,name] : nodes_ )
        {
            auto& host = graph_.host(node);
            // A plugin whose worker restarted and refused the state it was given back is left a silent failed part (it gives up
            // after a few restarts): said once, as the engine says it at an open (oscairn#331). The give-up's failure says it
            // refused, not that the crash that began it is still going on.
            if(auto fail = host.failure(); !fail.empty() && fail.find("refused the saved state it was given back on restart") != std::string::npos && stateRefusalNoticed_.insert(node).second)
            {
                const auto notice = name + " (" + host.descriptor().id + ") refused the saved state it was given back after its worker restarted, so it is silent and its state is kept as saved: " + fail;
                notices_.push_back(notice); std::fprintf(stderr, "oscairn: %s\n", notice.c_str());
            }
            const bool lost = outputDrops_[node] != host.outputEventDrops(); // values whose events were dropped
            if( lost )
            {
                outputDrops_[node] = host.outputEventDrops();
                publish(ChangeKind::Resync,node,0,0,true);
            }
            // New parameter info (a mode showing other controls): clients read the graph again.
            if( auto [seen,added] = parameterRevisions_.try_emplace(node,host.parameterRevision()); !added && seen->second != host.parameterRevision() )
            {
                seen->second = host.parameterRevision();
                ++revision_; publish(ChangeKind::Graph);
            }
            kick::clap::Event event;
            // Bounded even if a plugin continuously emits on the audio thread.
            for( size_t i = 0; i < kick::clap::Host::maxEvents && host.popOutput(event); ++i )
            {
                const auto type = event.header()->type;
                if( type == CLAP_EVENT_PARAM_VALUE )
                {
                    const auto* p = reinterpret_cast<const clap_event_param_value_t*>(event.header());
                    if( p->note_id == -1 && p->port_index == -1 && p->channel == -1 && p->key == -1 && hasParameter(node,p->param_id) )
                    {
                        publish(ChangeKind::Value,node,p->param_id,p->value,true);
                        observed_[{node,p->param_id}] = p->value;
                    }
                }
                else if( type == CLAP_EVENT_PARAM_GESTURE_BEGIN || type == CLAP_EVENT_PARAM_GESTURE_END )
                {
                    const auto* p = reinterpret_cast<const clap_event_param_gesture_t*>(event.header());
                    publish(type == CLAP_EVENT_PARAM_GESTURE_BEGIN ? ChangeKind::GestureBegin : ChangeKind::GestureEnd,node,p->param_id,0,true);
                    // An edit in its own editor (CLAP wraps a user's change in a gesture): its state may no longer be the one it opened with
                    // (holding). Values it reports on its own (a sound it now plays, claimed beside another's) are not edits.
                    if( type == CLAP_EVENT_PARAM_GESTURE_BEGIN ) edited_.insert(node);
                }
            }
            // Values that changed with no event and not by a set of this Session's (a values rescan, a preset, a
            // sound selected, a worker restarted) are compared when the host says they may have (valueRevision),
            // every tick where it cannot tell, at a node's first tick and after lost events: not every parameter every
            // tick, which cost 38 percent of a core on the FANTOM for 6,118 parameters.
            const auto values = host.valueRevision();
            const auto [known,fresh] = valueRevisions_.try_emplace(node,values);
            if( !fresh && !lost && values != PluginHost::unreportedValues && known->second == values ) continue;
            known->second = values;
            for( const auto& p : host.parameters() )
            {
                ++parametersCompared_;
                const auto value = host.parameterValue(p.id);
                if( const auto [seen,added] = observed_.try_emplace(Address{node,p.id},value); added || seen->second != value )
                {
                    publish(ChangeKind::Value,node,p.id,value,true);
                    seen->second = value;
                }
            }
        }
        oscairn_diag_phase="session:sendParameters";
        sendParameters();
    }

    // A stop: each plugin of this Performance whose notes a note wire takes on to another node
    // (setStopNoteEffects).
    void Session::stopNoteEffects()
    {
        std::set<NodeId> effects;
        for( const auto& w : wires_ ) if( w.kind == WireKind::Notes && w.from != graphInput && nodes_.count( w.from ) ) effects.insert( w.from );
        for( const auto node : effects )
        {
            auto& host = graph_.host( node );
            if( stopPolicy_ == StopNoteEffects::Cut )
            {
                clap_event_note_t choke{};
                choke.header = { sizeof choke, 0, CLAP_CORE_EVENT_SPACE_ID, CLAP_EVENT_NOTE_CHOKE, 0 };
                choke.note_id = -1; choke.port_index = 0; choke.channel = -1; choke.key = -1;
                host.sendEvent( kick::clap::Event::from( choke ) );
            }
            else for( uint8_t channel = 0; channel < 16; ++channel ) host.sendEvent( kick::clap::Event::midi( uint8_t( 0xb0 | channel ), 123, 0 ) );
        }
    }

    // The parameter values and gestures waiting, to their plugins: what each takes now.
    // The Output bus of a node sharing an instance: its place in the engine, not a value to set (SoundContext::setParameter).
    bool Session::keepsBus( NodeId node, uint32_t param ) const
    {
        const auto* context = dynamic_cast<const SoundContext*>( graph_.node(node).host.get() );
        return context && context->engine()->busParameter == param;
    }

    void Session::sendParameters()
    {
        for( auto it = pending_.begin(); it != pending_.end(); )
        {
            const auto [node,param] = it->first;
            auto& commands = it->second;
            if( !hasParameter(node,param) || (parameterInfo(node,param).flags & CLAP_PARAM_IS_READONLY) )
            {
                commandCount_ -= commands.size();
                publish(ChangeKind::Resync,node,param);
                it = pending_.erase(it);
                continue;
            }
            auto& host = graph_.host(node);
            bool sentValue = false;
            while( !commands.empty() )
            {
                const auto command = commands.front();
                if( command.kind == ChangeKind::Value )
                {
                    if( sentValue ) break;
                    if( !host.setParameter(param,command.value) )
                    {
                        // A node that shares an instance keeps its bus: that refusal is for good, not a full queue
                        // to retry, and waiting on it would leave every save refused (a scene stored with another bus).
                        if( !keepsBus(node,param) ) break;
                        publish(ChangeKind::Resync,node,param); // clients read the bus it has
                        commands.pop_front();
                        --commandCount_;
                        continue;
                    }
                    sentValue = true;
                    // The value the plugin took (clamped, stepped) where it differs from the one asked.
                    const auto taken = host.parameterValue(param);
                    if( taken != command.value ) publish(ChangeKind::Value,node,param,taken,true);
                    observed_[{node,param}] = taken;
                }
                else if( !host.parameterGesture(param,command.kind == ChangeKind::GestureBegin) ) break;
                commands.pop_front();
                --commandCount_;
            }
            it = commands.empty() ? pending_.erase(it) : std::next(it);
        }
        controllers_->resend();
    }

    // RFC 0012 step 2: clock out from this block's transport. While it plays, a clock at each
    // 24th of a beat, at its sample; Start when it starts from the top, else Song Position and
    // Continue; Stop when it stops; a jump while playing (a rewind, another Performance, an external
    // clock's song position) is Stop, Song Position and Continue. Nothing while stopped. An output
    // chosen while playing gets Song Position and Continue, as it never saw a Start, and one
    // dropped gets Stop; the outputs already running keep their place and get only clock.
    void Session::clock( const clap_event_transport_t& t, uint32_t frames ) noexcept
    {
        const auto ports = clockPorts_.load( std::memory_order_acquire );
        auto send = [&]( uint64_t to, uint32_t time, uint8_t status, uint8_t a = 0, uint8_t b = 0, uint8_t size = 1 ) {
            if( !to || midiOutCount_ == midiOut_.size() ) return;
            midiOut_[midiOutCount_++] = { time, to, size, { status, a, b } };
        };
        const bool playing = ( t.flags & CLAP_TRANSPORT_IS_PLAYING ) != 0;
        const double beats = (double)t.song_pos_beats / (double)CLAP_BEATTIME_FACTOR;
        const double samplesPerBeat = 60.0 * sampleRate_ / t.tempo;
        const uint64_t running = clockPlaying_ ? lastClockPorts_ : 0;
        lastClockPorts_ = ports;
        if( !playing )
        {
            send( running, 0, 0xFC );
            clockPlaying_ = false;
            return;
        }
        const bool jumped = clockPlaying_ && std::abs( beats - clockEnd_ ) > 1.0 / 24;
        const uint64_t kept = jumped ? ports & running : 0;
        const uint64_t stop = ( running & ~ports ) | kept, start = ( ports & ~running ) | kept;
        send( stop, 0, 0xFC );
        if( !jumped && beats < 1e-9 ) send( start, 0, 0xFA );
        else if( start )
        {
            const auto sixteenths = (uint16_t)std::clamp<int64_t>( (int64_t)std::floor( beats * 4 + 1e-9 ), 0, 16383 );
            send( start, 0, 0xF2, uint8_t( sixteenths & 0x7F ), uint8_t( sixteenths >> 7 ), 3 );
            send( start, 0, 0xFB );
        }
        if( !clockPlaying_ || jumped ) nextPulse_ = (int64_t)std::ceil( beats * 24 - 1e-6 );
        clockPlaying_ = true;
        clockEnd_ = beats + frames / samplesPerBeat;
        for( ; nextPulse_ / 24.0 < clockEnd_ - 1e-9; ++nextPulse_ )
        {
            const auto at = std::llround( std::max( 0.0, nextPulse_ / 24.0 - beats ) * samplesPerBeat );
            send( ports, (uint32_t)std::min<int64_t>( at, frames - 1 ), 0xF8 );
        }
    }

    void Session::setSampleRate( double rate )
    {
        if( !( rate > 0 ) || !std::isfinite( rate ) ) throw std::invalid_argument( "A sample rate must be positive" );
        if( rate == sampleRate_ ) return;
        const AudioPause::Hold hold( pause_ );
        // Loaded at the old rate and not playing: let go, loaded again when asked for.
        prepared_.reset(); preparedOpportunistic_ = false; preparedMore_.clear();
        letGo( []( const Free& ) { return true; } );
        transport_.setSampleRate( rate );
        recorder_.setSampleRate( rate );
        sampleRate_ = rate;
        graph_.setSampleRate( rate );
    }

    bool Session::process( float* const* outputs, uint32_t frames,
                           std::span<const kick::clap::Event> events, std::span<const MidiClockEvent> clocks,
                           std::span<const uint8_t> sources ) noexcept
    {
        return process(nullptr,0,outputs,2,frames,events,clocks,sources);
    }
    bool Session::process(const float* const* inputs,uint32_t ni,float* const* outputs,uint32_t no,uint32_t frames,
                          std::span<const kick::clap::Event> events,std::span<const MidiClockEvent> clocks,
                          std::span<const uint8_t> sources) noexcept
    {
        auto silence=[&]{if(outputs)for(uint32_t c=0;c<no;++c)if(outputs[c])std::fill_n(outputs[c],frames,0.f);};
        if(!frames || frames>maxFrames_ || events.size()>maxInputEvents || clocks.size()>maxClockEvents || (!sources.empty() && sources.size()!=events.size()) ||
           ni>Graph::maxAudioChannels || no>Graph::maxAudioChannels || (ni && !inputs) || (no && !outputs) || no<graph_.outputChannels())
        {silence();return false;}
        for(uint32_t c=0;c<graph_.outputChannels();++c)if(!outputs[c]){silence();return false;}
        const AudioPause::Block block( pause_ );
        if( !block ) { silence(); return true; } // setSampleRate is reactivating the plugins

        // A new Performance: the transport starts again. Queued notes still play: the last
        // Performance's plugins ring out beside it (RFC 0021), so a release must reach them.
        if(graph_.beginBlock()) {
            transport_.rewind();
            clocks={}; // prior-block clock messages belong to the outgoing Performance
        }
        const auto source = clockSource_.load();
        if( source != following_ )
        {
            transport_.setClockSource( source );
            following_ = source;
        }
        if( source == Transport::ClockSource::MidiClock )
        {
            for( const auto& e : clocks )
                transport_.midiClock( e.status, e.sampleTime, e.songPosition );
            // The ramp is off under MIDI clock: its tempo applies at once on the way back.
            if( const auto seq = rampSeq_.load( std::memory_order_acquire ); !( seq & 1 ) ) rampTaken_ = seq;
        }
        else
        {
            // A new tempo (issue #471): a ramp when the request published with it is for it and
            // not yet taken, else at once. The control thread alone writes tempo_; a request
            // being written leaves the change to the next block.
            const double tempo = tempo_.load( std::memory_order_acquire );
            if( tempo != followingTempo_ )
            {
                const auto   seq    = rampSeq_.load( std::memory_order_acquire );
                const double target = rampTarget_.load( std::memory_order_relaxed );
                const double length = rampLength_.load( std::memory_order_relaxed );
                const auto   curve  = (Transport::TempoCurve)rampCurve_.load( std::memory_order_relaxed );
                std::atomic_thread_fence( std::memory_order_acquire );
                if( !( seq & 1 ) && seq == rampSeq_.load( std::memory_order_relaxed ) )
                {
                    if( seq != rampTaken_ && target == tempo )
                    {
                        if( length < 0.0 ) transport_.rampTempoBeats( target, -length, curve );
                        else               transport_.rampTempo( target, length, curve );
                    }
                    else
                        transport_.setTempo( tempo );
                    rampTaken_      = seq;
                    followingTempo_ = tempo;
                }
            }
            transport_.setPlaying( playing_.load() );
        }

        size_t count = 0;
        auto tail = noteTail_.load( std::memory_order_relaxed );
        // Consume the overflow flag before taking the queue snapshot. If it is set,
        // the snapshot must include all notes published before that overflow; taking
        // the snapshot first could leave a new note behind its emergency release.
        const bool panic = panic_.exchange( false, std::memory_order_acquire );
        const auto head = noteHead_.load( std::memory_order_acquire );
        if( panic )
        {
            // Fail safe after a lost UI event: discard the queued burst and broadcast
            // release to graph-input destinations. Voices from other sources on the
            // same destinations can also be released by this emergency operation.
            graph_.panicInput();
            if( allOff_.exchange( false, std::memory_order_acquire ) ) graph_.panicNotes();
            tail = head;
            for( auto& word : heldKeys_ ) word.store( 0, std::memory_order_relaxed );
        }
        else
            while( tail != head )
            {
                mergedSources_[count] = noteSources_[tail % notes_.size()];
                merged_[count++] = notes_[tail % notes_.size()];
                ++tail;
            }
        noteTail_.store( tail, std::memory_order_release );
        const auto ignored = ignoredSources_.load( std::memory_order_acquire );
        for( size_t i = 0; i < events.size(); ++i )
        {
            if( !sources.empty() && sources[i] < maxSources && ( ignored >> sources[i] & 1 ) )
                continue; // a duplicate input's (RFC 0024)
            mergedSources_[count] = sources.empty() ? untaggedSource : sources[i];
            merged_[count++] = events[i];
        }
        if( !polyAftertouch_.load( std::memory_order_relaxed ) ) // input.aftertouch channel, only where the Performance says so (poly is the default)
        {
            size_t kept = 0;
            for( size_t i = 0; i < count; ++i )
                if( foldPressure( merged_[i] ) ) { merged_[kept] = merged_[i]; mergedSources_[kept++] = mergedSources_[i]; }
            count = kept;
        }
        for( size_t i = 0; i < count; ++i ) holdKeys( merged_[i], mergedSources_[i] );

        const auto t = transport_.current();
        statusPlaying_.store( ( t.flags & CLAP_TRANSPORT_IS_PLAYING ) != 0 );
        statusTempo_.store( t.tempo );
        statusBeat_.store( (double)t.song_pos_beats / (double)CLAP_BEATTIME_FACTOR );
        recorder_.begin( framesProcessed_.load( std::memory_order_relaxed ), t );
        recorder_.graphEvents( merged_.data(), (uint32_t)count );
        const bool ok = graph_.process( inputs, ni, outputs, no, frames, &t, merged_.data(), (uint32_t)count, false, mergedSources_.data() );
        recorder_.end( graph_, outputs, no, frames );
        // MIDI for hardware outputs: the parts', with any note offs a tap removed sent.
        const auto taps = graph_.midiOut();
        std::copy( taps.begin(), taps.end(), midiOut_.begin() );
        midiOutCount_ = (uint32_t)taps.size();
        graph_.clearMidiOut();
        clock( t, frames );
        // In time order, each source's own order kept (insertion sort: no allocation, nearly sorted).
        for( uint32_t i = 1; i < midiOutCount_; ++i )
            for( uint32_t j = i; j > 0 && midiOut_[j - 1].time > midiOut_[j].time; --j )
                std::swap( midiOut_[j - 1], midiOut_[j] );
        transport_.advance( frames );
        framesProcessed_.fetch_add( frames, std::memory_order_relaxed );
        blockFrames_.store( frames, std::memory_order_relaxed );
        return ok;
    }

    // Main (the first output port) and the notes entering the graph: what a take records when
    // none are named, and what the retroactive buffer keeps (RFC 0020).
    std::vector<Control::RecordTap> Session::defaultTaps() const
    {
        if( graph_.audioLayout().outputs.empty() ) return { { RecordTap::Kind::Notes } };
        return { { RecordTap::Kind::Output, graph_.audioLayout().outputs.front().id }, { RecordTap::Kind::Notes } };
    }

    // Recording memory comes from the budget (RFC 0025: committed memory); with none set, nothing is checked.
    void Session::admitRecording( uint64_t adding, uint64_t freeing ) const
    {
        const auto ceiling = budget_.cpu > 0 ? memoryCeiling() : 0;
        if( !ceiling ) return;
        auto committed = committedMemory();
        committed -= std::min( committed, freeing );
        if( committed + adding > ceiling )
            throw std::length_error( "recording needs " + std::to_string( adding >> 20 ) + " MiB of memory; " + std::to_string( ( ceiling - std::min( ceiling, committed ) ) >> 20 ) + " MiB is left beside the Performance" );
    }

    uint32_t Session::recordStart( const std::vector<RecordTap>& asked, const std::string& name, const RecordWhen& when )
    {
        const auto taps = asked.empty() ? defaultTaps() : asked;
        if( !retroTaps_.empty() ) recorder_.updateRetro( compileTaps( retroTaps_, false ) ); // as current as the take's, so a tap they hold is found
        auto compiled = compileTaps( taps, true );
        // A folder per take, named by its local start time and the Performance (RFC 0020); with the
        // time unknown, by a take number this device never gives twice (RFC 0035).
        char stamp[32];
        if( timeKnown() )
        {
            const auto now = std::chrono::system_clock::to_time_t( std::chrono::system_clock::now() );
            std::tm local{};
#ifdef _WIN32
            localtime_s( &local, &now );
#else
            localtime_r( &now, &local );
#endif
            std::strftime( stamp, sizeof stamp, "%Y-%m-%d %H-%M-%S", &local );
        }
        else
        {
            const auto counter = dataHome() / "take-number";
            uint64_t last = 0;
            std::ifstream( counter ) >> last;
            writeAtomically( counter, std::to_string( ++last ) + "\n" );
            std::snprintf( stamp, sizeof stamp, "Take %04llu", static_cast<unsigned long long>( last ) );
        }
        std::string title = name.empty() ? info_.name : name;
        for( auto& c : title ) if( static_cast<unsigned char>( c ) < 0x20 || std::strchr( "<>:\"/\\|?*", c ) ) c = '_';
        const auto base = dataHome() / "recordings" / ( title.empty() ? std::string( stamp ) : std::string( stamp ) + " " + title );
        auto folder = base;
        for( int n = 2; std::filesystem::exists( folder ); ++n ) folder = base.string() + " " + std::to_string( n );
        const auto take = recorder_.start( folder, compiled, title, when );
        // The wires seen are kept only when no other take follows them, so none misses an edit.
        if( recordTaps_.empty() ) { recordWires_ = wires_; recordRevision_ = revision_; }
        recordTaps_.emplace_back( take, taps );
        return take;
    }

    void Session::recordStop( uint32_t take )
    {
        if( !take || take != recorder_.recording() ) throw std::invalid_argument( "that take is not recording" );
        recorder_.stop();
    }

    void Session::recordRetro( double seconds, const std::vector<RecordTap>& asked )
    {
        if( !std::isfinite( seconds ) || seconds < 0 || seconds > 3600 ) throw std::invalid_argument( "the retroactive buffer holds 0 to 3600 seconds" );
        const auto taps = asked.empty() ? defaultTaps() : asked;
        const auto compiled = seconds > 0 ? compileTaps( taps, true ) : Recorder::Taps{};
        admitRecording( Recorder::retroBytes( seconds, compiled, sampleRate_, maxFrames_ ), recorder_.retroCommitted() );
        recorder_.setRetro( seconds, compiled );
        retroTaps_ = seconds > 0 ? taps : std::vector<RecordTap>{};
    }

    // The capture buffer as a setting (issue #19): the discrete choices, Off (0) or up to the
    // device's maximum, and the rings' memory each costs at the current sample rate and channels.
    // The engine's config (the data folder) keeps the chosen length across a restart.
    std::vector<double> Session::captureBufferChoices() const
    {
        static constexpr double kChoices[] = {10, 15, 30, 60, 120}; // every one the UI may offer
        std::vector<double> out{0};
        for( const double s : kChoices ) if( !captureBufferMax_ || s <= captureBufferMax_ ) out.push_back( s );
        return out;
    }

    uint64_t Session::captureBufferBytes( double seconds )
    {
        if( seconds <= 0 ) return 0;
        const auto taps = defaultTaps();
        return Recorder::retroBytes( seconds, compileTaps( taps, true ), sampleRate_, maxFrames_ );
    }

    void Session::setCaptureBuffer( double seconds )
    {
        const auto choices = captureBufferChoices();
        if( !std::isfinite( seconds ) || std::find( choices.begin(), choices.end(), seconds ) == choices.end() )
            throw std::invalid_argument( "capture is Off, 10, 15, 30 or 60 seconds" + (captureBufferMax_ && captureBufferMax_ < 120 ? " up to " + std::to_string(long(captureBufferMax_)) + " on this device" : "") );
        if( captureBufferMax_ && seconds > captureBufferMax_ )
            throw std::invalid_argument( "this device keeps at most " + std::to_string( long( captureBufferMax_ ) ) + " seconds of capture" );
        recordRetro( seconds );     // arms the rings; may throw (memory) or wait (busy), and only fits are saved
        captureBuffer_ = seconds;
        const auto file = dataHome() / "capture-buffer";
        writeAtomically( file, std::to_string( long( seconds ) ) + "\n" );
    }

    // A Settings-level option (issue #471): keep the current tempo when switching Performances.
    // Saved in the engine's config, so an engine restart keeps it.
    void Session::setKeepTempo( bool keep )
    {
        keepTempo_ = keep;
        writeAtomically( dataHome() / "keep-tempo", keep ? "1\n" : "0\n" );
    }

    bool Session::keepTempo() const { return keepTempo_; }

    namespace
    {
        // A take's take.json, as the writer leaves it; nothing for a file that is not one.
        std::optional<Control::Take> readTake( const std::filesystem::path& folder )
        {
            std::ifstream in( folder / "take.json", std::ios::binary );
            const std::string text{ std::istreambuf_iterator<char>( in ), {} };
            if( text.empty() || text.size() > ( 1u << 20 ) ) return {};
            const std::unique_ptr<json_value_s, decltype( &std::free )> doc{ json_parse( text.data(), text.size() ), &std::free };
            using detail::member;
            const auto* format = member( doc.get(), "format" );
            if( !format || format->type != json_type_string || std::string_view( static_cast<const json_string_s*>( format->payload )->string ) != "oscairn.take" ) return {};
            auto number = [&]( const json_value_s* v ) { return v && v->type == json_type_number ? std::strtod( static_cast<const json_number_s*>( v->payload )->number, nullptr ) : 0.0; };
            auto string = [&]( const json_value_s* v ) { return v && v->type == json_type_string ? std::string( static_cast<const json_string_s*>( v->payload )->string, static_cast<const json_string_s*>( v->payload )->string_size ) : std::string(); };
            auto array = [&]( const json_value_s* v ) { return v && v->type == json_type_array ? static_cast<const json_array_s*>( v->payload )->start : nullptr; };
            Control::Take t;
            t.state = string( member( doc.get(), "state" ) );
            t.error = string( member( doc.get(), "error" ) );
            // Still open: the engine stopped before closing it (the journal and repair are not built yet).
            if( t.state != "done" && t.state != "failed" ) { t.state = "failed"; if( t.error.empty() ) t.error = "not closed"; }
            t.sampleRate = number( member( doc.get(), "sampleRate" ) );
            t.start = uint64_t( std::max( 0.0, number( member( doc.get(), "start" ) ) ) );
            t.frames = uint64_t( std::max( 0.0, number( member( doc.get(), "frames" ) ) ) );
            t.droppedNotes = uint64_t( std::max( 0.0, number( member( doc.get(), "droppedNotes" ) ) ) );
            for( auto* e = array( member( doc.get(), "files" ) ); e; e = e->next ) if( const auto f = string( member( e->value, "file" ) ); !f.empty() ) t.files.push_back( f );
            for( auto* e = array( member( doc.get(), "overruns" ) ); e; e = e->next )
                if( const auto* pair = array( e->value ); pair && pair->next ) t.overruns.push_back( { uint64_t( number( pair->value ) ), uint64_t( number( pair->next->value ) ) } );
            return t;
        }
        bool live( const Control::Take& t ) { return t.state == "waiting" || t.state == "recording" || t.state == "finishing"; }
    }

    // This run's takes and those found in recordings/ (RFC 0020: the index is rebuilt by
    // scanning), oldest first by their folders' names. A take of an earlier run, or one renamed,
    // gets a number when it is first found. The scan is read again only when the folder changes.
    std::vector<Control::Take> Session::recordTakes() const
    {
        namespace fs = std::filesystem;
        const auto root = dataHome() / "recordings";
        std::error_code ec;
        const auto changed = fs::last_write_time( root, ec );
        if( ec ) scanned_.clear();
        else if( changed != scannedAt_ || scanned_.empty() )
        {
            scannedAt_ = changed;
            scanned_.clear();
            for( const auto& e : fs::directory_iterator( root, ec ) )
                if( e.is_directory( ec ) )
                    if( auto t = readTake( e.path() ) ) { t->folder = e.path().string(); scanned_.push_back( std::move( *t ) ); }
        }
        auto out = recorder_.takes();
        std::erase_if( out, [&]( const Take& t ) { return !live( t ) && !fs::exists( t.folder ); } ); // deleted or renamed meanwhile
        for( const auto& s : scanned_ )
        {
            if( std::any_of( out.begin(), out.end(), [&]( const Take& t ) { return t.folder == s.folder; } ) ) continue;
            auto t = s;
            auto& id = takeIds_[t.folder];
            if( !id ) id = nextFound_++;
            t.take = id;
            out.push_back( std::move( t ) );
        }
        const auto playing = recorder_.playing();
        for( auto& t : out ) t.playing = playing && t.take == playing;
        std::sort( out.begin(), out.end(), []( const Take& a, const Take& b ) { return fs::path( a.folder ).filename() < fs::path( b.folder ).filename(); } );
        return out;
    }

    // The closed take, and its folder checked to be one in recordings/ before anything changes it.
    Control::Take Session::closedTake( uint32_t take ) const
    {
        const auto takes = recordTakes();
        const auto it = std::find_if( takes.begin(), takes.end(), [&]( const Take& t ) { return t.take == take; } );
        if( it == takes.end() ) throw std::invalid_argument( "no such take" );
        if( live( *it ) ) throw std::logic_error( "that take is still being written" );
        std::error_code ec;
        const auto folder = std::filesystem::weakly_canonical( it->folder, ec ), root = std::filesystem::weakly_canonical( dataHome() / "recordings", ec );
        if( ec || folder.parent_path() != root ) throw std::invalid_argument( "that take is not in the recordings folder" );
        return *it;
    }

    void Session::recordDelete( uint32_t take )
    {
        const auto t = closedTake( take );
        if( recorder_.playing() == take ) recorder_.play( 0, {} );
        std::filesystem::remove_all( t.folder );
        recorder_.forget( take );
        takeIds_.erase( t.folder );
    }

    void Session::recordRename( uint32_t take, const std::string& name )
    {
        namespace fs = std::filesystem;
        const auto t = closedTake( take );
        std::string title = name;
        for( auto& c : title ) if( static_cast<unsigned char>( c ) < 0x20 || std::strchr( "<>:\"/\\|?*", c ) ) c = '_';
        while( !title.empty() && ( title.back() == ' ' || title.back() == '.' ) ) title.pop_back();
        while( !title.empty() && title.front() == ' ' ) title.erase( 0, 1 );
        if( title.empty() ) throw std::invalid_argument( "a take's name cannot be empty" );
        // The time it was recorded, or its take number, stays first: the name follows it.
        const fs::path from = t.folder;
        const auto old = from.filename().string();
        const bool stamped = old.size() >= 19 && old[4] == '-' && old[10] == ' ' && std::all_of( old.begin(), old.begin() + 19, []( char c ) { return std::isdigit( static_cast<unsigned char>( c ) ) || c == '-' || c == ' '; } );
        size_t numbered = old.starts_with( "Take " ) ? 5 : 0;
        while( numbered && numbered < old.size() && std::isdigit( static_cast<unsigned char>( old[numbered] ) ) ) ++numbered;
        if( numbered < 9 || ( numbered < old.size() && old[numbered] != ' ' ) ) numbered = 0;
        const auto base = from.parent_path() / ( stamped ? old.substr( 0, 19 ) + " " + title : numbered ? old.substr( 0, numbered ) + " " + title : title );
        auto to = base;
        for( int n = 2; fs::exists( to ) && to != from; ++n ) to = base.string() + " " + std::to_string( n );
        if( to == from ) return;
        fs::rename( from, to );
        recorder_.forget( take );
        takeIds_.erase( t.folder );
        takeIds_[to.string()] = take;
    }

    void Session::recordPlay( uint32_t take )
    {
        if( !take ) { recorder_.play( 0, {} ); return; }
        const auto t = closedTake( take );
        const auto wav = std::find_if( t.files.begin(), t.files.end(), []( const std::string& f ) { return f.size() > 4 && f.compare( f.size() - 4, 4, ".wav" ) == 0; } );
        if( wav == t.files.end() ) throw std::invalid_argument( "that take has no audio to play" );
        const auto file = std::filesystem::path( t.folder ) / *wav;
        std::error_code ec;
        const auto bytes = std::filesystem::file_size( file, ec );
        admitRecording( ec ? 0 : bytes, 0 );
        recorder_.play( take, file );
    }
}
