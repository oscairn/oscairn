// SPDX-License-Identifier: AGPL-3.0-or-later
#pragma once

#include <cstdint>
#include <memory>
#include <string>
#include <vector>

// RFC 0047 step 1: the core every DAW plugin format wraps, one Performance per plugin instance.
// No format's types here: each format (CLAP, VST3, AU, AAX) is a thin shell over Instance.
namespace oscairn::plugin
{
    struct Config
    {
        double sampleRate = 48000;
        uint32_t maxFrames = 512; // the most frames a block brings
        // The plugins bundled with Oscairn, where a Performance's plugin not at its saved path or in the
        // store is looked for by format and ID (Session::setBundledPlugins).
        std::string bundledPlugins;
        // The oscairn-plugin-worker executable: plugins run in worker processes, as on the device (RFC 0010).
        // Empty: as OSCAIRN_PLUGIN_WORKER says, else in the DAW's process. Placement is process-wide: the
        // first instance to give one sets it for every instance in the process (#303 takes this further).
        std::string worker;
    };

    // A MIDI message at its frame in the block: notes, controllers, pitch bend, pressure. MIDI comes in
    // by part channel, as on the device.
    struct MidiEvent
    {
        uint32_t frame = 0;
        uint8_t size = 0;
        uint8_t bytes[3] = {};
    };

    // One block, as the DAW gives it: the DAW is the clock, there is no device underneath.
    struct Block
    {
        uint32_t frames = 0;               // 1 to Config::maxFrames, any number each block
        const MidiEvent* events = nullptr; // sorted by frame, frames within the block
        uint32_t eventCount = 0;           // at most 256 are played; the rest are dropped
        float* main[2] = {};               // the main stereo bus, left and right, written whole
        // The seams of the later steps: #302's 16 optional stereo outs and #305's host transport come in here.
    };

    // A Performance in the installed library, for the editor's list. library: the installed library
    // it is in, empty for the user's own.
    struct Item
    {
        std::string id, name, library;
        std::vector<std::string> tags;
    };

    // The Performance an instance plays: its library ID (empty for none picked) and name.
    struct Performance
    {
        std::string id, name;
    };

    // A parameter the DAW sees and automates. The list is fixed and its IDs stable, whatever Performance plays: the
    // universal logical controls, which every Performance has (RFC 0047's first slots; learned slots follow in #298).
    struct Parameter
    {
        uint32_t id = 0;
        std::string name, group;
        double min = 0, max = 1, defaultValue = 0;
        bool stepped = false;
    };

    enum class Load { None, Loading, Ready, Failed };

    // Where the last pick or restore is. Ready: performance plays; missing lists what it uses that is
    // not here (a plugin not installed plays as a silent stand-in keeping its saved state, an optional
    // sample left out), in the engine's words. Failed: error says why; the Performance before it plays on.
    struct Status
    {
        Load load = Load::None;
        Performance performance;
        std::string error;
        std::vector<std::string> missing;
    };

    // Threads: the host's main thread calls everything but process(); one audio thread calls process(),
    // only between activate() and deactivate(). The engine's Session runs on a control thread of the
    // instance's own, where picks and restores load while process() keeps playing the Performance
    // before them (the engine's switch rules: its notes ring out, the new one starts when ready).
    class Instance
    {
    public:
        explicit Instance(const Config& config); // throws when the engine cannot start
        ~Instance();
        Instance(const Instance&) = delete;
        Instance& operator=(const Instance&) = delete;

        // The plugins are activated again at a new rate, keeping their state. Returns when active, except while
        // a pick or restore is loading: then at once, and process() plays silence (false) until the load is done.
        void activate(double sampleRate);
        void deactivate();
        // Audio thread: no locks, no allocation. False for a block it could not play (frames 0 or past
        // maxFrames, no main bus, or not active), which then is silence where there is a bus to write.
        bool process(const Block& block) noexcept;

        std::vector<Item> library();              // every Performance installed
        void pick(const std::string& id);         // loads it from the library; returns at once (status())
        Status status() const;

        static const std::vector<Parameter>& parameters();
        // Any thread, the audio thread included (no locks, no allocation): the DAW's value for a parameter, clamped to
        // its range. The control thread plays it as the device's panel control would, with its pickup; an ID not in
        // parameters() is ignored. parameter() is the last value set, or the default; NaN for an unknown ID.
        void setParameter(uint32_t id, double value) noexcept;
        double parameter(uint32_t id) const noexcept;

        // The instance's state for the DAW's project, versioned: the Performance's identity, the whole
        // Performance as the engine saves it, packages and samples by reference, not embedded, and the
        // parameters' values (setState sets them at once, without playing them: the Performance holds what
        // they did). A restore
        // that did not open is kept and given back as it came, so saving the project loses nothing.
        std::vector<uint8_t> state();
        // Loads a state as pick() does, returning at once; throws std::invalid_argument for bytes that
        // are not a state this build reads (nothing changes then).
        void setState(const std::vector<uint8_t>& state);

    private:
        struct Impl;
        std::unique_ptr<Impl> impl_;
    };
}
