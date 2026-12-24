// SPDX-License-Identifier: AGPL-3.0-or-later
//
// RFC 0011's instant controls: a controller's MIDI into the engine moves what its control plays
// within one block, with no control thread, socket or plan compile on the way; and pickup,
// latching and momentary buttons, relative encoders and groups' rows behave as the app's
// mapping did; a device's PLAY and STOP buttons start and stop the transport; and, with the engine's threads as they run, how long a move takes to be heard
// (MIDI to the rendered level, paced like an audio device, judged in blocks rendered) and to
// reach a client's cached values over the socket (what a UI shows, judged against the clock).
#include "oscairn/session.h"
#include "oscairn/json_rpc.h"
#include "oscairn/local_socket.h"
#include "oscairn/remote_control.h"
#include "AllocationGuard.h"

#include <algorithm>
#include <array>
#include <atomic>
#include <chrono>
#include <cmath>
#include <cstdio>
#include <fcntl.h>
#include <filesystem>
#include <fstream>
#include <functional>
#include <sstream>
#include <cstdlib>
#include <unistd.h>
#include <random>
#include <string>
#include <sys/socket.h>
#include <thread>
#include <vector>

using namespace oscairn;

namespace
{
    int failures = 0;
    void check(bool ok, const std::string& what) { if(!ok) { std::fprintf(stderr, "FAIL: %s\n", what.c_str()); ++failures; } }
    bool near(double a, double b) { return std::abs(a - b) < 1e-5; }

    constexpr uint32_t frames = 64;
    constexpr uint8_t smk = 5, other = 6; // the inputs' source numbers
    using Role = ControlGroup::Role;
    using Message = ControlGroup::Midi::Message;

    ControlGroup group(Role role, const char* kind, uint32_t count, std::vector<uint8_t> numbers)
    {
        ControlGroup g{role, kind, count};
        g.midi.device = "smk"; g.midi.numbers = std::move(numbers);
        return g;
    }

    // One block, as the audio thread renders it: the control thread does nothing meanwhile.
    float render(Session& s)
    {
        std::array<float, frames> l{}, r{};
        float* out[2]{l.data(), r.data()};
        forbidAllocation = true;
        const bool ok = s.process(nullptr, 0, out, 2, frames);
        forbidAllocation = false;
        check(ok, "render");
        return l[frames - 1];
    }
    // Before an audio thread starts: the fixture asks for a restart (its gain above .9) once a block
    // hands it the gain service() sent, and the next service() makes it under the plugin's gate. A
    // block the audio thread renders meanwhile is silent and resets the plugin (a busy gate can
    // discard a release), cutting the note held for the whole test: so the restart comes first.
    void settle(Session& s) { s.service(); render(s); s.service(); }
    void cc(Session& s, uint8_t number, uint8_t value, uint8_t source = smk)
    {
        const uint8_t bytes[3]{0xB0, number, value};
        s.controllerMidi(source, bytes, 3);
    }

    void mapping(const char* fixture)
    {
        Session s(48000, frames);
        const auto a = s.add("a", fixture, "org.kick.test.synth"), b = s.add("b", fixture, "org.kick.test.synth");
        s.setParameter(a, 7, .5); s.setParameter(b, 7, .25);
        const auto pa = s.addPart("A"), pb = s.addPart("B");
        s.insertIntoPart(pa, 0, a); s.insertIntoPart(pb, 0, b); s.commit();
        // The wheel plays a control whose target is A's level, as "Drifting"'s mod wheel.
        const auto wheel = s.addMacro("Mod Wheel");
        MacroTarget t; t.kind = MacroTarget::Kind::PartLevel; t.part = pa; t.curve = MacroTarget::Curve::Logarithmic; t.start = .707; t.end = .0021;
        s.setMacroTargets(wheel, {t});
        s.assign("wheel:1", {Assignment::Kind::Control, 0, 0, wheel});
        s.assign("knob:2", {Assignment::Kind::Parameter, a, 7, 0});
        // An SMK-like controller: two faders, two knobs (the second relative), the mod wheel,
        // latching and momentary mute buttons, and two knobs in two rows of their own numbers.
        auto knobs = group(Role::Assign, "knobs", 2, {48, 49}); knobs.midi.encodings = {Encoding::Absolute, Encoding::TwosComplement};
        auto mod = group(Role::Assign, "wheels", 1, {1}); mod.functions = {"modulation"};
        auto latching = group(Role::Assign, "buttons", 2, {30, 31}); latching.midi.latch = true;
        auto momentary = group(Role::Assign, "buttons", 2, {40, 41});
        auto rows = group(Role::Assign, "knobs", 2, {17, 18, 21, 22}); rows.rows = {{"Assign 1", BankKind::Assign}, {"Assign 2", BankKind::Assign}};
        s.setControllers({group(Role::Assign, "faders", 2, {68, 69}), knobs, mod, latching, momentary, rows}, {{"SMK-37 Elite -Master", "smk", 1}});
        Control::SessionStatus status; status.midiInputs = {{MidiEndpoint::Kind::Usb, smk, "SMK-37 Elite -Master"}, {MidiEndpoint::Kind::Usb, other, "Another"}};
        s.setHostStatus(status);
        s.service();
        s.note(true, 60, 1); render(s); render(s);
        check(near(render(s), .75), "both parts sound: A .5, B .25");
        const auto plans = s.plansCompiled();

        // A fader: picked up at its value, then followed, heard at the next block, before the
        // control thread has run at all.
        cc(s, 68, 127); cc(s, 68, 64);
        const double level = 64 / 127.0;
        check(near(render(s), .5 * level + .25), "fader 1 moves A's level within one block");
        check(s.parts()[0].level == 1, "with no control thread on the way: the model has not seen it yet");
        s.service();
        check(near(s.parts()[0].level, level), "then the control thread brings the model up to date");
        const auto state = s.controllerState();
        check(state.touched == "fader:1" && state.touches == 2, "the control moved last, for learn: " + state.touched);
        cc(s, 68, 127, other); check(near(render(s), .5 * level + .25), "another input's message is not the controller's");

        // Pickup: moved on screen, the fader waits until it reaches or crosses the new value.
        s.setPartLevel(pa, .2, false); s.commit(); s.service(); render(s);
        cc(s, 68, 100); check(near(render(s), .5 * .2 + .25), "picked up: the fader away from the new level does nothing");
        cc(s, 68, 10); check(near(render(s), .5 * 10 / 127.0 + .25), "crossing it, the fader takes over");

        // The mod wheel through its control: A's level by the control's curve, at the next block.
        cc(s, 1, 0); cc(s, 1, 127);
        check(near(render(s), .5 * (t.start + (t.end - t.start) * t.shape(1)) + .25), "the wheel's control sets A's level within one block: " + std::to_string(render(s)));
        s.service();
        double value = -1; for(const auto& m : s.graphState().macros) if(m.id == wheel) value = m.value;
        check(value == 1 && near(s.parts()[0].level, t.start + (t.end - t.start) * t.shape(1)), "the control's value and A's level in the model");
        const double quiet = .5 * s.parts()[0].level;

        // Buttons: a latching one sets B's mute from its state; a momentary one toggles it on each press.
        cc(s, 31, 127); check(near(render(s), quiet), "a latching button mutes B within one block");
        cc(s, 31, 0); check(near(render(s), quiet + .25), "and unmutes it when released");
        s.service();
        cc(s, 41, 127); check(near(render(s), quiet), "a momentary button's press mutes B");
        cc(s, 41, 0); check(near(render(s), quiet), "its release does nothing");
        s.service();
        cc(s, 41, 127); check(near(render(s), quiet + .25), "the next press unmutes it");
        check(s.plansCompiled() == plans, "no plan compiled for any of it: " + std::to_string(s.plansCompiled() - plans));

        // A relative knob on a parameter: a step of 1/127 per unit from where it is, set by the
        // control thread (the plugin's parameters are set there).
        s.service();
        const auto info = s.parameterInfo(a, 7);
        const double before = (s.parameter(a, 7) - info.minimum) / (info.maximum - info.minimum);
        cc(s, 49, 3);
        s.service();
        const double after = (s.parameter(a, 7) - info.minimum) / (info.maximum - info.minimum);
        check(near(after, before + 3 / 127.0), "a relative knob steps its parameter by three: " + std::to_string(after - before));
        cc(s, 49, 126); s.service(); // two's complement: 126 is two steps down
        check(near((s.parameter(a, 7) - info.minimum) / (info.maximum - info.minimum), before + 1 / 127.0), "and back by two");

        // A row's own numbers move its group to that row.
        cc(s, 21, 64); s.service();
        const auto positions = s.controllerState().positions;
        check(positions.size() == 6 && positions[5] == 1, "a row's number moves its group to the second row");
        Control::ControlView view; view.positions = {{5, 0}};
        s.setControlView(view);
        check(s.controllerState().positions[5] == 0, "and the screen moves it back");
        bool refused = false; view.positions = {{6, 0}}; try { s.setControlView(view); } catch(const std::invalid_argument&) { refused = true; }
        check(refused, "a group that is not there is refused");
    }

