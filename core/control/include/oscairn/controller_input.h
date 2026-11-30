// SPDX-License-Identifier: AGPL-3.0-or-later
#pragma once

#include "oscairn/physical_controls.h"

#include <array>
#include <cstdint>
#include <functional>
#include <map>
#include <mutex>
#include <set>
#include <string>
#include <tuple>
#include <vector>

namespace oscairn
{
    class Session;

    // RFC 0011's instant controls: the controller-mapping service in the engine. A MIDI input
    // thread maps a controller's message (ControllerMapping, the same as the app ran) against a
    // snapshot the control thread compiles from the Session, under a lock only the MIDI threads
    // and the control thread take, never the audio thread. A part's level or mute it plays (on its
    // own or as a control's target) goes straight to the part's live gain (Graph::setLiveGain),
    // which the audio thread reads at its next block, and a plugin's parameter to the graph's
    // queue for its next block (Graph::queueParameter). A control that morphs between scenes
    // blends the two, kept in the snapshot, into the same live gains and queue, and a scene
    // button selecting a scene that changes only those, at once, applies it there. Everything it
    // plays is also queued for the control thread, which applies it to the Session's model (and
    // selects the other scenes, switches what a morph switches halfway and moves faders that are
    // not live), woken at once.
    class ControllerInput
    {
    public:
        explicit ControllerInput(Session& session) : session_(session) {}

        // Control thread.
        void set(std::vector<ControlGroup> groups, std::vector<Control::ControllerPort> ports);
        // Each control with a function and the function's name ("modulation"), from the groups as set.
        std::map<std::string, std::string> functions() const;
        // The extra inputs the Performance has unlinked from the controls they follow by default (Session::link).
        void setUnlinked(std::set<std::string> unlinked);
        // The Session's assignments changed: the snapshot the controls resolve from is compiled again at the next service().
        void invalidate() { std::lock_guard lock(lock_); dirty_ = true; }
        void view(const Control::ControlView& view);
        // What the controls resolve to for `part` at the groups' positions, from the Session as it is now; defaults: with only the Sounds' own assignments, not the Performance's, and no editor page.
        std::vector<ResolvedControl> resolved(uint32_t part, bool defaults) const;
        std::set<std::string> unlinked() const { std::lock_guard lock(lock_); return unlinked_; }
        Control::ControllerState state() const;
        // What a control surface the host drives (hosts/audio ControllerSurfaces) reads: the groups as set, the part and editor page the views sent, and the positions.
        Control::SurfaceView surface() const;
        void setWake(std::function<void()> wake) { std::lock_guard lock(lock_); wake_ = std::move(wake); }
        // Applies what the MIDI threads played to the model, then compiles the snapshot again
        // where what it reads has changed.
        void service();
        // After the Session sent its waiting parameter values to the plugins: a parameter a MIDI
        // thread moved since service() took the moves goes to the graph again, so the older value
        // just sent is not the last the plugin hears.
        void resend();

        // A MIDI input thread: a message from the input numbered `source` (the session status's
        // midiInputs). Any number of threads; never called on the audio thread.
        void midi(uint8_t source, const uint8_t* bytes, size_t size) noexcept;
        // A device panel's own control, by identity, from its reader's thread (a device's, devices/): as
        // midi(), without MIDI. False when it played nothing.
        bool control(const std::string& control, ControlInput input) noexcept;
        // Where the control's own input is first conditioned and, for an extra input that follows a logical control, taken over by it (see control()).
        bool played(const std::string& control, ControlInput input, const std::string& physical) noexcept;
        // The same for a control with a navigation (see Session::controllerControl).
        bool control(const std::string& control, ControlInput input, const Navigation& navigation) noexcept;

