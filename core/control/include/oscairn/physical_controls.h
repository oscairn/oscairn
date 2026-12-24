// SPDX-License-Identifier: AGPL-3.0-or-later
#pragma once

#include "oscairn/control.h" // and control_groups.h

#include <array>
#include <functional>
#include <limits>
#include <cstdlib>
#include <map>
#include <optional>
#include <string>
#include <vector>

namespace oscairn
{
    // RFC 0011's physical controls: what every knob, fader and button plays, so a new
    // Performance works with no programming. A device's controls come in groups (its profile,
    // RFC 0024), each with a role: notes (keys, pads), screen (playing what the screen shows),
    // assign (playing banks), fixed (a dedicated function: volume, tempo). Assignments resolve in
    // layers, each filling only what the layers above it left empty:
    //   1. Performance overrides, by the control's logical identity ("knob:1", "fader:3"); under them the
    //      system-wide scene select (Control::sceneSelect), in a Performance with scenes;
    //   2. the sound's own assignments: the selected part's controls, as Assign banks;
    //   3. role banks (Filter, Amp EG, EQ, Levels) from the roles its plugins declare (oscairn.ui),
    //      or for a plugin declaring none, the roles its parameters' names suggest ("Cutoff"); with
    //      no roles either way and no controls of its own, Assign banks from its first parameters;
    //   4. Performance conventions: faders play part levels (in their part mode), buttons part
    //      mutes, and with no part selected the knobs follow the Performance's own controls;
    //   5. the effects bank: the main control of each effect in the selected part, in chain order.
    // A bank is as wide as the group playing it: a group of six gets banks of six. Screen knobs
    // play what the screen shows instead: Play's knob row, or an editor page's top parameters.
    enum class AssignmentLayer { None, Override, Sound, Role, Convention, Effects, Editor, System };

    // A parameter as resolution sees it: its role (empty: none declared) and oscairn.ui priority
    // (1 first; 0 none, after the numbered ones).
    struct AssignableParam { uint32_t id = 0; std::string name, role; uint32_t priority = 0; bool stepped = false; }; // stepped: CLAP_PARAM_IS_STEPPED
    struct AssignableNode { NodeId node = 0; std::string name; bool effect = false, instrument = false; std::vector<AssignableParam> params; }; // effect: audio in and out; instrument: audio out only

    // What resolution reads: the Performance's parts, controls, scenes and overrides, each part's
    // nodes with their parameters, and the editor page shown (none: Play shows, and screen knobs
    // play its knob row).
    struct AssignmentSource
    {
        std::vector<Part> parts;
        std::vector<Macro> controls;
        std::vector<std::pair<uint32_t, std::string>> scenes;
        std::map<NodeId, AssignableNode> nodes;
        std::vector<AssignmentOverride> overrides;
        std::vector<std::string> momentary; // the switches on only while held (Session::momentary)
        std::string sceneSelect; // the control selecting scenes by value in every Performance (Control::sceneSelect); empty: none
        ScreenPage screen;
    };
    // From a graph state; `parameters` gives a node's parameters (Control::parameters, or a cache
    // of it), with the roles its plugin declares; a plugin declaring none gets roles from names.
    AssignmentSource assignmentSource(const Control::GraphState&, const std::vector<AssignmentOverride>& overrides,
                                      const std::function<std::vector<Control::ParamInfo>(NodeId)>& parameters);
    // The role a parameter's name suggests, for plugins that declare none: "Cutoff", "Resonance",
    // "Attack" (a filter envelope's stages in a module named for the filter), "Wet"; empty: none.
    std::string roleFromName(const std::string& name, const std::string& module = {});

    // The role banks, the same on every instrument: each role in order, longer than any group
    // needs, so a group of any width takes the first as many roles and fills its row.
    struct RoleBank { BankKind kind; const char* name; std::array<const char*, 8> roles; };
    inline constexpr std::array<RoleBank, 4> roleBanks{{
        {BankKind::Filter, "Filter", {"cutoff", "resonance", "filterEnvelope", "keyTracking", "filterAttack", "filterDecay", "filterSustain", "filterRelease"}},
        {BankKind::AmpEG, "Amp EG", {"attack", "decay", "sustain", "release", "hold", "velocity", "ampKeyTracking", "level"}},
        {BankKind::EQ, "EQ", {"lowGain", "midGain", "highGain", "midFrequency", "lowFrequency", "highFrequency", "midQ", "eqOutput"}},
        {BankKind::Levels, "Levels", {"level1", "level2", "level3", "level4", "level5", "level6", "level7", "level8"}}, // elements, operators, oscillators
    }};
    inline constexpr const char* mixRole = "mix"; // an effect's main control, when it declares one