    // A plugin's parameter played by a controller, on its own and as a control's target: heard at
    // the next block with the control thread not run at all (as while it reads a Performance),
    // then in the model once it runs, and not undone by the older value it sends the plugin.
    void parameters(const char* fixture)
    {
        Session s(48000, frames);
        const auto a = s.add("a", fixture, "org.kick.test.synth"), b = s.add("b", fixture, "org.kick.test.synth");
        s.setParameter(a, 7, .5); s.setParameter(b, 7, .25);
        const auto pa = s.addPart("A"), pb = s.addPart("B");
        s.insertIntoPart(pa, 0, a); s.insertIntoPart(pb, 0, b); s.commit();
        // The fixture's gain is its level: past .9 it asks for a restart, so the control stops at .8.
        const auto control = s.addMacro("Gain");
        MacroTarget t; t.kind = MacroTarget::Kind::Parameter; t.node = b; t.param = 7; t.start = 0; t.end = .8;
        s.setMacroTargets(control, {t});
        s.assign("knob:1", {Assignment::Kind::Parameter, a, 7, 0});
        s.assign("wheel:1", {Assignment::Kind::Control, 0, 0, control});
        auto mod = group(Role::Assign, "wheels", 1, {1}); mod.functions = {"modulation"};
        s.setControllers({group(Role::Assign, "knobs", 1, {48}), mod}, {{"SMK-37 Elite -Master", "smk", 1}});
        Control::SessionStatus status; status.midiInputs = {{MidiEndpoint::Kind::Usb, smk, "SMK-37 Elite -Master"}};
        s.setHostStatus(status);
        s.service();
        s.note(true, 60, 1); render(s); render(s);
        check(near(render(s), .75), "both parts sound: A .5, B .25");

        // The knob picked up at A's gain, then turned: heard at the next block.
        cc(s, 48, 60); cc(s, 48, 70); cc(s, 48, 32); // crossing .5, not past .9
        const double knob = 32 / 127.0;
        check(near(render(s), knob + .25), "a knob on A's gain heard within one block, the control thread not run: " + std::to_string(render(s)));
        // The wheel's control on B's gain.
        cc(s, 1, 0); cc(s, 1, 64);
        const double wheel = .8 * 64 / 127.0;
        check(near(render(s), knob + wheel), "the wheel's control sets B's gain within one block: " + std::to_string(render(s)));
        auto controlValue = [&] { for(const auto& m : s.graphState().macros) if(m.id == control) return m.value; return -1.0; };
        check(controlValue() == 0, "with no control thread on the way: the model's control has not moved yet");
        s.service();
        check(near(s.parameter(a, 7), knob) && near(s.parameter(b, 7), wheel) && near(controlValue(), 64 / 127.0), "then the control thread brings the model up to date");
        check(near(render(s), knob + wheel) && near(render(s), knob + wheel), "and its values sent to the plugins are the same");
        // A move after the control thread took the last: the older value it sends in the same block
        // goes before the newer one.
        cc(s, 48, 40); s.service(); cc(s, 48, 50);
        check(near(render(s), 50 / 127.0 + wheel) && near(render(s), 50 / 127.0 + wheel), "the newer move is the one heard: " + std::to_string(render(s)));
        s.service();
        check(near(s.parameter(a, 7), 50 / 127.0) && near(render(s), 50 / 127.0 + wheel), "and the model's");
    }

    // A control morphing between two scenes, played by a controller: the parts' levels, a pan and
    // a plugin's parameter at the blend heard at the next block with the control thread not run,
    // and no plan compiled; then the model's, the same.
    void morphs(const char* fixture)
    {
        Session s(48000, frames);
        const auto a = s.add("a", fixture, "org.kick.test.synth"), b = s.add("b", fixture, "org.kick.test.synth");
        s.setParameter(a, 7, .5); s.setParameter(b, 7, .25);
        const auto pa = s.addPart("A"), pb = s.addPart("B");
        s.insertIntoPart(pa, 0, a); s.insertIntoPart(pb, 0, b); s.commit();
        s.setPartLevel(pa, .2, false); s.commit(); const auto one = s.addScene("One");
        s.setPartLevel(pa, .8, false); s.setPartPan(pa, .5); s.setPartLevel(pb, .5, false); s.setParameter(b, 7, .75); s.commit(); s.service();
        const auto two = s.addScene("Two");
        const auto control = s.addMacro("Morph");
        MacroTarget t; t.kind = MacroTarget::Kind::Morph; t.sceneFrom = one; t.sceneTo = two;
        s.setMacroTargets(control, {t});
        s.assign("wheel:1", {Assignment::Kind::Control, 0, 0, control});
        auto mod = group(Role::Assign, "wheels", 1, {1}); mod.functions = {"modulation"};
        s.setControllers({mod}, {{"SMK-37 Elite -Master", "smk", 1}});
        Control::SessionStatus status; status.midiInputs = {{MidiEndpoint::Kind::Usb, smk, "SMK-37 Elite -Master"}};
        s.setHostStatus(status);
        s.selectScene(one); s.service();
        s.note(true, 60, 1); render(s); render(s);
        check(near(render(s), .5 * .2 + .25), "scene One: A at .2, B at 1");
        const auto plans = s.plansCompiled();

        // The wheel picked up at 0, then halfway: A's level and pan, B's level and gain, blended.
        cc(s, 1, 0); cc(s, 1, 64);
        const double x = 64 / 127.0, level = .2 + .6 * x, pan = .5 * x, other = 1 - .5 * x, gain = .25 + .5 * x;
        const double heard = .5 * level * (1 - pan) + other * gain;
        check(near(render(s), heard), "the morph heard within one block, the control thread not run: " + std::to_string(render(s)) + ", not " + std::to_string(heard));
        check(s.parts()[0].level == .2, "with no control thread on the way: the model has not seen it yet");
        s.service();
        check(near(s.parts()[0].level, level) && near(s.parts()[0].pan, pan) && near(s.parts()[1].level, other) && near(s.parameter(b, 7), gain), "then the control thread brings the model up to date");
        check(near(render(s), heard) && near(render(s), heard), "and what it sends is the same");
        // All the way: scene Two as it is.
        cc(s, 1, 127);
        check(near(render(s), .5 * .8 * .5 + .5 * .75), "the morph's end heard within one block: " + std::to_string(render(s)));
        s.service();
        check(near(render(s), .5 * .8 * .5 + .5 * .75), "and the model's");
        check(s.plansCompiled() == plans, "no plan compiled for any of it: " + std::to_string(s.plansCompiled() - plans));
    }

    // A control whose target is a part's send to a bus (a reverb send, as a converted sound's mod
    // wheel has it), played by a controller: heard at the next block with the control thread not
    // run, no plan compiled; then in the model.
    void sends(const char* fixture)
    {
        Session s(48000, frames);
        const auto a = s.add("a", fixture, "org.kick.test.synth"), wet = s.add("wet", fixture, "org.kick.test.effect");
        s.setParameter(a, 7, .5); s.setParameter(wet, 7, .5);
        const auto pa = s.addPart("A"), room = s.addPart("Room", {PartInput::Kind::Bus});
        s.insertIntoPart(pa, 0, a); s.insertIntoPart(room, 0, wet); s.setSend(pa, room, .25); s.commit();
        const auto control = s.addMacro("Reverb");
        MacroTarget t; t.kind = MacroTarget::Kind::SendLevel; t.part = pa; t.bus = room;
        s.setMacroTargets(control, {t});
        s.assign("wheel:1", {Assignment::Kind::Control, 0, 0, control});
        auto mod = group(Role::Assign, "wheels", 1, {1}); mod.functions = {"modulation"};
        s.setControllers({mod}, {{"SMK-37 Elite -Master", "smk", 1}});
        Control::SessionStatus status; status.midiInputs = {{MidiEndpoint::Kind::Usb, smk, "SMK-37 Elite -Master"}};
        s.setHostStatus(status);
        s.service();
        s.note(true, 60, 1); render(s); render(s);
        cc(s, 1, 0); render(s); s.service(); render(s);
        const double dry = render(s);
        check(near(dry, .5), "the wheel at 0: no send, A alone: " + std::to_string(dry));
        const auto plans = s.plansCompiled();
        cc(s, 1, 127); render(s);
        const double full = render(s) - dry;
        check(full > .01 && s.parts()[0].sends[0].level == 0, "the wheel at the top: the send heard within one block, the model not yet moved: " + std::to_string(full));
        cc(s, 1, 64); render(s);
        check(near(render(s) - dry, full * 64 / 127.0), "halfway: half the send: " + std::to_string(render(s) - dry));
        s.service();
        check(near(s.parts()[0].sends[0].level, 64 / 127.0) && near(render(s) - dry, full * 64 / 127.0), "then the model's, the same");
        check(s.plansCompiled() == plans, "no plan compiled for any of it: " + std::to_string(s.plansCompiled() - plans));
    }

    // A device's transport buttons, by their function's name as its panel reader gives them (the
    // FANTOM-07's PLAY and STOP): the transport is stopped at start, PLAY pressed starts it, STOP
    // pressed stops it, and a release does nothing; with the control thread not run.
    void transportButtons()
    {
        Session s(48000, frames);
        auto playing = [&] { render(s); return s.transportState().playing; };
        using Kind = ControlInput::Kind;
        check(!playing(), "the transport is stopped at start");
        check(s.controllerControl("play", {Kind::Switch, 1}) && playing(), "PLAY pressed starts the transport");
        check(!s.controllerControl("play", {Kind::Switch, 0}) && playing(), "its release plays nothing and leaves it playing");
        check(s.controllerControl("stop", {Kind::Switch, 1}) && !playing(), "STOP pressed stops it");
        check(!s.controllerControl("stop", {Kind::Switch, 0}) && !playing(), "and its release plays nothing");
    }

