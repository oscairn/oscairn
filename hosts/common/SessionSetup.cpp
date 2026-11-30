// SPDX-License-Identifier: AGPL-3.0-or-later
#include "SessionSetup.h"
#include "AppManifest.h"
#include <algorithm>
#include <cstdio>
#include <cstdlib>

namespace oscairn::standalone
{
    namespace
    {
        juce::File captureFile(const juce::File& configuration) { return configuration.getChildFile("capture"); }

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

    void applyDeviceProfile(host::AudioConfiguration& audio, const Profile& profile, const juce::File& program)
    {
        if(!profile.platform.runtime.empty()) return;
        juce::ignoreUnused(program);
        if(audio.bufferFrames == 0 && profile.audio.block > 0) audio.bufferFrames = uint32_t(profile.audio.block);
        if(audio.inputDevice.empty() && audio.outputDevice.empty() && !audio.explicitOutputs && audio.inputs.empty() && !audio.deviceChannels && !audio.sampleRate)
            profile.configureAudio(audio);
        // Its panel, when it has one that is not MIDI; its map beside the program (share/oscairn/panels) unless the profile gives a path.
        if(!profile.panel.device.empty())
        {
#if OSCAIRN_ROLAND_FANTOM0
            if(audio.panelDevice.empty()) audio.panelDevice = profile.panel.device;
            if(audio.panelMap.empty()) audio.panelMap = juce::File::isAbsolutePath(profile.panel.map) ? profile.panel.map
                : program.getParentDirectory().getSiblingFile("share/oscairn/panels").getChildFile(profile.panel.map).getFullPathName().toStdString();
#else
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
        auto set = [](const char* name, const std::string& value) { if(!value.empty()) setenv(name, value.c_str(), 0); };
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

    double readCaptureSeconds(const juce::File& configuration, const Profile& profile)
    {
        const auto saved = captureFile(configuration).loadFileAsString().trim();
        if(saved.isNotEmpty() && saved.containsOnly("0123456789.")) return discreteCaptureSeconds(saved.getDoubleValue(), profile.compute.captureBufferMax);
        if(profile.compute.captureSeconds >= 0) return discreteCaptureSeconds(profile.compute.captureSeconds, profile.compute.captureBufferMax); // the device's own
        return discreteCaptureSeconds(30, profile.compute.captureBufferMax); // issue #19's default
    }

    void writeCaptureSeconds(const juce::File& configuration, double seconds)
    {
        configuration.createDirectory();
        captureFile(configuration).replaceWithText(juce::String(seconds, 0) + "\n");
    }

    juce::File configurationFolder()
    {
        if(const auto env = juce::SystemStats::getEnvironmentVariable("OSCAIRN_CONFIG_HOME", {}); env.isNotEmpty()) return juce::File(env);
#if JUCE_MAC
        return juce::File::getSpecialLocation(juce::File::userApplicationDataDirectory).getChildFile("Application Support/Oscairn");
#elif JUCE_LINUX
        const auto xdg = juce::SystemStats::getEnvironmentVariable("XDG_CONFIG_HOME", {});
        return (xdg.isNotEmpty() ? juce::File(xdg) : juce::File::getSpecialLocation(juce::File::userHomeDirectory).getChildFile(".config")).getChildFile("Oscairn");
#else
        return juce::File::getSpecialLocation(juce::File::userApplicationDataDirectory).getChildFile("Oscairn");
#endif
    }
}