    private:
        using Key = std::tuple<int, NodeId, uint32_t, uint32_t>; // an assignment's kind, node, param, id
        static Key key(const Assignment& a) { return {int(a.kind), a.node, a.param, a.id}; }
        struct Played { Assignment target; double value = 0; };
        // MIDI thread, under the lock.
        double value(const Assignment& target) const;
        void play(const ControllerMapping::Action& action);
        void setFader(uint32_t part, std::optional<double> level, std::optional<bool> mute);
        void send(const Key& parameter, bool rounded = false); // rounded: a stepped one switches halfway (a control's target), else truncated (an assignment's)
        void queue(const Key& parameter, double plain);
        void setPlain(const Key& parameter, double plain); // a scene's value: queued if it is not the value now
        void write(uint8_t slot, double gain);
        void drive(uint32_t control, double value);
        void morph(uint32_t from, uint32_t to, double t);
        void blend(const Scene& from, const Scene& to, double t, uint32_t scope);
        // Control thread.
        void apply(const Played& played);
        void refresh(bool rebuild);
        bool liveScene(const Scene& scene) const;

        Session& session_;
        mutable std::mutex lock_;
        // Under the lock: what the app sent, the snapshot, and the MIDI threads' state.
        std::vector<ControlGroup> groups_;
        std::vector<Control::ControllerPort> ports_;
        std::map<uint8_t, std::vector<std::pair<std::string, uint32_t>>> bindings_; // by source: each profile's id and port it is
        AssignmentSource source_;
        uint32_t part_ = 0;
        ScreenPage screen_;
        GroupPositions positions_;
        ControllerMapping mapping_;
        std::map<Key, double> values_;          // each target's value, 0 to 1
        std::set<Key> unapplied_;               // targets a MIDI thread set since the control thread last took the moves: newer than the model
        std::vector<Macro> macros_;             // the controls, with their values and bases
        std::map<std::tuple<int, NodeId, uint32_t, uint32_t, uint32_t>, double> written_; // as Session::written_
        uint32_t mappingScene_ = 0, scene_ = 0;
        std::map<uint32_t, uint8_t> slots_;     // each live part's gain slot
        std::map<uint32_t, std::array<uint8_t, 2>> pans_;           // each live pan's slots
        std::map<std::pair<uint32_t, uint32_t>, uint8_t> sends_;    // each live send's, by part and bus
        bool master_ = false, stereo_ = false;                      // whether the master is live, and its pan a balance
        std::vector<Scene> scenes_;             // for morphs and scene buttons
        std::set<uint32_t> liveScenes_;         // those selecting changes only live gains and parameters in, at once (liveScene)
        bool blending_ = false;                 // a control a blend drives does not morph meanwhile (Session::applyingScene_)
        struct Range { double minimum = 0, maximum = 0; bool stepped = false; };
        std::map<Key, Range> ranges_;           // each writable parameter's, for its plain value
        std::vector<Played> played_;            // for the control thread, in order
        std::map<Key, double> sent_;            // each parameter's plain value queued since the control thread took the moves
        std::set<Key> driven_;                  // those of them a control's target set (not an assignment's)
        std::map<uint8_t, float> gains_;        // each live gain written since then
        uint64_t moves_ = 0;                    // counted, so the control thread knows whether more came
        std::string touched_;
        // Extra inputs and the controls they follow (RFC 0024, `follows` and `rest`): each control's rest position (NaN: unsprung) and what it follows,
        // the unlinked ones, and for each logical control that has followers its value and the input holding it.
        struct Link { std::string follows; double rest = std::numeric_limits<double>::quiet_NaN(); };
        std::map<std::string, Link> links_;
        std::set<std::string> unlinked_;
        struct Holding { double value = std::numeric_limits<double>::quiet_NaN(); std::string holder; };
        std::map<std::string, Holding> holding_;
        bool lists_ = false;
        std::map<std::string, int64_t> navigation_;
        uint64_t touches_ = 0;
        std::function<void()> wake_;
        // Control thread only: what the snapshot was compiled from.
        uint64_t sequence_ = ~0ull, revision_ = ~0ull;
        bool dirty_ = true;
        std::vector<MidiEndpoint> inputs_;
        Control::LiveValues liveSeen_;           // the model's, as the snapshot read them: a fader moved on screen changes them
    };
}