    // A device panel's pedal jack (the FANTOM-07's HOLD jack, `footswitch:1`, a position) whose group's
    // function is sustain, with nothing assigned: its position reaches the parts as CC 64, which the
    // MIDI fixture sustains with; a CTRL jack with no function plays nothing.
    void panelPedal(const char* fixture)
    {
        char home[] = "/tmp/oscairn-panel-pedal-XXXXXX"; // the session's revisions there, never the real data folder
        if(!::mkdtemp(home)) { check(false, "a data folder for the test"); return; }
        const char* kept = std::getenv("OSCAIRN_DATA_HOME"); const std::string was = kept ? kept : ""; // the folder the test started with
        ::setenv("OSCAIRN_DATA_HOME", home, 1);
        struct Gone { const char* path; const std::string& was; ~Gone() { ::setenv("OSCAIRN_DATA_HOME", was.c_str(), 1); std::error_code e; std::filesystem::remove_all(path, e); } } gone{home, was};
        Session s(48000, frames);
        const auto synth = s.add("synth", fixture, "org.kick.test.midi"); s.setParameter(synth, 7, .5);
        const auto part = s.addPart("Part"); s.insertIntoPart(part, 0, synth); s.commit();
        ControlGroup hold{Role::Assign, "footswitches", 1}; hold.functions = {"sustain"};
        ControlGroup ctrl{Role::Assign, "expression", 2};
        s.setControllers({hold, ctrl}, {}); s.service();
        using Kind = ControlInput::Kind;
        check(s.controllerControl("footswitch:1", {Kind::Absolute, 1}), "the HOLD jack pressed plays its function");
        s.note(true, 60, 1); render(s); s.note(false, 60, 0); render(s); render(s);
        check(near(render(s), .5), "the pedal holds the released key: " + std::to_string(render(s)));
        check(s.controllerControl("footswitch:1", {Kind::Absolute, 0}), "and its release plays it too");
        render(s);
        check(near(render(s), 0), "the pedal up lets the key go: " + std::to_string(render(s)));
        check(!s.controllerControl("pedal:1", {Kind::Absolute, 1}), "a CTRL jack with no function plays nothing until assigned");
        // Reassigned by the Performance (a scene change), the jack is no longer the sustain pedal; a pedal moved is counted.
        check(s.controllerState().touched == "footswitch:1", "the pedal moved last is the control moved last, for learn");
        const auto scene = s.addScene("Verse");
        { Assignment to; to.kind = Assignment::Kind::Scene; to.id = scene; s.assign("footswitch:1", to); } s.commit(); s.service();
        s.controllerControl("footswitch:1", {Kind::Absolute, 1});
        s.note(true, 60, 1); render(s); s.note(false, 60, 0); render(s); render(s);
        check(near(render(s), 0), "a jack reassigned to a scene does not also sustain: " + std::to_string(render(s)));
    }

    // A device with only a pitch wheel and a mod wheel (no rest, no lever) plays them as it always did: the position is the value, no dead zone,
    // the middle is a bend of 8192 and the ends 0 and 16383; CC 1 follows the other.
    void loneWheels(const char* fixture, bool preferClap)
    {
        if(preferClap) ::setenv("KICK_FIXTURE_PREFER_CLAP", "1", 1); // the plugin declares both dialects and prefers CLAP, as the first-party engines do: bend and CC 1 are still MIDI events
        else ::unsetenv("KICK_FIXTURE_PREFER_CLAP");
        char home[] = "/tmp/oscairn-lone-wheels-XXXXXX";
        if(!::mkdtemp(home)) { check(false, "a data folder for the test"); return; }
        const char* kept = std::getenv("OSCAIRN_DATA_HOME"); const std::string was = kept ? kept : "";
        ::setenv("OSCAIRN_DATA_HOME", home, 1); ::setenv("KICK_FIXTURE_WHEELS", "1", 1);
        {
            Session s(48000, frames);
            const auto synth = s.add("synth", fixture, "org.kick.test.midi");
            const auto part = s.addPart("Part"); s.insertIntoPart(part, 0, synth); s.commit();
            ControlGroup pitch{Role::Assign, "wheels", 1}; pitch.functions = {"pitchBend"};
            ControlGroup mod{Role::Assign, "wheels", 1}; mod.functions = {"modulation"};
            s.setControllers({pitch, mod}, {}); s.service();
            using Kind = ControlInput::Kind;
            auto heard = [&] { std::array<float, frames> l{}, r{}; float* out[2]{l.data(), r.data()}; s.process(nullptr, 0, out, 2, frames); s.process(nullptr, 0, out, 2, frames); return std::pair{int(std::lround(l[frames - 1] * 16383)), int(std::lround(r[frames - 1] * 127))}; };
            s.controllerControl("wheel:1", {Kind::Absolute, 0}); check(heard().first == 0, "a lone pitch wheel at 0 is a bend of 0");
            { // the status lists a worker once its first blocks have run
                bool worker = false;
                for(int i = 0; i < (std::getenv("OSCAIRN_PLUGIN_WORKER") ? 400 : 3) && !worker; ++i) { std::this_thread::sleep_for(std::chrono::milliseconds(5)); s.service(); heard(); worker = !s.sessionStatus().workers.empty(); }
                check(worker == (std::getenv("OSCAIRN_PLUGIN_WORKER") != nullptr), "the plugin plays in a worker exactly when the environment says so");
            }

            s.controllerControl("wheel:1", {Kind::Absolute, .5}); check(heard().first == 8192, "at 0.5 8192");
            s.controllerControl("wheel:1", {Kind::Absolute, .5025}); check(heard().first == 8232, "with no rest there is no dead zone: " + std::to_string(heard().first));
            s.controllerControl("wheel:1", {Kind::Absolute, 1}); check(heard().first == 16383, "at 1 16383");
            s.controllerControl("wheel:2", {Kind::Absolute, .5}); check(heard().second == 64, "a lone mod wheel is CC 1: " + std::to_string(heard().second));
            check(s.controllerState().touched == "wheel:2", "the control moved last is wheel:2");
        }
        ::unsetenv("KICK_FIXTURE_WHEELS"); ::unsetenv("KICK_FIXTURE_PREFER_CLAP"); ::setenv("OSCAIRN_DATA_HOME", was.c_str(), 1);
        std::error_code e; std::filesystem::remove_all(home, e);
    }

    // A device's list navigation (its panel map's `navigate`): a control with one that plays nothing is counted
    // for the apps, a move by its steps; one that plays what it is assigned plays it, unless the screen shows
    // lists, when it navigates and plays nothing; the totals are what the engine tells a client.
    void navigation()
    {
        Session s(48000, frames);
        s.addPart("A"); s.commit();
        s.setControllers({group(Role::Assign, "buttons", 2, {68, 69})}, {});
        s.service();
        using Kind = ControlInput::Kind;
        auto total = [&](const std::string& key) { const auto n = s.controllerState().navigation; const auto at = n.find(key); return at == n.end() ? int64_t(0) : at->second; };
        Navigation move; move.steps = 3;
        Navigation pane1; pane1.pane = 1; pane1.steps = -2;
        Navigation confirm; confirm.action = Navigation::Action::Confirm; confirm.pane = 1;
        check(!s.controllerControl("dial", {Kind::Relative, .01}, move) && total("move") == 3, "a control that plays nothing navigates: a move by 3");
        s.controllerControl("dial", {Kind::Relative, .01}, move); s.controllerControl("dial", {Kind::Relative, .01}, pane1);
        check(total("move") == 6 && total("move:1") == -2, "totals, the pane's kept apart and negative steps summed");
        s.controllerControl("ok", {Kind::Switch, 1}, confirm); s.controllerControl("ok", {Kind::Switch, 1}, confirm);
        check(total("confirm:1") == 2 && total("cancel") == 0, "a confirm counts a press");
        Navigation step; step.action = Navigation::Action::Step; step.steps = -1;
        s.controllerControl("dec", {Kind::Switch, 1}, step); s.controllerControl("dec", {Kind::Switch, 1}, step);
        check(total("step") == -2 && total("move") == 6, "a step is its own total, its steps summed, apart from the moves");
        Navigation apps; apps.action = Navigation::Action::Apps; apps.steps = 5;
        s.controllerControl("menu", {Kind::Switch, 1}, apps);
        check(total("apps") == 1, "the app switcher's button counts its presses");
        check(s.controllerControl("button:101", {Kind::Switch, 1}, move) && total("move") == 6 && s.controllerState().touched == "button:101", "a control that plays what it is assigned plays it and does not navigate");
        s.setControlView({std::nullopt, std::nullopt, true, {}});
        check(!s.controllerControl("button:101", {Kind::Switch, 1}, move) && total("move") == 9 && s.controllerState().touches == 1, "with the screen showing lists it navigates and plays nothing");
        s.setControlView({std::nullopt, std::nullopt, false, {}});
        check(s.controllerControl("button:101", {Kind::Switch, 1}, move) && total("move") == 9, "and plays again when it shows none");
        check(parseNavigationKey("move:12") && parseNavigationKey("move:12")->second == 12 && parseNavigationKey("cancel")->first == Navigation::Action::Cancel && parseNavigationKey("step")->first == Navigation::Action::Step
              && parseNavigationKey("apps") && parseNavigationKey("apps")->first == Navigation::Action::Apps
              && !parseNavigationKey("move:") && !parseNavigationKey("jump") && !parseNavigationKey("move:x"), "keys parse");
    }

