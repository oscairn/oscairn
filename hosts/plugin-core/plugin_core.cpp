// SPDX-License-Identifier: AGPL-3.0-or-later
#include "oscairn/plugin_core.h"

#include "oscairn/midi_input.h"
#include "oscairn/plugin_host.h"
#include "oscairn/session.h"

#include <algorithm>
#include <array>
#include <atomic>
#include <bit>
#include <cmath>
#include <chrono>
#include <cstdio>
#include <condition_variable>
#include <deque>
#include <filesystem>
#include <fstream>
#include <functional>
#include <future>
#include <limits>
#include <mutex>
#include <random>
#include <stdexcept>
#include <thread>

namespace fs = std::filesystem;

namespace oscairn::plugin
{
    namespace
    {
        // The state: "OSPS", its version, the Performance's ID and name, then the files of the Performance's
        // folder as Session::savePerformance writes it, each by its path in the folder and its bytes, then the
        // parameters' values, each by its ID and its value as a float's bits.
        // Numbers are 32-bit little-endian; a string is its length and its bytes.
        constexpr char magic[4] = {'O', 'S', 'P', 'S'};
        constexpr uint32_t stateVersion = 2;
        constexpr uint32_t maxFiles = 65536;

        struct State
        {
            Performance performance;
            std::vector<std::pair<std::string, std::string>> files; // path in the folder, contents
            std::vector<std::pair<uint32_t, float>> values;          // parameter ID, value
        };

        // The universal logical controls as the DAW's parameters, and the panel control each plays (its identity, as
        // Session::controllerControl takes it). The scene has no panel control: it selects the Performance's Nth scene.
        // A value plays at once, with no pickup: the DAW's automation owns it (ControlGroup::jump).
        constexpr uint32_t knobs = 8, sliders = 8;
        constexpr uint32_t sceneSlots = 16;
        struct Slot { Parameter parameter; std::string control; };
        const std::vector<Slot>& slots()
        {
            static const std::vector<Slot> all = [] {
                std::vector<Slot> v;
                auto add = [&](std::string name, std::string group, double value, std::string control) {
                    v.push_back({{uint32_t(v.size()), std::move(name), std::move(group), 0, 1, value, false}, std::move(control)});
                };
                for(uint32_t i = 1; i <= knobs; ++i) add("Knob " + std::to_string(i), "Knobs", 0.5, "knob:" + std::to_string(i));
                for(uint32_t i = 1; i <= sliders; ++i) add("Slider " + std::to_string(i), "Sliders", 1, "fader:" + std::to_string(i));
                add("Pitch Wheel", "Wheels", 0.5, "wheel:1");
                add("Mod Wheel", "Wheels", 0, "wheel:2");
                add("Scene", "Scenes", 0, {});
                v.back().parameter.max = sceneSlots;
                v.back().parameter.stepped = true;
                return v;
            }();
            return all;
        }
        constexpr size_t slotCount = knobs + sliders + 3;

        // The panel the slots play: what a device profile's controls give Session (Session::setControllers).
        std::vector<ControlGroup> panel()
        {
            ControlGroup k, f, pitch, mod;
            k.jump = f.jump = pitch.jump = mod.jump = true;
            k.kind = "knobs", k.count = knobs;
            f.kind = "faders", f.count = sliders, f.modes = {"part"};
            pitch.kind = mod.kind = "wheels", pitch.count = mod.count = 1;
            pitch.functions = {"pitchBend"}, mod.functions = {"modulation"};
            return {k, f, pitch, mod};
        }

        void put(std::vector<uint8_t>& out, uint32_t n) { for(int i = 0; i < 4; ++i) out.push_back(uint8_t(n >> (8 * i))); }
        void put(std::vector<uint8_t>& out, const std::string& s)
        {
            if(s.size() > std::numeric_limits<uint32_t>::max()) throw std::runtime_error("a file of the Performance is too large for a plugin state");
            put(out, uint32_t(s.size()));
            out.insert(out.end(), s.begin(), s.end());
        }

        std::vector<uint8_t> pack(const State& state)
        {
            std::vector<uint8_t> out(magic, magic + 4);
            put(out, stateVersion);
            put(out, state.performance.id);
            put(out, state.performance.name);
            put(out, uint32_t(state.files.size()));
            for(const auto& [path, contents] : state.files) { put(out, path); put(out, contents); }
            put(out, uint32_t(state.values.size()));
            for(const auto& [id, value] : state.values) { put(out, id); put(out, std::bit_cast<uint32_t>(value)); }
            return out;
        }

