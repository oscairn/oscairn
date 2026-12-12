// SPDX-License-Identifier: AGPL-3.0-or-later
#include "AudioEngine.h"
#include "NullBackend.h"
#include "CpalBackend.h"
#include "../common/Json.h"
#include "PreinstalledFolder.h"
#include "WebTransport.h"
#include "../common/Profile.h"
#include "../common/SessionSetup.h"

#include "oscairn/midi_input.h"
#include "oscairn/realtime.h"

#include <atomic> // DIAG
#include <thread> // DIAG
#include <chrono> // DIAG
#include <algorithm>
#include <cmath>
#include <fstream>
#include <set>
#include <sstream>
#include <cstdio>
#include <cstdlib>
#include <stdexcept>

extern std::atomic<const char*> oscairn_diag_phase; // DIAG #23: temporary
namespace oscairn::host
{
    namespace
    {
        // The user's choice (audio.set): audio.json in the data folder, only what they chose. Unreadable: none.
        std::filesystem::path choiceFile() { return dataHome() / "audio.json"; }
        Control::AudioSetting readChoice()
        {
            Control::AudioSetting s;
            try
            {
                std::ifstream in( choiceFile(), std::ios::binary );
                standalone::json::Value v;
                if( !in || !standalone::json::parse( std::string( std::istreambuf_iterator<char>( in ), {} ), v ) ) return s;
                if( !v["format"].isString() || v["format"].toString() != "oscairn.audio" ) return s;
                if( v["output"].isString() ) s.output = v["output"].toString();
                if( v["input"].isString() ) s.input = v["input"].toString();
                if( v["sampleRate"].isInt() || v["sampleRate"].isDouble() ) if( double( v["sampleRate"] ) > 0 ) s.sampleRate = double( v["sampleRate"] );
                if( v["bufferSize"].isInt() && int( v["bufferSize"] ) > 0 ) s.bufferSize = uint32_t( int( v["bufferSize"] ) );
            }
            catch( const std::exception& ) {} // no home folder
            return s;
        }
        void writeChoice( const Control::AudioSetting& s )
        {
            using standalone::json::quote;
            std::string text = "{\"format\":\"oscairn.audio\",\"version\":1";
            if( s.output ) { text += ",\"output\":"; quote( *s.output, text ); }
            if( s.input ) { text += ",\"input\":"; quote( *s.input, text ); }
            char number[64];
            if( s.sampleRate ) { std::snprintf( number, sizeof number, "%.17g", *s.sampleRate ); text += std::string( ",\"sampleRate\":" ) + number; }
            if( s.bufferSize ) text += ",\"bufferSize\":" + std::to_string( *s.bufferSize );
            writeAtomically( choiceFile(), text + "}\n" );
        }
        // The engine's wall clock, in seconds: when a MIDI message arrived, when a block started, when an output is due.
        double hostSeconds() { return std::chrono::duration<double>( std::chrono::steady_clock::now().time_since_epoch() ).count(); }
        std::string channelName( const char* kind, uint32_t index ) { return std::string( kind ) + " " + std::to_string( index + 1 ); }
        const char* const unavailable = "Unavailable";
    }