    // Scene buttons: a scene that changes only live levels, pans and parameters, at once, heard
    // at the next block with the control thread not run and no plan compiled; one that switches a
    // plugin off, or glides, waits for the control thread.
    void sceneButtons(const char* fixture)
    {
        Session s(48000, frames);
        const auto a = s.add("a", fixture, "org.kick.test.synth"), b = s.add("b", fixture, "org.kick.test.synth");
        s.setParameter(a, 7, .5); s.setParameter(b, 7, .25);
        const auto pa = s.addPart("A"), pb = s.addPart("B");
        s.insertIntoPart(pa, 0, a); s.insertIntoPart(pb, 0, b); s.commit();
        s.setPartLevel(pa, .2, false); s.commit(); const auto quiet = s.addScene("Quiet");
        s.setPartLevel(pa, .8, false); s.setPartPan(pa, .5); s.setPartLevel(pb, .5, false); s.setParameter(b, 7, .75); s.commit(); s.service();
        const auto loud = s.addScene("Loud");
        const auto off = s.addScene("Off"); s.setSceneScope(off, Scene::Enabled | Scene::Mix);
        s.setNodeEnabled(b, false); s.commit(); s.storeScene(off); s.setNodeEnabled(b, true); s.commit();
        const auto glide = s.addScene("Glide"); s.setSceneTransition(glide, 1000, Scene::Curve::Linear, Scene::Launch::Now);
        auto buttons = group(Role::Assign, "buttons", 4, {30, 31, 32, 33}); buttons.scenes = true; // the scenes in order
        s.setControllers({buttons}, {{"SMK-37 Elite -Master", "smk", 1}});
        Control::SessionStatus status; status.midiInputs = {{MidiEndpoint::Kind::Usb, smk, "SMK-37 Elite -Master"}};
        s.setHostStatus(status);
        s.selectScene(quiet); s.commit(); s.service();
        s.note(true, 60, 1); render(s); render(s);
        check(near(render(s), .5 * .2 + .25), "scene Quiet: A at .2, B at 1");
        for(int i = 0; i < 8; ++i) render(s);
        s.service(); // B switched off and on above fades; past its ramp, that plan settles (issue 477)
        const auto plans = s.plansCompiled();

        const double loudLevel = .5 * .8 * .5 + .5 * .75;
        cc(s, 31, 127); cc(s, 31, 0);
        check(near(render(s), loudLevel), "Loud's button heard within one block, the control thread not run: " + std::to_string(render(s)));
        check(s.graphState().scene == quiet && s.parts()[0].level == .2, "with no control thread on the way: the model has not seen it yet");
        s.service();
        check(s.graphState().scene == loud && near(s.parts()[0].level, .8) && near(s.parameter(b, 7), .75), "then the control thread selects it");
        check(near(render(s), loudLevel) && near(render(s), loudLevel), "and what it sends is the same");
        cc(s, 30, 127); cc(s, 30, 0);
        check(near(render(s), .5 * .2 + .25), "and Quiet's, back: " + std::to_string(render(s)));
        s.service(); render(s);
        check(s.plansCompiled() == plans, "no plan compiled for either: " + std::to_string(s.plansCompiled() - plans));

        // A plugin switched off, and a glide: left to the control thread.
        cc(s, 32, 127); cc(s, 32, 0);
        check(near(render(s), .5 * .2 + .25), "Off's button waits for the control thread");
        s.service();
        check(s.graphState().scene == off && s.graphState().disabled.count(b), "which switches B off (it rings out while the note is held)");
        s.selectScene(quiet); s.commit(); s.service(); render(s); render(s);
        cc(s, 33, 127); cc(s, 33, 0);
        check(near(render(s), .5 * .2 + .25), "a scene that glides waits for the control thread too");
    }

    // An assignable switch latches by default (each press toggles what it plays); set not to (Session::latch), it is on only while
    // held, whatever it is assigned to.
    void switches(const char* fixture)
    {
        Session s(48000, frames);
        const auto a = s.add("a", fixture, "org.kick.test.synth");
        const auto pa = s.addPart("A"); s.insertIntoPart(pa, 0, a); s.commit();
        ControlGroup g{Role::Assign, "buttons", 2}; g.switches = true;
        s.setControllers({g}, {}); s.service();
        Assignment mute; mute.kind = Assignment::Kind::PartMute; mute.id = pa;
        s.assign("button:1", mute); s.commit(); s.service();
        auto press = [&](double v) { s.controllerControl("button:1", {ControlInput::Kind::Switch, v}); s.service(); return s.parts()[0].mute; };
        check(press(1) && press(0), "latching: pressed, the part is muted, and released it stays muted");
        check(!press(1) && !press(0), "pressed again, unmuted");
        s.latch("button:1", false); s.commit(); s.service();
        check(s.momentary() == std::vector<std::string>{"button:1"}, "the switch is momentary");
        check(press(1) && !press(0), "momentary: muted only while held");
        check(press(1) && !press(0), "and again");
        s.latch("button:1", true); s.commit(); s.service();
        check(press(1) && press(0), "latching again");
    }

    // Identical controllers (RFC 0024): two inputs with one name are both the controller's port and
    // both play; set to another channel, the second is a profile of its own, with controls of its
    // own (numbered on) and so assignments of its own.
    void identical(const char* fixture)
    {
        Session s(48000, frames);
        const auto a = s.add("a", fixture, "org.kick.test.synth"), b = s.add("b", fixture, "org.kick.test.synth");
        s.setParameter(a, 7, .5); s.setParameter(b, 7, .25);
        const auto pa = s.addPart("A"), pb = s.addPart("B");
        s.insertIntoPart(pa, 0, a); s.insertIntoPart(pb, 0, b); s.commit();
        constexpr uint8_t again = 7; // the second input of the same name
        auto first = group(Role::Assign, "faders", 2, {68, 69}), second = first;
        second.midi.device = "smk-2"; second.midi.channel = 2;
        const std::string name = "SMK-37 Elite -Master";
        Control::SessionStatus status; status.midiInputs = {{MidiEndpoint::Kind::Usb, smk, name}, {MidiEndpoint::Kind::Usb, again, name}};
        s.setHostStatus(status);
        // One channel: one device, both inputs playing the same controls.
        s.setControllers({first}, {{name, "smk", 1}});
        s.service();
        s.note(true, 60, 1); render(s);
        cc(s, 68, 127, smk); cc(s, 68, 64, smk);
        check(near(render(s), .5 * 64 / 127.0 + .25), "the first input's fader moves A");
        cc(s, 68, 32, again);
        check(near(render(s), .5 * 32 / 127.0 + .25) && s.controllerState().touched == "fader:1", "the second input of that name moves the same fader");
        // Two channels: two profiles chosen for the name, the second's faders numbered on.
        s.setControllers({first, second}, {{name, "smk", 1}, {name, "smk-2", 1}});
        s.assign("fader:3", {Assignment::Kind::PartLevel, 0, 0, pb});
        s.service();
        const uint8_t onTwo[3]{0xB1, 68, 0};
        s.controllerMidi(again, onTwo, 3); // B is at 1: picked up only at its value
        const uint8_t up[3]{0xB1, 68, 127}, half[3]{0xB1, 68, 64};
        s.controllerMidi(again, up, 3); s.controllerMidi(again, half, 3);
        check(near(render(s), .5 * 32 / 127.0 + .25 * 64 / 127.0) && s.controllerState().touched == "fader:3",
              "on channel 2, the second device's fader is its own control, with its own assignment: B");
        cc(s, 68, 32, again);
        check(near(render(s), .5 * 32 / 127.0 + .25 * 64 / 127.0), "and on channel 1 the first's still plays A, from either input");
    }

    using Clock = std::chrono::steady_clock;
    double ms(Clock::duration d) { return std::chrono::duration<double, std::milli>(d).count(); }
    struct Spread { double median = 0, worst = 0; };
    Spread spread(std::vector<double> v) { std::sort(v.begin(), v.end()); return v.empty() ? Spread{} : Spread{v[v.size() / 2], v.back()}; }

