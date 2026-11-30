// SPDX-License-Identifier: AGPL-3.0-or-later
//
// Oscairn desktop host: no window. It starts the engine (or reaches a running one) and the Rust UI,
// oscairn-ui beside this program, as its child, and quits when the Rust UI ends. The Rust UI is the
// window (docs/rust-ui.md, "On a computer").
//
//   oscairn-standalone [--profile NAME|path.json] [--controller path.json]... [--plugins DIR]
//                      [--connect SOCKET] [--play]
//   oscairn-standalone --version
//
// --profile names the device it runs on (RFC 0024): a built-in profile (qemu-aarch64, kick, ignite,
// modx-m) or a file; without it, the computer's own. --play starts the sequencer at launch. External
// MIDI controllers with a profile (built in: smk37-elite, modx-m-usb; or --controller FILE, as many as
// wanted) join the device's controls when their MIDI ports are connected (RFC 0024), in the engine.

#include "Engine.h"
#include "../common/Profile.h"
#include "../common/SessionSetup.h"
#include "../common/Executable.h"
#include "EngineProcess.h"

#include <oscairn/plugin_host.h>
#include <juce_events/juce_events.h>

#include <csignal>
#include <cstdio>
#include <future>
#include <sys/wait.h>
#include <unistd.h>
#include <memory>

namespace oscairn::standalone
{
    namespace
    {
        // A line on stderr with the wall clock in milliseconds, so a device run can lay the app's
        // start and end beside the keeper's (oscairn-fantom-start's "timing" lines in its log).
        void timing( const char* phase )
        {
            std::fprintf( stderr, "oscairn-timing: %s ms=%lld\n", phase, static_cast<long long>( juce::Time::currentTimeMillis() ) );
        }
        juce::String argument( const juce::StringArray& args, const juce::String& name )
        {
            const auto i = args.indexOf( name );
            return i >= 0 && i + 1 < args.size() ? args[i + 1] : juce::String();
        }
        // How long the Rust UI has to end after the quit signal before this app ends it.
        constexpr int quitWaitMs = 5000;
    }

    class Application : public juce::JUCEApplicationBase
    {
    public:
        const juce::String getApplicationName() override { return "Oscairn"; }
        const juce::String getApplicationVersion() override { return OSCAIRN_RELEASE; }
        bool               moreThanOneInstanceAllowed() override { return true; }
        void               anotherInstanceStarted( const juce::String& ) override {}
        void               suspended() override {}
        void               resumed() override {}
        void               unhandledException( const std::exception* e, const juce::String& file, int line ) override
        {
            std::fprintf( stderr, "oscairn-standalone: unhandled exception at %s:%d: %s\n", file.toRawUTF8(), line, e ? e->what() : "unknown" );
        }