    AudioEngine::AudioEngine( const std::string& pluginDir, AudioConfiguration audio, std::unique_ptr<AudioBackend> devices ) : channelMap_(std::move(audio),maxFrames)
    {
        useWebTransport(); // package repositories on the web (RFC 0031)
        const auto& config=channelMap_.configuration();
        controllers_=std::make_unique<ControllerPorts>(config.controllers); // a bad profile file refuses to start before any device opens
        // A channel map names one device's channels: the profile's, the only one. --audio null is the only one too, and no choice of the user's applies to it.
        fixed_=config.explicitOutputs || config.nullDevice;
        auto choice=config.nullDevice?Control::AudioSetting{}:readChoice();
        if(fixed_){choice.output.reset();choice.input.reset();}
        DeviceSetup preferred;
        preferred.frames = choice.bufferSize ? *choice.bufferSize : config.bufferFrames ? config.bufferFrames : uint32_t( OSCAIRN_AUDIO_BUFFER_FRAMES );
        if( config.sampleRate ) preferred.rate = config.sampleRate;
        else if( choice.sampleRate ) preferred.rate = *choice.sampleRate;
        // A profile's device opens all of its channels in each direction used, mapped or not.
        const auto inputs=config.inputs.empty()?0:std::max(ChannelMap::required(config.inputs),config.deviceChannels);
        const auto outputs=std::max(ChannelMap::required(config.outputs),config.deviceChannels);
        if(config.nullDevice && !devices) // the device a profile names becomes the null device, with its channels; nothing else is listed (a test's null devices instead, given)
        {
            NullBackend::Device device{"null",{48000,44100,88200,96000},{64,128,256,512},uint32_t(outputs)}; // the first rate and size are its defaults
            if(config.sampleRate && std::find(device.rates.begin(),device.rates.end(),double(config.sampleRate))==device.rates.end())device.rates.push_back(config.sampleRate);
            if(preferred.frames>0 && std::find(device.sizes.begin(),device.sizes.end(),preferred.frames)==device.sizes.end())device.sizes.push_back(preferred.frames);
            NullBackend::Device input=device;input.channels=uint32_t(inputs);
            devices=std::make_unique<NullBackend>(std::vector<NullBackend::Device>{device},inputs?std::vector<NullBackend::Device>{input}:std::vector<NullBackend::Device>{},true);
        }
        backend_=devices?std::move(devices):makeCpalBackend();
        // The user's choice, then the profile's device (or the options'), then the default; each passed over is noted.
        const auto& inputName=config.inputDevice,&outputName=config.outputDevice;
        struct Candidate { std::string output, input, source; };
        std::vector<Candidate> candidates;
        if(choice.output || (choice.input && inputs)) candidates.push_back({choice.output.value_or(outputName),inputs?choice.input.value_or(inputName):std::string(),"user"});
        if(!outputName.empty() || !inputName.empty()) candidates.push_back({outputName,inputName,"profile"});
        if(!fixed_ || candidates.empty()) candidates.push_back({{},{},"default"});
        if(config.nullDevice) candidates={{"null",inputs?"null":"","null"}};
        for(const auto& c:candidates)
        {
            DeviceSetup setup=preferred;setup.input=c.input;setup.output=c.output;
            auto error=openStream(setup,true,false);
            if(error.empty()){source_=c.source;break;}
            notice_+=(notice_.empty()?"":"; ")+std::string(c.source=="user"?"the device chosen":c.source=="profile"?"the profile's device":"the default device")+
                (c.output.empty() && c.input.empty()?"":" "+(c.output.empty()?c.input:c.output))+" did not open: "+error;
        }
        if( source_.empty() || !stream_ )
        {
            // No device opened: the engine stays up with no sound (a silent stand-in plays the callbacks, so the session, the control
            // socket and the UI run), says so in the status, and tries the devices again (watchDevice).
            candidates_.clear();
            for( const auto& c : candidates ) { DeviceSetup d = preferred; d.output = c.output; d.input = c.input; candidates_.push_back( d ); candidateSources_.push_back( c.source ); }
            const uint32_t blockFrames = preferred.frames ? preferred.frames : 128;
            const double blockRate = preferred.rate > 0 ? preferred.rate : 48000;
            NullBackend::Device none{ "No audio device", { blockRate }, { blockFrames }, uint32_t( outputs ) };
            NullBackend::Device noInput = none; noInput.channels = uint32_t( inputs );
            standIn_ = std::make_unique<NullBackend>( std::vector<NullBackend::Device>{ none }, inputs ? std::vector<NullBackend::Device>{ noInput } : std::vector<NullBackend::Device>{}, true );
            DeviceSetup silent = preferred; silent.output = silent.input = "";
            if( const auto error = openStream( silent, true, false, Open::StandIn ); !error.empty() ) throw std::runtime_error( "no audio output: " + notice_ + "; nor the silent stand-in: " + error );
            source_ = "none";
            deviceNotice_ = "No audio device opened, so nothing sounds: " + notice_ + "; trying again";
            notice_ = deviceNotice_;
            std::fprintf( stderr, "oscairn: %s\n", deviceNotice_.c_str() );
        }
        if( !notice_.empty() ) std::fprintf( stderr, "oscairn: %s\n", notice_.c_str() );
        std::fprintf( stderr, "oscairn: audio output \"%s\", %.0f Hz, %u-sample buffer\n", info_.output.c_str(), sampleRate_.load(), info_.frames );
        if( preferred.frames > 0 && info_.frames != preferred.frames )
            std::fprintf( stderr, "oscairn: requested %u frames; using the device's supported size above\n", preferred.frames );
        if(config.sampleRate && std::abs(info_.rate-config.sampleRate)>=.5)
            throw std::runtime_error("the audio device runs at "+std::to_string(int(info_.rate))+" Hz, not the "+std::to_string(config.sampleRate)+" Hz asked for");
        if(!started_)throw std::runtime_error("Requested audio channels are unavailable; no output fallback is permitted for explicit mappings");

        session_        = std::make_unique<Session>( sampleRate_, maxFrames, Lv2BufferLimits{}, channelMap_.layout() );
        surfaces_       = std::make_unique<ControllerSurfaces>( *session_ );
        session_->setBundledPlugins( pluginDir );
        const auto seq   = session_->add( "sequencer", pluginDir + "/oscairn-step-sequencer.clap" );
        const auto synth = session_->add( "synth", pluginDir + "/oscairn-basic-synth.clap" );
        const auto delay = session_->add( "delay", pluginDir + "/oscairn-delay.clap" );
        // The startup Performance, in parts like any other: a Synth part the keys play (the
        // and a Sequencer part whose step sequencer plays the same
        // synth. The nodes keep the names the panel layouts bind to.
        const auto synthPart = session_->addPart( "Synth" );
        session_->insertIntoPart( synthPart, 0, synth );
        session_->insertIntoPart( synthPart, 1, delay );
        PartInput generates; generates.kind = PartInput::Kind::None;
        const auto groovebox = session_->addPart( "Sequencer", generates );
        session_->insertIntoPart( groovebox, 0, seq );
        session_->connectNotes( seq, synth );
        session_->commit();
        session_->clearHistory(); // undo starts from the startup instrument

        // RFC 0011's instant controls: a control's move that waits for the control thread wakes it.
        session_->setControllerWake( [this] { wake(); } );
        // The device's own control groups, which give its panel's controls their default targets
        // (RFC 0024: sliders on part levels): without the app nothing else sends them, and a
        // control no group names plays nothing. An app that attaches sends its own in their place.
        if( !config.profile.empty() )
        {
            const auto profile = standalone::readProfile( config.profile );
            session_->setControllers( standalone::controlGroups( profile ), {} );
            std::fprintf( stderr, "oscairn: control groups from the profile %s, until an app sends its own\n", config.profile.c_str() );
            // The session's setup that holds whichever UI runs (SessionSetup.h): the budget, memory
            // classes, repositories and capture, from the profile and the user's settings. A UI
            // sends only its own memory (memory.shell).
            try
            {
                standalone::setUpSession( *session_, profile );
                session_->recordRetro( standalone::readCaptureSeconds( standalone::configurationFolder(), profile ) );
            }
            catch( const std::exception& e ) { std::fprintf( stderr, "oscairn: session setup from the profile: %s\n", e.what() ); }
        }
        if( !config.panelDevice.empty() )
        {
            // A device panel's own controls, played as a controller's are, by their identities.
            panel_ = openPanel( config.panelDevice, config.panelMap, [this]( const std::string& control, const ControlInput& input ) {
                session_->controllerControl( control, input );
            }, [this]( uint32_t pad, bool on ) {
                { std::lock_guard lock( padLock_ ); pads_.emplace_back( pad, on ); }
                wake();
            }, [this]( const std::string& control, const ControlInput& input, const Navigation& navigation ) {
                session_->controllerControl( control, input, navigation );
            } );
            if( !panel_ ) throw std::runtime_error( "this build reads no panel (OSCAIRN_ROLAND_FANTOM0 is off)" );
        }
        // Keys of an input device that are not on the panel, played as its switches are.
        if( !config.inputKeys.empty() )
        {
            inputKeys_ = openInputKeys( config.inputKeys, config.inputKeyMap, [this]( const std::string& control, const ControlInput& input ) {
                session_->controllerControl( control, input );
            } );
            if( !inputKeys_ ) throw std::runtime_error( "this build reads no input keys (OSCAIRN_ROLAND_FANTOM0 on Linux)" );
        }
        // Like the panel, read with --audio null too: a device named on purpose, not one found.
        if( !config.keyboardDevice.empty() )
        {
            const auto inputs = keyboardInputs();
            if( inputs.empty() ) throw std::runtime_error( "this build reads no keyboard (OSCAIRN_ROLAND_FANTOM0 is off)" );
            for( const auto& input : inputs )
            {
                keyboardNames_.push_back( input.name );
                keyboardSources_.push_back( sourceNumber( input.key, keyboardSources_ ) );
            }
        }
#ifdef __linux__
        // Decided once: a kernel either has the sequencer or not. Where it has, its ports are the
        // raw devices', so never both.
        rawMidi_ = !config.nullDevice && !alsaSequencer();
        if( rawMidi_ ) std::fprintf( stderr, "oscairn: no ALSA sequencer; MIDI inputs are read as ALSA raw MIDI\n" );
#endif
        openMidiInputs();
        if( !config.keyboardDevice.empty() )
            keyboard_ = openKeyboard( config.keyboardDevice, [this]( size_t input, const uint8_t* bytes, size_t size ) {
                incoming( bytes, size, -1, keyboardSources_[input] );
            }, config.keyboardLocalOff );
        // The panel's lamps go over the keyboard's link, named by the panel map (panel.lamps).
        if( keyboard_ && !config.panelMap.empty() ) session_->setLampHost( panelLamps( config.panelMap, *keyboard_ ) );
        openMidiOutputs();
        sender_.start();
        session_->setAudioHost( [this] { return listDevices(); }, [this]( const Control::AudioSetting& s ) { return setDevice( s ); } );
        // External controllers (RFC 0024): the musician's choices and ignored ports, kept here.
        session_->setControllerHost( { [this] { return controllers_->list(); },
            [this]( const std::string& input, const std::optional<std::vector<std::string>>& profiles ) { return controllers_->choose( input, profiles ); },
            [this]( const std::string& input, bool ignored ) { return controllers_->ignore( input, ignored ); } } );
        seenGeneration_ = backend_->generation();
        for( const bool input : { false, true } ) { for( auto& name : backend_->list( input ) ) seenDevices_.push_back( std::move( name ) ); seenDevices_.emplace_back(); }
        // The callbacks begin: the session is made now, and the stream's own start is the first the session sees.
        prepare( info_, false );
        if( const auto error = stream_->start(); !error.empty() ) throw std::runtime_error( "the audio device did not start: " + error );
        // RFC 0031: the packages that come with the release, a repository snapshot in the app's
        // Resources (macOS) or beside the programs (Linux), installed once per release as jobs.
        session_->preinstall( preinstalledFolder( oscairn::standalone::executableFile() ).string() );
        service();
        // On a device (an instrument's reliability level), each worker is serviced at most every 20 ms of these
        // 5 ms ticks: each is a request and an answer, and with ten workers they were most of a tick (RFC 0045).
        if(const char* level=std::getenv("OSCAIRN_RELIABILITY");level && (std::string(level)=="instrument" || std::string(level)=="pass-through"))
            oscairn::setWorkerServiceInterval(std::chrono::milliseconds(20));
    }