    // Each block's last samples, as the audio thread renders them, kept by block number. Latency
    // is judged in blocks, not milliseconds: a machine that stops running the audio thread (a
    // CI runner's 35 ms gaps) renders no blocks meanwhile, while a move held up in the engine
    // lets blocks go by without it.
    struct Blocks
    {
        static constexpr size_t size = 4096; // about 11 s at 128 frames; a waiter reads within 1 s
        std::array<std::atomic<float>, size> left{}, right{};
        std::atomic<uint64_t> count{0};
        void push(float l, float r)
        {
            const auto n = count.load(std::memory_order_relaxed);
            left[n % size].store(l, std::memory_order_relaxed); right[n % size].store(r, std::memory_order_relaxed);
            count.store(n + 1, std::memory_order_release);
        }
        // From block `from` on: how many blocks until the first whose last samples pass `ok`
        // (1: the first block to end after `from` was read), or 0 while none has.
        template<typename F> uint64_t until(uint64_t from, uint64_t& next, F ok) const
        {
            if(next < from) next = from;
            for(const auto n = count.load(std::memory_order_acquire); next < n; ++next)
                if(ok(left[next % size].load(std::memory_order_relaxed), right[next % size].load(std::memory_order_relaxed))) return next - from + 1;
            return 0;
        }
    };
    std::string worstOf(const std::vector<uint64_t>& v) { return std::to_string(v.empty() ? 0 : *std::max_element(v.begin(), v.end())); }
    uint64_t medianOf(std::vector<uint64_t> v) { std::sort(v.begin(), v.end()); return v.empty() ? 0 : v[v.size() / 2]; }

    // The engine's threads as they run, with an audio device's pacing (128 frames at 48 kHz),
    // its control thread (the socket polled and service() every 5 ms, woken at once by a
    // control's move), a MIDI thread and a client over the socket. A move of the mod wheel plays
    // a control whose target is a part's level, as on "Drifting". Measured: from the MIDI thread
    // handing the message over to the first block whose output has the new level (heard, in
    // blocks rendered; its milliseconds are printed), and to the client's cached value having it
    // (what a UI shows at its next frame, against the clock). Timing is judged on the best of
    // three runs (main), with CTest running nothing beside it (RUN_SERIAL): a slower path (an
    // extra block) fails every run, other load on the machine seldom three in a row.
    // A run that misses a limit says so and, unless it is the last, counts no failure.
    bool latency(const char* fixture, bool last)
    {
        int missed = 0;
        auto timing = [&](bool ok, const std::string& what) {
            if(ok) return;
            ++missed;
            if(last) check(false, what); else std::fprintf(stderr, "slow, trying again: %s\n", what.c_str());
        };
        constexpr uint32_t block = 128;
        constexpr double rate = 48000, period = block / rate;
        Session s(rate, block);
        const auto a = s.add("a", fixture, "org.kick.test.synth"); s.setParameter(a, 7, 1);
        const auto pa = s.addPart("A"); s.insertIntoPart(pa, 0, a); s.commit();
        const auto wheel = s.addMacro("Mod Wheel");
        MacroTarget t; t.kind = MacroTarget::Kind::PartLevel; t.part = pa; t.curve = MacroTarget::Curve::Logarithmic; t.start = .707; t.end = .0021;
        s.setMacroTargets(wheel, {t});
        s.assign("wheel:1", {Assignment::Kind::Control, 0, 0, wheel});
        Control::SessionStatus status; status.midiInputs = {{MidiEndpoint::Kind::Usb, smk, "SMK-37 Elite -Master"}};
        s.setHostStatus(status);
        std::atomic<bool> woken{false}, stop{false};
        s.setControllerWake([&] { woken = true; });
        LocalServer server(s);
        std::array<int, 2> fds{};
        check(socketpair(AF_UNIX, SOCK_STREAM, 0, fds.data()) == 0, "socketpair");
        for(auto fd : fds) fcntl(fd, F_SETFL, fcntl(fd, F_GETFL) | O_NONBLOCK);
        server.adopt(fds[0]);
        s.note(true, 60, 1); settle(s);

        // Audio thread: a block every period, its last sample kept with when it was rendered.
        std::atomic<float> heard{0};
        std::atomic<int64_t> heardAt{0}, longestGap{0}; // the longest time between two blocks' ends
        Blocks blocks;
        std::thread audio([&] {
            std::array<float, block> l{}, r{};
            float* out[2]{l.data(), r.data()};
            auto next = Clock::now();
            while(!stop)
            {
                forbidAllocation = true;
                s.process(nullptr, 0, out, 2, block);
                forbidAllocation = false;
                const auto now = Clock::now().time_since_epoch().count();
                if(heardAt) longestGap = std::max<int64_t>(longestGap, now - heardAt);
                heard = l[block - 1]; heardAt = now;
                blocks.push(l[block - 1], r[block - 1]);
                next += std::chrono::nanoseconds(int64_t(period * 1e9));
                if(next < Clock::now()) next = Clock::now(); // late: a device skips the time, it doesn't render a burst to catch up
                std::this_thread::sleep_until(next);
            }
        });
        // The client: the controllers set over the socket, then its cache watched.
        std::atomic<bool> ready{false};
        std::atomic<double> shown{-1};
        std::atomic<int64_t> shownAt{0};
        std::thread client([&] {
            try
            {
                LocalClient c; c.adopt(fds[1]); RemoteControl remote(c);
                auto mod = group(Role::Assign, "wheels", 1, {1}); mod.functions = {"modulation"};
                remote.setControllers({mod}, {{"SMK-37 Elite -Master", "smk", 1}});
                ready = true;
                while(!stop)
                {
                    remote.service();
                    for(const auto& p : remote.liveValues().parts) if(p.part == pa && p.level != shown) { shown = p.level; shownAt = Clock::now().time_since_epoch().count(); }
                    std::this_thread::sleep_for(std::chrono::microseconds(200));
                }
            }
            catch(const std::exception& e) { check(false, std::string("client: ") + e.what()); ready = true; }
        });
        // The MIDI thread: moves a while apart, at times that fall anywhere in a block.
        std::vector<double> toSound, toClient;
        std::vector<uint64_t> blocksToSound;
        std::atomic<bool> done{false};
        std::thread midi([&] {
            while(!ready) std::this_thread::yield();
            std::this_thread::sleep_for(std::chrono::milliseconds(100)); // the controllers in the snapshot
            cc(s, 1, 0); std::this_thread::sleep_for(std::chrono::milliseconds(50)); // picked up
            std::mt19937 random(7);
            for(int i = 0; i < 60; ++i)
            {
                std::this_thread::sleep_for(std::chrono::microseconds(40000 + random() % 3000));
                const uint8_t value = i % 2 ? 0 : 127;
                const double level = t.start + (t.end - t.start) * t.shape(value / 127.0);
                const auto sent = Clock::now();
                cc(s, 1, value);
                const auto from = blocks.count.load(std::memory_order_acquire); // counted once the engine has it, not while this thread waits to send
                const auto since = sent.time_since_epoch().count();
                const auto deadline = sent + std::chrono::seconds(1); // a wait, not a limit
                bool sound = false, ui = false, rendered = false;
                uint64_t next = 0;
                while(Clock::now() < deadline && (!sound || !ui || !rendered))
                {
                    if(!rendered) if(const auto n = blocks.until(from, next, [&](float l, float) { return std::abs(l - level) < 1e-4; })) { rendered = true; blocksToSound.push_back(n); }
                    if(!sound && heardAt > since && std::abs(heard - level) < 1e-4) { sound = true; toSound.push_back(ms(Clock::duration(heardAt - since))); }
                    if(!ui && shownAt > since && std::abs(shown - level) < 1e-9) { ui = true; toClient.push_back(ms(Clock::duration(shownAt - since))); }
                    std::this_thread::yield();
                }
                timing(rendered && ui, "move " + std::to_string(i) + " heard and shown within 1 s");
            }
            done = true;
        });
        // The control thread.
        auto tick = Clock::now();
        while(!done)
        {
            if(woken.exchange(false)) s.serviceControllers();
            if(Clock::now() >= tick)
            {
                server.poll(uint64_t(Clock::now().time_since_epoch().count()));
                s.service();
                tick += std::chrono::milliseconds(5);
            }
            std::this_thread::sleep_for(std::chrono::microseconds(100));
        }
        stop = true;
        midi.join(); client.join(); audio.join();
        s.setControllerWake({});
        const auto sound = spread(toSound), ui = spread(toClient);
        std::printf("latency: MIDI to the rendered level, median %llu blocks, worst %s (a block is %.2f ms); median %.2f ms, worst %.2f ms, over %zu moves\n",
                    (unsigned long long)medianOf(blocksToSound), worstOf(blocksToSound).c_str(), period * 1000, sound.median, sound.worst, toSound.size());
        std::string slow;
        for(size_t i = 0; i < blocksToSound.size(); ++i) if(blocksToSound[i] > 2) slow += " " + std::to_string(i) + ": " + std::to_string(blocksToSound[i]) + ";";
        std::printf("latency: the longest time between blocks %.2f ms; heard after 2 blocks:%s\n", ms(Clock::duration(longestGap.load())), slow.empty() ? " none" : slow.c_str());
        std::printf("latency: MIDI to a client's cached value, median %.2f ms, worst %.2f ms (a display frame is 16.67 ms), over %zu moves\n", ui.median, ui.worst, toClient.size());
        // Within about one block (a move landing just after a block starts waits for the next);
        // generous on the worst, for a loaded test machine (3 blocks: the 10 ms this once was).
        timing(medianOf(blocksToSound) <= 2, "heard within about a block (median): " + std::to_string(medianOf(blocksToSound)));
        timing(blocksToSound.size() == 60 && std::stoull(worstOf(blocksToSound)) <= 3, "heard within 3 blocks, every move: " + worstOf(blocksToSound));
        timing(ui.worst <= 1000 / 60.0, "a client has it within a display frame, every move");
        return !missed;
    }

