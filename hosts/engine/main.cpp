// SPDX-License-Identifier: AGPL-3.0-or-later
#include "../audio/AudioEngine.h"
#include "../common/Executable.h"
#include "../common/SessionSetup.h"
#include "oscairn/local_socket.h"
#include "Pump.h"
#ifdef OSCAIRN_CONTROL_RUST
#include "RustEngine.h"
#endif
#include "oscairn/plugin_host.h"
#include <csignal>
#include <cstdlib>
#include <filesystem>
#include <iostream>
#include <stdexcept>
#include "local_transport.h"
#ifdef _WIN32
#include <thread>
#else
#include "EngineProcess.h"
#include <sys/socket.h>
#endif

namespace
{
    volatile std::sig_atomic_t stopping=0;
#ifdef _WIN32
    constexpr const char* executableSuffix=".exe"; // the helpers beside this program
#else
    constexpr const char* executableSuffix="";
#endif

    /// The Performance last open (performance.reopen), asked of `server` (LocalServer or RustServer) as a client would, over a
    /// socket pair whose one end it takes, so it answers the others while it loads (Long requests in docs/control-protocol.md).
    template <typename Server> void reopenLast(Server& server)
    {
        namespace local=oscairn::local;
        static constexpr char request[]="{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"performance.reopen\",\"params\":{}}\n";
        local::Socket ends[2]{local::none,local::none};
        try{local::socketPair(ends);}
        catch(const std::exception& e){std::cerr<<"oscairn-engine: the last Performance is not reopened: "<<e.what()<<'\n';return;}
        if(!server.adopt(ends[0])){local::closeSocket(ends[1]);return;}
        if(local::sendBytes(ends[1],request,sizeof request-1)!=std::ptrdiff_t(sizeof request-1))std::cerr<<"oscairn-engine: the last Performance is not reopened: the request was not sent\n";
        // A half-close: the server answers, then lets the connection go; the reply is not read (the engine logs why one did not open).
#ifdef _WIN32
        ::shutdown(ends[1],SD_SEND);
#else
        ::shutdown(ends[1],SHUT_WR);
#endif
    }
}
int main(int argc,char** argv)
{
    oscairn::ignoreTickSignal();
#ifndef _WIN32
    std::signal(SIGPIPE,SIG_IGN); // its output may be a log reader's pipe (RFC 0038): the engine plays on when the reader is gone
#endif
    std::string plugins,socket;
    bool managed=false,startup=false,play=false;
    oscairn::host::AudioConfiguration audioConfig;
    try { for(int i=1;i<argc;++i)
    {
        const std::string arg=argv[i];
        if(oscairn::host::AudioConfiguration::isOption(arg) && i+1<argc)
        {
            audioConfig.setOption(arg,argv[++i]);continue;
        }
        if(arg=="--managed"){managed=true;continue;}
        if(arg=="--startup-performance"){startup=true;continue;}
        if(arg=="--play"){play=true;continue;}
        if(arg=="--help"){std::cout<<"oscairn-engine --socket /private/directory/control.sock [--plugins DIR]\n  [--input-device NAME] [--output-device NAME]\n  [--audio-inputs none|0,1,...] [--audio-outputs 0,1,...]\n  [--device-channels N] [--sample-rate HZ] [--buffer-frames N]\n  [--panel-device /dev/NAME --panel-map FILE] [--keyboard-device /dev/NAME [--keyboard-local off]] (built with OSCAIRN_ROLAND_FANTOM0)\n  [--input-keys NAME --input-key-map CODE=FUNCTION,...] (an input device's keys, by name; built with OSCAIRN_ROLAND_FANTOM0, Linux)\n  [--device-profile ID|FILE] (the device's control groups, which its panel plays by, until an app sends its own)\n  [--controller FILE]... (a controller's profile, beside the built-in ones)\n  [--audio null] (a device that writes nowhere, at real-time pace, and no MIDI device: for tests)\n  [--startup-performance] (the startup Performance, not the one last open)\n  [--play] (the startup Performance, its sequencer playing)\nChannel indices are zero-based; list order defines logical graph channels.\n";return 0;}
        if((arg=="--socket" || arg=="--plugins") && i+1<argc){(arg=="--socket"?socket:plugins)=argv[++i];continue;}
        std::cerr<<"Unknown or incomplete argument: "<<arg<<'\n';return 2;
    }
    } catch(const std::exception& e){std::cerr<<e.what()<<'\n';return 2;}
    if(socket.empty()){std::cerr<<"--socket is required; its parent must be a private directory owned by this user\n";return 2;}
    // The desktop's profile (--device-profile desktop, as the app gives it): the block, the compute environment and the reliability
    // level, as a device's image passes them itself. Before the memory policy below, which reads the level.
    try { if(!audioConfig.profile.empty())oscairn::standalone::applyDeviceProfile(audioConfig,oscairn::standalone::readProfile(audioConfig.profile),oscairn::standalone::executableFile()); }
    catch(const std::exception& e){std::cerr<<"oscairn-engine: "<<e.what()<<'\n';return 2;}
    // Where the plugins are: plugins/ beside this program (the macOS app, the build), lib/clap beside its folder (an install), else where it was built.
    if(plugins.empty())
    {
        const auto binaryDir=oscairn::standalone::executableFile().parent_path();
        const auto bundled=binaryDir/"plugins",installed=binaryDir.parent_path()/"lib"/"clap";
        std::error_code ec;
        plugins=std::filesystem::is_directory(bundled,ec)?bundled.string():std::filesystem::is_directory(installed,ec)?installed.string():std::string(OSCAIRN_PLUGIN_DIR);
    }
    std::signal(SIGINT,[](int){stopping=1;});std::signal(SIGTERM,[](int){stopping=1;});
#ifdef _WIN32
    // No SIGTERM on Windows: the desktop app asks this process to stop through its event (ui/src/desktop.rs, ask_to_stop).
    if(HANDLE stop=CreateEventW(nullptr,TRUE,FALSE,(L"Local\\oscairn-stop-"+std::to_wstring(GetCurrentProcessId())).c_str()))
        std::thread([stop]{if(WaitForSingleObject(stop,INFINITE)==WAIT_OBJECT_0)stopping=1;}).detach(); // the run loop sees it at its next 5 ms tick
    else std::cerr<<"oscairn-engine: no stop event; only Ctrl-C ends it\n";
    // shortcut: the lease (hosts/process, flock) is POSIX's; the desktop app does not use it. Port it with LockFileEx when one does.
    if(managed){std::cerr<<"oscairn-engine: --managed is not supported on Windows yet\n";return 2;}
#endif
    oscairn::disableTransparentHugePages("oscairn-engine"); // the workers it starts inherit it
    // RFC 0035: on the audio cores before any thread or worker starts, so all of them are there.
    if(const auto missed=oscairn::applyCpuPolicy();!missed.empty())std::cerr<<"oscairn-engine: "<<missed<<'\n';
    // RFC 0025: at instrument and above, locked and last in the out-of-memory order (not -1000: it may be the leak).
    if(const auto missed=oscairn::applyMemoryPolicy(-999);!missed.empty() && std::getenv("OSCAIRN_RELIABILITY"))std::cerr<<"oscairn-engine: "<<missed<<'\n';
    // RFC 0010: every plugin in a worker process, the worker found beside this program (in the app)
    // or where it was built. OSCAIRN_PLUGIN_WORKER overrides it; set but empty, plugins run in the engine.
    auto policy = oscairn::placementPolicy();
    if(!std::getenv("OSCAIRN_PLUGIN_WORKER"))
    {
        std::error_code ec;
        auto worker=oscairn::standalone::executableFile().parent_path()/(std::string("oscairn-plugin-worker")+executableSuffix);
        if(!std::filesystem::is_regular_file(worker,ec))worker=OSCAIRN_PLUGIN_WORKER_PATH;
        if(std::filesystem::is_regular_file(worker,ec))policy.worker=worker.string();
        else std::cerr<<"oscairn-engine: no plugin worker found; plugins run in the engine\n";
    }
    // RFC 0005: a loaded plugin's preset listing runs the plugin's provider in this scan
    // helper, never on this process's control thread. OSCAIRN_PLUGIN_SCAN overrides it.
    if(policy.scan.empty())
    {
        std::error_code ec;
        auto scan=oscairn::standalone::executableFile().parent_path()/(std::string("oscairn-plugin-scan")+executableSuffix);
        if(!std::filesystem::is_regular_file(scan,ec))scan=OSCAIRN_PLUGIN_SCAN_PATH;
        if(std::filesystem::is_regular_file(scan,ec))policy.scan=scan.string();
    }
    oscairn::setPlacementPolicy(policy);
    try
    {
#ifndef _WIN32
        std::unique_ptr<oscairn::host::EngineLease> lease;
        if(managed)lease=std::make_unique<oscairn::host::EngineLease>(socket);
#endif
#ifdef OSCAIRN_CONTROL_RUST
        // RFC 0049 step 4: AudioEngine on the Rust Session, the Rust LocalServer on its socket (RustSession.h says what they do not do yet).
        oscairn::host::AudioEngine audio(plugins,std::move(audioConfig));
        oscairn::host::RustServer server(audio.session(),managed,stopping);
        server.listen(socket,[&audio]{audio.wake();});
        audio.setServiced([&server]{server.poll();}); // what changed goes out after each service tick
        std::cout<<"oscairn-engine: listening on "<<socket<<std::endl;
        if(!managed && !startup && !play)reopenLast(server);
        if(play)audio.session().setPlaying(true);
        audio.run(stopping);
        audio.setServiced({});
        return 0;
#else
        oscairn::host::AudioEngine audio(plugins,std::move(audioConfig));
        oscairn::LocalServer server(audio.control());server.listen(socket);
        oscairn::host::Pump pump(server,managed,stopping,[&audio]{audio.wake();});
        audio.setServiced([&pump]{pump.poll();}); // what changed goes out after each service tick
        std::cout<<"oscairn-engine: listening on "<<socket<<std::endl;
        // A desktop app that started this engine asks for the last Performance itself.
        if(!managed && !startup && !play)reopenLast(server);
        if(play)audio.control().setPlaying(true); // the startup instrument's sequencer, which an open would stop
        audio.run(stopping); // sleeps until a request or the next 5 ms tick; a signal ends it
        audio.setServiced({});
        return pump.result;
#endif
    }
    catch(const std::exception& e){std::cerr<<(std::getenv("OSCAIRN_LOG_DIR")?"<3>":"")<<"oscairn-engine: "<<e.what()<<'\n';return 1;}
}