    AudioEngine::~AudioEngine()
    {
        panel_.reset(); // its thread plays the session's controls
        inputKeys_.reset(); // so does this one's
        session_->setLampHost( {} ); // it writes through the keyboard's link
        keyboard_.reset();
        session_->setControllerWake( {} );
        session_->setAudioHost( {}, {} );
        session_->setControllerHost( {} );
        closeStream(); // waits for the callback to finish
        sender_.stop();
        midiInputs_.clear(); // each waits for its receive in progress
#ifdef __linux__
        rawInputs_.reset();
#endif
        midiOutputs_.clear();
    }

    void AudioEngine::applyRate()
    {
        if( const double rate = pendingRate_.exchange( 0 ); rate > 0 )
        {
            try { session_->setSampleRate( rate ); }
            catch( const std::exception& e ) { notice_ = e.what(); std::fprintf( stderr, "oscairn: %s\n", e.what() ); }
            sampleRate_ = rate;
            started_ = true;
            std::fprintf( stderr, "oscairn: audio now at %.0f Hz; plugins activated again at it\n", rate );
        }
    }

    void AudioEngine::closeStream()
    {
        stream_.reset(); // waits for the callback to end
        started_ = false;
        oscairn::holdCpuWakeLatency( false );
    }

    AudioCaps AudioEngine::capsOf( const std::string& name, bool input )
    {
        if( stream_ && name == ( input ? info_.input : info_.output ) ) return input ? inputCaps_ : outputCaps_;
        return backend_->describe( name, input ).value_or( AudioCaps{} );
    }

    std::string AudioEngine::openStream( const DeviceSetup& setup, bool adopt, bool start, Open mode )
    {
        if( mode != Open::Keeping ) closeStream(); // a hardware device takes one open at a time; the silent stand-in can stay until the real one is there
        auto& backend = mode == Open::StandIn ? *standIn_ : *backend_;
        const auto& config = channelMap_.configuration();
        StreamRequest request;
        request.output = setup.output;
        request.input = setup.input;
        request.inputChannels = config.inputs.empty() ? 0 : std::max( ChannelMap::required( config.inputs ), config.deviceChannels );
        request.outputChannels = std::max( ChannelMap::required( config.outputs ), config.deviceChannels );
        request.exactChannels = config.explicitOutputs || config.deviceChannels > 0; // a profile's channel map names the device's own channels
        request.rate = setup.rate;
        request.frames = setup.frames;
        // What the devices offer, asked before they are opened: some (ALSA's hardware ones) take one open at a time.
        auto outputCaps = mode == Open::StandIn ? std::nullopt : backend.describe( setup.output, false );
        auto inputCaps = request.inputChannels && mode != Open::StandIn ? backend.describe( setup.input, true ) : std::nullopt;
        std::string error;
        auto stream = backend.open( request, *this, error );
        if( !stream ) return error.empty() ? std::string( "no device opened" ) : error;
        if( mode == Open::Keeping ) closeStream();
        info_ = stream->info();
        stream_ = std::move( stream );
        outputCaps_ = outputCaps.value_or( AudioCaps{ info_.outputChannels, { info_.rate }, { info_.frames } } );
        inputCaps_ = inputCaps.value_or( AudioCaps{ info_.inputChannels, { info_.rate }, { info_.frames } } );
        setup_ = { info_.output, info_.input, info_.rate, info_.frames };
        if( !session_ ) sampleRate_ = info_.rate; // the constructor's: the graph is made at the device's rate
        opened_ = info_.output;
        silent_ = mode == Open::StandIn;
        if( silent_ ) { setup_ = {}; opened_.clear(); } // no device: the lists are the system's, and none is gone
        prepare( info_, adopt );
        if( start )
        {
            if( auto why = stream_->start(); !why.empty() ) { closeStream(); return why; }
        }
        return {};
    }

    // A device went away or came: the lists are made again, and if the one playing is gone the default plays
    // (when the profile fixes none), or nothing does until it is back (watchDevice opens it again).
    void AudioEngine::devicesChanged()
    {
        std::vector<std::string> names;
        const auto outputs = backend_->list( false );
        for( const bool input : { false, true } ) { for( auto& name : input ? backend_->list( true ) : outputs ) names.push_back( std::move( name ) ); names.emplace_back(); }
        if( names != seenDevices_ ) { seenDevices_ = std::move( names ); ++deviceList_; }
        if( silent_ ) { retryAt_ = {}; return; } // a device came or went: the stand-in tries again at once
        if( !stream_ || opened_.empty() || std::find( outputs.begin(), outputs.end(), opened_ ) != outputs.end() ) return;
        const auto gone = opened_;
        if( fixed_ )
            notice_ = gone + " went away; the profile fixes the device, so nothing plays";
        else
        {
            const auto error = openStream( DeviceSetup{ {}, {}, setup_.rate, setup_.frames }, true );
            const auto name = stream_ ? info_.output : std::string();
            notice_ = gone + " went away" + ( name.empty() ? std::string( "; no audio device is open" ) : "; " + name + " plays instead" );
            if( !name.empty() ) source_ = "default";
            else std::fprintf( stderr, "oscairn: the default device did not open: %s\n", error.c_str() );
            opened_ = name;
        }
        std::fprintf( stderr, "oscairn: %s\n", notice_.c_str() );
    }

