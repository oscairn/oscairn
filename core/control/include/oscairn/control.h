// SPDX-License-Identifier: AGPL-3.0-or-later
#pragma once

#include "oscairn/graph.h"
#include "oscairn/parts.h"
#include "oscairn/control_groups.h"
#include "oscairn/pads.h"
#include "oscairn/recorder.h"
#include "oscairn/transport.h"
#include <oscairn-clap/ui.h>
#include <oscairn-clap/widget-data.h>

#include <array>
#include <functional>
#include <string>
#include <map>
#include <mutex>
#include <optional>
#include <stdexcept>
#include <vector>

namespace oscairn
{
    /// Inside a LocalServer request, the control thread lets Control go to the server's helper for
    /// its scope: work touching only objects Control does not know yet (a new plugin instance, its
    /// state, files), so the helper may serve the requests safe during a load meanwhile. A plugin
    /// stays created on the control thread (CLAP's main thread). Elsewhere it does nothing.
    struct LoadWindow
    {
        LoadWindow();~LoadWindow();
        LoadWindow(const LoadWindow&)=delete;LoadWindow& operator=(const LoadWindow&)=delete;
        static thread_local std::timed_mutex* gate; // set by LocalServer while a request on this thread holds it
    private:
        static thread_local int open_;
    };
    // oscairn.ui's widgets by name, as the control protocol writes them ("knob"); unknown: auto.
    inline const char* widgetName(uint32_t widget)
    {
        static const char* const names[] = {"auto", "slider", "knob", "buttons", "switch", "list", "range"};
        return widget < std::size(names) ? names[widget] : "auto";
    }
    inline uint32_t widgetNamed(const std::string& name)
    {
        for(uint32_t w = 0; w <= OSCAIRN_WIDGET_RANGE; ++w) if(name == widgetName(w)) return w;
        return OSCAIRN_WIDGET_AUTO;
    }
    // oscairn.ui's roles by name, as the role banks (physical_controls.h) and the control
    // protocol write them ("cutoff"); none or unknown: empty.
    inline const char* roleName(uint32_t role)
    {
        static const char* const names[] = {"", "cutoff", "resonance", "filterEnvelope", "keyTracking", "filterAttack", "filterDecay", "filterSustain", "filterRelease",
                                            "attack", "decay", "sustain", "release", "hold", "velocity", "ampKeyTracking", "level",
                                            "lowGain", "midGain", "highGain", "midFrequency", "lowFrequency", "highFrequency", "midQ", "eqOutput",
                                            "level1", "level2", "level3", "level4", "level5", "level6", "level7", "level8", "mix", "pan", "outputBus"};
        static_assert(std::size(names) == OSCAIRN_ROLE_OUTPUT_BUS + 1);
        return role < std::size(names) ? names[role] : "";
    }
    inline uint32_t roleNamed(const std::string& name)
    {
        for(uint32_t r = 1; r <= OSCAIRN_ROLE_OUTPUT_BUS; ++r) if(name == roleName(r)) return r;
        return OSCAIRN_ROLE_NONE;
    }

    // oscairn.ui's view fields by name, as the control protocol writes them ("attack", "level0",
    // "rate1", "keyLow", "algorithm"); none or unknown: empty.
    inline std::string fieldName(uint32_t field)
    {
        static const char* const stages[] = {"delay", "attack", "hold", "decay", "sustain", "release"};
        static const char* const maps[] = {"keyLow", "keyHigh", "velocityLow", "velocityHigh", "breakpoint", "leftDepth", "rightDepth", "leftCurve", "rightCurve", "velocityDepth", "velocityCurve"};
        static const char* const fm[] = {"algorithm", "feedback", "operatorLevel", "ratio", "fine", "detune", "fixed"};
        if(field >= OSCAIRN_FIELD_DELAY && field <= OSCAIRN_FIELD_RELEASE) return stages[field - OSCAIRN_FIELD_DELAY];
        if(field >= OSCAIRN_FIELD_LEVEL_0 && field <= OSCAIRN_FIELD_LEVEL_8) return "level" + std::to_string(field - OSCAIRN_FIELD_LEVEL_0);
        if(field >= OSCAIRN_FIELD_TIME_1 && field <= OSCAIRN_FIELD_TIME_8) return "time" + std::to_string(field - OSCAIRN_FIELD_TIME_1 + 1);
        if(field >= OSCAIRN_FIELD_RATE_1 && field <= OSCAIRN_FIELD_RATE_8) return "rate" + std::to_string(field - OSCAIRN_FIELD_RATE_1 + 1);
        if(field >= OSCAIRN_FIELD_KEY_LOW && field <= OSCAIRN_FIELD_VELOCITY_CURVE) return maps[field - OSCAIRN_FIELD_KEY_LOW];
        if(field >= OSCAIRN_FIELD_ALGORITHM && field <= OSCAIRN_FIELD_FIXED) return fm[field - OSCAIRN_FIELD_ALGORITHM];
        return {};
    }
    inline uint32_t fieldNamed(const std::string& name)
    {
        for(uint32_t f = 1; f <= OSCAIRN_FIELD_FIXED; ++f) if(!name.empty() && name == fieldName(f)) return f;
        return OSCAIRN_FIELD_NONE;
    }

    /// In-process control boundary. All calls belong to one control/main thread;
    /// audio and hardware input do not call this interface. No device or plugin handles
    /// escape it. The socket/JSON adapter will implement the same control operations.
    class Control
    {
    public:
        virtual ~Control() = default;

        struct ParamInfo
        {
            uint32_t    id = 0;
            std::string name;
            double      minimum = 0, maximum = 1, defaultValue = 0;
            bool        stepped = false;
            uint32_t    flags = 0;
            std::string module; // CLAP's module path ("Oscillator 1/Pitch"): where editors group it
            // The plugin's oscairn.ui hint: enum oscairn_widget, a priority (0: none), and for a
            // range its high parameter.
            uint32_t widget = 0, priority = 0, rangeHigh = CLAP_INVALID_ID;
            uint32_t group = 0; // drawn joined with the module's other parameters of this group
            uint32_t role = 0;  // enum oscairn_role (roleName); 0: none declared
            // Its rich view: the view (0: none), its enum oscairn_field (fieldName) and whose
            // field (an operator's, element's or zone's, 1 to 8; 0: the view's own).
            uint32_t view = 0, field = 0, index = 0;
            // An algorithm's routing per value from its minimum: inputs (8 operator masks),
            // carriers, feedback from and to (operators from 1; 0 none), as oscairn_fm_algorithm_t.
            std::vector<std::array<uint8_t, 11>> algorithms{};
            // A time or rate field's seconds at evenly spaced values from its minimum to its
            // maximum (each value of a stepped one of at most 128, else 33); empty: none.
            std::vector<double> seconds{};
        };
        struct TransportState
        {
            bool   playing = false;
            double tempo = 120.0;
            double beat = 0.0;
            std::vector<DeviceRule> clockOutputs; // RFC 0012 step 2: the MIDI outputs clock goes to (setClockOutputs)
        };
        struct DeviceChannel { uint32_t deviceChannel=0; std::string name; bool available=false; };
        struct SessionStatus
        {
            std::string audioDevice;
            std::vector<MidiEndpoint> midiInputs; // the host's MIDI inputs, for device selectors
            double sampleRate = 0, cpuLoad = 0;
            uint32_t bufferSize = 0;
            uint64_t deadlineMisses = 0;
            std::vector<DeviceChannel> audioInputs, audioOutputs; // logical order -> device channel
            bool audioReady=true;
            uint64_t graphEventDrops=0,midiEventDrops=0;
            // Plugins that have failed and are silent: a worker that crashed, hung or was given up.
            struct PluginFailure { NodeId node=0; std::string name, reason; bool operator==(const PluginFailure&) const = default; };
            std::vector<PluginFailure> failures;
            // Plugins in their own workers (RFC 0010): CPU time used in seconds, restarts included, memory in
            // bytes, and the time its last block took inside the worker and the most a block has, in microseconds;
            // its allowance per block in microseconds, and its blocks past it played late and silenced, since it was loaded.
            struct WorkerUsage { NodeId node=0; std::string name; double cpu=0; uint64_t memory=0; double block=0, blockMax=0, allowance=0; uint64_t late=0, silent=0; bool operator==(const WorkerUsage&) const = default; };
            std::vector<WorkerUsage> workers;
            std::vector<MidiEndpoint> midiOutputs; // its MIDI outputs, numbered from 1 apart from the inputs, for parts' MIDI out and clock
            // What the last Performance load, Sound or import passed over without failing: an optional asset missing.
            std::vector<std::string> notices;
            // The audio device's underruns and overruns since it started, as the host counts them (RFC 0035).
            uint64_t audioUnderruns = 0;
            // Of the workers' blocks past their allowance (RFC 0045): those played late, and those
            // silenced, the ones heard as a dropout. Both are in deadlineMisses; neither is an underrun.
            uint64_t lateBlocks = 0, silentBlocks = 0;
            // The plugins' blocks not heard for output not finite or past +120 dBFS (the engine's output guard), in all.
            uint64_t badOutputBlocks = 0;
            uint64_t audioDeviceList = 0; // changes when the host's audio devices come or go: audioDevices() again
            uint64_t midiPortList = 0; // changes when MIDI inputs come or go, or a port's profiles or ignoring change: midiPorts() again
            // Performance loads that failed, whichever client (or the engine itself) asked, and why the last did: so an
            // app says why a Performance it did not ask for did not open.
            uint64_t refusedLoads = 0; std::string refusal;
            // RFC 0043: plugins the open Performance plays at two or more versions at once (stand-ins
            // aside), each by format and ID with its versions in order; suggested to align, never aligned.
            struct MixedVersions { std::string format, id; std::vector<std::string> versions; bool operator==(const MixedVersions&) const = default; };
            std::vector<MixedVersions> mixedVersions;
            // The keys held now on each source that has any (a MIDI input's source, or 0 for the
            // built-in keys, pads and UI notes), in ascending order: what an input's on-screen
            // keyboard lights. Read from the last rendered block.
            struct HeldNotes { uint8_t source = 0; std::vector<uint8_t> keys; bool operator==(const HeldNotes&) const = default; };
            std::vector<HeldNotes> heldNotes;
            // Since the engine started, each way the last Performances' sound ended other than by ringing out, so a run on a
            // device names the way (the owner's rule: held notes ring on; a cut is never silent): changes opened at once for
            // memory with a tail heard (cut), tails faded out in 150 ms for CPU (faded), an older tail choked by a later change
            // (chokedOlder), ways out left out of a tail's chain (partial), tails ended by a panic (panicEnded), still sounding
            // at ring-out's time limits (limitEnded), and at a fade's end (fadeEnded). All but a panic's and a fade's end come
            // with a notice (the fade's when it begins). A plugin reset for a block its worker did not render (a control
            // operation holding it) is engine.timing's workers' controlSilences.
            // Issue 330's steps, by plugin: sounding instances the next Performance kept as they were, their notes going on (kept),
            // silent ones let go so that it fits (releasedSilent), and sounding ones faded out in 150 ms and let go for it, the
            // rest ringing on (releasedFaded, said). A cut fades in 150 ms too.
            struct RingOut { uint64_t cut = 0, faded = 0, chokedOlder = 0, partial = 0, panicEnded = 0, limitEnded = 0, fadeEnded = 0, kept = 0, releasedSilent = 0, releasedFaded = 0; bool operator==(const RingOut&) const = default; };
            RingOut ringOut;
        };
        virtual SessionStatus sessionStatus() const = 0;
        // The host's audio device, for Settings (RFC 0024). Each output device, and each input device
        // when the engine opens inputs, with the sample rates and buffer sizes it offers; the one open,
        // its rate and buffer size; where the device came from: "user" (a saved choice), "profile" (the
        // device profile's or the engine's options) or "default"; fixed: the profile's device is the only
        // one (its channel map names that device's channels); notice: a choice passed over, and why.
        struct AudioDevice { std::string name; std::vector<double> sampleRates; std::vector<uint32_t> bufferSizes; };
        struct AudioDevices { std::vector<AudioDevice> outputs, inputs; std::string output, input; double sampleRate = 0; uint32_t bufferSize = 0; std::string source, notice; bool fixed = false; };
        virtual AudioDevices audioDevices() = 0;
        // Any of them, checked against audioDevices() (std::invalid_argument when not one offered), then
        // applied and saved as the user's. A device that fails to open: the last one opens again and
        // std::runtime_error says why. A new rate activates every plugin again at it.
        struct AudioSetting { std::optional<std::string> output, input; std::optional<double> sampleRate; std::optional<uint32_t> bufferSize; };
        virtual AudioDevices setAudio(const AudioSetting& setting) = 0;
        // The device panel's button lamps (panel.lamps): each by its control's name in the panel map
        // (its `lamp`) or by its lamp number, lit or off; only changes are sent. `on` true lights a
        // lamp, false off; `level` (0-255) sets one to that brightness instead; `color` (an RGB triple,
        // each 0-255) sets a control with colored lamps (a pad's red, green and blue) to that color,
        // by control name only. Exactly one of `on`, `level` or `color` is set. supported false: this
        // engine has no panel lamps, nothing done; unknown: names the map gives no lamp, left alone.
        // std::runtime_error when the lamps change too often, nothing set.
        struct Lamp { std::string control; std::optional<uint16_t> number; bool on = false; std::optional<uint8_t> level = std::nullopt; std::optional<std::array<uint8_t,3>> color = std::nullopt; };
        struct Lamps { bool supported = false; uint32_t sent = 0; std::vector<std::string> unknown; };
        virtual Lamps setLamps(const std::vector<Lamp>&) { return {}; }
        struct GraphState
        {
            Graph::Description topology;
            std::map<NodeId,std::string> names;
            uint64_t revision = 0;
            bool staged = false;
            std::vector<Part> parts; // RFC 0011: the part views' model, staged with the graph
            std::vector<Wire> wires;
            std::vector<Scene> scenes;
            std::vector<SceneParameter> untouched; // the parameters scenes never touch
            uint32_t scene = 0; // the scene last selected or stored, or 0
            std::vector<Macro> macros;
            std::set<NodeId> disabled; // plugins switched off (setNodeEnabled)
            std::set<NodeId> ringing;  // those of them still sounding out: notes held, a tail
            double masterLevel = 1, masterPan = 0; // the Performance's main output (setMaster)
            std::map<NodeId,std::string> roles; // nodes' roles (setNodeRole); a node without one is not listed
            std::map<NodeId,OffMode> offModes; // each node's mode when off (setNodeOffMode), effective: its own or the default where it is placed
            std::map<NodeId,uint64_t> parameterRevisions; // each node's parameter info's: another when its plugin or that info changes
            // RFC 0021 slice 3: the nodes playing sounds of a shared instance: its first node (the
            // engine, as a saved Performance names it), and each node's MIDI channel and output bus on it.
            struct Shared { NodeId engine = 0; uint16_t channel = 0; uint32_t bus = 0; bool operator==(const Shared&) const = default; };
            std::map<NodeId,Shared> shared;
        };
        enum class ChangeKind { Value, GestureBegin, GestureEnd, Graph, Resync };
        struct Change
        {
            uint64_t sequence = 0;
            ChangeKind kind = ChangeKind::Value;
            NodeId node = 0;
            uint32_t param = 0;
            double value = 0;
            bool plugin = false;
        };
        struct Changes { uint64_t latest = 0; bool lost = false; std::vector<Change> events; };