        // Untrusted: a project file can hold anything. Every length is checked against what is left, and a path
        // must stay inside the folder it is written to.
        State unpack(const std::vector<uint8_t>& in)
        {
            size_t at = 0;
            auto bad = [](const std::string& why) { return std::invalid_argument("not an Oscairn plugin state: " + why); };
            auto number = [&] {
                if(in.size() - at < 4) throw bad("it ends early");
                uint32_t n = 0;
                for(int i = 0; i < 4; ++i) n |= uint32_t(in[at++]) << (8 * i);
                return n;
            };
            auto string = [&] {
                const auto n = number();
                if(in.size() - at < n) throw bad("it ends early");
                std::string s(in.begin() + std::ptrdiff_t(at), in.begin() + std::ptrdiff_t(at + n));
                at += n;
                return s;
            };
            if(in.size() < 4 || !std::equal(magic, magic + 4, in.begin())) throw bad("no state header");
            at = 4;
            if(const auto version = number(); version != stateVersion)
                throw std::invalid_argument("this plugin state is version " + std::to_string(version) + "; this Oscairn reads version " + std::to_string(stateVersion));
            State state;
            state.performance.id = string();
            state.performance.name = string();
            const auto count = number();
            if(count > maxFiles) throw bad("too many files");
            for(uint32_t i = 0; i < count; ++i)
            {
                auto path = string();
                const fs::path p(path);
                if(path.empty() || p.is_absolute() || p.has_root_name() || std::any_of(p.begin(), p.end(), [](const fs::path& c) { return c == ".." || c == "." || c.empty(); }))
                    throw bad("a file outside its folder");
                state.files.emplace_back(std::move(path), string());
            }
            const auto values = number();
            if(values > maxFiles) throw bad("too many parameters");
            for(uint32_t i = 0; i < values; ++i)
            {
                const auto id = number();
                state.values.emplace_back(id, std::bit_cast<float>(number()));
            }
            if(at != in.size()) throw bad("bytes after its end");
            return state;
        }

        std::string read(const fs::path& file)
        {
            std::ifstream in(file, std::ios::binary);
            std::string s((std::istreambuf_iterator<char>(in)), {});
            if(!in.good() && !in.eof()) throw std::runtime_error("could not read " + file.string());
            return s;
        }

        // Where an instance's states are written and read: each its own folder under one that stays, so the asset
        // store's roots of a save folder deleted are let go at its next save (assets.cpp keeps those of a folder
        // whose parent is gone, as a drive away).
        fs::path workFolder()
        {
            std::random_device random;
            char name[32];
            std::snprintf(name, sizeof name, "%08x%08x", random(), random());
            return fs::temp_directory_path() / "oscairn-plugin" / name;
        }
    }

    struct Instance::Impl
    {
        Config config;
        std::unique_ptr<Session> session; // made, used and destroyed on the control thread; process() on the audio thread
        std::atomic<bool> active{false};
        std::array<kick::clap::Event, Session::maxInputEvents> events{}; // audio thread only
        std::array<std::atomic<double>, slotCount> values; // the parameters, from any thread
        std::array<std::atomic<bool>, slotCount> moved{};  // set by setParameter, played by the control thread

        std::thread thread;
        std::mutex mutex;
        std::condition_variable wake;
        std::deque<std::function<void()>> tasks;
        bool stopping = false;

        mutable std::mutex statusMutex;
        Status current;

        // Control thread only.
        fs::path work = workFolder();
        uint32_t folders = 0;
        std::vector<uint8_t> unopened; // a restored state that did not open, given back as it came

        explicit Impl(const Config& c) : config(c)
        {
            for(size_t i = 0; i < slotCount; ++i) values[i] = slots()[i].parameter.defaultValue;
            thread = std::thread([this] { run(); });
        }

        // The control thread: tasks in order, and the Session's service at each tick (5 ms, as the desktop's).
        void run()
        {
            for(;;)
            {
                std::function<void()> task;
                {
                    std::unique_lock lock(mutex);
                    wake.wait_for(lock, std::chrono::milliseconds(5), [this] { return stopping || !tasks.empty(); });
                    if(!tasks.empty()) { task = std::move(tasks.front()); tasks.pop_front(); }
                    else if(stopping) return;
                }
                if(task) task();
                else if(session) try { play(); session->service(); } catch(const std::exception& e) { std::fprintf(stderr, "oscairn plugin: %s\n", e.what()); }
            }
        }

