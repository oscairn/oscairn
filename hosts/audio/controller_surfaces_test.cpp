// SPDX-License-Identifier: AGPL-3.0-or-later
//
// A Mackie Control surface driven by the engine (ControllerSurfaces) on a session, with no MIDI
// device: messages from a bound input play on the parts (fader, mute, solo; the transport's state
// is the audio thread's, so Play and Stop are covered by control_surface.cpp's mapping only),
// those from another input are left alone, and what changed goes back through `send`.
#include "ControllerSurfaces.h"
#include <cmath>
#include <cstdio>

using namespace oscairn;

int main()
{
    int failures = 0;
    auto check = [&](bool ok, const std::string& what) { std::fprintf(stderr, "%s: %s\n", ok ? "ok" : "FAIL", what.c_str()); if(!ok) ++failures; };

    Session session(48000, 128);
    const auto part = session.addPart("A");
    session.commit();
    host::ControllerSurfaces surfaces(session);
    const host::ControllerSurfaces::Key port{"mcu", 1};
    surfaces.bind({{5, port}}, {{port, true}}, true);
    std::vector<std::vector<uint8_t>> sent;
    auto service = [&] { surfaces.service([&](const host::ControllerSurfaces::Key& to, const uint8_t* bytes, size_t size) { check(to.device == "mcu" && to.port == 1, "feedback goes to the surface's port"); sent.emplace_back(bytes, bytes + size); }); };
    auto send = [&](uint8_t source, std::vector<uint8_t> bytes) { surfaces.midi(source, bytes.data(), bytes.size()); service(); };
    auto state = [&] { for(const auto& p : session.graphState().parts) if(p.id == part) return p; return Part{}; };

    send(6, {0x90, 0x10, 127});
    check(!state().mute, "a message from an input that is not a bound port plays nothing");
    send(5, {0xE0, 0x00, 0x40});
    check(std::abs(state().level - 8192.0 / 16383) < 0.01, "the first fader sets the first part's level");
    send(5, {0x90, 0x10, 127});
    check(state().mute, "Mute on the first strip mutes it");
    send(5, {0x90, 0x08, 127});
    check(state().solo, "Solo on the first strip solos it");
    check(!sent.empty(), "LEDs and faders go back to the surface");
    surfaces.bind({}, {}, false);
    sent.clear();
    send(5, {0x90, 0x10, 127});
    check(state().mute && sent.empty(), "unbound, the surface plays nothing and sends nothing");

    std::fprintf(stderr, "%d failures\n", failures);
    return failures ? 1 : 0;
}