        // Control thread, engine-local paths. Performance save includes all prepared sounds
        // in a NEW folder; load validates before replacing the current graph.
        virtual void savePerformance(const std::string& directory) = 0;
        // Resource budgets (RFC 0025). The device's limits, set by the app from its profile: `cpu`
        // is the share of the audio thread's time (each block's duration) the plugins may take,
        // after the reliability level's margin; `memory` in bytes (0: not checked). Until a budget
        // is set nothing is checked and nothing is measured.
        // Memory classes (RFC 0025), in bytes; with `device` 0 they are off and `memory` is the
        // ceiling. With them, the ceiling for committed memory (the open Performance, what rings
        // out, the prepared next entry) is the committed share: device less what is reserved
        // (`system`: the OS, the engine's base and the shell; the running and always-available
        // apps' reservations) and the margin. `floor` (the profile's performanceMemory) is the
        // committed memory no app launch may take. `available` (RFC 0045, the profile's availableMemory):
        // the memory the system must keep available (Linux's MemAvailable); below it instances kept
        // warm are let go, oldest and largest first, and a Performance about to load lets go of those
        // it does not use until its estimate fits above it. 0: not watched.
        struct Budget { double cpu = 0; uint64_t memory = 0; uint64_t device = 0, system = 0, floor = 0, margin = 0, available = 0, appCap = 0; }; // appCap: most that apps' own reservations may hold in all (0: none set)
        virtual void setBudget(const Budget& budget) = 0;
        // The UI's own resident memory, reserved beside `system` (which holds the OS and the
        // engine's base): each UI sends its own when it starts, replacing the last; a budget set
        // later keeps it. std::invalid_argument when it does not fit beside the floor and margin.
        virtual void setShellMemory(uint64_t bytes) = 0;
        // An app's memory reservation (RFC 0025): what it needs to open and do its job.
        // reason: why the app reserves itself now ("playing", "recording"), empty when it does not; locked: the player's lock.
        // Either keeps a running app from being let go (issue 360).
        struct AppMemory { std::string app; uint64_t reserve = 0; std::string reason; bool locked = false; uint64_t used = 0; }; // used: when it started or was last in front, a count, for letting go the least recently used first
        // The always-available apps, reserved whether they run or not, so they always open.
        // Checked as a launch of the apps added; std::invalid_argument with the reason when they
        // do not fit beside the floor or what is committed.
        virtual void setAlwaysAvailable(const std::vector<AppMemory>& apps) = 0;
        // Asked before an app starts. Admitted: its reservation counts while it runs, after
        // opportunistic data is let go to make room. Refused: reason says what it needs, what is
        // free for apps and which running apps' closing would free enough; nothing running is
        // closed and nothing committed let go. offerNext: refused only because of the committed
        // next entry, and asking again with dropNext lets that entry go and admits it. An
        // always-available app is always admitted. Without memory classes, everything is admitted.
        struct Launch { bool admitted = false, offerNext = false; std::string reason; };
        virtual Launch launchApp(const AppMemory& app, bool dropNext = false) = 0;
        virtual void appClosed(const std::string& app) = 0;
        // Issue 360. An app reserves itself while it does work that must not be interrupted (reason: playing, recording)
        // and ends it (an empty reason); the player locks and unlocks an app. A running app only; both end with it.
        // std::invalid_argument with why it is refused: not running, or past budget.appCap in all.
        virtual void reserveApp(const std::string& app, const std::string& reason) = 0;
        virtual void lockApp(const std::string& app, bool locked) = 0;
        // The shell says which app the player has in front (its screen shown or switched to): it is the first of the recent apps, and a running app's last-used time is now.
        virtual void appFront(const std::string& app) = 0;
        // The process of an app let go has ended (the transport saw it, or its host said so): what was held for it is free. Not appClosed, which would also close a same-named app started again.
        virtual void appEnded(const std::string& app) = 0;
        // Lets a running app go: it is told first and has a short bounded time to save, then its host is told to close it and its
        // memory is free. Refused (std::invalid_argument) for one reserved or locked unless `force`, the player's override.
        // It leaves the recent apps; one that is only there (the shell's own, or let go before) just leaves them.
        virtual void letGoApp(const std::string& app, bool force = false) = 0;
        // Called, on the control thread, for an app a Performance switch lets go, before it is: the app is told and given
        // a short bounded time to save. The transport's; without one an app is let go at once.
        virtual void onAppLetGo(std::function<void(const std::string& app)> notify) = 0;
        // An app the player had in front or that started, for the app switcher (issue 274). letGo: a Performance switch let it go
        // from memory; it stays listed, and opening it starts it again.
        struct RecentApp { std::string app; bool letGo = false; };
        // The memory classes now: reserved, the committed share, committed in use (open, ringing
        // and a committed next entry), opportunistic held (a next entry prepared to cut); the
        // budget's `available` floor and what the system has available now (0: not known here).
        struct MemoryState
        {
            uint64_t device = 0, reserved = 0, share = 0, floor = 0, margin = 0, committed = 0, opportunistic = 0, available = 0, systemAvailable = 0, shell = 0;
            std::vector<AppMemory> running, alwaysAvailable;
            std::vector<RecentApp> recent; // the most recent first, at most 32
            bool nextPrepared = false, nextCommitted = false;
        };
        virtual MemoryState memoryState() = 0;
        // RFC 0045: every plugin instance kept warm let go now (each worker ends on a thread of its
        // own): how many, and their resident memory as last read.
        struct Released { uint32_t instances = 0; uint64_t bytes = 0; };
        virtual Released releaseResidents() = 0;
        // engine.timing: the audio path's timing since the last reset (BlockTiming, timing.h). The
        // device callback's own duration and its lateness (its start minus the last one's plus a
        // period; early counts as 0), as the host reports them, and each plugin in a worker's block
        // round trips and their parts (WorkerTiming), its allowance (microseconds) and its blocks past
        // it, played late and silenced, of those the silent ones not handed over because it was busy,
        // the panics sent it right after a block it did not render, and its audio thread's page faults and
        // involuntary context switches, since the last reset; cpu is the audio thread's CPU time per block. reset: after reading, a new window starts with the next block.
        struct Timing
        {
            BlockTiming::Snapshot callback, lateness;
            struct Worker
            {
                NodeId node = 0; std::string name; BlockTiming::Snapshot roundTrip; double allowance = 0; uint64_t late = 0, silent = 0;
                BlockTiming::Snapshot collect, wake, run; uint64_t busy = 0, missPanics = 0, minorFaults = 0, majorFaults = 0;
                BlockTiming::Snapshot cpu; uint64_t involuntarySwitches = 0;
                // Each worker once, however many nodes render through it (a shared instance's sound
                // contexts, a node's prepared instances): node and name are the first such node's,
                // parts every part those nodes are in.
                std::vector<std::string> parts;
                // RFC 0045's load guard on the worker's lane: its limit and what its plugins took in the last
                // block, in microseconds (0 with no budget), and the notes the nodes it serves gave up since they
                // loaded: faded for the lane's limit, faded for the lanes' total, choked for a block that would
                // have been missed, faded for blocks lost on the lane or after it, and faded as the callback's time ran out
                // (any lane's notes); and the nodes' own blocks lost.
                struct Guard { double limit = 0, took = 0; uint64_t faded = 0, fadedForTotal = 0, choked = 0, fadedForLoss = 0, lost = 0, fadedForDeadline = 0, unfit = 0, importanceMismatch = 0, heldOff = 0; } guard;
                // Since the last reset: the blocks handed to the worker, and those its plugin slept through uncalled (RFC 0045).
                uint64_t called = 0, rested = 0;
                // Since the last reset: the events handed to its plugin in those blocks, and the most in one block.
                uint64_t events = 0, mostEvents = 0;
                // Its plugin said in its last block that it is asleep (CLAP_PROCESS_SLEEP), or the worker is down.
                bool asleep = false;
                // Since the last reset: blocks the worker did not render because a control operation held its plugin (a
                // whole-state save or load): each silent, and the plugin reset after it (its events counted lost), ending its notes.
                uint64_t controlSilences = 0;
            };
            std::vector<Worker> workers;
            // Each plugin instance loaded (RFC 0045's resident instances), once however many nodes
            // play it: its plugin, memory in bytes (residentBytes, 0 in the engine's process),
            // whether a Performance uses it (playing or ringing out) or it is idle (kept warm), and the
            // seconds since it went idle (0 in use). The layout (RFC 0045): those in use first, in the
            // order of their first node (the open Performance's in its read order, so a Performance lists
            // the same way every time it opens), each with the open Performance's nodes on it and their
            // parts, and its worker: "engine" in the engine's process, else w1, w2 and so on, numbered
            // as they first appear, the instances in one worker process (a plugin host) alike.
            struct Instance { std::string plugin; uint64_t memory = 0; bool inUse = false; double idle = 0; std::vector<std::string> nodes, parts; std::string worker; };
            std::vector<Instance> instances;
            // The cores the audio threads, the engine's and every worker's, keep to (OSCAIRN_AUDIO_THREAD_CORES,
            // Linux); empty: any. No worker is given a core of its own.
            std::string cores;
            // The last Performance opened (loadPerformance; its read may have been prepared ahead):
            // instances reused (taken over, contexts and sounds in loaded instances) and loaded
            // (loadPlugin calls: a process each for a plugin in a worker), of those reused the ones
            // holding the node's state already; and milliseconds: the whole open, the read (every
            // plugin and its state), within it the loads (process start, plugin load and activation
            // together), the state loads (fresh and reused instances), the resets and the saves of
            // a taken-over instance's own state, and the publish at the cue.
            struct Open { std::string name; uint64_t reused = 0, loaded = 0, kept = 0; double total = 0, read = 0, load = 0, restore = 0, reset = 0, save = 0, beside = 0, publish = 0;
                // Issue 340: the audio callback's longest block in microseconds while it was read (from the request to the publish), while it
                // was published, and in the 512 blocks after; 0 where no block ran.
                double callbackRead = 0, callbackPublish = 0, callbackAfter = 0; };
            Open open;
        };
        virtual Timing engineTiming(bool reset) = 0;
        // What a Performance needs: the open one (directory empty) or one in a folder, each plugin
        // at its cost measured on this device or at a default (measured false). fits: within the
        // budget; seamless: within it together with what plays now, so a change to it rings out.
        // For the open one, what plays now is the last Performance still ringing out: it never
        // makes the open one not fit, so adding a plugin right after a change is not refused.
        // part: the part whose chain it renders in (its nodes render one after another in a block); empty, a chain
        // of its own. certain: measured from enough blocks, or not measured at all (its default or declared estimate).
        struct Cost { std::string name, plugin; double cpu = 0; uint64_t memory = 0; bool measured = false; std::string part; bool certain = true; double rest = 0; bool earlier = false; }; // rest: its CPU at rest, measured (0: none); earlier: the figures are an older version's, this one not measured yet (measured is true here, false in budget.estimate)
        // RFC 0025, per core: cpu is the total, which must fit budget.cpu on each of `cores` cores (the audio
        // cores, plugins in workers rendering in parallel), and longest the costliest chain, which must fit
        // budget.cpu of one block. uncertain: it would not fit, but by figures from too few blocks, and would with
        // those at a quarter, or by plugins not yet measured, or by more than its plugins cost at rest (CPU refuses only past
        // the rest); it is let open, said in the notices.
        struct Estimate { double cpu = 0; uint64_t memory = 0; std::vector<Cost> plugins; Budget budget; bool fits = true, seamless = true; double longest = 0; uint32_t cores = 1; bool uncertain = false; bool fades = false; }; // fades: not seamless for CPU alone: the last Performance's tail fades out fast (RFC 0021)
        virtual Estimate estimate(const std::string& directory = {}) = 0;
        // Forgets every plugin's measured CPU (not its memory): each counts at its declared or default
        // estimate, marked unmeasured, until it plays again. For estimates a stall or a burst spoiled.
        virtual void forgetMeasurements() = 0;
        // An export (RFC 0021): one archive file (package.h) holding this Performance, every sample
        // its plugins use, and the library Sound of each part still that Sound; with editedSounds,
        // also the Sound of each part edited since, as it is in the library. Refuses a file that exists.
        // Returns notes on what could not go: plugins not here, formats not bundled yet.
        // sign (RFC 0006, the exporter's choice): with the signing key named, sign each item, the
        // whole archive, or both. Plugin builds carry their publishers' signatures either way.
        struct ExportSigning { std::string key; bool items, archive; }; // no member initializers, so it can be a default argument here; {} is all false
        virtual std::vector<std::string> exportPerformance(const std::string& file, bool editedSounds = false, const ExportSigning& sign = {}) = 0;
        // A library item as an archive, as it is saved: a Performance with its parts' Sounds (an
        // edited part's when editedSounds), or a Sound; every sample they use. Refuses a file that exists.
        virtual std::vector<std::string> exportLibraryItem(const std::string& id, const std::string& file, bool editedSounds = false, const ExportSigning& sign = {}) = 0;
        // The library as an archive (kind "library"): the user's own items of every type but
        // setlists, and the setlists chosen (IDs) with the Performances they name; every Sound,
        // sample and plugin they use. Its ID is its name made plain. Refuses a file that exists.
        virtual std::vector<std::string> exportLibrary(const std::string& file, const std::string& name, const std::vector<std::string>& setlists, const ExportSigning& sign = {}) = 0;
        // Signing keys (RFC 0006): private keys in the data folder, Keys/<name>.key, each readable
        // only by the user; listed by name, ID and public key, never the private key. Make: a new
        // one; a name is letters, digits, '.', '-' and '_', at most 64, not starting with '.'.
        struct SigningKey { std::string name, id, key; };
        virtual std::vector<SigningKey> signingKeys() = 0;
        virtual SigningKey makeSigningKey(const std::string& name) = 0;
        // fresh (issue 333): keep nothing, every node loaded anew from the saved files (no instance kept as it is, taken over, claimed or
        // kept warm reused), so a sound gone wrong in a plugin the host cannot see is rebuilt.
        virtual void loadPerformance(const std::string& directory, bool fresh = false) = 0;
        // Reload the open Performance from its saved files, keeping nothing (issue 333): as
        // loadPerformance of the folder it was opened from or last saved to, with fresh, so a
        // sound gone wrong in a way the host cannot see is rebuilt. Refused when it has none.
        virtual void reloadPerformance() = 0;
        // The next Performance, read and its plugins loaded off the audio thread while this one
        // plays (RFC 0021), so loading it then only publishes it. False: it would not fit beside
        // what plays now (RFC 0025), and loads when loaded, as a cut; with memory classes it is
        // still prepared, as opportunistic data let go first, when free memory allows. Empty: lets go of the
        // prepared one; preparing another or loading any other Performance does too.
        virtual bool preparePerformance(const std::string& directory) = 0;
        // Several Performances prepared ahead at once (issue 475), the list the UI gives, nearest
        // first: the first is the committed next entry as above, the rest are held as opportunistic
        // data, the farthest given up first. The list is the neighbor set: an entry it does not name
        // is no longer a neighbor and is let go, and an open takes the entry that matches it and lets
        // the rest go. An entry that would not fit beside what is committed and held so far is not
        // prepared, nor any after it. Returns, for each, whether it is held prepared. Default: one at a time.
        virtual std::vector<bool> preparePerformances(const std::vector<std::string>& directories) {
            std::vector<bool> held; for(const auto& d : directories) held.push_back(preparePerformance(d)); return held;
        }
        // Whether each Performance is warm (issue 475): held prepared above, or the open one, whose
        // instances are resident while it plays. Only what an open would really reuse: a prepared
        // entry read from a folder saved over since is not warm, and an open of it reads it again.
        virtual std::vector<bool> performanceWarmth(const std::vector<std::string>& directories) const {
            (void)directories; return std::vector<bool>(directories.size(), false);
        }
        // The Performance's own details (format 3's info block, RFC 0021): saved with it, read
        // by the library. The ID is made on the first save and kept.
        // color: "#rrggbb", or empty for none; how lists and setlists show it.
        // revision: this save's, made at each save; parent: the one it was saved over. hash: of
        // its contents (contentHash in library.h), not an identifier: equal hashes, equal contents.
        // origin: for an item imported into the user's own storage (RFC 0021), the library it came
        // from, its ID there and the content hash of this copy as imported; empty otherwise.
        struct Origin { std::string library, item, hash; bool operator==(const Origin&) const = default; };
        // unsaved: read only; it has changes since it was last saved or opened that a save would
        // write: undoable edits (back to where it was saved reads as none) and its info.
        // fits (RFC 0052, models for some modes): the info block's "fits", each field with its whole
        // numbers, as canonical JSON ({"mode":[2,3]}); empty when it has none, so it fits every mode.
        struct PerformanceInfo { std::string id, name, description; std::vector<std::string> tags; std::string color, revision, parent, hash; Origin origin; bool unsaved = false; uint32_t version = 0; std::string fits = {}; };
        virtual PerformanceInfo performanceInfo() const = 0;
        virtual void setPerformanceInfo(const PerformanceInfo& info) = 0; // the ID is kept as it is
        // The library (RFC 0021): the device's Performances, by tags, text, favorites and
        // recent use. Performances save into it by name; loading by ID marks one used.
        // library: the installed library it is in (its ID), locked; empty for the user's own.
        // unfit: with a budget set, why it does not fit this device, from its plugins' estimates
        // (RFC 0025: measured here, else their packages'); empty when it fits or is not known.
        // readOnly (RFC 0023 step 3): of a type whose package is not installed here, or indexed in
        // place; inPlace: a file in a folder the user chose, listed where it is, never changed.
        // fields (step 4): its type's fields that its extractor read, by field ID, numbers as their text.
        struct LibraryItem { std::string id, kind = "performance", name, description, path; std::vector<std::string> tags; bool favorite = false; uint32_t recent = 0; std::string color, revision, hash, library; Origin origin; std::string unfit = {};
                             bool readOnly = false, inPlace = false; bool missing = false;
                             // missing: a plugin (or package) a version it needs is not installed,
                             // so the item opens with a stand-in; absent (false) when all are here.
                             std::vector<std::pair<std::string, std::string>> fields = {}; uint32_t version = 0;
                             std::string fits = {}; }; // PerformanceInfo's fits
        // kind: one item type's kind ("performance", "sound"...); empty for every type. types: item
        // types by ID or kind (RFC 0023), any of them; empty for every type. source: "mine" for the
        // user's own items, an installed library's ID for its items, empty for all. id: that item
        // only, empty for any.
        // maxVersion (RFC 0052): items whose document version is above it are left out (0: any).
        // fits: {field, value}: items whose fits name the field without the value are left out.
        struct LibraryQuery { std::string text; std::vector<std::string> tags; bool favorites = false, recent = false; uint32_t limit = 200; std::string kind, source, id; std::vector<std::string> types = {};
                              uint32_t maxVersion = 0; std::optional<std::pair<std::string, int64_t>> fits = std::nullopt; };
        // tags: each tag over every match with its count, but those the user hid from the tag list;
        // tagColors: the colors the user gave tags; hiddenTags: every tag the user hid.
        struct LibraryResult { std::vector<LibraryItem> items; std::vector<std::pair<std::string, uint32_t>> tags; uint32_t total = 0;
                               std::vector<std::pair<std::string, std::string>> tagColors; std::vector<std::string> hiddenTags; };
        // RFC 0052's assets.items answer: the first 1024 items in the request's order.
        struct AssetItems { std::vector<LibraryItem> items; bool truncated = false; };
        virtual AssetItems assetItems(const std::string& type, uint32_t maxVersion) = 0;
        // RFC 0052's host-drawn item pickers (assets.chosen, assets.choose): each item-picker of the
        // node's layout with what its plugin plays for it. builtIn: its built-in choice (id and
        // sha256 empty, name the picker's none name); state "ok", "changed" or "missing" as the load
        // rule found it; filterValue: its filter parameter's plain value, when it has a filter.
        struct ItemChoice { std::string picker, type, id, sha256, name; bool builtIn = true; std::string state = "ok"; std::optional<int64_t> filterValue = std::nullopt; };
        virtual std::vector<ItemChoice> chosenItems(NodeId node) = 0;
        // Hands the picker an installed item of its type (found by the load rule's steps 1 and 2),
        // or its built-in choice with id and sha256 empty: an edit, undone with undo. Throws
        // invalid_argument for a picker the layout lacks or an item not installed, runtime_error
        // with the plugin's message when it refuses.
        virtual void chooseItem(NodeId node, const std::string& picker, const std::string& id, const std::string& sha256) = 0;
        virtual LibraryResult libraryQuery(const LibraryQuery& query) = 0;
        virtual void libraryFavorite(const std::string& id, bool favorite) = 0;
        // A tag as the user sees it (RFC 0021): hidden from the tag list (a search typed in full still
        // finds it) and its color ("#rrggbb", or empty for none). The user's, not any item's.
        virtual void libraryTag(const std::string& tag, bool hidden, const std::string& color) = 0;
        virtual uint32_t libraryRescan() = 0;                          // items found
        // An item's name, description, tags and color, written into its file (the rest of info is
        // ignored); a locked library's items refuse. Copy: a new item of the user's own with the
        // same contents and a new ID ("<name> copy" for one of theirs); returns its ID.
        virtual void libraryEdit(const std::string& id, const PerformanceInfo& info) = 0;
        // The item types this device knows (RFC 0023): Oscairn's own and those packages declared
        // (owner: that package's ID; readOnly: it is not installed here, so its items are listed
        // read-only until removed). storage: "managed", "content" or "in-place".
        struct LibraryType { std::string id, kind, name, plural, storage, owner; bool readOnly = false; };
        virtual std::vector<LibraryType> libraryTypes() = 0;
        // Folders indexed in place (RFC 0023 step 3), the user's choice: their files of the
        // in-place types are listed where they are, by name and path, and never moved or changed.
        virtual std::vector<std::string> libraryFolders() = 0;
        virtual void addLibraryFolder(const std::string& folder) = 0;
        virtual void removeLibraryFolder(const std::string& folder) = 0;
        // Setlists (docs/setlist-format.md), a type of library item (RFC 0023): named pages, each
        // an ordered list of slots. A slot is empty, a Performance by its library ID with the name
        // it had when last seen, or a placeholder (no ID, a name only); color: "#rrggbb" or empty
        // for the Performance's; label: shown instead of its name when set. mode: "list",
        // "scroll" or "grid" (columns x rows, 1 to 8 each).
        struct SetlistSlot { std::string id, name, color, label; bool empty = false; };
        struct SetlistPage { std::string name; std::vector<SetlistSlot> slots; };
        struct Setlist { PerformanceInfo info; std::string mode = "list"; uint32_t columns = 4, rows = 3; std::vector<SetlistPage> pages; };
        virtual Setlist setlist(const std::string& id) = 0;
        // Saves over the user's own setlist with info.id, as its next revision; one with no ID, or a
        // locked library's, is saved as a new one. Returns its ID.
        virtual std::string saveSetlist(const Setlist& setlist) = 0;
        virtual std::string libraryCopy(const std::string& id) = 0;
        // Save: over the open library Performance (renamed when name is given), else a new one.
        // asNew: always a new one, with its own ID. Returns its ID.
        virtual std::string savePerformanceToLibrary(const std::string& name, bool asNew = false) = 0;
        virtual void loadPerformanceFromLibrary(const std::string& id, bool fresh = false) = 0; // fresh: as loadPerformance's
        // The app's start (RFC 0028): opens the Performance last opened or saved on this device (the
        // data folder's library/last.json), as any open, after the app has set the budget; from
        // then on each one opened or saved is remembered. An engine that has opened, saved or edited
        // anything keeps what it has. Returns why it did not open, Untitled staying, or empty.
        virtual std::string reopenPerformance() = 0;
        // Whether a path is within the library's own folders (its Performances and installed
        // libraries), which an app may name (RFC 0022); false where there is no library.
        virtual bool inLibrary(const std::string&) { return false; }
        // Libraries (RFC 0021), from archives (package.h): a library or an exported Performance.
        // Who signed a part of an archive (RFC 0006), as this device's trust store sees it: kind
        // "plugin" (name, version and platform: its build's), "app" or "archive"; status "trusted"
        // (by a key trusted for it), "unknown" (signed, by no key trusted for it), "unsigned" or
        // "revoked"; key: the ID of the key that decided it (empty when unsigned), keyName
        // its name in the trust store and publicKey the key itself (hex), to trust.
        // An app's (#710) also carries its ID, the permissions it asks for, and those the newest version here was granted
        // (nullopt for a first install): what the install prompt shows.
        struct Signer { std::string kind, name, version, platform, status, key, keyName, publicKey; std::string id = {}; std::vector<std::string> permissions = {}; std::optional<std::vector<std::string>> granted = {}; };
        // An install refused for its code, with the signers judged: code from an unknown source, or an app whose permissions
        // the person has not confirmed. reason is "unknown-source" or "permissions".
        struct CodeRefused : std::runtime_error { std::string reason; std::vector<Signer> code; CodeRefused(const std::string& reason, const std::string& why, std::vector<Signer> signers) : std::runtime_error(why), reason(reason), code(std::move(signers)) {} };
        // code: each plugin build's signer (each app's, when archives carry apps); signer: the
        // whole archive's. Signatures that do not verify refuse the archive. license: its SPDX
        // expression; sourceUrl and sourceRevision: where its source is, the commit or tag (empty
        // when it names none; a plugin package under the GPL, LGPL or AGPL always does).
        // A part of a package of format 4 (RFC 0050): its kind ("build", "assets", "library",
        // "licenses" or "app"), role ("required" or "optional"), ID, version and name (an assets or
        // library part's), platform (a build or app part's), items (a library part's count), size
        // (to download, where known) and installed (the bytes it installs). here: in the archive (an
        // archive made for one device leaves out other platforms' builds, an export its optional
        // parts). status, an app part's: how its publisher was judged when installed ("trusted",
        // "unknown" or "unsigned"; empty when not judged or recorded before it was kept).
        struct PackagePartInfo { std::string kind, role, id = {}, version = {}, name = {}, platform = {}; uint32_t items = 0; uint64_t size = 0, installed = 0; bool here = true; std::string status = {}; };
        // RFC 0052: soft relation of a model package to the plugin package it provides models for.
        // Never fetches the plugin package; when not installed, carries a warning and a trusted
        // repository link if one has it.
        struct ModelsFor { std::string id, version; bool installed = false; std::string warning = {}, repository = {}, repositoryName = {}; };
        // format: the archive's version (3, or 4 for a package with parts); release and parts: a
        // format 4 package's own version and its parts, which installArchive's `optional` chooses from.
        struct Archive { std::string id, name, kind; std::vector<LibraryItem> items; std::vector<Signer> code; Signer signer; std::string license, sourceUrl, sourceRevision; uint32_t format = 3; std::string release = {}; std::vector<PackagePartInfo> parts = {}; std::optional<ModelsFor> modelsFor = std::nullopt; }; // items: kind, id, name
        virtual Archive archiveContents(const std::string& file) = 0;
        // Installs an archive, all of it or the chosen items (IDs), with the samples they use.
        // asLibrary: locked, under its name and its items' IDs; installing again puts back what
        // is missing, replaces an item whose files differ with the archive's (another version of
        // the library), each swapped in whole, and removes the items its last install listed that
        // the archive does not; the same archive again changes nothing. Else into the user's own Performances and Sounds, under new IDs, a
        // Performance's parts pointing at the Sounds that came with it; an item whose copy is
        // still as imported is skipped, one edited or deleted since comes again as a new copy.
        // Code (RFC 0006): when a plugin build the items use is unsigned or by an unknown key, the
        // install is refused, listing them, unless acceptUnsignedCode (the user said yes, having
        // seen archiveContents' code); a build by a revoked key is never installed (what uses it
        // opens with a stand-in) and is noted. Data installs whether signed or not. code: the
        // signer of each build installed or refused. otherBuild: a different build of one of its
        // plugins was here already and kept (said in notes; not sent on its own). dependencies: a
        // repository install's packages it installed first because the package needs them, each ID and version.
        // missingItems (RFC 0052): each model item the installed Performances and Sounds name that
        // neither the archive nor the device has with that hash, {type, id, sha256}, sorted.
        struct ItemRef { std::string type, id, sha256; };
        // RFC 0052 slice 8: a saved Performance or Sound whose removed model is the load rule's step 1 or 2 pick.
        struct RemovalWarning { std::string kind, id = {}, name = {}; };
        struct Installed { uint32_t added = 0, skipped = 0; std::vector<std::string> notes; std::vector<Signer> code; bool otherBuild = false; std::vector<std::pair<std::string, std::string>> dependencies = {}; std::vector<ItemRef> missingItems = {}; std::optional<ModelsFor> modelsFor = std::nullopt; };
        // A format 4 package (RFC 0050) installs every required part (this device's builds), and
        // the optional parts named in `optional` (their IDs), every one the archive holds when it
        // is not given; its library parts go in as locked libraries unless !asLibrary. Its asset
        // libraries are shared: one is installed only under the key that signed the package that
        // first installed it, never downgraded, and the same ID and version with another listing is
        // refused; a newer one here is kept. A part of a kind this device does not know refuses the
        // whole package. A failure at any step leaves the device on what it had: an update is all or nothing.
        virtual Installed installArchive(const std::string& file, bool asLibrary, const std::vector<std::string>& items = {}, bool acceptUnsignedCode = false, const std::optional<std::vector<std::string>>& optional = std::nullopt) = 0;
        struct InstalledLibrary { std::string id, name; uint32_t items = 0; };
        virtual std::vector<InstalledLibrary> libraries() = 0;
        virtual void uninstallLibrary(const std::string& library) = 0; // its items go; Performances keep their parts, copies, and samples
        virtual std::vector<RemovalWarning> deleteLibraryItem(const std::string& item) = 0;   // a locked library's comes back when it is installed again
        // The plugin store (RFC 0006): the plugin builds installed from archives or added, by
        // platform, with their size on disk, the library items that use the plugin (names), and
        // whether the open Performance plays this device's build from the store. license: the SPDX
        // expression of the plugin package it came from, empty when unknown.
        // opensStateFrom, soundChanges and claimKey: its publisher's claim (RFC 0043) and the key that
        // signed it, kept from a verified archive at install; empty for none.
        // keptBy (RFC 0043): what keeps this version installed, each {kind,name}: "item" (a library item using it, by
        // name), "open" (the open Performance plays it), "outside" (a Performance saved outside the library uses it, by
        // folder, read while the folder is here), "move" (a kept move left items at it, by its date) and "kept" (marked
        // with keepPlugin). newest: the newest version of this plugin installed, never offered for removal.
        struct KeptBy { std::string kind, name; bool operator==(const KeptBy&) const = default; };
        struct InstalledPlugin { std::string format, id, version, name; std::vector<std::string> platforms; uint64_t bytes = 0; std::vector<std::string> usedBy; bool open = false; std::string license, opensStateFrom = {}, soundChanges = {}, claimKey = {};
                                 bool kept = false, newest = false; std::vector<KeptBy> keptBy = {}; };
        virtual std::vector<InstalledPlugin> installedPlugins() = 0;
        // Moving library items to a newer installed version of a plugin (RFC 0043), by an explicit
        // action, never on its own. A job, off the control thread, opens each node of each item that
        // uses the plugin at `from` with the build of `to` here (each in a worker of its own where
        // workers are used), restores its saved state there, compares its ports with the document's
        // and its parameters with the old build's (when that is here), and for a move saves the
        // state again as the new version writes it. The plan changes nothing. The move takes the
        // items the plan offered and swaps each one whole, keeping the item as it was under Moves/
        // in the data folder for undo; an item saved meanwhile is left. One job at a time.
        struct PluginVersion { std::string format, id, version; };
        // Which items: by ID, those whose origin is a library (and that library's own, listed as
        // locked), those a Setlist names, or every item.
        struct VersionScope { std::vector<std::string> items; std::string library, setlist; bool all = false; };
        // A parameter that reads differently in the new version: before is the old build's value,
        // after the new one's; an absent value is a parameter gone (after) or new (before).
        struct VersionChange { std::string node, name; uint32_t param = 0; std::optional<double> before, after; };
        // A model whose hash, or whose picker's presence, changes in the new version (RFC 0052). before/after are
        // SHA-256 values; a null side is a built-in choice or a picker absent from that version's layout.
        struct VersionModel { std::string node, picker, type, id; std::optional<std::string> before, after; };
        // status: movable, changed (changes or models say how), locked (a locked library's), noClaim (would move,
        // but the publisher does not claim the new version opens it), refused (reason), moved, savedSince
        // (saved while the move ran, left as it was).
        struct VersionItem { std::string id, name, kind, status, reason; bool locked = false; uint32_t nodes = 0; std::vector<VersionChange> changes; std::vector<VersionModel> models; };
        struct VersionClaim { std::string opensStateFrom, soundChanges, key; bool checked = false; };
        // state: running, done or failed (error); move: the kept move's ID once a move is done.
        struct VersionJob { uint64_t id = 0; std::string state, error, move; uint32_t checked = 0, total = 0; std::vector<VersionItem> items; std::optional<VersionClaim> claim; };
        virtual uint64_t planVersionMove(const PluginVersion& plugin, const std::string& to, const VersionScope& scope) = 0;
        // Without the publisher's claim only one item moves, and only with withoutClaim.
        virtual uint64_t moveVersions(const PluginVersion& plugin, const std::string& to, const std::vector<std::string>& items, bool withoutClaim = false) = 0;
        virtual VersionJob versionJob(uint64_t id) = 0;
        // The kept moves, newest first; undoable: some item still holds what the move wrote.
        struct VersionMove { std::string move, date; PluginVersion plugin; std::string to; std::vector<std::string> items; bool undoable = false; };
        virtual std::vector<VersionMove> versionMoves() = 0;
        // Puts back each item the move wrote and nothing changed since; one saved since is left (savedSince).
        struct VersionUndone { std::string id; bool savedSince = false; };
        virtual std::vector<VersionUndone> undoVersionMove(const std::string& move) = 0;
        virtual void forgetVersionMove(const std::string& move) = 0;
        // The open Performance's nodes of the plugin at plugin.version (all, or those given) moved to
        // the installed newer version `to` (RFC 0043 step 3): each one's state, saved now, is opened by
        // the new build first, its ports compared and its parameters read (changes: those that read
        // differently), and only when every node passes is each replaced by the new build with that
        // state; one edit, which edit.undo takes back with the old instances. Without the publisher's
        // claim, only with withoutClaim. A node sharing an instance is refused.
        struct VersionUsed { uint64_t revision = 0; std::vector<VersionChange> changes; };
        virtual VersionUsed useVersion(const PluginVersion& plugin, const std::string& to, const std::vector<NodeId>& nodes = {}, bool withoutClaim = false) = 0;
        // Removing unused plugin versions (RFC 0043), only when asked. keepPlugin marks a version to keep (or not) in
        // the store's plugin.json. removeUnusedPlugins with nothing to remove is the preview: each version nothing
        // keeps (keptBy empty, not the newest) and its bytes. Given versions (from the preview), each is removed only
        // when nothing keeps it now, read again; one that something keeps is left, keptBy saying what.
        virtual void keepPlugin(const PluginVersion& plugin, bool keep) = 0;
        struct UnusedPlugin { std::string format, id, version, name; uint64_t bytes = 0; bool removed = false; std::vector<KeptBy> keptBy = {}; };
        virtual std::vector<UnusedPlugin> removeUnusedPlugins(const std::vector<PluginVersion>& remove = {}) = 0;
        // Removes a plugin's builds from the store, one platform's or (empty) all. Refused while the
        // open Performance plays the build; items that use it open with a stand-in until it is back.
        virtual void removePlugin(const std::string& format, const std::string& id, const std::string& version, const std::string& platform = {}) = 0;
        // Adds another platform's build (such as linux-arm64) from a file or bundle here, so
        // exports carry it, replacing that platform's build in the store. It cannot be loaded here
        // to check: the device it is for checks its ID and version when it loads it.
        virtual void addPluginBuild(const std::string& format, const std::string& id, const std::string& version, const std::string& platform, const std::string& path) = 0;
        // The trust store (RFC 0006), trust.json in the data folder: the keys whose signatures this
        // device trusts, each by its public key (64 hex digits) and ID (its fingerprint), with a
        // name, what it is trusted for (scope: any of "plugins", "apps" and "content") and whether
        // it is revoked. Setting one adds it or replaces the entry for that key (id is ignored);
        // removing takes its ID. Listed too, built in without being in trust.json: the official
        // publisher's key (org.oscairn), for plugins, apps and content, unless the profile hides
        // the official repository; an entry in trust.json for it takes its place, and removing it
        // writes one trusting it for nothing.
        struct TrustedKey { std::string id, key, name; std::vector<std::string> scope; bool revoked = false; };
        virtual std::vector<TrustedKey> trustedKeys() = 0;
        virtual void setTrustedKey(const TrustedKey& key) = 0;
        virtual void removeTrustedKey(const std::string& id) = 0;
        // Package repositories (RFC 0031): a folder (a disk, a USB drive or a share) holding a
        // repository's signed root, index and blobs. Its root key must be trusted for
        // "repositories"; every signature and hash is checked, and a root older than one seen is
        // refused. Reading and installing run off the control thread as a job: these return its
        // number at once, and packageJob tells how it goes (one job at a time). List: what it
        // offers, each version with why this device cannot install it (incompatible), if so.
        // Install: one package, as a locked library (a plugin package's builds into the store), at
        // `version` or the newest stable one this device can install that is not yanked; only this
        // device's plugin builds are installed, under installArchive's rules for code. A different
        // build of its plugins already here is kept, unless `replace`: the user chose to install
        // the repository's build over it (never done on its own); refused while the open
        // Performance plays it. sha256: the version's archive SHA-256, as the index lists it.
        // types: how many items of each type (oscairn.sound, oscairn.performance...) and plugins of
        // each format (clap, lv2) it holds; dependencies: the packages it needs, each ID and least version.
        // withdrawn: why a repository's revocation list (RFC 0031) withdraws it, by this device's name
        // for that repository, empty reason when it does not: the version itself withdrawn by the
        // repository listing it, or its publisher's key revoked by that repository or by the official
        // one. A withdrawn version is never installed, even when named; yanked is the publisher's
        // advice, and a version named still installs.
        struct Withdrawal { std::string repository, reason, date; };
        // sha256: its manifest's, the package's identity (RFC 0031). size and installed: on this device's
        // platform. exports: each ready-made archive (RFC 0031), its platform (empty for a package with no
        // builds) and its address under the repository's web address; none from a folder no web address is known for.
        struct RepositoryVersion { std::string version, channel, yanked, incompatible, sha256; uint64_t size = 0, installed = 0; std::vector<std::pair<std::string, uint64_t>> types; std::vector<std::pair<std::string, std::string>> dependencies; Withdrawal withdrawn;
                                   std::vector<std::pair<std::string, std::string>> exports = {}; std::vector<PackagePartInfo> parts = {}; std::optional<ModelsFor> modelsFor = std::nullopt; }; // parts: a format 4 package's assets and library parts (RFC 0050)
        struct RepositoryPackage { std::string id, name, summary, license, publisher, publisherKey; std::vector<std::string> tags; std::vector<RepositoryVersion> versions; };
        // state: "running", "done" or "failed" (error says why). rootKey: the repository's root key
        // once read. name: this device's name for the repository read (repositories(), by the
        // source's address, or for a folder by its verified root key), empty for one it does not
        // know; claimedName: the name its root gives itself once its signatures verify, a claim,
        // so a refusal for an untrusted one can offer to trust it by its key's fingerprint beside
        // "it calls itself ...". packages: a listing's;
        // package and version: what an install installed, and installed what installArchive returns.
        // reason: a failed code refusal's "unknown-source" or "permissions", empty otherwise.
        struct PackageJob { uint64_t id = 0; std::string state, error, reason, repository, name, rootKey; uint64_t serial = 0; std::vector<RepositoryPackage> packages; std::string package, version; Installed installed; std::string claimedName;
                            std::optional<std::pair<uint64_t, uint64_t>> progress; }; // while an install runs: bytes downloaded, and to download in all as far as known yet
        virtual uint64_t listRepository(const std::string& source) = 0;
        // RFC 0052's catalog lookup: exact hash matches first, then optional same-ID inexact matches.
        struct FoundItem { std::string repository, package, release, part, id, sha256; bool exact = false; };
        virtual std::vector<FoundItem> findItem(const std::string& type, const std::string& sha256, const std::string& id = {}) = 0;
        // optional (RFC 0050): the optional parts of a format 4 package to install, by ID; when not
        // given, the choice remembered from its last install (a part new since then left out), or
        // every one for a first install.
        virtual uint64_t installFromRepository(const std::string& source, const std::string& id, const std::string& version = {}, bool acceptUnsignedCode = false, bool replace = false,
                                               const std::optional<std::vector<std::string>>& optional = std::nullopt) = 0;
        // An installed format 4 package's optional part (RFC 0050, packages.addPart and
        // packages.removePart): added from the repository it came from, at its installed release,
        // fetching only that part (a job, as installFromRepository's), or removed alone, its locked
        // library going and the user's copies staying. The choice is remembered for updates.
        virtual uint64_t addPackagePart(const std::string& id, const std::string& part) = 0;
        virtual std::vector<RemovalWarning> removePackagePart(const std::string& id, const std::string& part) = 0;
        virtual PackageJob packageJob(uint64_t id) = 0;
        // Stops an install the user canceled: nothing is installed, its downloads are removed and the
        // job fails with reason "canceled". One that ended already, or a listing, is left as it is.
        virtual void cancelPackageJob(uint64_t id) = 0;
        // The packages installed here (RFC 0031), each version once: its ID, version, kind
        // ("plugin", "asset" or "library") and the repository's address it came from. Each install
        // records its package (packages.json in the data folder), and each removal its going.
        // What was installed before that is derived where it can be: an asset library with its
        // version, a locked library with none (empty version, as for a library installed from a
        // file), neither with a repository; a plugin package is not, as nothing says which
        // plugins it held. Plugin packages install side by side, so one may be listed at several versions.
        // What it was installed from: sha256, the archive's SHA-256 (as a repository's index lists
        // it, or the file's), and signers, the key IDs that signed the archive; both empty when not
        // known (recorded before installs kept them), sha256 also from a package folder. otherBuild:
        // the install kept a different build of its plugins already here, so what is installed is
        // not that archive's; sha256 and signers are then empty. withdrawn: the revocation list of the
        // repository it came from, or the official one's, withdraws this version or revokes a key that
        // signed it or a plugin build of it that is here, as each was last read (empty reason when not): said, never acted on, so the user
        // can remove or replace it; nothing removes or disables it. dependency: an asset library
        // installed only because a package needed it (RFC 0009), not by hand.
        // A format 4 package (RFC 0050) is kind "package", its version its release; parts: what it
        // installed or holds (an asset library kept newer here counts), each with its role, and the
        // optional ones chosen.
        struct InstalledPackage { std::string id, version, kind, repository, sha256; std::vector<std::string> signers; bool otherBuild = false; Withdrawal withdrawn; bool dependency = false; std::string name = {}; std::vector<PackagePartInfo> parts = {}; }; // name: to show (a library's, a plugin package's product name)
        virtual std::vector<InstalledPackage> installedPackages() = 0;
        // What removing an installed package means, nothing changed (packages.removal). dependents:
        // what needs it, by kind: "library" (an installed library whose dependencies name it or
        // whose items use its plugins or files: `items` of them), "plugin" and "asset" (packages
        // that need it), "own" (the user's own items that use it: `items`, up to 5 `examples`),
        // "open" (the open Performance) and "warm" (an instance kept warm). unused: its
        // dependencies, direct and through them, that nothing else would use once it is gone, each
        // after what used it. version empty: every installed version of the ID.
        struct PackagePart { std::string id, version, kind, name; uint64_t bytes = 0; };
        struct PackageDependent { std::string kind, id = {}, name = {}, version = {}; uint32_t items = 0; std::vector<std::string> examples = {}; };
        struct PackageRemoval { PackagePart package; std::vector<PackageDependent> dependents; std::vector<PackagePart> unused; std::vector<RemovalWarning> warnings; };
        virtual PackageRemoval packageRemoval(const std::string& id, const std::string& version = {}) = 0;
        // Removes it by its kind's removal (packages.uninstall), with those of `unused` named in
        // withUnused (or all), reckoned again now; refused, nothing removed, while it has
        // dependents unless evenIfUsed, and always while the open Performance or an instance kept
        // warm uses it, or an app it carries runs (an unused one that runs is kept). An app's data
        // folder (AppData/<id>/) stays unless withData. Returns what was removed.
        virtual std::vector<PackagePart> uninstallPackage(const std::string& id, const std::string& version, const std::vector<std::string>& withUnused, bool allUnused, bool evenIfUsed, bool withData = false) = 0;
        // An app installed beside its earlier version (RFC 0022, "Packaging") is on trial until it has started once: its
        // host says how its first start went. Started: every other version of the app goes. Failed: this version goes,
        // the newest left is the app again and its package's record names it. Each returns the version kept.
        virtual std::string appStarted(const std::string& app, const std::string& version) = 0;
        virtual std::string appFailed(const std::string& app, const std::string& version) = 0;
        // An app's data folder kept after its removal, removed with the record of whose it was (apps.removeData): refused
        // while the app is installed or runs. Until then the data is its publisher's, and no other key's app of that ID installs.
        virtual void removeAppData(const std::string& app) = 0;
        // What the person confirmed in the install prompt (#710) for the installs that follow (library.install and
        // packages.install `grant`), by app ID: the transport sets it from the trusted client alone and clears it after.
        // Each yes is bound to the version and the signing key the prompt showed (publicKey, empty when unsigned): a yes for
        // one never installs another.
        struct AppConsent { std::string version, key; std::vector<std::string> permissions; };
        virtual void confirmApps(std::map<std::string, AppConsent>) {}
        // Whether an app's process runs now (it holds a connection of its own): the transport's. Called on the control thread.
        virtual void onAppRunning(std::function<bool(const std::string& app)> running) = 0;
        // The packages that come with this release (RFC 0031): the app ships a snapshot of a
        // repository (its signed root and index, and the archives of the packages it preinstalls),
        // and at the engine's first start with a data folder that has not run it for this release,
        // each package whose archive it holds is installed from it through the package jobs,
        // offline, every signature and hash checked. state: "none" (nothing to do at this start),
        // "running" or "done"; error: why the snapshot could not be read, or which packages
        // failed. job: the package job running (packageJob), else 0. Each package's state:
        // "waiting", "installing", "installed", "kept" (installed already, at any version: left
        // as it is), "removed" (preinstalled before and removed since: not installed again) or
        // "failed" (error says why; tried again by the next release). name: as the index gives it.
        struct PreinstalledPackage { std::string id, name, version, state, error; };
        struct Preinstall { std::string state, release, error; uint64_t job = 0; std::vector<PreinstalledPackage> packages; };
        virtual Preinstall preinstalled() = 0;
        // The repositories this device knows (RFC 0031), each by its address (a folder, or
        // https://, with no '/' at the end), its root key (hex) and name: this device's for it,
        // as kept when it was added, and the name everything shows it by; a name an earlier one
        // in the list has already (letter case and spaces aside) gets its root key's ID after it,
        // or its address where the key is the same, so no two read alike. origin: "official" (built
        // in, its root key trusted for repositories only), "device" (its image's, from its profile)
        // or "user". The official and device ones' keys are listed by trustedKeys without being in
        // trust.json. enabled: offered by the Library's Install...; the official one is on unless the profile hides
        // it. Adding takes the address and root key (shown to the user by its fingerprint first),
        // trusts the key for repositories and lists it enabled; only the user's can be removed,
        // which takes its key's trust for repositories with it unless another listed one uses it.
        // Enabled or not is kept by address in the data folder (repositories.json). The device
        // ones and hideOfficial are set by the app from its profile at each start; hideOfficial
        // also leaves the official publisher's key out of the trust store.
        struct Repository { std::string address, name, key, origin; bool enabled = true; };
        virtual std::vector<Repository> repositories() = 0;
        virtual void addRepository(const Repository& repository) = 0;
        virtual void removeRepository(const std::string& address) = 0;
        virtual void setRepositoryEnabled(const std::string& address, bool enabled) = 0;
        virtual void setDeviceRepositories(const std::vector<Repository>& repositories, bool hideOfficial) = 0;
        // Sounds (RFC 0021): a part saved to the library, without its seat. Wires that cross the
        // part's edge are not saved and are listed in `left`. Save writes a new revision of the
        // Sound the part came from (renamed when name is given); asNew, or a part from no Sound,
        // makes a new Sound. Either way the part then comes from what was saved.
        struct SoundSaved { std::string id, revision; std::vector<std::string> left; };
        virtual SoundSaved savePartAsSound(uint32_t part, const std::string& name, bool asNew = false) = 0;
        // Replaces the part's chain with the Sound's, keeping its seat; one step to undo. Returns
        // what could not be kept (wires and control targets on the old plugins).
        virtual std::vector<std::string> loadSound(uint32_t part, const std::string& id) = 0;
        virtual uint32_t partFromSound(const std::string& id) = 0; // a new part, playing to Main
        // Audition (RFC 0021): a library item tried without keeping it. A Sound plays in part's
        // place, its chain set aside; a Performance opens in place of this one, which stays loaded
        // and silent (its held notes and tails ring out). Stop puts back what was there, the same
        // plugins with their state, and the tried one's tails ring out; keep makes it the change
        // (a Sound's load one step to undo). Edits made meanwhile go with the tried one. Starting
        // another stops this one; opening a Performance keeps it. A Performance is refused when
        // the two together would not fit the budget (RFC 0025).
        // Comparing versions (RFC 0043): with `versions`, the tried item's nodes of each plugin at
        // `from` move to the installed newer `to` as useVersion moves them (the claim needed), so
        // side b is the item at the new versions and side a what was set aside; refused, naming
        // both, when the two would not fit the budget. auditionSwitch makes the other side take the
        // notes, the same instances, neither loaded again. Keeping on side b is the move; on side a
        // it is stopping.
        struct Audition { std::string id, kind; uint32_t part = 0; }; // id empty: none
        struct Compared { std::string format, id, from, to; };
        virtual void auditionStart(const std::string& id, uint32_t part = 0, const std::vector<Compared>& versions = {}) = 0;
        virtual void auditionStop(bool keep = false) = 0;
        virtual void auditionSwitch(const std::string& side) = 0; // "a" or "b"
        virtual Audition audition() const = 0;
        // Importing a Performance (RFC 0021): all of it, or chosen parts and scenes, added to the
        // open one in one step. performanceContents lists what a Performance folder holds, by
        // its own IDs.
        struct PerformancePart { uint32_t id = 0; std::string name; bool bus = false; };
        struct PerformanceScene { uint32_t id = 0; std::string name; };
        struct PerformanceContents { std::vector<PerformancePart> parts; std::vector<PerformanceScene> scenes; };
        virtual PerformanceContents performanceContents(const std::string& directory) = 0;
        // parts, scenes: IDs in that file; both empty for all of it. Returns the new parts' IDs,
        // and notes on what changed on the way (renamed scenes and controls, missing ports).
        struct Imported { std::vector<uint32_t> parts; std::vector<std::string> notes; std::vector<ItemRef> missingItems = {}; }; // missingItems as Installed's
        virtual Imported importPerformance(const std::string& directory, const std::vector<uint32_t>& parts = {}, const std::vector<uint32_t>& scenes = {}) = 0;
        // Per-node export saves the selected channel-0 instance of a hosted pool.
        virtual bool supportsState(NodeId node) const = 0;
        virtual void saveState(NodeId node,const std::string& directory) = 0;
        // The plugin's own window (RFC 0019), shown by the process hosting the plugin: whether it
        // has one, and opening it titled (or titling and raising it) or closing it.
        virtual bool hasPluginWindow(NodeId node) const = 0;
        virtual void showPluginWindow(NodeId node,bool show,const std::string& title = {}) = 0;
        virtual std::vector<PresetInfo> presets(NodeId node) = 0;
        virtual std::vector<PropertyInfo> properties(NodeId node) const = 0;
        // Acceptance queues a request; propertyValue is last plugin-confirmed state.
        virtual bool setProperty(NodeId node,const std::string& uri,const PropertyValue& value) = 0;
        virtual bool requestProperty(NodeId node,const std::string& uri) = 0;
        virtual std::optional<PropertyValue> propertyValue(NodeId node,const std::string& uri) const = 0;