    Control::AudioDevices AudioEngine::listDevices()
    {
        Control::AudioDevices d;
        const auto& config = channelMap_.configuration();
        d.output = setup_.output;
        if( !config.inputs.empty() ) d.input = setup_.input;
        if( stream_ ) { d.sampleRate = info_.rate; d.bufferSize = info_.frames; }
        d.source = source_; d.notice = notice_; d.fixed = fixed_;
        auto describe = [&]( const std::string& name, bool input ) {
            Control::AudioDevice a{ name, {}, {} };
            // The open device answers for itself; another is asked of the backend, never played.
            const auto caps = capsOf( name, input );
            for( auto r : caps.rates ) if( !config.sampleRate || std::abs( r - config.sampleRate ) < .5 ) a.sampleRates.push_back( r ); // a profile's rate is the only one
            for( auto b : caps.bufferSizes ) if( b > 0 ) a.bufferSizes.push_back( b );
            return a;
        };
        for( const auto& name : backend_->list( false ) ) if( !fixed_ || name == setup_.output ) d.outputs.push_back( describe( name, false ) );
        if( !config.inputs.empty() )
            for( const auto& name : backend_->list( true ) ) if( !fixed_ || name == setup_.input ) d.inputs.push_back( describe( name, true ) );
        return d;
    }

    Control::AudioDevices AudioEngine::setDevice( const Control::AudioSetting& s )
    {
        const auto now = listDevices();
        if( fixed_ && ( ( s.output && *s.output != now.output ) || ( s.input && *s.input != now.input ) ) )
            throw std::invalid_argument( ( channelMap_.configuration().nullDevice ? "--audio null fixes the audio device: " : "The device profile fixes the audio device: " ) + now.output );
        if( s.input && channelMap_.configuration().inputs.empty() ) throw std::invalid_argument( "This engine opens no audio input" );
        auto find = []( const std::vector<Control::AudioDevice>& list, const std::string& name, const char* what ) {
            const auto at = std::find_if( list.begin(), list.end(), [&]( const auto& a ) { return a.name == name; } );
            if( at == list.end() ) throw std::invalid_argument( std::string( "No audio " ) + what + " is named " + name );
            return *at;
        };
        const auto output = find( now.outputs, s.output.value_or( now.output ), "output" );
        if( s.input ) find( now.inputs, *s.input, "input" );
        auto offered = []( const auto& values ) { std::string out; for( auto v : values ) out += ( out.empty() ? "" : ", " ) + std::to_string( int64_t( v ) ); return out; };
        if( s.sampleRate && std::none_of( output.sampleRates.begin(), output.sampleRates.end(), [&]( double r ) { return std::abs( r - *s.sampleRate ) < .5; } ) )
            throw std::invalid_argument( std::to_string( int64_t( *s.sampleRate ) ) + " Hz is not a sample rate " + output.name + " offers (" + offered( output.sampleRates ) + ")" );
        if( s.bufferSize && std::find( output.bufferSizes.begin(), output.bufferSizes.end(), *s.bufferSize ) == output.bufferSizes.end() )
            throw std::invalid_argument( std::to_string( *s.bufferSize ) + " is not a buffer size " + output.name + " offers (" + offered( output.bufferSizes ) + ")" );

        const auto previous = setup_;
        auto next = previous;
        if( s.output ) next.output = *s.output;
        if( s.input ) next.input = *s.input;
        if( s.sampleRate ) next.rate = *s.sampleRate;
        if( s.bufferSize ) next.frames = *s.bufferSize;
        // The device restarts (silent between), its start recording it; at another rate it stays
        // silent until every plugin is activated again at that rate, here.
        auto open = [&]( const DeviceSetup& setup ) {
            auto error = openStream( setup, true );
            if( error.empty() && !stream_ ) error = "no device opened";
            if( error.empty() && !started_ && pendingRate_ <= 0 ) error = "it lacks the channels this engine plays";
            if( error.empty() ) applyRate();
            return error;
        };
        notice_.clear();
        if( const auto error = open( next ); !error.empty() )
        {
            const auto back = open( previous );
            if( !back.empty() ) opened_.clear();
            if( !stream_ && standIn_ ) openStream( DeviceSetup{}, true, true, Open::StandIn ); // never without the callbacks: the session needs them
            throw std::runtime_error( next.output + " did not open: " + error +
                ( back.empty() ? "; " + previous.output + " plays again, as it was" : "; nor did " + previous.output + " again: " + back ) );
        }
        if( s.output || s.input ) source_ = "user";
        // Saved as the user's, over what they chose before; never the null device's, which is no choice of theirs.
        if( channelMap_.configuration().nullDevice ) return listDevices();
        auto choice = readChoice();
        if( s.output ) choice.output = s.output;
        if( s.input ) choice.input = s.input;
        if( s.sampleRate ) choice.sampleRate = s.sampleRate;
        if( s.bufferSize ) choice.bufferSize = s.bufferSize;
        try { writeChoice( choice ); }
        catch( const std::exception& e ) { notice_ = std::string( "the choice is not saved: " ) + e.what(); }
        return listDevices();
    }

    void AudioEngine::playPads()
    {
        std::vector<std::pair<uint32_t, bool>> pads;
        { std::lock_guard lock( padLock_ ); pads.swap( pads_ ); }
        // A pad has no velocity on this panel: full, unless the pad's assignment sets one.
        for( const auto& [pad, on] : pads )
            if( pad < PadMap::pads ) session_->pad( pad, on, 1.0 );
    }