    // A part's pan, played two ways with the engine's threads as above: the mod wheel moving a
    // morph control between a scene panned left and one panned right (the control thread, woken
    // at once, blends the scenes), and a scene with a 20 ms glide selected on the control thread
    // as a scene button's move is. Measured in blocks rendered, as above: from the move to the
    // first block with the new right-channel level (the morph), and from the service tick that
    // takes a glide's first step to that step heard and to its end.
    void panLatency(const char* fixture)
    {
        constexpr uint32_t block = 128;
        constexpr double rate = 48000, period = block / rate;
        Session s(rate, block);
        const auto a = s.add("a", fixture, "org.kick.test.synth"); s.setParameter(a, 7, 1);
        const auto pa = s.addPart("A"); s.insertIntoPart(pa, 0, a); s.commit();
        s.setPartPan(pa, -1); s.commit(); const auto left = s.addScene("Left");
        s.setPartPan(pa, 1); s.commit(); const auto right = s.addScene("Right");
        const auto morph = s.addMacro("Morph");
        MacroTarget t; t.kind = MacroTarget::Kind::Morph; t.sceneFrom = left; t.sceneTo = right;
        s.setMacroTargets(morph, {t});
        s.assign("wheel:1", {Assignment::Kind::Control, 0, 0, morph});
        Control::SessionStatus status; status.midiInputs = {{MidiEndpoint::Kind::Usb, smk, "SMK-37 Elite -Master"}};
        s.setHostStatus(status);
        auto mod = group(Role::Assign, "wheels", 1, {1}); mod.functions = {"modulation"};
        s.setControllers({mod}, {{"SMK-37 Elite -Master", "smk", 1}});
        s.setPartPan(pa, 0); s.commit(); s.service();
        std::atomic<bool> woken{false}, stop{false};
        s.setControllerWake([&] { woken = true; });
        s.note(true, 60, 1); settle(s);
        std::atomic<float> heard{0}, heardLeft{0};
        std::atomic<int64_t> heardAt{0};
        Blocks blocks;
        std::thread audio([&] {
            std::array<float, block> l{}, r{};
            float* out[2]{l.data(), r.data()};
            auto next = Clock::now();
            while(!stop)
            {
                forbidAllocation = true;
                s.process(nullptr, 0, out, 2, block);
                forbidAllocation = false;
                heardLeft = l[block - 1]; heard = r[block - 1]; heardAt = Clock::now().time_since_epoch().count();
                blocks.push(l[block - 1], r[block - 1]);
                next += std::chrono::nanoseconds(int64_t(period * 1e9));
                if(next < Clock::now()) next = Clock::now(); // late: a device skips the time, it doesn't render a burst to catch up
                std::this_thread::sleep_until(next);
            }
        });
        std::this_thread::sleep_for(std::chrono::milliseconds(20));
        const float center = heard; // pan 0: the right channel at full
        std::vector<double> toSound, firstStep, glideEnd;
        std::vector<uint64_t> blocksToSound, blocksToStep, blocksToEnd;
        std::atomic<bool> done{false};
        std::thread midi([&] {
            std::this_thread::sleep_for(std::chrono::milliseconds(50));
            cc(s, 1, 0); std::this_thread::sleep_for(std::chrono::milliseconds(50)); // picked up
            std::mt19937 random(7);
            for(int i = 0; i < 40; ++i)
            {
                std::this_thread::sleep_for(std::chrono::microseconds(40000 + random() % 3000));
                const uint8_t value = i % 2 ? 0 : 127;
                const float goal = value ? center : 0.f; // panned right: full; left: none
                const auto sent = Clock::now();
                cc(s, 1, value);
                const auto from = blocks.count.load(std::memory_order_acquire); // counted once the engine has it, not while this thread waits to send
                const auto since = sent.time_since_epoch().count();
                bool sound = false, rendered = false;
                uint64_t next = 0;
                while(Clock::now() < sent + std::chrono::seconds(1) && !rendered)
                {
                    if(const auto n = blocks.until(from, next, [&](float, float r) { return std::abs(r - goal) < 1e-4; })) { rendered = true; blocksToSound.push_back(n); }
                    if(!sound && heardAt > since && std::abs(heard - goal) < 1e-4) { sound = true; toSound.push_back(ms(Clock::duration(heardAt - since))); }
                    std::this_thread::yield();
                }
                check(rendered, "morph move " + std::to_string(i) + " heard within 1 s");
            }
            done = true;
        });
        auto tick = Clock::now();
        uint64_t ranAfter = 0, ranTo = 0; // the last service tick: the blocks rendered before it, and as it ended
        auto serve = [&] {
            if(woken.exchange(false)) s.serviceControllers();
            if(Clock::now() >= tick)
            {
                ranAfter = blocks.count.load(std::memory_order_acquire); s.service(); ranTo = blocks.count.load(std::memory_order_acquire);
                tick += std::chrono::milliseconds(5);
            }
            std::this_thread::sleep_for(std::chrono::microseconds(100));
        };
        while(!done) serve();
        midi.join();
        // The glides, from the control thread, as a scene button's move is applied there. Each is
        // watched on the channel it fades in, for its first step (the balance moves the other only
        // past the center), and the one it fades out, for its end.
        s.setSceneTransition(left, 20, Scene::Curve::Linear, Scene::Launch::Now);
        s.setSceneTransition(right, 20, Scene::Curve::Linear, Scene::Launch::Now);
        for(int i = 0; i < 20; ++i)
        {
            const auto until = Clock::now() + std::chrono::milliseconds(30);
            while(Clock::now() < until) serve();
            const bool toRight = i % 2 == 0;
            auto channel = [&] { return toRight ? heard.load() : heardLeft.load(); };
            auto other = [&] { return toRight ? heardLeft.load() : heard.load(); };
            const float from = channel();
            const auto sent = Clock::now(); const auto since = sent.time_since_epoch().count();
            s.selectScene(toRight ? right : left);
            // Counted from the tick that takes its first step, the first with a block rendered since:
            // the blocks before it are this thread's wait for that tick, which a loaded machine stretches.
            const auto selected = blocks.count.load(std::memory_order_acquire);
            uint64_t start = 0;
            bool moved = false, arrived = false;
            uint64_t stepped = 0, ended = 0, next = 0, nextEnd = 0;
            auto in = [&](float l, float r) { return toRight ? r : l; };
            auto out = [&](float l, float r) { return toRight ? l : r; };
            while(Clock::now() < sent + std::chrono::seconds(1) && !ended)
            {
                serve();
                if(!start && ranAfter > selected) start = ranTo;
                if(start && !stepped) stepped = blocks.until(start, next, [&](float l, float r) { return std::abs(in(l, r) - from) > 1e-3; });
                if(stepped) ended = blocks.until(start + stepped - 1, nextEnd, [&](float l, float r) { return std::abs(out(l, r)) < 1e-4; });
                if(!moved && heardAt > since && std::abs(channel() - from) > 1e-3) { moved = true; firstStep.push_back(ms(Clock::duration(heardAt - since))); }
                if(moved && !arrived && std::abs(other()) < 1e-4) { arrived = true; glideEnd.push_back(ms(Clock::duration(heardAt - since))); }
            }
            if(stepped) blocksToStep.push_back(stepped);
            if(ended) blocksToEnd.push_back(stepped - 1 + ended);
            check(ended, "glide " + std::to_string(i) + " arrives within 1 s");
        }
        stop = true;
        audio.join();
        s.setControllerWake({});
        const auto sound = spread(toSound), step = spread(firstStep), end = spread(glideEnd);
        std::printf("pan latency: MIDI to a morph's pan heard, median %llu blocks, worst %s (a block is %.2f ms); median %.2f ms, worst %.2f ms, over %zu moves\n",
                    (unsigned long long)medianOf(blocksToSound), worstOf(blocksToSound).c_str(), period * 1000, sound.median, sound.worst, toSound.size());
        std::printf("pan latency: a scene's 20 ms glide, first step heard median %llu blocks, worst %s; its end median %llu, worst %s; in ms: first step median %.2f, worst %.2f; end median %.2f, worst %.2f, over %zu glides\n",
                    (unsigned long long)medianOf(blocksToStep), worstOf(blocksToStep).c_str(), (unsigned long long)medianOf(blocksToEnd), worstOf(blocksToEnd).c_str(), step.median, step.worst, end.median, end.worst, firstStep.size());
        // Within a service tick and a block or two; generous on the worst, for a loaded test machine
        // (7 blocks: the 20 ms this once was).
        check(blocksToSound.size() == 40 && std::stoull(worstOf(blocksToSound)) <= 7, "a morph's pan heard within 7 blocks, every move: " + worstOf(blocksToSound));
        // From the tick that steps it: the block in flight as it ran, at most, then the next.
        check(blocksToStep.size() == 20 && std::stoull(worstOf(blocksToStep)) <= 2, "a glide's first step heard within 2 blocks of its service tick, every glide: " + worstOf(blocksToStep));
        check(blocksToEnd.size() == 20 && std::stoull(worstOf(blocksToEnd)) <= 30, "a glide's end heard within 30 blocks (the 80 ms this once was), every glide: " + worstOf(blocksToEnd));
    }

    bool refused(const std::function<void()>& f) { try { f(); } catch(const std::exception&) { return true; } return false; }