        void initialise( const juce::String& commandLine ) override
        {
            oscairn::ignoreTickSignal();
            timing( "app started" );
            commandLine_ = commandLine;
            const auto args = juce::StringArray::fromTokens( commandLine, true );
#if JUCE_MAC
            // The Rust UI is the app's window and Dock icon; this process has none.
            juce::Process::setDockIconVisible( false );
#endif
            if( args.contains( "--version" ) ) { std::printf( "Oscairn %s\n", OSCAIRN_RELEASE ); quit(); return; }
            // Printed, with nothing started: the arguments at the top of this file.
            if( args.contains( "--help" ) )
            {
                std::printf( "Oscairn [--profile NAME|FILE] [--controller FILE]... [--plugins DIR]\n"
                             "        [--connect SOCKET] [--play]\n"
                             "        [the engine's audio options: oscairn-engine --help]\n"
                             "Oscairn --version\n" );
                quit(); return;
            }
            auto       dir  = argument( args, "--plugins" );
            if( dir.isEmpty() )
            {
                const auto binaryDir=executableFile().getParentDirectory();
                const auto bundled=binaryDir.getChildFile("plugins");
                const auto installed=binaryDir.getSiblingFile("lib").getChildFile("clap");
                dir=bundled.isDirectory()?bundled.getFullPathName():installed.isDirectory()?installed.getFullPathName():juce::String(OSCAIRN_PLUGIN_DIR);
            }
            try
            {
                host::AudioConfiguration audio;
                bool audioOptions=false;
                const juce::StringArray valued{"--plugins","--connect","--profile","--controller"};
                std::vector<std::string> controllerFiles;
                for(int i=0;i<args.size();++i)
                {
                    const auto name=args[i].toStdString();
                    if(host::AudioConfiguration::isOption(name) || valued.contains(args[i]))
                    {
                        if(i+1==args.size() || args[i+1].startsWith("--"))throw std::invalid_argument("Missing value for "+name);
                        const auto value=args[++i].unquoted().toStdString();
                        if(host::AudioConfiguration::isOption(name)){audio.setOption(name,value);audioOptions|=name!="--controller";} // a new engine reads the controller files too; one connected to has its own
                        if(name=="--controller")controllerFiles.push_back(value);
                    }
                    else if(name=="--play") {if(i+1<args.size() && !args[i+1].startsWith("--"))++i;}
                    else throw std::invalid_argument("Unknown argument: "+name);
                }
                // The device this runs on (RFC 0024): its block size for a new engine, unless given.
                const auto profile=loadProfile(argument(args,"--profile").unquoted().toStdString());
                const auto controllers=controllerProfiles(controllerFiles); // checked before anything opens
                if(!args.contains("--connect") && !args.contains("--buffer-frames") && profile.audio.block>0)audio.bufferFrames=uint32_t(profile.audio.block);
                // Its audio device and channel map, unless the command line chooses a device or channels.
                if(!args.contains("--connect") && !args.contains("--output-device") && !args.contains("--input-device") && !args.contains("--audio-outputs") &&
                   !args.contains("--audio-inputs") && !args.contains("--device-channels") && !args.contains("--sample-rate"))profile.configureAudio(audio);
                // Its panel, when it has one that is not MIDI: read by a new engine, its map beside the
                // installed program (share/oscairn/panels) unless the profile gives a path.
                if(!args.contains("--connect") && !profile.panel.device.empty())
                {
#if OSCAIRN_ROLAND_FANTOM0
                    const auto exe=executableFile();
                    if(!args.contains("--panel-device"))audio.panelDevice=profile.panel.device;
                    if(!args.contains("--panel-map"))audio.panelMap=juce::File::isAbsolutePath(profile.panel.map)?profile.panel.map
                        :exe.getParentDirectory().getSiblingFile("share/oscairn/panels").getChildFile(profile.panel.map).getFullPathName().toStdString();
#else
                    std::fprintf(stderr,"oscairn: %s's panel is not read: this build has no reader for it (OSCAIRN_ROLAND_FANTOM0)\n",profile.name.c_str());
#endif
                }
                // Its keys, when they are not MIDI: read by a new engine.
                if(!args.contains("--connect") && !profile.keyboard.device.empty())
                {
#if OSCAIRN_ROLAND_FANTOM0
                    if(!args.contains("--keyboard-device"))audio.keyboardDevice=profile.keyboard.device;
                    if(!args.contains("--keyboard-device") && profile.keyboard.localOff)audio.keyboardLocalOff=true;
#else
                    std::fprintf(stderr,"oscairn: %s's keys are not read: this build has no reader for them (OSCAIRN_ROLAND_FANTOM0)\n",profile.name.c_str());
#endif
                }
                // Its input device's keys that are not on the panel (WRITE, MENU and TEMPO): read by a new engine.
                if(!args.contains("--connect") && !profile.inputKeys.name.empty())
                {
#if OSCAIRN_ROLAND_FANTOM0 && defined(__linux__)
                    if(!args.contains("--input-keys"))
                    {
                        audio.inputKeys=profile.inputKeys.name;
                        for(const auto& [function,code]:profile.inputKeys.keys)audio.inputKeyMap[uint16_t(code)]=function;
                    }
#else
                    std::fprintf(stderr,"oscairn: %s's input keys are not read: this build has no reader for them (OSCAIRN_ROLAND_FANTOM0, Linux)\n",profile.name.c_str());
#endif
                }
                audio.validate();
                const auto socket = argument(args, "--connect");
                if(audioOptions && args.contains("--connect"))
                    throw std::invalid_argument("Audio options configure a new engine; omit --connect to use them");
                if(args.contains("--connect") && socket.isEmpty())
                    throw std::invalid_argument("--connect requires a socket path");
                std::string helper;
                if(socket.isEmpty())
                    helper=executableFile().getSiblingFile("oscairn-engine").getFullPathName().toStdString();
                // RFC 0025: the reliability level reaches the engine and its workers, which lock their
                // memory and take their places in the out-of-memory order on Linux; this process when it is the engine.
                setenv( "OSCAIRN_RELIABILITY", profile.reliability.c_str(), 1 );
                // The cores the engine's and workers' audio threads may run on (realtime.h); one set by the session wins.
                if( std::string cores; !profile.compute.audioThreadCores.empty() )
                    { for( auto c : profile.compute.audioThreadCores ) cores += ( cores.empty() ? "" : "," ) + std::to_string( c ); setenv( "OSCAIRN_AUDIO_THREAD_CORES", cores.c_str(), 0 ); }
                // Each plugin worker's allowance per block (realtime.h's workerAllowance); one set by the session wins.
                if( profile.compute.workerAllowance ) setenv( "OSCAIRN_WORKER_BUDGET_US", std::to_string( profile.compute.workerAllowance ).c_str(), 0 );
                // How long an audio thread waiting on a worker spins before it sleeps (realtime.h's spinWindow); likewise.
                if( profile.compute.workerSpin ) setenv( "OSCAIRN_WORKER_SPIN_US", std::to_string( profile.compute.workerSpin ).c_str(), 0 );
                // Each worker waits to its wave's deadline in place of its allowance (RFC 0045 step 6); likewise.
                if( profile.compute.workerDeadline ) setenv( "OSCAIRN_WORKER_DEADLINE", "1", 0 );
                // The callback's slack at or under which the load guard gives notes up (RFC 0045's guard); likewise.
                if( profile.compute.deadlineSlack ) setenv( "OSCAIRN_DEADLINE_SLACK_US", std::to_string( profile.compute.deadlineSlack ).c_str(), 0 );
                // The plugin hosts the plugins in workers share, and the plugins given workers of their own (RFC 0045); likewise.
                if( profile.compute.pluginHosts ) setenv( "OSCAIRN_PLUGIN_HOSTS", std::to_string( profile.compute.pluginHosts ).c_str(), 0 );
                if( std::string own; !profile.compute.ownHost.empty() )
                    { for( const auto& id : profile.compute.ownHost ) own += ( own.empty() ? "" : "," ) + id; setenv( "OSCAIRN_OWN_HOST", own.c_str(), 0 ); }
                // How plugins share worker processes (RFC 0045's plugin groups), and each side's audio cores; likewise.
                if( !profile.compute.workers.empty() ) setenv( "OSCAIRN_WORKERS", profile.compute.workers.c_str(), 0 );
                // The plugins whose real-time instances render a block late (RFC 0045's extra block); likewise.
                if( !profile.compute.workerExtraBlock.empty() ) setenv( "OSCAIRN_WORKER_EXTRA_BLOCK", profile.compute.workerExtraBlock.c_str(), 0 );
                for( const auto& [list, name] : { std::pair{ &profile.compute.engineAudioCores, "OSCAIRN_ENGINE_AUDIO_CORES" }, std::pair{ &profile.compute.workerAudioCores, "OSCAIRN_WORKER_AUDIO_CORES" } } )
                    if( std::string cores; !list->empty() ) { for( auto c : *list ) cores += ( cores.empty() ? "" : "," ) + std::to_string( c ); setenv( name, cores.c_str(), 0 ); }
                profile_ = profile; controllerProfiles_ = controllers; plugins_ = dir; nullAudio_ = audio.nullDevice; // for started()
                // The engine starts, or is reached, off the message thread.
                starting_ = std::async( std::launch::async,
                    [this, plugins = dir.unquoted().toStdString(), path = socket.unquoted().toStdString(), helper, audio] {
                        struct Done { Application* app; ~Done() { juce::MessageManager::callAsync( [a = app] { a->started(); } ); } } done{ this };
                        return std::make_unique<Engine>( plugins, path, helper, audio );
                    } );
            }
            catch( const std::exception& e )
            {
                failed( e.what() );
            }
        }
        // The rest of starting, once the engine has started or failed to.
        void started()
        {
            if( !starting_.valid() )
                return;
            const auto args = juce::StringArray::fromTokens( commandLine_, true );
            const auto& profile = profile_;
            try
            {
                engine_ = starting_.get();
                timing( "engine connected" );
                // The session's setup from the profile (SessionSetup.h): the engine this app starts
                // is not given the profile. This UI's own memory with it: its process's memory now.
                engine_->edit( [profile, shell = residentBytes()]( Control& c ) { setUpSession( c, profile, shell ); } );
                // RFC 0020: the retroactive buffer Capture saves from, as long as was chosen.
                if( const auto error = engine_->setCapture( readCaptureSeconds( configurationFolder(), profile ) ); !error.empty() )
                    std::fprintf( stderr, "oscairn: capture: %s\n", error.c_str() );
                // The Performance last open, now the budget is set (RFC 0028, RFC 0025), off this thread; the
                // engine remembers it. --play plays the startup instrument's sequencer, which an open would stop.
                if( engine_->canPrepareSounds() && !args.contains( "--play" ) ) { SoundAction reopen; reopen.kind = SoundAction::ReopenPerformance; engine_->soundAction( reopen ); }
                if( !startRustUi() ) return;
                if( args.contains( "--play" ) )
                    engine_->setPlaying( true );
            }
            catch( const std::exception& e )
            {
                failed( e.what() );
            }
        }