    // The device stopped calling back while open and playing: its thread ended on a failed write or
    // wait, or an underrun did not recover (on the FANTOM-07 the DMA froze after a burst of kernel
    // console messages, and audio stayed dead until a restart). After half a second, or 32 periods if
    // longer, without a callback it is closed and opened again as it was set, at once, then twice
    // more half a second apart, then every 10 s until it plays; the plugins and what is loaded stay
    // as they are. Said in the status (audioReady false meanwhile, a notice) and logged.
    // The stand-in plays: every second and a half, or at once when the system's devices change, each device wanted is opened (the stand-in
    // kept until one is), and the real one takes over from the silent one.
    void AudioEngine::tryDevices()
    {
        using namespace std::chrono;
        const auto now = steady_clock::now();
        if( now < retryAt_ ) return;
        retryAt_ = now + milliseconds( 1500 );
        for( size_t i = 0; i < candidates_.size(); ++i )
        {
            if( !openStream( candidates_[i], true, true, Open::Keeping ).empty() ) continue;
            source_ = candidateSources_[i];
            notice_ = deviceNotice_ = "The audio device " + info_.output + " opened";
            std::fprintf( stderr, "oscairn: %s\n", deviceNotice_.c_str() );
            watchedAt_ = now; movedAt_ = now; seenCallbacks_ = callbacks_.load( std::memory_order_relaxed );
            return;
        }
    }

    void AudioEngine::watchDevice()
    {
        using namespace std::chrono;
        const auto now = steady_clock::now();
        if( silent_ ) { tryDevices(); return; }
        const auto played = callbacks_.load( std::memory_order_relaxed );
        // Not watched for a while (the machine asleep, this thread held up): counted from now.
        const bool unwatched = now - std::exchange( watchedAt_, now ) > milliseconds( 250 );
        // The device says it is gone (cpal's error callback): no half second of silence to wait out first.
        const bool lost = stream_ && stream_->stats().lost;
        // None open but the one this closed to open again: none to watch (a device gone, said by devicesChanged).
        if( ( played != seenCallbacks_ && !lost ) || ( !stream_ && !reopenings_ ) || ( stream_ && !started_ && !lost ) || unwatched )
        {
            if( played != seenCallbacks_ && reopenings_ )
            {
                notice_ = deviceNotice_ = "The audio device " + stalledName_ + " stopped and was opened again (" + std::to_string( reopenings_ ) + ( reopenings_ == 1 ? " try)" : " tries)" );
                std::fprintf( stderr, "oscairn: %s\n", deviceNotice_.c_str() );
                reopenings_ = 0;
            }
            seenCallbacks_ = played; movedAt_ = now;
            return;
        }
        const auto period = duration<double>( stream_ ? info_.frames / std::max( 1.0, info_.rate ) : 0. );
        const auto limit = lost ? duration<double>( 0. ) : std::max( duration<double>( .5 ), 32 * period );
        if( now - movedAt_ < limit || now < retryAt_ ) return;
        if( !reopenings_ ) { stalledSetup_ = setup_; stalledName_ = opened_; } // what is opened again, kept through tries that fail
        ++reopenings_;
        deviceNotice_ = "The audio device " + stalledName_ + " stopped (" + ( lost ? std::string( "it is gone" ) : "no callback for " + std::to_string( int( duration<double, std::milli>( now - movedAt_ ).count() ) ) + " ms" ) + "); opening it again, try " + std::to_string( reopenings_ );
        std::fprintf( stderr, "oscairn: %s\n", deviceNotice_.c_str() );
        notice_ = deviceNotice_;
        const auto error = openStream( stalledSetup_, true );
        if( !stream_ ) std::fprintf( stderr, "oscairn: the audio device did not open again: %s\n", error.c_str() );
        else if( !error.empty() ) std::fprintf( stderr, "oscairn: the audio device did not start again: %s\n", error.c_str() );
        retryAt_ = steady_clock::now() + ( reopenings_ < 3 ? milliseconds( 500 ) : milliseconds( 10000 ) );
        movedAt_ = steady_clock::now(); // its first callbacks are waited for as long again
    }

    void AudioEngine::service()
    {
        static std::atomic<unsigned long> diagTicks{0}; ++diagTicks; // DIAG #23: temporary
        static const bool diagWatch = [] { if( std::getenv("OSCAIRN_DIAG") ) std::thread([] { for(;;) { std::this_thread::sleep_for(std::chrono::seconds(1)); std::fprintf(stderr, "diag watch ms=%lld ticks=%lu phase=%s\n", (long long)std::chrono::duration_cast<std::chrono::milliseconds>(std::chrono::steady_clock::now().time_since_epoch()).count(), diagTicks.load(), oscairn_diag_phase.load()); } }).detach(); return true; }(); (void)diagWatch;
        oscairn_diag_phase="engine:applyRate";
        applyRate();
        if( const auto generation = backend_->generation(); generation != seenGeneration_ ) { seenGeneration_ = generation; devicesChanged(); }
        watchDevice();
        oscairn_diag_phase="engine:session";
        session_->service();
        oscairn_diag_phase="engine:status";
        if(
#ifdef __linux__
            !rawMidi_ &&
#endif
            !channelMap_.configuration().nullDevice )
            if( const auto generation = backend_->midiGeneration(); generation != seenMidiGeneration_ ) { seenMidiGeneration_ = generation; midiDevicesDirty_ = true; }
        if( midiDevicesDirty_.exchange( false ) )
            { openMidiInputs(); openMidiOutputs(); bindSurfaces(); }
        Control::SessionStatus status;
        if(stream_)
        {
            const auto stats=stream_->stats();
            status.audioDevice = silent_ ? std::string() : info_.output;
            status.sampleRate = info_.rate;
            status.bufferSize = info_.frames;
            auto describe=[](const char* kind,const auto& selected,uint32_t count){
                std::vector<Control::DeviceChannel> result;for(auto i:selected)result.push_back({i,i<count?channelName(kind,i):unavailable,i<count});return result;};
            status.audioInputs=describe("Input",channelMap_.configuration().inputs,info_.inputChannels);
            status.audioOutputs=describe("Output",channelMap_.configuration().outputs,info_.outputChannels);
            // The device's underruns and overruns, where its host reports them (ALSA's); else the callbacks that came a buffer late.
            status.audioUnderruns=stats.xruns>=0?uint64_t(stats.xruns):lateCallbacks_.load(std::memory_order_relaxed);
            if(stats.latencyMs>0)outputLatencyMs_.store(std::max(stats.latencyMs,1000.0*info_.frames/std::max(1.0,info_.rate)),std::memory_order_relaxed);
            if(stats.errors){const auto error=stream_->lastError();if(!error.empty()&&error!=lastDeviceError_){lastDeviceError_=error;std::fprintf(stderr,"oscairn: the audio device reported: %s\n",error.c_str());}}
        }
        status.audioDeviceList=deviceList_;
        status.audioReady=started_.load() && !reopenings_ && !silent_;
        if(!deviceNotice_.empty())status.notices.push_back(deviceNotice_);
        status.cpuLoad = cpuLoad_.load(std::memory_order_relaxed);
        status.midiEventDrops=droppedMidi_.load()+droppedOut_.load();
        // shortcut: every desktop input is reported as USB; port and network kinds need the device's own input table (RFC 0012).
        for(size_t i = 0; i < midiNames_.size(); ++i) status.midiInputs.push_back({MidiEndpoint::Kind::Usb, midiSources_[i], midiNames_[i]});
        for(size_t i = 0; i < midiOutputs_.size(); ++i) status.midiOutputs.push_back({MidiEndpoint::Kind::Usb, outputNumbers_[i], midiOutputNames_[i]});
        const auto changes = controllers_->changes();
        status.midiPortList = changes;
        session_->setHostStatus(std::move(status));
        // The inputs or a choice changed: the controllers they make played (after the status, which names the inputs).
        if( changes != controllerChanges_ ) { controllerChanges_ = changes; auto a = controllers_->applied(); session_->setHostControllers( std::move( a.groups ), std::move( a.ports ), std::move( a.ignored ) ); bindSurfaces(); }
        oscairn_diag_phase="engine:surfaces";
        surfaces_->service( [this]( const ControllerSurfaces::Key& port, const uint8_t* bytes, size_t size ) {
            std::lock_guard lock( outputLock_ );
            if( const auto outputs = surfaceOutputs_.find( port ); outputs != surfaceOutputs_.end() )
                for( const auto i : outputs->second ) if( i < midiOutputs_.size() ) midiOutputs_[i]->send( bytes, size );
        } );
        oscairn_diag_phase="engine:serviced";
        if( serviced_ ) serviced_();
        oscairn_diag_phase="engine:idle";
    }