    // A converted Performance's controller boxes (notes/box-law-for-host.md): a part's mod wheel moves its
    // insertion effect's parameter through a measured table curve, polarity as the offset of the curve's
    // output and the ratio as the swing (relative targets: unipolar start .5, end .5 + swing; bipolar
    // .5 -+ swing / 2), several boxes on one destination summed, then clamped; a stepped parameter
    // switching halfway; all read back from the Performance's file.
    void tables(const char* fixture)
    {
        // The box law's linear curve, c = s(v) / 1024: 8 v up to 64, then 512 + (v - 64) 512 / 63.
        std::vector<double> linear(128), falling(128);
        for(int v = 0; v < 128; ++v) { linear[v] = (v <= 64 ? 8.0 * v : 512 + (v - 64) * 512 / 63.0) / 1024; falling[v] = -linear[v]; }
        {
            MacroTarget t; t.curve = MacroTarget::Curve::Table; t.points = linear;
            check(t.validCurve() && t.shape(0) == 0 && t.shape(1) == 1 && near(t.shape(64 / 127.0), .5) && near(t.shape(100 / 127.0), linear[100]), "128 points: one per 7-bit value, the ends exact");
            check(near(t.shape(64.5 / 127), (linear[64] + linear[65]) / 2), "a 14-bit value between two points is between them, linearly");
            t.points = {0, 1, .25};
            check(t.shape(.25) == .5 && t.shape(.5) == 1 && t.shape(.75) == .625 && t.shape(1) == .25, "fewer points spread evenly over 0..1");
            t.points = falling; t.start = .5; t.end = 1;
            check(t.shape(1) == -1 && t.point(1) == 0 && near(t.point(64 / 127.0), .25), "a falling curve takes the target below its start");
            for(const auto& bad : std::vector<std::vector<double>>{{}, {.5}, std::vector<double>(129, 0), {0, 1.5}, {-1.01, 0}, {0, std::nan("")}})
                { t.points = bad; check(!t.validCurve(), "a table of " + std::to_string(bad.size()) + " points out of range is refused"); }
        }

        char home[] = "/tmp/oscairn-table-curves-XXXXXX";
        if(!::mkdtemp(home)) { check(false, "a folder for the test"); return; }
        const std::filesystem::path root(home);
        uint32_t pedal = 0;
        {
            Session s(48000, frames);
            const auto synth = s.add("synth", fixture, "org.kick.test.synth"), fx = s.add("fx", fixture, "org.kick.test.effect"), speed = s.add("speed", fixture, "org.kick.test.stepped");
            s.setParameter(synth, 7, .5); s.setParameter(fx, 7, .1); s.setParameter(speed, 7, 0); s.setParameter(speed, 8, 0); // the switch's own plugin silent
            const auto organ = s.addPart("Organ"); s.insertIntoPart(organ, 0, synth); s.insertIntoPart(organ, 1, fx);
            const auto rotary = s.addPart("Rotary"); s.insertIntoPart(rotary, 0, speed); s.commit();
            // The organ's mod wheel: unipolar, ratio +32 (swing .5), the linear table.
            const auto wheel = s.addMacro("Mod Wheel", organ);
            MacroTarget box; box.kind = MacroTarget::Kind::Parameter; box.node = fx; box.param = 7; box.relative = true; box.curve = MacroTarget::Curve::Table; box.points = linear; box.start = .5; box.end = 1;
            s.setMacroTargets(wheel, {box});
            // A second box on the same parameter: bipolar, ratio +32 (nothing at c = 512, a quarter either way).
            pedal = s.addMacro("Foot", organ);
            MacroTarget second = box; second.start = .25; second.end = .75;
            s.setMacroTargets(pedal, {second});
            // The rotary's speed switch: unipolar, ratio +64 (swing 1), stepped 0/1.
            const auto lever = s.addMacro("Speed", rotary);
            MacroTarget step = box; step.node = speed; step.param = 8; step.end = 1.5;
            s.setMacroTargets(lever, {step});
            s.assign("wheel:2", {Assignment::Kind::Control, 0, 0, wheel}, organ);
            s.assign("wheel:2", {Assignment::Kind::Control, 0, 0, lever}, rotary);
            MacroTarget wide = box; wide.end = 3.01;
            check(refused([&] { s.setMacroTargets(wheel, {wide}); }), "a range past -2..3 is refused");
            wide = box; wide.points = {0, 2};
            check(refused([&] { s.setMacroTargets(wheel, {wide}); }), "a table past -1..1 is refused");
            s.savePerformance((root / "organ").string());
        }
        // The file as a converter writes it: the table read back whole.
        std::string text;
        { std::ifstream in(root / "organ" / "performance.json"); std::stringstream b; b << in.rdbuf(); text = b.str(); }
        check(text.find("\"curve\":{\"kind\":\"table\",\"points\":[0,0.0078125,") != std::string::npos, "the table is written as its points");

        Session s(48000, frames);
        s.loadPerformance((root / "organ").string());
        const auto fx = s.nodeId("fx"), speed = s.nodeId("speed");
        // wheel:2, the modulation wheel: the pitch wheel's group first, as on the keyboards.
        auto pitch = group(Role::Assign, "wheels", 1, {3}); pitch.functions = {"pitchBend"};
        auto mod = group(Role::Assign, "wheels", 1, {1}); mod.functions = {"modulation"};
        s.setControllers({pitch, mod}, {{"SMK-37 Elite -Master", "smk", 1}});
        Control::SessionStatus status; status.midiInputs = {{MidiEndpoint::Kind::Usb, smk, "SMK-37 Elite -Master"}};
        s.setHostStatus(status);
        settle(s);
        s.note(true, 60, 1); render(s); render(s);
        s.setMacro(pedal, 64 / 127.0); s.service(); // the bipolar box at c = 512 adds nothing
        check(near(s.parameter(fx, 7), .1) && near(render(s), .5 * .1), "loaded: the effect at its base, the boxes at rest: " + std::to_string(s.parameter(fx, 7)));
        for(const int v : {0, 40, 64, 100, 127})
        {
            cc(s, 1, v);
            const double gain = .1 + .5 * linear[v];
            check(near(render(s), .5 * gain), "the wheel's box on the effect heard at the next block at " + std::to_string(v) + ": " + std::to_string(render(s)));
            s.service();
            check(near(s.parameter(fx, 7), gain), "and the model's at " + std::to_string(v) + ": " + std::to_string(s.parameter(fx, 7)));
            check(s.parameter(speed, 8) == (v >= 64 ? 1 : 0), "the rotary switches at half its box's swing, at " + std::to_string(v) + ": " + std::to_string(s.parameter(speed, 8)));
        }
        // Two boxes summing: the bipolar one at its top adds a quarter.
        s.setMacro(pedal, 1); s.service();
        check(near(s.parameter(fx, 7), .1 + .5 + .25), "two boxes on one destination add: " + std::to_string(s.parameter(fx, 7)));
        // And clamping: both down, the sum below the range.
        cc(s, 1, 0); s.setMacro(pedal, 0); s.service();
        check(near(s.parameter(fx, 7), 0), "the sum clamped to the range: " + std::to_string(s.parameter(fx, 7)));
        // A continuous source (the built-in wheel, 0..1) between two points.
        s.setMacro(pedal, 64 / 127.0);
        ControlGroup builtInPitch{Role::Assign, "wheels", 1}, builtIn{Role::Assign, "wheels", 1}; builtInPitch.functions = {"pitchBend"}; builtIn.functions = {"modulation"};
        s.setControllers({builtInPitch, builtIn}, {}); s.service();
        s.controllerControl("wheel:2", {ControlInput::Kind::Absolute, 0}); // picked up where the control is
        s.controllerControl("wheel:2", {ControlInput::Kind::Absolute, 100.5 / 127}); render(s); s.service();
        check(near(s.parameter(fx, 7), .1 + .5 * (linear[100] + linear[101]) / 2), "a continuous wheel between two points: " + std::to_string(s.parameter(fx, 7)));

        // Bad tables in the file are refused.
        const auto at = text.find("\"points\":[") + 10;
        for(const auto& [what, edited] : std::vector<std::pair<std::string, std::string>>{
                {"a value past 1", text.substr(0, at) + "1.5," + text.substr(at)}, {"129 points", text.substr(0, at) + "0," + text.substr(at)},
                {"one point", text.substr(0, at) + "0]" + text.substr(text.find(']', at))}, {"a string", text.substr(0, at) + "\"a\"," + text.substr(at)}})
        {
            std::filesystem::create_directories(root / "bad");
            std::filesystem::copy(root / "organ", root / "bad", std::filesystem::copy_options::recursive | std::filesystem::copy_options::overwrite_existing);
            { std::ofstream out(root / "bad" / "performance.json", std::ios::trunc); out << edited; }
            Session other(48000, frames);
            check(refused([&] { other.loadPerformance((root / "bad").string()); }), "a file's table with " + what + " is refused");
        }
        std::filesystem::remove_all(root);
    }