        struct SoundInfo { uint32_t id;std::string name;uint32_t selectedChannels,activeVoices;bool idle; };
        struct Sounds { uint32_t capacity;std::vector<SoundInfo> contexts;std::string mode; };
        virtual Sounds sounds(NodeId node) const = 0;
        // sfz patches name files in directory of asset library (see the asset calls below).
        virtual uint32_t prepareSound(NodeId node,const std::string& name,const std::vector<oscairn_sound_parameter_t>& parameters,const std::string& state={},const std::string& preset={},const std::string& sfz={},const std::string& library={},const std::string& directory={}) = 0;
        virtual bool selectSound(NodeId node,uint32_t id,int16_t channel=-1) = 0;
        virtual bool discardSound(NodeId node,uint32_t id,bool cutTail=false) = 0;

        // Sound assets (docs/rfcs/0009): libraries of files that sounds use without copying them.
        struct AssetFolder { std::string library,directory; };      // a folder's place in a library
        struct AssetLibrary { std::string id,name,path;size_t files; };
        // The library containing folder (registering folder as a new library if none does).
        virtual AssetFolder registerAssetFolder(const std::string& folder) = 0;
        // Copies one file into the user library and returns its reference.
        virtual kick::clap::AssetReference importAsset(const std::string& file) = 0;
        virtual std::vector<AssetLibrary> assetLibraries() const = 0;
        // An asset library installed from an asset package, removed: refused, naming them, while
        // anything uses it (RFC 0009 step 4).
        virtual void uninstallAssetLibrary(const std::string& library) = 0;
        // Garbage collection from explicit roots (RFC 0009 step 4, RFC 0006): the asset libraries a
        // plugin package brought that nothing uses any more, and stored files no library links to.
        // With remove false, only what it would remove.
        struct AssetCollection { std::vector<std::string> libraries; uint64_t files = 0, bytes = 0; };
        virtual AssetCollection collectAssets(bool remove) = 0;