        // Control thread: the parameters the DAW moved since the last tick, played as their panel controls.
        void play()
        {
            for(size_t i = 0; i < slotCount; ++i)
            {
                if(!moved[i].exchange(false, std::memory_order_acq_rel)) continue;
                const double v = values[i].load(std::memory_order_relaxed);
                if(!slots()[i].control.empty()) { session->controllerControl(slots()[i].control, {ControlInput::Kind::Absolute, v}); continue; }
                const auto scenes = session->graphState().scenes; // the scene slot: 0 selects none
                if(const auto n = size_t(std::lround(v)); n > 0 && n <= scenes.size()) session->selectScene(scenes[n - 1].id);
            }
        }

        void post(std::function<void()> task)
        {
            { std::lock_guard lock(mutex); tasks.push_back(std::move(task)); }
            wake.notify_one();
        }

        // Runs f on the control thread and waits for it, its exception passed on.
        template<class F> auto call(F f) -> decltype(f())
        {
            auto task = std::make_shared<std::packaged_task<decltype(f())()>>(std::move(f)); // shared: the waiter may return before the task's call has
            auto result = task->get_future();
            post([task] { (*task)(); });
            return result.get();
        }

        void stop()
        {
            {
                std::lock_guard lock(mutex);
                tasks.clear(); // picks and restores not started yet are not wanted now
                tasks.push_back([this] { session.reset(); });
                stopping = true;
            }
            wake.notify_one();
            thread.join();
            std::error_code e;
            fs::remove_all(work, e);
        }

        void set(Status s) { std::lock_guard lock(statusMutex); current = std::move(s); }
        void loading() { std::lock_guard lock(statusMutex); current.load = Load::Loading; current.error.clear(); current.missing.clear(); }

        // Control thread: a load, and what it found missing.
        void load(const std::function<void()>& open, Performance performance)
        {
            const auto notices = session->sessionStatus().notices.size();
            Status s = status();
            try { open(); }
            catch(const std::exception& e)
            {
                s.load = Load::Failed;
                s.error = e.what();
                set(std::move(s));
                throw;
            }
            unopened.clear();
            const auto now = session->sessionStatus();
            s.load = Load::Ready;
            s.error.clear();
            s.missing.clear();
            // Right after the load a failure is a plugin that is not here, or did not load; later ones (a worker that
            // crashed) are the session's status, not this report.
            for(const auto& f : now.failures) s.missing.push_back(f.name + ": " + f.reason);
            for(size_t i = notices; i < now.notices.size(); ++i) s.missing.push_back(now.notices[i]);
            if(performance.name.empty()) performance.name = session->performanceInfo().name;
            s.performance = std::move(performance);
            set(std::move(s));
        }

        Status status() const { std::lock_guard lock(statusMutex); return current; }

        // A save's folder beside the work folder (see workFolder), a restore's in it, gone with the instance.
        fs::path saveFolder() { return work.parent_path() / (work.filename().string() + "-save-" + std::to_string(++folders)); }
        fs::path stateFolder() { return work / ("state-" + std::to_string(++folders)); }
    };

    Instance::Instance(const Config& config) : impl_(std::make_unique<Impl>(config))
    {
        try
        {
            impl_->call([this, &config] {
                if(!config.worker.empty() && placementPolicy().worker.empty())
                {
                    auto policy = placementPolicy();
                    policy.worker = config.worker;
                    setPlacementPolicy(policy);
                }
                impl_->session = std::make_unique<Session>(config.sampleRate, config.maxFrames);
                impl_->session->setControllers(panel(), {});
                if(!config.bundledPlugins.empty()) impl_->session->setBundledPlugins(config.bundledPlugins);
                fs::create_directories(impl_->work);
            });
        }
        catch(...)
        {
            impl_->stop();
            throw;
        }
    }

    Instance::~Instance()
    {
        impl_->active = false;
        impl_->stop();
    }

    void Instance::activate(double sampleRate)
    {
        auto apply = [this, sampleRate] {
            if(sampleRate != impl_->session->sampleRate()) impl_->session->setSampleRate(sampleRate);
            impl_->active = true;
        };
        // Behind a load in progress the control thread is busy: do not make the caller (a host's main thread)
        // wait for it. The rate is applied and process() starts playing when the load is done.
        if(impl_->status().load == Load::Loading) impl_->post(apply);
        else impl_->call(apply);
    }

    void Instance::deactivate()
    {
        impl_->active = false;
        impl_->post([this] { impl_->active = false; }); // after an activation still waiting behind a load
    }