    void AudioEngine::run( const volatile std::sig_atomic_t& stopping )
    {
        loop_.run( [&] { return stopping != 0; }, std::chrono::milliseconds( 5 ), [this] { handleWake(); }, [this] { contained( [this] { service(); } ); } ); // control ticks are independent of the panel's repaint rate
    }

    void AudioEngine::pump( std::chrono::milliseconds duration )
    {
        const auto until = ControlLoop::Clock::now() + duration;
        loop_.run( [&] { return ControlLoop::Clock::now() >= until; }, std::chrono::milliseconds( 5 ), [this] { handleWake(); }, [this] { contained( [this] { service(); } ); } );
    }

    void AudioEngine::bindSurfaces()
    {
        std::map<uint8_t, ControllerSurfaces::Key> sources;
        std::map<ControllerSurfaces::Key, bool> displays;
        for( const auto& s : controllers_->surfaces() )
        {
            if( s.input < midiSources_.size() ) sources[midiSources_[s.input]] = { s.device, s.port };
            displays[{ s.device, s.port }] = s.display;
        }
        std::vector<std::string> names;
        std::lock_guard lock( outputLock_ );
        names = midiOutputNames_;
        surfaceOutputs_.clear();
        for( const auto& o : controllers_->outputs( names ) ) surfaceOutputs_[{ o.device, o.port }].push_back( o.output );
        surfaces_->bind( sources, displays, !surfaceOutputs_.empty() );
    }

    void AudioEngine::contained( const std::function<void()>& work ) noexcept
    {
        try { work(); return; }
        catch( const std::exception& e )
        {
            if( lastFailure_ == e.what() ) return;
            lastFailure_ = e.what();
            std::fprintf( stderr, "oscairn: the engine's main-thread work failed, and goes on: %s\n", e.what() );
        }
        catch( ... )
        {
            if( lastFailure_ == "?" ) return;
            lastFailure_ = "?";
            std::fprintf( stderr, "oscairn: the engine's main-thread work failed, and goes on\n" );
        }
    }

    void AudioEngine::openMidiOutputs()
    {
        std::vector<std::unique_ptr<MidiOutputPort>> outputs;
        std::vector<std::string> names;
        std::vector<uint8_t> numbers;
        for( const auto& info : channelMap_.configuration().nullDevice ? std::vector<MidiPortInfo>() : backend_->midiPorts( false ) ) // the null device: none, so a test sends nothing out
        {
            auto known = outputNumberOf_.find( info.identifier );
            if( known == outputNumberOf_.end() )
            {
                std::set<uint8_t> used; // the lowest free number, 1 to 63; a device keeps its number while the app runs
                for( const auto& [id, number] : outputNumberOf_ ) used.insert( number );
                uint8_t number = 1;
                while( number < maxSources && used.count( number ) ) ++number;
                if( number == maxSources ) continue; // shortcut: past 63 outputs ever seen, new ones are not opened until the app restarts
                known = outputNumberOf_.emplace( info.identifier, number ).first;
            }
            std::string error;
            if( auto output = backend_->openMidiOutput( info.identifier, error ) )
            {
                outputs.push_back( std::move( output ) );
                names.push_back( info.name );
                numbers.push_back( known->second );
            }
        }
        std::lock_guard lock( outputLock_ );
        midiOutputs_.swap( outputs );
        midiOutputNames_ = std::move( names );
        outputNumbers_ = std::move( numbers );
    }

    void AudioEngine::queueMidiOut( uint32_t offset, double seconds ) noexcept
    {
        const auto messages = session_->midiOutput();
        if( messages.empty() ) return;
        const auto scope = outFifo_.write( (int)messages.size() );
        const auto written = size_t( scope.blockSize1 + scope.blockSize2 );
        for( size_t i = 0; i < written; ++i )
        {
            const auto& m = messages[i];
            auto& o = outgoing_[(size_t)( (int)i < scope.blockSize1 ? scope.startIndex1 + (int)i : scope.startIndex2 + (int)i - scope.blockSize1 )];
            o = { seconds * 1000 + ( offset + m.time ) * 1000 / sampleRate_ + outputLatencyMs_, m.ports, m.size, { m.bytes[0], m.bytes[1], m.bytes[2] } };
        }
        droppedOut_ += messages.size() - written;
    }

    // The sender takes what the audio thread queued (each message with the time it is due, in hostSeconds' clock, milliseconds), keeps it
    // until then and sends it to the outputs it names.
    void AudioEngine::Sender::run()
    {
        struct Due { double ms; uint64_t ports; uint8_t size; uint8_t bytes[3]; };
        std::vector<Due> pending;
        for( ;; )
        {
            bool outputs = false;
            {
                const auto scope = engine.outFifo_.read( engine.outFifo_.getNumReady() );
                auto take = [&]( int index ) { const auto& o = engine.outgoing_[(size_t)index]; pending.push_back( { o.ms, o.ports, o.size, { o.bytes[0], o.bytes[1], o.bytes[2] } } ); };
                for( int i = 0; i < scope.blockSize1; ++i ) take( scope.startIndex1 + i );
                for( int i = 0; i < scope.blockSize2; ++i ) take( scope.startIndex2 + i );
            }
            {
                std::lock_guard lock( engine.outputLock_ );
                outputs = !engine.midiOutputs_.empty();
                const double now = hostSeconds() * 1000;
                std::stable_sort( pending.begin(), pending.end(), []( const Due& a, const Due& b ) { return a.ms < b.ms; } );
                size_t sent = 0;
                for( ; sent < pending.size() && pending[sent].ms <= now; ++sent )
                    for( size_t i = 0; i < engine.midiOutputs_.size(); ++i )
                        if( engine.outputNumbers_[i] < 64 && ( pending[sent].ports >> engine.outputNumbers_[i] & 1 ) ) engine.midiOutputs_[i]->send( pending[sent].bytes, pending[sent].size );
                pending.erase( pending.begin(), pending.begin() + std::ptrdiff_t( sent ) );
                if( !outputs ) pending.clear(); // with no MIDI output open, what comes goes nowhere
            }
            // Well inside the audio output's latency, which every message is due after. With no MIDI output
            // open, what comes goes nowhere: drained every 100 ms, not 1,000 wake-ups a second at rest.
            std::unique_lock lock( mutex );
            if( condition.wait_for( lock, std::chrono::milliseconds( outputs ? 1 : 100 ), [this] { return exit; } ) ) return;
        }
    }