        virtual GraphState graphState() const = 0;
        virtual NodeId add( const std::string& name, const std::string& path, const std::string& pluginId = {} ) = 0;
        virtual NodeId addEffectContext(const std::string& name,NodeId source) = 0;
        // RFC 0021 slice 3: a new node playing a new sound (the plugin's defaults) of the instance
        // `source` plays, on a MIDI channel and output bus of its own; another instance of the plugin
        // when that one has no room (its own new engine). The plugin needs native sound contexts and
        // an output bus parameter (oscairn.ui's OSCAIRN_ROLE_OUTPUT_BUS).
        virtual NodeId shareInstrument(const std::string& name,NodeId source) = 0;
        virtual std::optional<oscairn_effect_resources_t> effectResources(NodeId node) const = 0;
        virtual void replace(NodeId node,const std::string& path,const std::string& pluginId,const std::string& preset = {}) = 0;
        virtual void remove( NodeId node ) = 0;
        virtual void connectAudio( NodeId from, NodeId to ) = 0;
        virtual void connectAudio( const AudioConnection& ) = 0;
        virtual void disconnectAudio( const AudioConnection& ) = 0;
        virtual void connectNotes( NodeId from, NodeId to ) = 0;
        virtual void disconnectAudio( NodeId from, NodeId to ) = 0;
        virtual void disconnectNotes( NodeId from, NodeId to ) = 0;
        // RFC 0011 parts and wires (parts.h). Part edits change only their part's wires.
        virtual uint32_t addPart( const std::string& name, PartInput input = {}, std::optional<uint32_t> output = {} ) = 0;
        virtual void removePart( uint32_t part ) = 0;
        virtual void insertIntoPart( uint32_t part, size_t index, NodeId node, ChainPlace place = {} ) = 0;
        virtual void removeFromPart( uint32_t part, NodeId node ) = 0; // wherever it is in the part
        virtual void movePartNode( uint32_t part, size_t from, size_t to, ChainPlace place = {} ) = 0; // a node or split entry
        // Splits (parts.h): a new one has two empty lanes. Kinds other than copy take their Split
        // (and, for left/right and mid/side, Join) node, already added; the split sets their mode
        // and removes them with itself. Removing one keeps its first lane's chain in its place;
        // other lanes' nodes leave the part. Removing the last lane removes the split. setLane
        // sets a lane's zones and Mix, not its chain.
        virtual uint32_t addSplit( uint32_t part, size_t index, ChainPlace place = {}, Split::Kind kind = Split::Kind::Copy, NodeId splitter = 0, NodeId joiner = 0 ) = 0;
        virtual void removeSplit( uint32_t part, uint32_t split ) = 0;
        virtual uint32_t addLane( uint32_t part, uint32_t split ) = 0; // its index
        virtual void removeLane( uint32_t part, uint32_t split, uint32_t lane ) = 0;
        virtual void setLane( uint32_t part, uint32_t split, uint32_t lane, const Lane& settings ) = 0;
        virtual void setPartInput( uint32_t part, const PartInput& input ) = 0;
        virtual void setPartMidiOut( uint32_t part, const PartMidiOut& midiOut ) = 0; // RFC 0012 step 1 (parts.h)
        // RFC 0033 (parts.h): the Performance's key and scale, and a part's own (none: the
        // Performance's). Plugins in a part read its key with the chord it holds (oscairn.harmony).
        virtual MusicalKey key() const = 0;
        virtual void setKey( const MusicalKey& key ) = 0;
        virtual void setPartKey( uint32_t part, const std::optional<MusicalKey>& key ) = 0;
        virtual void setPartOutput( uint32_t part, uint32_t bus, std::optional<uint32_t> port = {} ) = 0; // through a bus, or (bus 0) to a port
        virtual void setSend( uint32_t part, uint32_t bus, std::optional<double> level ) = 0;            // without a level, removes the send
        virtual void setPartLevel( uint32_t part, double level, bool mute ) = 0; // its fader, post-fader sends included
        virtual void setPartName( uint32_t part, const std::string& name ) = 0;
        virtual void setPartSolo( uint32_t part, bool solo ) = 0;
        virtual void setPartPan( uint32_t part, double pan ) = 0; // -1 left .. 1 right
        // The Performance's level (0..2, a gain) and pan (-1 left .. 1 right, a balance) on its main
        // output, the first audio output port: after every part, bus and user wire that plays there.
        virtual void setMaster( double level, double pan ) = 0;
        // RFC 0016: a node's role (nodeRoles, parts.h), or empty for none. An edit, saved with the node.
        virtual void setNodeRole( NodeId node, const std::string& role ) = 0;
        // Undo (RFC 0011): edits to parts, wires, splits, Mix settings, scenes, controls and pads,
        // nodes added, removed or replaced, parameter mappings, and parameter values set through
        // this interface. Playing, switching scenes, moving controls and choosing sounds are not
        // edits. An edit is everything up to a commit, or one change that needs none; repeated
        // changes to the same thing within a moment are one edit. The labels say what undo and
        // redo would do; empty: nothing to undo or redo. Opening a Performance clears them. The
        // history keeps at most 8 removed or replaced plugins alive; older steps go.
        struct History { std::string undo, redo; };
        virtual History history() const = 0;
        // The step for what changed that needs no commit, taken now, not at the next tick: a request that
        // reads the history asks first. A session over a connection has the engine's.
        virtual void recordEdits() {}
        // The parameter values set between these two are one step (one request's several values). Nests.
        virtual void beginStep() {}
        virtual void endStep() {}
        virtual bool undo() = 0; // false: nothing to undo
        virtual bool redo() = 0;
        // Each part's and bus's recent peak after its fader, held and falling, for the Mixer.
        virtual std::vector<PartMeter> partMeters() const = 0;
        // Each audio wire's recent peak after its level and pan, held and falling, for Routing.
        virtual std::vector<WireMeter> wireMeters() const = 0;
        virtual uint32_t connectPorts( const Wire& wire ) = 0; // a user wire; returns its ID
        virtual void disconnectWire( uint32_t wire ) = 0;
        // Switching plugins and wires off and on, as scenes do (RFC 0011). An off plugin takes no
        // new notes and no sound: notes it holds play on until released, with their releases and
        // pedal, and its sound rings out, then stops. What an off plugin does with what reached it
        // is its OffMode (parts.h), by default BypassTrails in a series chain and Silent in a split
        // lane, on a bus or send, or on a user wire branch; setNodeOffMode changes it, scenes leave
        // it alone. An off note wire takes no new notes; an off audio wire is silent. Edits, like a
        // level; staged until commit.
        virtual void setNodeEnabled( NodeId node, bool enabled ) = 0;
        virtual void setNodeOffMode( NodeId node, OffMode mode ) = 0;
        virtual void setWireEnabled( uint32_t wire, bool enabled ) = 0;
        virtual void setMix( uint32_t wire, double level, double pan, bool mute, bool solo ) = 0;
        virtual void setZones( uint32_t wire, const std::vector<NoteZone>& zones ) = 0; // a note wire's zones

