// SPDX-License-Identifier: AGPL-3.0-or-later
// The desktop's own profile, read from the computer (--device-profile desktop). No screen: the Rust UI
// is the window and sizes itself.
#include "../common/Profile.h"
#include <juce_core/juce_core.h>
#include <algorithm>
#include <stdexcept>
#include <thread>

namespace oscairn::standalone
{
    Profile Profile::desktop()
    {
        Profile p;
        p.id = "desktop"; p.name = "This computer";
#if JUCE_MAC
        p.platform.os = "macos";
#elif JUCE_WINDOWS
        p.platform.os = "windows";
#else
        p.platform.os = "linux";
#endif
#if JUCE_ARM
        p.platform.cpu = "arm64";
#else
        p.platform.cpu = "x86_64";
#endif
        p.compute.cores = int(std::max(1u, std::thread::hardware_concurrency()));
        p.compute.memory = juce::SystemStats::getMemorySizeInMegabytes();
        p.reliability = "desktop";
        p.install = {"desktop", "none", "separate", 1};
        p.apps = {"oscairn.performance", "oscairn.library", "oscairn.setlist", "oscairn.recordings", "oscairn.settings"};
        p.alwaysAvailable = {"oscairn.performance", "oscairn.library"};
        return p;
    }

    Profile loadProfile(const std::string& nameOrFile)
    {
        if(nameOrFile.empty() || nameOrFile == "desktop") return Profile::desktop();
        auto p = readProfile(nameOrFile);
        if(p.controller()) throw std::invalid_argument("profile: " + p.id + " is a controller's profile: it joins the device's when connected");
        return p;
    }
}