    // A screen knob on a range's low end stops at the high end the app published with the page
    // (`controllers.view` `screen` `high`), as a drag and the dial do on the parameter screen (#609).
    void ranges(const char* fixture)
    {
        Session s(48000, frames);
        const auto a = s.add("a", fixture, "org.kick.test.stepped");
        const auto pa = s.addPart("A");
        s.insertIntoPart(pa, 0, a);
        s.setParameter(a, 8, 1); // the range's high end: Toggle, 0 to 1
        s.commit();
        auto screen = group(Role::Screen, "knobs", 1, {48});
        screen.midi.encodings = {Encoding::TwosComplement};
        s.setControllers({screen}, {{"SMK-37 Elite -Master", "smk", 1}});
        Control::SessionStatus status; status.midiInputs = {{MidiEndpoint::Kind::Usb, smk, "SMK-37 Elite -Master"}};
        s.setHostStatus(status);
        s.service(); render(s); s.service();
        JsonRpc rpc{s};
        auto view = [&](const std::string& high) {
            const auto answer = rpc.dispatch("{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"controllers.view\",\"params\":{\"screen\":{\"name\":\"Mode\",\"params\":[{\"kind\":\"parameter\",\"node\":" + std::to_string(a) + ",\"param\":9,\"high\":" + high + "}]}}}");
            check(answer && answer->find("\"error\"") == std::string::npos, "controllers.view takes a range's high end: " + answer.value_or("no answer"));
        };
        view("8");
        check(s.controllerSurface().screen.highs == std::vector<uint32_t>{8}, "the page keeps the high end published with it");
        s.service();
        check(near(s.parameter(a, 9), 0) && near(s.parameter(a, 8), 1), "the page's range starts at Mode 0, its high end at 1");
        // Turned all the way up, the knob stops at the high end; without the check it reaches Mode 4.
        for(int i = 0; i < 127; ++i) cc(s, 48, 1);
        s.service();
        check(near(s.parameter(a, 9), 1), "a screen knob on a range stops at its high end: " + std::to_string(s.parameter(a, 9)));
        // One step down leaves it at once (not stuck at the top).
        cc(s, 48, 127); s.service();
        check(s.parameter(a, 9) < 1, "and a step down moves it again: " + std::to_string(s.parameter(a, 9)));
        // A high end that is no parameter of the node is no high end: the knob is not held.
        s.setParameter(a, 9, 0); s.commit(); s.service();
        view("12345");
        for(int i = 0; i < 200; ++i) cc(s, 48, 1);
        s.service();
        check(near(s.parameter(a, 9), 4), "a high end that is no parameter leaves the knob its whole range: " + std::to_string(s.parameter(a, 9)));
        // A high end equal to its low end is no range either: the knob is not held at its own value.
        s.setParameter(a, 9, 0); s.commit(); s.service();
        view("9");
        for(int i = 0; i < 200; ++i) cc(s, 48, 1);
        s.service();
        check(near(s.parameter(a, 9), 4), "a high end equal to its low end leaves the knob its whole range: " + std::to_string(s.parameter(a, 9)));
        // A high end with its own knob stops at the low end, turned down.
        s.setParameter(a, 9, 1); s.setParameter(a, 8, 1); s.commit(); s.service();
        const auto both = rpc.dispatch("{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"controllers.view\",\"params\":{\"screen\":{\"name\":\"Mode\",\"params\":[{\"kind\":\"parameter\",\"node\":" + std::to_string(a) + ",\"param\":8},{\"kind\":\"parameter\",\"node\":" + std::to_string(a) + ",\"param\":9,\"high\":8}]}}}");
        check(both && both->find("\"error\"") == std::string::npos, "controllers.view takes the high end's own knob");
        for(int i = 0; i < 127; ++i) cc(s, 48, 127);
        s.service();
        check(near(s.parameter(a, 8), 1), "a screen knob on a range's high end stops at its low end: " + std::to_string(s.parameter(a, 8)));
    }

    // A Performance's `input.controls` off (`setControls(false)`): one switch takes every assignable
    // control's input — an assigned knob, and the panel's — off the parts at once, while notes and a
    // sustain pedal still play; turned back on it restores the parts' settings unchanged.
    void controlsOff(const char* fixture)
    {
        Session s(48000, frames);
        const auto a = s.add("a", fixture, "org.kick.test.synth"), b = s.add("b", fixture, "org.kick.test.synth");
        s.setParameter(a, 7, .5); s.setParameter(b, 7, .25);
        const auto pa = s.addPart("A"), pb = s.addPart("B");
        s.insertIntoPart(pa, 0, a); s.insertIntoPart(pb, 0, b); s.commit();
        s.assign("knob:1", {Assignment::Kind::Parameter, a, 7, 0});
        auto mod = group(Role::Assign, "wheels", 1, {1}); mod.functions = {"modulation"};
        auto foot = group(Role::Assign, "footswitches", 1, {}); foot.functions = {"sustain"};
        s.setControllers({group(Role::Assign, "knobs", 1, {48}), mod, foot}, {{"SMK-37 Elite -Master", "smk", 1}});
        Control::SessionStatus status; status.midiInputs = {{MidiEndpoint::Kind::Usb, smk, "SMK-37 Elite -Master"}};
        s.setHostStatus(status);
        s.service();
        s.note(true, 60, 1); render(s); render(s);
        check(near(render(s), .75), "both parts sound, controls on: A .5, B .25");
        using Kind = ControlInput::Kind;

        // With controls on, the knob plays A's gain (picked up by crossing it); a pedal plays too.
        cc(s, 48, 40); cc(s, 48, 90); s.service(); // below .5, then above: the knob picks up
        check(near(s.parameter(a, 7), 90 / 127.0), "controls on: the knob plays A's gain");
        check(s.controllerControl("footswitch:1", {Kind::Absolute, 1}), "controls on: a sustain pedal plays");
        s.controllerControl("footswitch:1", {Kind::Absolute, 0});

        // Controls off: the same knob, and the panel's, play nothing; notes and the pedal still play.
        const double gain = s.parameter(a, 7);
        s.setControls(false); s.service();
        cc(s, 48, 40); cc(s, 48, 120); s.service();
        check(near(s.parameter(a, 7), gain), "controls off: the assigned knob changes nothing");
        check(!s.controllerControl("knob:1", {Kind::Absolute, 60}), "controls off: the panel's knob plays nothing");
        check(s.controllerControl("footswitch:1", {Kind::Absolute, 1}), "controls off: the sustain pedal still plays");
        s.controllerControl("footswitch:1", {Kind::Absolute, 0});
        // Notes still play: a fresh note sounds, and the knob's call left A's gain untouched (the
        // held note from the start has a short tail, so a fresh one proves it cleanly).
        s.note(false, 60, 0); render(s); render(s);
        const double silent = render(s);
        s.note(true, 62, 1); render(s); render(s);
        const double heard = render(s);
        s.note(false, 62, 0); render(s); render(s);
        check(silent < .01 && heard > .01, "controls off: notes still play");
        check(near(s.parameter(a, 7), gain), "controls off: notes leave A's gain as the knob did");

        // Back on: the parts' settings are untouched by the switch either way, and the knob plays again.
        const auto parts = s.parts();
        s.setControls(false); s.service(); s.setControls(true); s.service();
        check(s.parts() == parts, "switching controls off and on leaves the parts' settings unchanged");
        cc(s, 48, 40); cc(s, 48, 100); s.service();
        check(near(s.parameter(a, 7), 100 / 127.0), "back on, the knob plays A's gain again");
    }
}

int main(int argc, char** argv)
{
    if(argc < 2) { std::fprintf(stderr, "usage: %s FIXTURE\n", argv[0]); return 2; }
    if(argc > 2 && (std::string(argv[2]) == "--wheels" || std::string(argv[2]) == "--wheels-clap")) // only the built-in wheels' messages, in this process or in a worker (the environment decides); a process of its own for each dialect, for the worker's sake
    {
        try { loneWheels(argv[1], std::string(argv[2]) == "--wheels-clap"); }
        catch(const std::exception& e) { std::fprintf(stderr, "FAIL: %s\n", e.what()); return 1; }
        if(!failures) std::puts("ok: the built-in wheels reach a plugin as MIDI events whatever dialect it prefers");
        return failures ? 1 : 0;
    }
    if(argc > 2 && std::string(argv[2]) == "--tables")
    {
        try { tables(argv[1]); }
        catch(const std::exception& e) { std::fprintf(stderr, "FAIL: %s\n", e.what()); return 1; }
        if(!failures) std::puts("ok: a part's wheel moves its effect's parameters through measured curves by the box law");
        return failures ? 1 : 0;
    }
    if(argc > 2 && std::string(argv[2]) == "--ranges")
    {
        try { ranges(argv[1]); }
        catch(const std::exception& e) { std::fprintf(stderr, "FAIL: %s\n", e.what()); return 1; }
        if(!failures) std::puts("ok: a screen knob on a range stops at its high end");
        return failures ? 1 : 0;
    }
    try { mapping(argv[1]); parameters(argv[1]); morphs(argv[1]); sends(argv[1]); transportButtons(); panelPedal(argv[1]); loneWheels(argv[1], false); navigation(); sceneButtons(argv[1]); switches(argv[1]); identical(argv[1]); controlsOff(argv[1]); for(int run = 1; run <= 3 && !latency(argv[1], run == 3); ++run) {} panLatency(argv[1]); }
    catch(const std::exception& e) { forbidAllocation = false; std::fprintf(stderr, "FAIL: %s\n", e.what()); return 1; }
    if(!failures) std::puts("ok: a controller's MIDI into the engine moves its controls' targets within one block");
    return failures ? 1 : 0;
}