        // Scenes (parts.h). Adding or storing captures all of it as it is now; selecting applies the
        // kinds in the scene's scope at once and commits, plugins switched off ringing out.
        virtual uint32_t addScene( const std::string& name ) = 0;
        virtual void storeScene( uint32_t scene ) = 0;
        virtual void selectScene( uint32_t scene ) = 0;
        virtual void removeScene( uint32_t scene ) = 0;
        virtual void setSceneName( uint32_t scene, const std::string& name ) = 0;
        virtual void setSceneScope( uint32_t scene, uint32_t scope ) = 0; // Scene::Kind bits
        // How selecting it moves there (parts.h): glide in milliseconds (at most a minute), curve, launch.
        virtual void setSceneTransition( uint32_t scene, uint32_t glide, Scene::Curve curve, Scene::Launch launch ) = 0;
        // The tempo a scene sets when recalled (issue #471): none leaves the tempo alone; a value
        // with `length` 0 is instant, over `length` seconds, or, when negative, over `-length`
        // beats, along `curve`.
        virtual void setSceneTempo( uint32_t scene, std::optional<double> tempo, double length, Transport::TempoCurve curve ) = 0;
        // The plugin parameters scenes never touch (a sample's tuning, a level set by ear); scenes
        // touch every other automatable one. One taken back gets its current value in every scene.
        virtual void setSceneUntouched( const std::vector<SceneParameter>& parameters ) = 0;

