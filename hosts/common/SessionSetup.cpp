// SPDX-License-Identifier: AGPL-3.0-or-later
#include "SessionSetup.h"
#include "AppManifest.h"
#include <algorithm>
#include <cstdio>
#include <cstdlib>
#include <filesystem>
#include <fstream>
#include <iterator>
#ifdef _WIN32
#include <stdlib.h> // _putenv_s
#else
#include <pwd.h>
#include <unistd.h>
#endif

namespace oscairn::standalone
{
    namespace
    {
        namespace fs = std::filesystem;
        fs::path captureFile(const fs::path& configuration) { return configuration / "capture"; }

        // The capture buffer's choices (issue #19): Off, 10, 15, 30, 60 or 120 seconds, at most the
        // device's maximum. A value between them (a saved length from before the setting) snaps down
        // to the nearest choice, so the buffer is always a choice.
        double discreteCaptureSeconds(double seconds, int max)
        {
            if( seconds <= 0 ) return 0;
            const long cap = std::min( long( seconds ), max > 0 ? long( max ) : 120l );
            static const int choices[] = {120, 60, 30, 15, 10};
            for( const int c : choices ) if( c <= cap ) return c;
            return 0; // the cap is below the shortest choice: Off
        }
    }

    void setUpSession(Control& c, const Profile& profile, uint64_t shell)
    {
        // RFC 0025: with the profile's memory classes, the device's memory less what is reserved.
        Control::Budget budget{ profile.cpuBudget(), profile.memoryBudget() };
        budget.available = uint64_t( profile.compute.availableMemory ) << 20; // RFC 0045: instances kept warm give it back
        std::vector<Control::AppMemory> always;
        if( profile.memoryClasses() )
        {
            constexpr uint64_t MiB = 1ull << 20;
            budget.device = uint64_t( profile.compute.memory ) * MiB;
            budget.system = uint64_t( profile.compute.osMemory ) * MiB;
            budget.floor = uint64_t( profile.compute.performanceMemory ) * MiB;
            budget.margin = profile.memoryMargin();
            budget.appCap = uint64_t( profile.compute.reservedAppMemory ) * MiB;
            // An app that is a process, at its manifest's reservation; Oscairn's in-process apps at their placeholders.
            const auto manifests = findApps( appsFolder() );
            for( const auto& a : profile.alwaysAvailable )
            {
                const auto m = std::find_if( manifests.begin(), manifests.end(), [&]( const AppManifest& x ) { return x.id == a; } );
                always.push_back( { a, ( m != manifests.end() ? m->reserve : uint64_t( Profile::appMemory( a ) ) ) * MiB } );
            }
            if( budget.system + shell + budget.floor + budget.margin > budget.device )
            {
                std::fprintf( stderr, "oscairn: memory classes off: the OS, the UI, the floor and the margin exceed the device's memory\n" );
                budget.device = budget.system = budget.floor = budget.margin = budget.appCap = 0; always.clear();
            }
        }
        c.setBudget( budget );
        if( shell ) c.setShellMemory( shell );
        // RFC 0031: the package repositories its image ships, and whether it hides the official one.
        std::vector<Control::Repository> shipped;
        for( const auto& r : profile.repositories ) shipped.push_back( { r.address, r.name, r.key, "device" } );
        c.setDeviceRepositories( shipped, profile.hideOfficial );
        if( !always.empty() ) c.setAlwaysAvailable( always ); // last: refused when they do not fit (std::invalid_argument)
        // The capture buffer's setting bounds (issue #19): the device's default and the most
        // seconds its memory allows; 30 s and 120 s when the profile does not say.
        c.setCaptureBufferPolicy( discreteCaptureSeconds( profile.compute.captureSeconds >= 0 ? profile.compute.captureSeconds : 30, profile.compute.captureBufferMax ),
                                  profile.compute.captureBufferMax > 0 ? std::min( long( profile.compute.captureBufferMax ), 3600l ) : 120 );
    }