    uint8_t AudioEngine::sourceNumber( const std::string& identifier, const std::vector<uint8_t>& taken )
    {
        if( const auto known = sourceOf_.find( identifier ); known != sourceOf_.end() ) return known->second;
        // The lowest free number; past 63 devices, one of an absent device.
        std::set<uint8_t> used;
        for( const auto& [id, source] : sourceOf_ ) used.insert( source );
        uint8_t source = 1;
        while( source < maxSources && used.count( source ) ) ++source;
        if( source == maxSources )
            for( auto it = sourceOf_.begin(); it != sourceOf_.end(); ++it )
                if( std::none_of( taken.begin(), taken.end(), [&]( uint8_t s ) { return s == it->second; } ) &&
                    std::find( keyboardSources_.begin(), keyboardSources_.end(), it->second ) == keyboardSources_.end() ) // the keyboard's are always open
                    { source = it->second; sourceOf_.erase( it ); break; }
        if( source == maxSources ) return source; // 63 inputs open at once
        sourceOf_.emplace( identifier, source );
        return source;
    }

    void AudioEngine::openMidiInputs()
    {
#ifdef __linux__
        if( rawMidi_ ) { openRawMidiInputs(); return; }
#endif
        {
            // Closed outside the lock: a callback waiting for it must not block the close.
            std::vector<std::unique_ptr<MidiInputPort>> old;
            {
                std::lock_guard lock( pushLock_ );
                old.swap( midiInputs_ );
                midiSources_.clear();
            }
            old.clear();
        }
        std::vector<std::unique_ptr<MidiInputPort>> inputs;
        std::vector<uint8_t> sources;
        std::vector<std::string> names;
        for( const auto& info : channelMap_.configuration().nullDevice ? std::vector<MidiPortInfo>() : backend_->midiPorts( true ) ) // the null device: none, so no note reaches a test
        {
            const auto source = sourceNumber( info.identifier, sources );
            if( source == maxSources ) continue;
            std::string error;
            if( auto input = backend_->openMidiInput( info.identifier, [this, source]( const uint8_t* bytes, size_t size ) { incoming( bytes, size, -1, source ); }, error ) )
            {
                inputs.push_back( std::move( input ) );
                sources.push_back( source );
                names.push_back( info.name );
            }
        }
        {
            std::lock_guard lock( pushLock_ );
            midiInputs_ = std::move( inputs );
            midiSources_ = std::move( sources );
            midiSources_.insert( midiSources_.end(), keyboardSources_.begin(), keyboardSources_.end() );
        }
        const auto count = midiInputs_.size();
        names.insert( names.end(), keyboardNames_.begin(), keyboardNames_.end() );
        std::fprintf( stderr, "oscairn: %zu MIDI inputs open\n", count );
        midiNames_ = names;
        controllers_->setInputs( std::move( names ) );
    }

#ifdef __linux__
    void AudioEngine::openRawMidiInputs()
    {
        rawInputs_.reset(); // stops its thread and closes the devices; outside the lock, which its thread takes
        {
            std::lock_guard lock( pushLock_ );
            midiSources_.clear();
        }
        std::vector<RawMidiSource> opened;
        std::vector<uint8_t> sources;
        std::vector<std::string> names, seen;
        for( const auto& port : rawMidiPorts() )
        {
            seen.push_back( port.identifier );
            const auto source = sourceNumber( port.identifier, sources );
            if( source == maxSources ) continue;
            auto input = openRawMidi( port.identifier ); // not while another program has it
            if( input.fd < 0 ) continue;
            opened.push_back( std::move( input ) );
            sources.push_back( source );
            names.push_back( port.name );
        }
        {
            std::lock_guard lock( pushLock_ );
            midiSources_ = std::move( sources );
            midiSources_.insert( midiSources_.end(), keyboardSources_.begin(), keyboardSources_.end() );
        }
        names.insert( names.end(), keyboardNames_.begin(), keyboardNames_.end() );
        const auto count = opened.size();
        rawInputs_ = std::make_unique<RawMidiReader>( std::move( opened ),
            [this]( size_t input, const uint8_t* bytes, size_t size ) { incoming( bytes, size, int( input ) ); },
            std::move( seen ), [] { std::vector<std::string> ids; for( const auto& p : rawMidiPorts() ) ids.push_back( p.identifier ); return ids; },
            [this] { midiDevicesDirty_ = true; } );
        std::fprintf( stderr, "oscairn: %zu MIDI inputs open (ALSA raw MIDI)\n", count );
        midiNames_ = names;
        controllers_->setInputs( std::move( names ) );
    }
#endif

    void AudioEngine::incoming( const uint8_t* bytes, size_t size, int raw, uint8_t known )
    {
        if( size == 0 ) return;
        const uint8_t status = bytes[0];
        const bool clock = status == 0xF8 || status == 0xFA || status == 0xFB || status == 0xFC || status == 0xF2; // clock, start, continue, stop, song position
        kick::clap::Event converted; // channel messages pass if the block will take them (midiToClap)
        if( oscairn::midiToClap( bytes, size, 0, converted ) || clock )
        {
            const auto source = push( bytes, size, raw, known );
            // A controller's control (RFC 0011's instant controls), mapped here on the MIDI thread.
            const auto kind = status & 0xF0; // controller, note off or on, pitch wheel, channel pressure
            if( kind == 0xB0 || kind == 0x80 || kind == 0x90 || kind == 0xE0 || kind == 0xD0 )
            {
                session_->controllerMidi( source, bytes, size );
                surfaces_->midi( source, bytes, size );
            }
        }
    }

