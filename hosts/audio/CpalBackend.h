// SPDX-License-Identifier: AGPL-3.0-or-later
#pragma once
// The system's audio devices through cpal, in the shared library hosts/audio-device builds (loaded when the engine starts,
// found beside the program, else where it was built): ALSA on Linux (the FANTOM's device by its address, hw:1,0), Core Audio on macOS.

#include "AudioBackend.h"

namespace oscairn::host
{
    /// Throws std::runtime_error saying what is wrong when the library cannot be loaded.
    std::unique_ptr<AudioBackend> makeCpalBackend();
}