    void applyDeviceProfile(host::AudioConfiguration& audio, const Profile& profile, const fs::path& program)
    {
        if(!profile.platform.runtime.empty()) return;
        if(audio.bufferFrames == 0 && profile.audio.block > 0) audio.bufferFrames = uint32_t(profile.audio.block);
        if(audio.inputDevice.empty() && audio.outputDevice.empty() && !audio.explicitOutputs && audio.inputs.empty() && !audio.deviceChannels && !audio.sampleRate)
            profile.configureAudio(audio);
        // Its panel, when it has one that is not MIDI; its map beside the program (share/oscairn/panels) unless the profile gives a path.
        if(!profile.panel.device.empty())
        {
#if OSCAIRN_ROLAND_FANTOM0
            if(audio.panelDevice.empty()) audio.panelDevice = profile.panel.device;
            if(audio.panelMap.empty()) audio.panelMap = fs::path(profile.panel.map).is_absolute() ? profile.panel.map
                : (program.parent_path().parent_path() / "share/oscairn/panels" / profile.panel.map).lexically_normal().string();
#else
            (void)program;
            std::fprintf(stderr, "oscairn: %s's panel is not read: this build has no reader for it (OSCAIRN_ROLAND_FANTOM0)\n", profile.name.c_str());
#endif
        }
        if(!profile.keyboard.device.empty())
        {
#if OSCAIRN_ROLAND_FANTOM0
            if(audio.keyboardDevice.empty()) { audio.keyboardDevice = profile.keyboard.device; audio.keyboardLocalOff = profile.keyboard.localOff; }
#else
            std::fprintf(stderr, "oscairn: %s's keys are not read: this build has no reader for them (OSCAIRN_ROLAND_FANTOM0)\n", profile.name.c_str());
#endif
        }
        if(!profile.inputKeys.name.empty())
        {
#if OSCAIRN_ROLAND_FANTOM0 && defined(__linux__)
            if(audio.inputKeys.empty())
            {
                audio.inputKeys = profile.inputKeys.name;
                for(const auto& [function, code] : profile.inputKeys.keys) audio.inputKeyMap[uint16_t(code)] = function;
            }
#else
            std::fprintf(stderr, "oscairn: %s's input keys are not read: this build has no reader for them (OSCAIRN_ROLAND_FANTOM0, Linux)\n", profile.name.c_str());
#endif
        }
        // RFC 0025: the reliability level reaches the engine and its workers, which lock their memory and take their places in
        // the out-of-memory order on Linux. The rest: the cores the audio threads may run on (realtime.h), the workers' allowance,
        // spin, deadline, slack, hosts, sharing, extra block and each side's cores (RFC 0045); one already set wins.
#ifdef _WIN32
        auto set = [](const char* name, const std::string& value) { if(!value.empty() && !std::getenv(name)) _putenv_s(name, value.c_str()); };
#else
        auto set = [](const char* name, const std::string& value) { if(!value.empty()) setenv(name, value.c_str(), 0); };
#endif
        auto join = [](const auto& list) { std::string out; for(const auto& v : list) { if(!out.empty()) out += ','; out += std::to_string(v); } return out; };
        const auto& c = profile.compute;
        set("OSCAIRN_RELIABILITY", profile.reliability);
        set("OSCAIRN_AUDIO_THREAD_CORES", join(c.audioThreadCores));
        if(c.workerAllowance) set("OSCAIRN_WORKER_BUDGET_US", std::to_string(c.workerAllowance));
        if(c.workerSpin) set("OSCAIRN_WORKER_SPIN_US", std::to_string(c.workerSpin));
        if(c.workerDeadline) set("OSCAIRN_WORKER_DEADLINE", "1");
        if(c.deadlineSlack) set("OSCAIRN_DEADLINE_SLACK_US", std::to_string(c.deadlineSlack));
        if(c.pluginHosts) set("OSCAIRN_PLUGIN_HOSTS", std::to_string(c.pluginHosts));
        std::string own;
        for(const auto& id : c.ownHost) own += (own.empty() ? "" : ",") + id;
        set("OSCAIRN_OWN_HOST", own);
        set("OSCAIRN_WORKERS", c.workers);
        set("OSCAIRN_WORKER_EXTRA_BLOCK", c.workerExtraBlock);
        set("OSCAIRN_ENGINE_AUDIO_CORES", join(c.engineAudioCores));
        set("OSCAIRN_WORKER_AUDIO_CORES", join(c.workerAudioCores));
    }

    double readCaptureSeconds(const fs::path& configuration, const Profile& profile)
    {
        std::string saved;
        if(std::ifstream in(captureFile(configuration), std::ios::binary); in) saved.assign(std::istreambuf_iterator<char>(in), {});
        const auto first = saved.find_first_not_of(" \t\r\n"), last = saved.find_last_not_of(" \t\r\n");
        saved = first == std::string::npos ? std::string() : saved.substr(first, last - first + 1);
        if(!saved.empty() && saved.find_first_not_of("0123456789.") == std::string::npos) return discreteCaptureSeconds(std::strtod(saved.c_str(), nullptr), profile.compute.captureBufferMax);
        if(profile.compute.captureSeconds >= 0) return discreteCaptureSeconds(profile.compute.captureSeconds, profile.compute.captureBufferMax); // the device's own
        return discreteCaptureSeconds(30, profile.compute.captureBufferMax); // issue #19's default
    }

    void writeCaptureSeconds(const fs::path& configuration, double seconds)
    {
        std::error_code ec;
        fs::create_directories(configuration, ec);
        const auto file = captureFile(configuration);
        auto temporary = file; temporary += ".tmp";
        char text[64]; std::snprintf(text, sizeof text, "%.0f\n", seconds);
        { std::ofstream out(temporary, std::ios::binary | std::ios::trunc); out << text; if(!out) return; }
        fs::rename(temporary, file, ec);
    }

    fs::path configurationFolder()
    {
        auto variable = [](const char* name) { const char* v = std::getenv(name); return std::string(v ? v : ""); };
        if(const auto env = variable("OSCAIRN_CONFIG_HOME"); !env.empty()) return env;
#ifdef _WIN32
        // The library's folder (core/control/src/library.cpp), as on macOS; ui/src/settings.rs has the same.
        if(const wchar_t* data = _wgetenv(L"APPDATA"); data && *data) return fs::path(data) / "Oscairn";
        return {};
#else
        auto home = [&] {
            if(const auto h = variable("HOME"); !h.empty()) return fs::path(h);
            const auto* entry = ::getpwuid(::getuid());
            return fs::path(entry ? entry->pw_dir : "/");
        };
#ifdef __APPLE__
        return home() / "Library/Application Support/Oscairn";
#else
        const auto xdg = variable("XDG_CONFIG_HOME");
        return (!xdg.empty() ? fs::path(xdg) : home() / ".config") / "Oscairn";
#endif
#endif
    }
}