    struct Bank
    {
        std::string name;
        BankKind kind = BankKind::Assign;
        AssignmentLayer layer = AssignmentLayer::None;
        std::vector<Assignment> slots;   // as many as the group is wide; None: blank
        std::vector<std::string> labels; // what each slot plays, by name
    };
    // The banks a group `width` wide pages through: the part's (Assign, roles with any role
    // declared, effects), or for part 0 the Performance's own controls.
    std::vector<Bank> knobBanks(const AssignmentSource&, uint32_t part, uint32_t width);
    // The bank of one kind (the `index`th Assign or Effects bank), blank and named for its kind
    // when there is none: what a hardware row shows.
    Bank bankOf(const AssignmentSource&, uint32_t part, uint32_t width, BankKind kind, uint32_t index);

    struct ResolvedControl
    {
        std::string control;          // "knob:1"; "screen:1" for a screen knob, which is never overridden and plays the editor page shown, else Play's banks
        Assignment target;            // None: nothing
        AssignmentLayer layer = AssignmentLayer::None;
        std::string label, bank;      // what it plays, and the bank (or row, or mode) it is in
        size_t group = 0; uint32_t index = 0; // its group, in the order given, and its place there
        std::string function;         // a standard controller passed to every part when nothing is assigned ("modulation")
        bool passes = false;          // the Performance's assignment (target) passes the function on to every part as well
        bool momentary = false;       // a switch on only while held, not toggled by each press
        std::vector<std::pair<uint32_t, Assignment>> parts; // a control with a function: what each part's Sound assigns it to
        std::vector<Assignment> also; // more Performance-level targets stacked on `target` (Session::addAssignment): the control plays them all, as when one slider drives the drawbars of two organs
        std::string follows;          // an extra input (a lever's axis): the logical control it drives unless the Performance unlinks it; empty: none
        double rest = std::numeric_limits<double>::quiet_NaN(); // its rest position, 0 to 1, when it is sprung; NaN: it stays where it is left
    };
    // Every assignable control of the device (screen and assign groups, faders, assign buttons)
    // with what it plays now. Controls are numbered by identity across groups: assign knobs and
    // encoders "knob:N", faders "fader:N", wheels "wheel:N", touch strips "strip:N", pedals
    // "pedal:N", aftertouch "aftertouch:N" and breath controllers "breath:N". Buttons: assignable
    // switches are "button:1" up, the same on every device, and the other assign buttons (scenes,
    // part mutes) "button:101" up (firstConventionButton); an override for a switch the device
    // lacks plays nothing and is kept. An override whose target is gone falls through to the defaults.
    // Overrides with a part are that part's Sound's own (layer 2): they play when the part is
    // selected, and for a control with a function, in that part whenever it moves.
    inline constexpr uint32_t firstConventionButton = 101;
    std::vector<ResolvedControl> resolveControls(const AssignmentSource&, const std::vector<ControlGroup>&, uint32_t part, const GroupPositions& = {});
    // Whether a button or footswitch of these groups plays Panic, by its group's default or an
    // override: the desktop's top bar then leaves its own Panic out (RFC 0011).
    bool panicOnHardware(const std::vector<ControlGroup>&, const std::vector<AssignmentOverride>&);
    // How many positions a group has: its pages, rows or modes (1 for the rest).
    uint32_t groupPositions(const AssignmentSource&, const ControlGroup&, uint32_t part);
    // RFC 0011's controller-mapping service: a MIDI message from a controller's port to values
    // for what the control it comes from plays, 0 to 1 across each target's range. Absolute
    // controls pick up (soft takeover); relative ones step from the current value; buttons
    // toggle, latch or select. Pickup is per control. Not thread-safe: one caller.
    int relativeSteps(Encoding, uint8_t value, std::array<uint8_t, 2> steps = {}); // the signed step a relative value sends; Steps: 1, -1 or 0
    // The control a controller's message comes from: its group, its place there and, for a group
    // of rows sending a number per row, the row (-1: none); nothing when no control sends it.
    struct MidiControl { size_t group = 0; uint32_t index = 0; int row = -1; };
    std::optional<MidiControl> midiControl(const std::vector<ControlGroup>&, const std::string& device, uint32_t port, const uint8_t* bytes, size_t size);
    // A control's input without MIDI (a device panel's own, read by its reader in devices/): a position
    // (Absolute, 0 to 1, picked up), a change (Relative, in the same units) or a switch (1
    // pressed, 0 released; momentary). The MIDI messages above become these too.
    struct ControlInput { enum class Kind { Absolute, Relative, Switch } kind = Kind::Absolute; double value = 0; };
    // What a device's panel controls do in a list, whatever the device: move a pane's cursor by
    // `steps` (an encoder's turn, or a pair of buttons' press of 1 and -1), confirm the item under it,
    // or cancel; or step by `steps` (a pair of buttons for a screen's own previous and next, the FANTOM's DEC and INC: a
    // screen without its own takes it as a move); or open the app switcher (Apps). `pane` counts the list panes on screen from the left (0); -1: the pane last touched.
    // Which control produces which is the device's panel map (`navigate`); the app knows only these.
    struct Navigation
    {
        enum class Action { Move, Confirm, Cancel, Step, Apps } action = Action::Move;
        int pane = -1;
        int steps = 1;
        bool operator==( const Navigation& ) const = default;
    };
    // A navigation's key in ControllerState::navigation: "move", "confirm", "cancel", "step", "apps", and with a pane
    // "move:0", "confirm:1".
    inline std::string navigationKey( Navigation::Action a, int pane )
    {
        const char* name = a == Navigation::Action::Move ? "move" : a == Navigation::Action::Confirm ? "confirm" : a == Navigation::Action::Step ? "step" : a == Navigation::Action::Apps ? "apps" : "cancel";
        return pane < 0 ? std::string( name ) : std::string( name ) + ':' + std::to_string( pane );
    }
    inline std::optional<std::pair<Navigation::Action, int>> parseNavigationKey( const std::string& key )
    {
        const auto colon = key.find( ':' );
        const auto name = key.substr( 0, colon );
        int pane = -1;
        if( colon != std::string::npos )
        {
            if( colon + 1 >= key.size() || key.size() - colon > 6 ) return std::nullopt;
            for( size_t i = colon + 1; i < key.size(); ++i ) if( key[i] < '0' || key[i] > '9' ) return std::nullopt;
            pane = std::atoi( key.c_str() + colon + 1 );
        }
        if( name == "move" ) return std::pair{ Navigation::Action::Move, pane };
        if( name == "confirm" ) return std::pair{ Navigation::Action::Confirm, pane };
        if( name == "cancel" ) return std::pair{ Navigation::Action::Cancel, pane };
        if( name == "step" ) return std::pair{ Navigation::Action::Step, pane };
        if( name == "apps" ) return std::pair{ Navigation::Action::Apps, pane };
        return std::nullopt;
    }
    class ControllerMapping
    {
    public:
        struct Action { std::string control; Assignment target; double value = 0; };
        // `positions` gains the row a message names; `value` reads a target's value, 0 to 1.
        std::vector<Action> handle(const AssignmentSource&, const std::vector<ControlGroup>&, uint32_t part, GroupPositions& positions,
                                   const std::string& device, uint32_t port, const uint8_t* bytes, size_t size,
                                   const std::function<double(const Assignment&)>& value);
        // Another Performance is open: the scenes chosen by value were the last one's, so the next move chooses again.
        void opened() { byValue_.clear(); }
        // The control by identity ("fader:1", "screen:2", "button:101"), as resolveControls names it.
        std::vector<Action> handle(const AssignmentSource&, const std::vector<ControlGroup>&, uint32_t part, GroupPositions& positions,
                                   const std::string& control, ControlInput in, const std::function<double(const Assignment&)>& value);
        // A batch of actions to apply, with each continuous target (a parameter, control or part
        // level) set once, to its last value, where that last value came; mutes and scenes keep every
        // action in order. A swept wheel sends a CC a millisecond: applying each in turn falls behind.
        static std::vector<Action> latest(std::vector<Action> actions);
        // What the controls play now that their absolute control has not picked up, with where the control was
        // last put: a control that would catch at its next move, or caught a value nothing else has moved since,
        // is not waiting; one never moved since the engine started is not listed (and nothing is resolved).
        std::vector<Control::Waiting> waiting(const AssignmentSource&, const std::vector<ControlGroup>&, uint32_t part, const GroupPositions& positions,
                                              const std::function<double(const Assignment&)>& value) const;
    private:
        std::vector<Action> play(const ResolvedControl&, bool latch, ControlInput, const AssignmentSource&, const std::function<double(const Assignment&)>& value, bool jump = false);
        struct Pickup { Assignment target; bool caught = false; double knob = -1; std::array<double, 32> sent{}; size_t sends = 0; };
        std::map<std::string, Pickup> pickup_;
        std::map<std::string, double> places_; // each absolute control's last position, 0 to 1
        std::map<std::string, uint32_t> byValue_; // the scene each control assigned to scene 0 (by value) last chose
    };
    // A target's name as the views show it ("Piano level", "Basic Synth: Cutoff"); empty when it is gone.
    std::string assignmentName(const AssignmentSource&, const Assignment&);
}