        // The OS asks to quit (logout, restart): the Rust UI asks about unsaved changes itself (SIGUSR1) and ends once they
        // are answered (rustUiEnded quits then). If it has not ended after quitWaitMs, this app ends it. With no Rust UI
        // running the app quits at once.
        void systemRequestedQuit() override
        {
            if( ui_ <= 0 ) { quit(); return; }
            ::kill( ui_, SIGUSR1 );
            juce::Timer::callAfterDelay( quitWaitMs, [this] {
                if( ui_ > 0 ) { std::fprintf( stderr, "oscairn: the Rust UI did not end after the quit signal; ending it\n" ); ::kill( ui_, SIGTERM ); } } );
        }

        void shutdown() override
        {
            uiWatch_.stopTimer();
            if( ui_ > 0 ) { ::kill( ui_, SIGTERM ); ::waitpid( ui_, nullptr, 0 ); ui_ = -1; }
            if( starting_.valid() ) // quit while starting: the engine is let go here, once started
                try { starting_.get(); } catch( const std::exception& ) {}
            engine_.reset();
            timing( "shut down" );
        }

    private:
        // A test's own program in place of oscairn-ui (tests/desktop_rust_ui.py).
        static juce::String rustUiProgram() { return juce::SystemStats::getEnvironmentVariable( "OSCAIRN_UI_PROGRAM", {} ); }