    bool Instance::process(const Block& block) noexcept
    {
        auto& d = *impl_;
        const bool bus = block.main[0] && block.main[1];
        if(!d.active.load(std::memory_order_acquire) || !bus || block.frames == 0 || block.frames > d.config.maxFrames)
        {
            if(bus) for(auto* channel : block.main) std::fill(channel, channel + std::min(block.frames, d.config.maxFrames), 0.0f);
            return false;
        }
        uint32_t n = 0;
        for(uint32_t i = 0; i < block.eventCount && n < d.events.size(); ++i)
        {
            const auto& m = block.events[i];
            const auto frame = std::min(m.frame, block.frames - 1);
            kick::clap::Event event;
            if(m.size == 0 || m.size > 3 || !midiToClap(m.bytes, m.size, frame, event)) continue;
            // Notes go as MIDI, as the device's inputs give them: the graph gives them note IDs (MidiBlock).
            if(m.size == 3 && ((m.bytes[0] & 0xf0) == 0x80 || (m.bytes[0] & 0xf0) == 0x90)) event = kick::clap::Event::midi(m.bytes[0], m.bytes[1], m.bytes[2], frame);
            d.events[n++] = event;
        }
        return d.session->process(block.main, block.frames, {d.events.data(), n});
    }

    const std::vector<Parameter>& Instance::parameters()
    {
        static const std::vector<Parameter> all = [] {
            std::vector<Parameter> v;
            for(const auto& s : slots()) v.push_back(s.parameter);
            return v;
        }();
        return all;
    }

    void Instance::setParameter(uint32_t id, double value) noexcept
    {
        if(id >= slotCount || std::isnan(value)) return;
        const auto& p = slots()[id].parameter;
        impl_->values[id].store(std::clamp(value, p.min, p.max), std::memory_order_relaxed);
        impl_->moved[id].store(true, std::memory_order_release);
    }

    double Instance::parameter(uint32_t id) const noexcept
    {
        return id < slotCount ? impl_->values[id].load(std::memory_order_relaxed) : std::numeric_limits<double>::quiet_NaN();
    }

    std::vector<Item> Instance::library()
    {
        return impl_->call([this] {
            Control::LibraryQuery query;
            query.kind = "performance";
            query.limit = std::numeric_limits<uint32_t>::max();
            std::vector<Item> items;
            for(auto& i : impl_->session->libraryQuery(query).items) items.push_back({i.id, i.name, i.library, i.tags});
            return items;
        });
    }

    void Instance::pick(const std::string& id)
    {
        impl_->loading();
        impl_->post([this, id] {
            try { impl_->load([&] { impl_->session->loadPerformanceFromLibrary(id); }, {id, {}}); }
            catch(const std::exception&) {} // in the status
        });
    }

    Status Instance::status() const { return impl_->status(); }

    std::vector<uint8_t> Instance::state()
    {
        return impl_->call([this] {
            auto& d = *impl_;
            if(!d.unopened.empty()) return d.unopened;
            const auto folder = d.saveFolder();
            State state;
            state.performance = d.status().performance;
            for(size_t i = 0; i < slotCount; ++i) state.values.emplace_back(uint32_t(i), float(d.values[i].load()));
            try
            {
                d.session->savePerformance(folder.string());
                for(const auto& f : fs::recursive_directory_iterator(folder))
                    if(f.is_regular_file()) state.files.emplace_back(fs::relative(f.path(), folder).generic_string(), read(f.path()));
                std::sort(state.files.begin(), state.files.end());
            }
            catch(...) { std::error_code e; fs::remove_all(folder, e); throw; }
            std::error_code e;
            fs::remove_all(folder, e);
            return pack(state);
        });
    }

    void Instance::setState(const std::vector<uint8_t>& bytes)
    {
        auto state = std::make_shared<State>(unpack(bytes));
        for(const auto& [id, value] : state->values)
            if(id < slotCount)
            {
                const auto& p = slots()[id].parameter;
                impl_->moved[id] = false;
                impl_->values[id] = std::isfinite(value) ? std::clamp(double(value), p.min, p.max) : p.defaultValue;
            }
        impl_->loading();
        impl_->post([this, state, bytes] {
            auto& d = *impl_;
            // Kept while the instance lives: a stand-in's saved state is read from it again at the next save, and the
            // Performance it replaces may ring out from its own.
            const auto folder = d.stateFolder();
            try
            {
                for(const auto& [path, contents] : state->files)
                {
                    const auto file = folder / fs::path(path);
                    fs::create_directories(file.parent_path());
                    std::ofstream out(file, std::ios::binary);
                    out.write(contents.data(), std::streamsize(contents.size()));
                    if(!out) throw std::runtime_error("could not write " + file.string());
                }
                d.load([&] { d.session->loadPerformance(folder.string()); }, state->performance);
            }
            catch(const std::exception& e)
            {
                if(d.status().load != Load::Failed) { auto s = d.status(); s.load = Load::Failed; s.error = e.what(); d.set(std::move(s)); }
                d.unopened = bytes;
            }
        });
    }
}