        // The control tree (parts.h). Setting a control's value sets its targets, and their
        // targets in turn; an assignment that would loop is refused.
        virtual uint32_t addMacro( const std::string& name, uint32_t part = 0 ) = 0; // part: its owner; 0 the Performance
        virtual void removeMacro( uint32_t macro ) = 0;
        virtual void setMacroName( uint32_t macro, const std::string& name ) = 0;
        // A target newly relative takes its current value as base; one already relative keeps its base.
        virtual void setMacroTargets( uint32_t macro, const std::vector<MacroTarget>& targets ) = 0;
        virtual void setMacro( uint32_t macro, double value ) = 0;
        // A plugin's param-target lane drives the control (node 0: nothing does): a SET event moves
        // it as a knob does, a MODULATE event modulates every parameter under it around where it is
        // (RFC 0011). Refused for a node not in the graph, one outside the control's part, or a lane
        // that would reach its own plugin through the controls and the graph (a loop).
        virtual void setMacroSource( uint32_t macro, NodeId node, uint32_t lane ) = 0;
        virtual void remove( NodeId node, UserWires userWires ) = 0;
        virtual void mapParameter( NodeId from, uint32_t lane, NodeId to, uint32_t param ) = 0;
        virtual void unmapParameter( NodeId from, uint32_t lane ) = 0;
        virtual void commit() = 0;
        /// Bounded history, independent cursor for every consumer. lost requires resync.
        virtual uint64_t changeSequence() const = 0;
        virtual Changes changesAfter( uint64_t sequence ) const = 0;