        // The Rust UI as this app's interface: oscairn-ui beside this program, against this app's engine, in a
        // window of its own at the OS's scale (no profile, so no scale is forced). Its end ends this app.
        bool startRustUi()
        {
            const auto ui = rustUiProgram().isNotEmpty() ? juce::File( rustUiProgram() ) : executableFile().getSiblingFile( "oscairn-ui" );
            if( !ui.existsAsFile() || engine_->socketPath().empty() )
            {
                failed( ui.existsAsFile() ? "no engine socket for the Rust UI" : "no Rust UI at " + ui.getFullPathName() );
                return false;
            }
            try { ui_ = host::spawnChild( { ui.getFullPathName().toStdString(), "--socket", engine_->socketPath(), "--child" }, STDERR_FILENO, { "OSCAIRN_PROFILE=" } ); }
            catch( const std::exception& e ) { failed( juce::String( "the Rust UI did not start: " ) + e.what() ); return false; }
            timing( "rust ui started" );
            uiWatch_.tick = [this] { rustUiEnded(); };
            uiWatch_.startTimer( 100 );
            return true;
        }
        // Its end, for any reason, ends this app; a status other than 0 is this app's too.
        void rustUiEnded()
        {
            int status = 0;
            if( ui_ <= 0 || ::waitpid( ui_, &status, WNOHANG ) != ui_ ) return;
            ui_ = -1; uiWatch_.stopTimer();
            const int code = WIFEXITED( status ) ? WEXITSTATUS( status ) : 1;
            if( code != 0 ) { std::fprintf( stderr, "oscairn: the Rust UI ended (status %d)\n", status ); setApplicationReturnValue( code ); }
            quit();
        }

        void failed( const juce::String& message )
        {
            std::fprintf( stderr, "oscairn-standalone: %s\n", message.toRawUTF8() );
            setApplicationReturnValue( 1 );
            quit();
        }

        std::unique_ptr<Engine> engine_;
        // Starting: the command line, what initialise found for started() and the engine on its way.
        juce::String commandLine_, plugins_;
        bool nullAudio_ = false; // --audio null: the engine opens no MIDI device, nor does this process
        Profile profile_;
        std::vector<Profile> controllerProfiles_;
        std::future<std::unique_ptr<Engine>> starting_;
        // The Rust UI (startRustUi) and its watch.
        pid_t ui_ = -1;
        struct Watch : juce::Timer { std::function<void()> tick; void timerCallback() override { tick(); } } uiWatch_;
    };
}

START_JUCE_APPLICATION( oscairn::standalone::Application )