    uint8_t AudioEngine::push( const uint8_t* bytes, size_t size, int raw, uint8_t known )
    {
        Incoming in{};
        const auto copied = std::min<size_t>( size, 3 );
        std::copy_n( bytes, copied, in.bytes );
        in.size = (uint8_t)copied;
        in.source = known;
        in.seconds = hostSeconds();

        std::lock_guard lock( pushLock_ );
        if( raw >= 0 && size_t( raw ) < midiSources_.size() ) in.source = midiSources_[size_t( raw )]; // only raw inputs are open then
        const auto      scope = fifo_.write( 1 );
        if( scope.blockSize1 + scope.blockSize2 == 0 )
            {++droppedMidi_;midiOverflow_.store(true,std::memory_order_release);}
        else
            incoming_[(size_t)( scope.blockSize1 > 0 ? scope.startIndex1 : scope.startIndex2 )] = in;
        return in.source;
    }

    void AudioEngine::prepare( const StreamInfo& info, bool adopt )
    {
        const auto& config=channelMap_.configuration();
        const double rate=info.rate;
        // A device chosen, or one opened when the last went away and the profile fixes none, is the one played from now on.
        if(adopt || !fixed_){initialDevice_=info.output;initialInputs_=info.inputChannels;initialOutputs_=info.outputChannels;}
        bool valid=rate>0 && info.output==initialDevice_ && info.inputChannels==initialInputs_ && info.outputChannels==initialOutputs_;
        for(uint32_t i=0;i<ChannelMap::required(config.inputs);++i)valid=valid && i<info.inputChannels;
        const auto required=(!config.explicitOutputs && initialOutputs_==1)?1:std::max(ChannelMap::required(config.outputs),config.deviceChannels);
        for(uint32_t i=0;i<required;++i)valid=valid && i<info.outputChannels;
        // Until the device says what it is (its first callbacks, service()): a block and one more.
        outputLatencyMs_=2000.0*info.frames/std::max(1.0,rate);
        lastCallback_=0;lateCallbacks_=0;realtime_=false;
        oscairn::holdCpuWakeLatency(true); // while the device runs: no core sleeps deeply between blocks (RFC 0045)
        if(session_)session_->audioStarted(); // the constructor's first start: the session starts warming up when made
        // At another rate, silent until service() has the plugins activated again at it, on the control thread.
        const bool moved=std::abs(rate-sampleRate_)>=.5;
        pendingRate_=valid && moved?rate:0;
        started_=valid && !moved;
    }

    void AudioEngine::process( const float* const* inputs, uint32_t numInputsU, float* const* outputs, uint32_t numOutputsU, uint32_t numSamplesU )
    {
        const int numInputs=int(numInputsU),numOutputs=int(numOutputsU),numSamples=int(numSamplesU);
        if(numSamples<=0)return;
        callbacks_.store(callbacks_.load(std::memory_order_relaxed)+1,std::memory_order_relaxed); // this thread's alone
#ifdef __linux__
        // The device's thread is not real-time; once per device start it takes the engine's place in
        // RFC 0035's priority table (CoreAudio's thread on macOS already is).
        if(!realtime_){realtime_=true;oscairn::worker::makeRealtime(1e6*numSamples/sampleRate_,oscairn::worker::priority::engineAudio);}
#endif
        const double now=hostSeconds();
        const auto callbackStart=std::chrono::steady_clock::now();
        if(lastCallback_>0 && now-lastCallback_>2.0*numSamples/sampleRate_)lateCallbacks_.fetch_add(1,std::memory_order_relaxed);
        lastCallback_=now;
        if(!started_ || numOutputs<1)
        {for(int c=0;c<numOutputs;++c)if(outputs[c])std::fill_n(outputs[c],numSamples,0.f);return;}
        // Device timestamps belong to this adapter. The core receives sample times,
        // with the existing policy: notes now, clock timestamps in the preceding block.
        uint32_t clockCount = 0;notes_.reset();
        const bool inputOverflow=midiOverflow_.exchange(false,std::memory_order_acquire);
        {
            const auto scope = fifo_.read( fifo_.getNumReady() );
            auto       take  = [&]( int index ) {
                const auto&   in     = incoming_[(size_t)index];
                const uint8_t status = in.bytes[0];
                if( status >= 0xF0 )
                {
                    if( blockSample_ == lastBlockStart_ )
                        return;
                    const auto offset = (int64_t)std::llround( ( in.seconds - blockSeconds_ ) * sampleRate_ );
                    const auto time   = std::clamp<int64_t>( lastBlockStart_ + offset, lastBlockStart_, blockSample_ - 1 );
                    if( clockCount < clocks_.size() )
                        clocks_[clockCount++] = { status, time, (uint16_t)( in.bytes[1] | ( in.bytes[2] << 7 ) ) };
                    return;
                }
                // Notes, aftertouch (as CLAP pressure), pitch bend and the performance controllers.
                notes_.append(in.bytes,in.size,in.source);
            };
            for( int i = 0; i < scope.blockSize1; ++i )
                take( scope.startIndex1 + i );
            for( int i = 0; i < scope.blockSize2; ++i )
                take( scope.startIndex2 + i );
        }
        droppedMidi_+=notes_.dropped;
        const bool panic=inputOverflow || notes_.dropped;
        if(panic){droppedMidi_+=notes_.count;notes_.count=0;}
        // RFC 0045: no wait on a worker past this callback's deadline, its start plus the period less the engine's own reserve.
        oscairn::worker::callbackDeadline=callbackStart+std::chrono::nanoseconds(int64_t(1e9*numSamples/sampleRate_*(1-oscairn::worker::mixingReserve)));
        channelMap_.process(inputs,static_cast<uint32_t>(numInputs),outputs,static_cast<uint32_t>(numOutputs),static_cast<uint32_t>(numSamples),
            [&](const float* const* in,uint32_t ni,float* const* out,uint32_t no,uint32_t frames,uint32_t offset){
                if(offset==0 && panic)session_->panicInput();
                const bool rendered=session_->process(in,ni,out,no,frames,{notes_.events.data(),offset==0?notes_.count:0},{clocks_.data(),offset==0?clockCount:0},
                    {notes_.sources.data(),offset==0?notes_.count:0});
                queueMidiOut(offset,now);
                return rendered;
            });
        oscairn::worker::callbackDeadline={};
        blockSeconds_   = now;
        lastBlockStart_ = blockSample_;
        blockSample_ += numSamples;
        // engine.timing: the block's start (the clock read above) and end, on the same clock (CLOCK_MONOTONIC on Linux, to the microsecond; mach_absolute_time on macOS).
        const double end=hostSeconds();
        session_->blockTimes(int64_t(now*1e9),int64_t(end*1e9),int64_t(1e9*numSamples/sampleRate_));
        // The callback's share of its block, smoothed over about twenty (status cpuLoad).
        cpuLoad_.store(cpuLoad_.load(std::memory_order_relaxed)*.95+.05*(end-now)*sampleRate_/numSamples,std::memory_order_relaxed);
    }
}