        virtual NodeId nodeId( const std::string& name ) const = 0;
        virtual bool hasNode( NodeId node ) const = 0;
        virtual bool hasParameter( NodeId node, uint32_t param ) const = 0;
        virtual std::vector<ParamInfo> parameters( NodeId node ) const = 0;
        virtual ParamInfo parameterInfo( NodeId node, uint32_t param ) const = 0;
        virtual double parameter( NodeId node, uint32_t param ) const = 0;
        virtual std::string parameterText( NodeId node, uint32_t param, double value ) const = 0;
        // A feed the plugin computes for its layout's widgets (oscairn.widget-data, RFC 0051), its numbers
        // left out when `known` is their revision. Nothing: no such feed, or its worker did not answer in time.
        virtual std::optional<WidgetFeed> widgetFeed( NodeId /*node*/, const std::string& /*name*/, std::optional<uint32_t> /*known*/ ) const { return {}; }
        /// Accepted values coalesce until service(), then retry if the plugin is busy.
        /// False means the bounded pending-command store refused this new command.
        virtual bool setParameter( NodeId node, uint32_t param, double value ) = 0;
        virtual bool parameterGesture( NodeId node, uint32_t param, bool begin ) = 0;

        virtual void setPlaying( bool playing ) = 0;
        virtual void setTempo( double bpm ) = 0;
        // A tempo change that glides from the tempo now to `bpm` over `length` seconds (or, when
        // `length` is negative, over `-length` beats), along `curve`. The transport moves the
        // tempo sample by sample and carries the per-sample change to plugins in `tempo_inc`;
        // with MIDI clock as the source the incoming clock wins and the ramp is off.
        virtual void rampTempo( double bpm, double length, Transport::TempoCurve curve ) = 0;
        virtual void setClockSource( Transport::ClockSource source ) = 0;
        virtual Transport::ClockSource clockSource() const = 0;
        // RFC 0012 step 2: MIDI clock (24 a beat), Start, Stop, Continue and Song Position from the
        // transport to the outputs these rules choose (none: no clock), resolved against the
        // session status's midiOutputs. The device's cabling: not saved with a Performance.
        virtual void setClockOutputs( const std::vector<DeviceRule>& devices ) = 0;
        /// Last rendered block's transport. Fields are atomic telemetry, not a transaction.
        virtual TransportState transportState() const = 0;

        /// UI notes at the next block boundary; channel is zero-based. Physical MIDI
        /// bypasses this queue and enters Session::process with sample offsets.
        /// False means overflow; the session discards queued UI notes and broadcasts
        /// release on the next block. This may release other voices on shared destinations.
        /// `input`: a MIDI input's name in the session status, whose notes these are as if it
        /// sent them (its parts' device selectors apply); empty: the built-in source. A name not
        /// there refuses a note on; a note off for it reaches every zone, so an input unplugged
        /// while a note was held still lets it go.
        virtual bool note( bool on, int key, double velocity, int channel = 0, const std::string& input = {} ) = 0;
        /// A MIDI control change (`controller` 0..119, `value` 0..127) entering the graph as
        /// `note`'s do, through the same queue and from the same source: a sustain pedal (64) and
        /// the other pedals and controllers, for tests and remote clients. Parts' zones, device
        /// selectors and ignored controllers apply as for a device's own.
        virtual bool controller( int controller, int value, int channel = 0, const std::string& input = {} ) = 0;
        // All notes off (RFC 0030): every note played from the keys, MIDI inputs and the UI is
        // released at the next block, and every plugin that takes notes is reset, behind a note
        // effect too. Any thread; never waits.
        virtual void allNotesOff() = 0;
        // MIDI inputs whose messages are left out, by their names in the session status (RFC 0024:
        // a controller's port that duplicates another's). Replaces the last list; empty: none. The
        // host's controllers leave out theirs beside these (ignoreMidiPort, a duplicate port, a
        // Mackie Control port the app reads).
        virtual void ignoreMidiInputs( const std::vector<std::string>& names ) = 0;
        // External controllers' MIDI inputs (RFC 0024), for Settings: each input the host has, by
        // its name in the session status, with the controller profiles that fit it by name (then
        // any chosen for it that do not, as for a port renamed), each by id and name; the
        // musician's choice (automatic: none made, so the first that fits plays it; else `chosen`:
        // empty for none, several for identical controllers told apart by MIDI channel); the
        // profiles playing it now and what it is to them: "controls" (their controls, played by
        // the engine), "mackie" (Mackie Control, read by the app), "duplicate" (a copy of another
        // port, left out) or empty (none plays it); and whether the musician ignores it
        // (ignoreMidiPort). The host keeps the choices and the ignored ports.
        struct ControllerProfile { std::string id, name; bool operator==( const ControllerProfile& ) const = default; };
        struct MidiPort
        {
            std::string name;
            std::vector<ControllerProfile> profiles;
            bool automatic = true;
            std::vector<std::string> chosen, playing;
            std::string use;
            bool ignored = false;
            bool operator==( const MidiPort& ) const = default;
        };
        virtual std::vector<MidiPort> midiPorts() = 0;
        // A port's choice, by its name, connected or not: the profiles' ids (each one the host
        // knows, std::invalid_argument otherwise; empty for none), or nullopt for automatic.
        // Kept, and the ports played by it at once.
        virtual std::vector<MidiPort> chooseMidiPort( const std::string& input, const std::optional<std::vector<std::string>>& profiles ) = 0;
        // A port the musician ignores, or no longer does, by its name, connected or not: every
        // message from it is left out. Kept.
        virtual std::vector<MidiPort> ignoreMidiPort( const std::string& input, bool ignored ) = 0;

        // Pads (pads.h): the Performance's pad map, and playing a pad through it. A pad press
        // plays its assigned note, on its channel or else `channel`; its release ends the note
        // it started, even if the map or bank changed meanwhile.
        virtual PadMap padMap() const = 0;
        virtual void setPadMap( const PadMap& map ) = 0;
        virtual bool pad( uint32_t pad, bool on, double velocity, int channel = 0 ) = 0;
        virtual bool padPressure( uint32_t pad, double pressure ) = 0; // 0..1, as the pad's assignment sends it

        // Physical controls (RFC 0011, physical_controls.h): the Performance's overrides, by
        // the control's logical identity. Assigning Kind::None removes one; saved with it.
        virtual std::vector<AssignmentOverride> assignments() const = 0;
        // An extra input (a lever's axis: `lever:1`) that the device links by default to a logical control (`wheel:1`) drives it unless the Performance has
        // unlinked it, when it is a control of its own, assignable like any. unlinked(): the Performance's list, kept whether or not this device has the
        // controls; link(control, false) adds one, true takes it off. An edit.
        virtual std::vector<std::string> unlinked() const = 0;
        virtual void link( const std::string& control, bool linked ) = 0;
        // An assignable switch's mode, a property of the control whatever it is assigned to: latching (the default: each press toggles) or,
        // in momentary(), on only while held. latch(control, false) takes a button:N or footswitch:N; an edit, saved (`physicalControls`).
        virtual std::vector<std::string> momentary() const = 0;
        virtual void latch( const std::string& control, bool latch ) = 0;
        // The Performance's `input.aftertouch`: poly (true, the default) passes a key's pressure on per note; channel folds it into its channel's, the highest of
        // the channel's keys', and holds only where a Performance says so. Either way a part takes it only by its receive setting (`aftertouch`).
        virtual bool polyAftertouch() const = 0;
        virtual void setPolyAftertouch( bool poly ) = 0;
        // The Performance's `input.controls`: whether assignable controls (the panel's knobs, faders,
        // strips and buttons, and the external controllers mapped to them) reach the parts. Off, all
        // controller input is switched off at once — an assigned knob or fader plays nothing — while
        // notes, pedals and wheels still play. On (true) is the default.
        virtual bool controls() const = 0;
        virtual void setControls( bool on ) = 0;
        virtual void assign( const std::string& control, const Assignment& target, uint32_t part = 0, bool passes = false ) = 0; // part: that part's Sound's own assignment, which replaces the control's function (pitch bend, CC 1...) for that part's instruments unless passes
        // The Performance's assignment of a control added to the ones it has (not replacing them): the control plays every target, so one slider can drive the same parameter
        // of two plugin instances; a target already assigned stays once. Refused as assign() refuses; assign() still replaces all. Not for a Sound's own assignment.
        virtual void addAssignment( const std::string& control, const Assignment& target ) { ( void )control; ( void )target; throw std::invalid_argument( "not supported here" ); }
        // Back to the built-in default: the Performance's and every Sound's assignments of the control removed, and a switch latching again and an extra input linked again. An edit, undone by edit.undo.
        virtual void resetControl( const std::string& control ) { ( void )control; throw std::invalid_argument( "not supported here" ); }
        // What a Controls screen needs for each control of the device, for the part the knobs follow (0: the Performance's controls) with each group at the page, row or mode it is at:
        // what it plays with no Performance override (the built-in defaults and the Sounds' own mappings) and what it plays now. Layers are named: override (the Performance's), sound,
        // role, convention, effects, editor; empty: nothing. status: default (no override), custom (an override where the default plays nothing), replaced (an override of what the default plays).
        struct ControlState
        {
            std::string control, function, follows;                    // "knob:1"; the standard controller it passes to every part ("modulation"); the logical control an extra input follows
            Assignment defaultTarget; std::string defaultLabel, defaultLayer;
            Assignment target; std::string label, layer, status;
            std::vector<Assignment> also;                              // stacked on target
            std::vector<std::pair<uint32_t, Assignment>> parts;        // a control with a function: each part's Sound's own assignment
            bool passes = false, unlinked = false, momentary = false;
        };
        virtual std::vector<ControlState> controlStates( uint32_t part = 0 ) { ( void )part; throw std::invalid_argument( "not supported here" ); }
        // A plugin's panel mapping taken up: what the controls play for this part's plugins' parameters by default (the plugin's roles and the Sound's own mapping; screen knobs and functions like the
        // wheels are left) added as the Performance's assignments, so they go on working with the editor closed and stack with another part's. With `node`, that plugin's parameters only. Returns how many it added.
        virtual uint32_t takeUp( uint32_t part, NodeId node = 0 ) { ( void )part; ( void )node; throw std::invalid_argument( "not supported here" ); }

        // Physical controls played by the engine (RFC 0011's instant controls): the joined control
        // groups and which MIDI input (by name, as the session status lists it) is which
        // controller profile's port (replacing the last set); what the screen shows, which the
        // controls follow (the part the knobs follow, the editor page shown, a group's position;
        // what is not given stays); and each group's position, the control moved last and how
        // many moves so far (for learn).
        struct ControllerPort { std::string input, device; uint32_t port = 1; bool operator==( const ControllerPort& ) const = default; };
        virtual void setControllers( const std::vector<ControlGroup>& groups, const std::vector<ControllerPort>& ports ) = 0;
        // lists: the screen shows lists, so a control the device's map makes a list's navigation navigates and plays nothing (physical_controls.h's Navigation)
        struct ControlView { std::optional<uint32_t> part; std::optional<ScreenPage> screen; std::optional<bool> lists; std::vector<std::pair<uint32_t, uint32_t>> positions; };
        virtual void setControlView( const ControlView& view ) = 0;
        // The groups as set, with the part and editor page setControlView last gave and the positions: what a control surface the host drives reads.
        struct SurfaceView { std::vector<ControlGroup> groups; uint32_t part = 0; ScreenPage screen; GroupPositions positions; };
        // navigation: each Navigation key's total since the engine started (steps summed for a move, presses counted), so a client that reads now and then takes the difference
        // waiting: each target an absolute control plays now that it has not picked up, and where the control sits (0 to 1 across the target's range), for a screen's hollow handle (#545)
        struct Waiting { std::string control; Assignment target; double position = 0; bool operator==( const Waiting& ) const = default; };
        struct ControllerState { GroupPositions positions; std::string touched; uint64_t touches = 0; std::map<std::string, int64_t> navigation; std::vector<Waiting> waiting; bool operator==( const ControllerState& ) const = default; };
        virtual ControllerState controllerState() const = 0;
        // The values controls and faders play, as they are now: each control's value, each part's
        // level and mute, the master. Cheap (no graph read), for clients showing them or sending
        // them back to devices; the `controls.changed` topic pushes what changes.
        struct LiveValues
        {
            struct Fader { uint32_t part = 0; double level = 1; bool mute = false; double pan = 0; bool operator==( const Fader& ) const = default; };
            std::vector<std::pair<uint32_t, double>> controls; // control, value
            std::vector<Fader> parts;
            double masterLevel = 1, masterPan = 0;
            bool operator==( const LiveValues& ) const = default;
        };
        virtual LiveValues liveValues() const = 0;

        // Recording (RFC 0020): a take records taps, each to its own file in a folder of its own
        // under the data folder's recordings/, from the next block until it is stopped. Taps:
        // a graph output or input port (port), a part after or before its fader (part), a
        // plugin's audio output port (node, port), and notes: those entering the graph, those a
        // part receives (part) or a plugin sends (node), one track each in the take's MIDI file.
        // No taps: Main and the notes entering the graph. One take at a time: throws
        // std::invalid_argument for an unknown tap, std::logic_error while another records.
        // `when` (RFC 0020 step 3): from now, seconds ago or a bar line (next or last; now with
        // the transport stopped), for a length or until stopped. A start in the past reads the
        // retroactive buffer and ends now unless keepGoing; std::out_of_range for a tap it does
        // not hold. A take with an end (a capture, a length) records beside the one recording.
        struct RecordTap
        {
            enum class Kind { Output, Input, Part, Node, Notes } kind = Kind::Output;
            uint32_t port = 0, part = 0;
            NodeId node = 0;
            bool preFader = false; // parts
        };
        using Take = Recorder::Take;
        using RecordWhen = Recorder::Start;
        virtual uint32_t recordStart( const std::vector<RecordTap>& taps = {}, const std::string& name = {}, const RecordWhen& when = {} ) = 0;
        virtual void recordStop( uint32_t take ) = 0; // the take ends now; its files close after
        // This run's takes and the closed ones found in recordings/, oldest first; earlier runs'
        // are numbered as found.
        virtual std::vector<Take> recordTakes() const = 0;
        // The retroactive buffer (RFC 0020 step 3): these taps (none: Main and the notes entering
        // the graph) kept in memory for the last `seconds`, 0 for none. Its rings are committed
        // memory (RFC 0025): std::length_error when they do not fit the budget beside the
        // Performance, std::logic_error while a take recording reads them.
        virtual void recordRetro( double seconds, const std::vector<RecordTap>& taps = {} ) = 0;
        virtual double recordRetroSeconds() const = 0;
        // The capture buffer as a setting (issue #19): the retroactive buffer's length, one of the
        // choices captureBufferChoices() allows (Off 0, 10, 15, 30, 60 or up to the device's
        // maximum 120 seconds), saved in the engine's config so an engine restart keeps it.
        // setCaptureBufferPolicy gives the device default and maximum (0: 120); the default only
        // answers, it never arms the rings until setCaptureBuffer is called. setCaptureBuffer
        // saves a choice and arms its rings: std::invalid_argument for a value that is not a
        // choice or is past the maximum, std::length_error when they do not fit the memory
        // budget, std::logic_error while a take recording reads them. captureBufferBytes(seconds)
        // is what the rings cost at this sample rate and channel count; with Off it is 0.
        virtual void setCaptureBuffer( double seconds ) = 0;
        virtual void setCaptureBufferPolicy( double defaultSeconds, double maxSeconds ) = 0;
        virtual double captureBuffer() const = 0;
        virtual double captureBufferDefault() const = 0;
        virtual double captureBufferMax() const = 0;
        virtual std::vector<double> captureBufferChoices() const = 0;
        virtual uint64_t captureBufferBytes( double seconds ) = 0;
        // A closed take: deleted with its folder; renamed (its folder, keeping the time it starts
        // with); played back into the outputs from its first audio file, after the taps, so no
        // take records it (0 stops). std::invalid_argument for no such take, std::logic_error
        // while it is written, std::length_error when its audio does not fit the memory budget.
        virtual void recordDelete( uint32_t take ) = 0;
        virtual void recordRename( uint32_t take, const std::string& name ) = 0;
        virtual void recordPlay( uint32_t take ) = 0;
        // A Settings-level option (issue #471): keep the current tempo when switching
        // Performances, so a live set stays at one tempo. Saved in the engine's config; a
        // Performance's own `transport.tempo` is the default when it is off.
        virtual void setKeepTempo( bool keep ) = 0;
        virtual bool keepTempo() const = 0;
        // The control that selects scenes by value in every Performance with scenes (issue #15): "fader:8", or empty for none, the default.
        // System-wide, saved in the engine's config; a Performance's own assignment of that control plays instead. A button or footswitch
        // has no position to select by and is refused.
        virtual void setSceneSelect( const std::string& control ) { ( void )control; throw std::invalid_argument( "not supported here" ); }
        virtual std::string sceneSelect() const { throw std::invalid_argument( "not supported here" ); }
    };

    // RFC 0011's target editor: target `target` of control `macro` starts (or ends) where its
    // destination is now, the other controls where they are, so with the control at that end the
    // destination stays put. An ordinary setMacroTargets edit. std::invalid_argument for no such
    // target or a morph.
    void setRangeToPresent( Control& c, uint32_t macro, size_t target, bool end );
}
