// SPDX-License-Identifier: AGPL-3.0-or-later
//
// RFC 0010 step 2: a plugin in a worker process renders exactly what it renders in the
// engine, with the same metadata, parameters, output events and state; a parameter info rescan
// in the worker reaches the engine.
//   oscairn-worker-host-test WORKER PLUGIN.clap [PLUGIN.clap...]
//   oscairn-worker-host-test WORKER PLUGIN.clap editing
#include <oscairn/plugin_host.h>
#include <oscairn/assets.h>
#include <oscairn-clap/ui.h>
#include <atomic>
#include <chrono>
#include <cmath>
#include <csignal>
#include <cstring>
#include <cstdio>
#include <filesystem>
#include <fstream>
#include <sstream>
#include <string>
#include <thread>
#include <tuple>
#include <vector>
#include <unistd.h>
#ifdef _WIN32
#include "../../plugin-host/src/posix_win32.h" // kill
#endif

namespace
{
    int failures = 0;
    void check(bool ok, const std::string& what) { if(!ok) { std::fprintf(stderr, "FAIL: %s\n", what.c_str()); ++failures; } }

    // Field by field: events carry alignment padding (a note's between key and velocity) that a
    // plugin may leave uninitialized, which differs between processes.
    bool sameEvent(const kick::clap::Event& x, const kick::clap::Event& y)
    {
        const auto *a = x.header(), *b = y.header();
        if(a->size != b->size || a->time != b->time || a->space_id != b->space_id || a->type != b->type || a->flags != b->flags) return false;
        if(a->space_id != CLAP_CORE_EVENT_SPACE_ID) return std::memcmp(a, b, a->size) == 0;
        switch(a->type)
        {
        case CLAP_EVENT_NOTE_ON: case CLAP_EVENT_NOTE_OFF: case CLAP_EVENT_NOTE_CHOKE: case CLAP_EVENT_NOTE_END:
        {
            const auto *m = reinterpret_cast<const clap_event_note_t*>(a), *n = reinterpret_cast<const clap_event_note_t*>(b);
            return m->note_id == n->note_id && m->port_index == n->port_index && m->channel == n->channel && m->key == n->key && m->velocity == n->velocity;
        }
        case CLAP_EVENT_MIDI:
        {
            const auto *m = reinterpret_cast<const clap_event_midi_t*>(a), *n = reinterpret_cast<const clap_event_midi_t*>(b);
            return m->port_index == n->port_index && std::memcmp(m->data, n->data, 3) == 0;
        }
        case CLAP_EVENT_PARAM_VALUE: // the cookie is a pointer in each process
        {
            const auto *m = reinterpret_cast<const clap_event_param_value_t*>(a), *n = reinterpret_cast<const clap_event_param_value_t*>(b);
            return m->param_id == n->param_id && m->note_id == n->note_id && m->port_index == n->port_index && m->channel == n->channel && m->key == n->key && m->value == n->value;
        }
        default: return std::memcmp(a, b, a->size) == 0;
        }
    }

    uint32_t channels(const std::vector<kick::clap::Port>& ports) { uint32_t n = 0; for(const auto& p : ports) n += p.channels; return n; }

    void compare(const std::string& worker, const std::string& path)
    {
        constexpr double rate = 44100; constexpr uint32_t frames = 128;
        auto local = oscairn::loadPlugin(path, "", rate, frames, oscairn::ProcessingMode::Offline);
        auto remote = oscairn::loadPluginInWorker(worker, path, "", rate, frames, oscairn::ProcessingMode::Offline);
        const auto name = std::filesystem::path(path).filename().string();
        check(local->descriptor().id == remote->descriptor().id, name + ": descriptor");
        check(local->parameters().size() == remote->parameters().size(), name + ": parameters");
        // The same metadata on both sides, editor hints included (the Basic Synth gives them).
        for(size_t i = 0; i < local->parameters().size() && i < remote->parameters().size(); ++i)
        {
            const auto& a = local->parameters()[i]; const auto& b = remote->parameters()[i];
            check(a.id == b.id && a.name == b.name && a.module == b.module && a.widget == b.widget && a.priority == b.priority && a.rangeHigh == b.rangeHigh && a.group == b.group && a.role == b.role &&
                  a.view == b.view && a.field == b.field && a.index == b.index && a.algorithms == b.algorithms && a.seconds == b.seconds,
                  name + ": parameter " + a.name + " and its hints cross the worker");
        }
        check(channels(local->inputPorts()) == channels(remote->inputPorts()) && channels(local->outputPorts()) == channels(remote->outputPorts()), name + ": ports");
        check(local->noteInputPorts() == remote->noteInputPorts() && local->noteOutputPorts() == remote->noteOutputPorts(), name + ": note ports");

        const uint32_t ni = channels(local->inputPorts()), no = channels(local->outputPorts());
        std::vector<std::vector<float>> in(ni, std::vector<float>(frames)), a(no, std::vector<float>(frames)), b(no, std::vector<float>(frames));
        std::vector<const float*> inp; std::vector<float*> ap, bp;
        for(auto& c : in) inp.push_back(c.data());
        for(auto& c : a) ap.push_back(c.data());
        for(auto& c : b) bp.push_back(c.data());
        const kick::clap::Parameter* writable = nullptr;
        for(const auto& p : local->parameters()) if(!(p.flags & CLAP_PARAM_IS_READONLY)) { writable = &p; break; }

        uint64_t phase = 0; size_t events = 0; bool same = true; double energy = 0;
        clap_event_transport_t transport{};
        transport.header = {sizeof(transport), 0, CLAP_CORE_EVENT_SPACE_ID, CLAP_EVENT_TRANSPORT, 0};
        transport.flags = CLAP_TRANSPORT_IS_PLAYING | CLAP_TRANSPORT_HAS_TEMPO | CLAP_TRANSPORT_HAS_BEATS_TIMELINE | CLAP_TRANSPORT_HAS_SECONDS_TIMELINE | CLAP_TRANSPORT_HAS_TIME_SIGNATURE;
        transport.tempo = 120; transport.tsig_num = 4; transport.tsig_denom = 4;
        for(uint32_t block = 0; block < 300; ++block)
        {
            for(uint32_t i = 0; i < frames; ++i, ++phase)
                for(uint32_t c = 0; c < ni; ++c) in[c][i] = float(std::sin(0.01 * double(phase) * (c + 1)));
            std::vector<kick::clap::Event> ev;
            if(block == 3) ev.push_back(kick::clap::Event::note(true, 60, .8, 17));
            if(block == 5) ev.push_back(kick::clap::Event::note(true, 67, .5, 0));
            if(block == 120) ev.push_back(kick::clap::Event::note(false, 60, 0, 99));
            if(block == 200) ev.push_back(kick::clap::Event::note(false, 67, 0, 3));
            if(writable && block == 40)
            {
                const double v = writable->minimum + 0.3 * (writable->maximum - writable->minimum);
                const double value = (writable->flags & CLAP_PARAM_IS_STEPPED) ? std::round(v) : v;
                check(local->setParameter(writable->id, value) && remote->setParameter(writable->id, value), name + ": set parameter");
            }
            const double seconds = double(block) * frames / rate;
            transport.song_pos_seconds = clap_sectime(seconds * CLAP_SECTIME_FACTOR);
            transport.song_pos_beats = clap_beattime(seconds * 2 * CLAP_BEATTIME_FACTOR);
            transport.bar_start = clap_beattime(std::floor(seconds * 2 / 4) * 4 * CLAP_BEATTIME_FACTOR);
            transport.bar_number = int32_t(seconds * 2 / 4);
            const bool okA = local->process(inp.data(), ni, ap.data(), no, frames, ev.data(), uint32_t(ev.size()), &transport);
            const bool okB = remote->process(inp.data(), ni, bp.data(), no, frames, ev.data(), uint32_t(ev.size()), &transport);
            check(okA == okB, name + ": process result, block " + std::to_string(block));
            same = same && a == b;
            for(const auto& c : a) for(float x : c) energy += double(x) * x;
            uint32_t ca = 0, cb = 0; const auto* ea = local->outputEvents(ca); const auto* eb = remote->outputEvents(cb);
            check(ca == cb, name + ": output event count, block " + std::to_string(block));
            for(uint32_t i = 0; i < std::min(ca, cb); ++i) same = same && sameEvent(ea[i], eb[i]);
            events += ca;
            local->service(); remote->service();
        }
        check(same, name + ": identical audio and events");
        if(writable) check(local->parameterValue(writable->id) == remote->parameterValue(writable->id), name + ": parameter value after the block");
        if(writable) check(local->parameterText(writable->id, writable->defaultValue) == remote->parameterText(writable->id, writable->defaultValue), name + ": parameter text");
        if(remote->supportsState())
        {
            const auto dir = std::filesystem::temp_directory_path() / ("oscairn-worker-state-" + std::to_string(::getpid()));
            std::filesystem::remove_all(dir);
            remote->saveState(dir.string());
            local->loadState(dir.string());
            check(std::filesystem::exists(dir / "state.clap"), name + ": worker saved state");
            std::filesystem::remove_all(dir);
        }
        remote->panic();
        check(remote->process(inp.data(), ni, bp.data(), no, frames, nullptr, 0, nullptr) == local->process(inp.data(), ni, ap.data(), no, frames, nullptr, 0, nullptr), name + ": process after panic");
        check(events > 0 || energy > 0, name + ": the comparison must cover sound or events");
        std::printf("%s: %u in, %u out, audio energy %.3g, %zu output events, identical: %s\n", name.c_str(), ni, no, energy, events, same ? "yes" : "no");
    }
}

// A plugin in a worker that says it is asleep (CLAP_PROCESS_SLEEP) is reported asleep to the
// engine, as one in the engine is, so a plugin switched off goes as soon as it is done.
void sleeping(const std::string& worker, const std::string& fixture)
{
    constexpr uint32_t frames = 64;
    auto remote = oscairn::loadPluginInWorker(worker, fixture, "org.kick.test.sleep", 48000, frames, oscairn::ProcessingMode::Offline);
    std::vector<float> l(frames), r(frames); float* out[]{l.data(), r.data()};
    check(remote->process(nullptr, 0, out, 2, frames, nullptr, 0, nullptr) && remote->asleep(), "silent, it reports sleep through the worker");
    const auto on = kick::clap::Event::note(true, 60, 1);
    check(remote->process(nullptr, 0, out, 2, frames, &on, 1, nullptr) && !remote->asleep(), "a note wakes it");
}

// engine.timing's round trips: every block handed to the worker is timed once, the first
// warmupBlocks as startup; a reset starts a new window at the next block.
void roundTrips(const std::string& worker, const std::string& fixture)
{
    constexpr uint32_t frames = 64;
    auto remote = oscairn::loadPluginInWorker(worker, fixture, "org.kick.test.sleep", 48000, frames, oscairn::ProcessingMode::Offline); // no budget to miss on a busy machine
    std::vector<float> l(frames), r(frames); float* out[]{l.data(), r.data()};
    auto* parts = remote->workerTiming();
    check(parts != nullptr, "a plugin in a worker times its round trips");
    if(!parts) return;
    auto* timing = &parts->roundTrip;
    const auto blocks = oscairn::BlockTiming::warmupBlocks + 10;
    for(uint32_t i = 0; i < blocks; ++i) remote->process(nullptr, 0, out, 2, frames, nullptr, 0, nullptr);
    auto t = timing->read();
    // Its parts, each block once: when the engine came for it, the worker's wake-up and its run.
    for(auto* part : {&parts->collect, &parts->wake, &parts->run})
    {
        const auto p = part->read();
        check(p.startup.count() == oscairn::BlockTiming::warmupBlocks && p.steady.count() == 10 && p.steady.maxNs >= 0, "each part of the round trip is timed once a block");
    }
    check(parts->run.read().steady.maxNs > 0 && parts->run.read().steady.maxNs <= t.steady.maxNs, "the worker's run takes some time, within the round trip");
    check(t.startup.count() == oscairn::BlockTiming::warmupBlocks && t.steady.count() == 10, "the first blocks are startup, the rest steady: " +
          std::to_string(t.startup.count()) + ", " + std::to_string(t.steady.count()));
    check(t.startup.maxNs > 0 && t.steady.maxNs > 0 && t.seconds > 0, "each round trip takes some time");
    timing->reset();
    check(timing->read().steady.count() == 0, "a reset reads empty until the next block");
    remote->process(nullptr, 0, out, 2, frames, nullptr, 0, nullptr);
    t = timing->read();
    check(t.steady.count() == 1 && t.startup.count() == 0, "then holds that block alone");
}

// The allowance per block is half the period of the blocks the engine runs, not of the most a block can be
// (the engine's buffers hold 512 frames; a device's period is 128): the maximum until a block length comes
// twice in a row, then that length; an odd tail does not move it; an override (OSCAIRN_WORKER_BUDGET_US) stays.
void allowance(const std::string& worker, const std::string& fixture)
{
    constexpr uint32_t maximum = 512;
    ::unsetenv("OSCAIRN_WORKER_BUDGET_US");
    auto remote = oscairn::loadPluginInWorker(worker, fixture, "org.kick.test.sleep", 48000, maximum, oscairn::ProcessingMode::Realtime);
    std::vector<float> l(maximum), r(maximum); float* out[]{l.data(), r.data()};
    auto run = [&](uint32_t frames, int blocks) { for(int i = 0; i < blocks; ++i) remote->process(nullptr, 0, out, 2, frames, nullptr, 0, nullptr); return remote->statistics().allowanceMicroseconds; };
    check(std::abs(remote->statistics().allowanceMicroseconds - 5333.3) < 1, "before any block, half the period of the most a block can be");
    check(std::abs(run(128, 1) - 5333.3) < 1, "one block of another length does not move it");
    check(std::abs(run(128, 1) - 1333.3) < 1, "the length twice in a row is the running one: half its period");
    check(std::abs(run(1, 1) - 1333.3) < 1 && std::abs(run(128, 2) - 1333.3) < 1, "a callback's odd tail does not move it");
    check(std::abs(run(256, 2) - 2666.7) < 1, "another running length: its half period");
    ::setenv("OSCAIRN_WORKER_BUDGET_US", "2000", 1);
    auto fixed = oscairn::loadPluginInWorker(worker, fixture, "org.kick.test.sleep", 48000, maximum, oscairn::ProcessingMode::Realtime);
    ::unsetenv("OSCAIRN_WORKER_BUDGET_US");
    for(int i = 0; i < 4; ++i) fixed->process(nullptr, 0, out, 2, 128, nullptr, 0, nullptr);
    check(std::abs(fixed->statistics().allowanceMicroseconds - 2000) < 1, "an override is the allowance whatever the block length");
}

// The stepped fixture's mode 3 hides its Toggle with an info rescan, which the plugin's host takes
// in place; through the worker the engine's side sees the new info and a new revision.
void rescan(const std::string& worker, const std::string& fixture)
{
    constexpr uint32_t frames = 64;
    auto remote = oscairn::loadPluginInWorker(worker, fixture, "org.kick.test.stepped", 48000, frames, oscairn::ProcessingMode::Offline);
    auto toggle = [&] { for(const auto& p : remote->parameters()) if(p.id == 8) return p; return kick::clap::Parameter{}; };
    const auto revision = remote->parameterRevision();
    check(toggle().id == 8 && !(toggle().flags & CLAP_PARAM_IS_HIDDEN), "the Toggle shows at first");
    auto mode = [&] { for(const auto& p : remote->parameters()) if(p.id == 9) return p; return kick::clap::Parameter{}; };
    check(toggle().view == 1 && toggle().field == OSCAIRN_FIELD_TIME_1 && toggle().seconds == std::vector<double>{.25, 2} && toggle().index == 2 && mode().field == OSCAIRN_FIELD_ALGORITHM &&
          mode().algorithms.size() == 5 && mode().algorithms[1][0] == 2, "its view and the algorithm's routings cross the worker");
    std::vector<float> l(frames), r(frames); float* out[]{l.data(), r.data()};
    check(remote->setParameter(9, 3) && remote->process(nullptr, 0, out, 2, frames, nullptr, 0, nullptr), "choose mode 3");
    for(int i = 0; i < 50 && remote->parameterRevision() == revision; ++i) { remote->service(); usleep(2000); }
    check(remote->parameterRevision() != revision && (toggle().flags & CLAP_PARAM_IS_HIDDEN) && toggle().group == 5 && remote->parameterValue(9) == 3,
          "the rescan in the worker hides the Toggle on the engine's side, with a new revision");
}

// The plugin's own window (RFC 0019), shown by the worker: the fixture's effect floats one, so
// nothing is drawn; the synth has none. The worker keeps answering while it is open.
void window(const std::string& worker, const std::string& fixture)
{
    auto effect = oscairn::loadPluginInWorker(worker, fixture, "org.kick.test.effect", 48000, 64);
    auto synth = oscairn::loadPluginInWorker(worker, fixture, "org.kick.test.synth", 48000, 64);
    check(effect->hasWindow() && !synth->hasWindow(), "the effect has a window, the synth none");
    bool refused = false;
    try { synth->showWindow(true, "Synth"); } catch(const std::exception&) { refused = true; }
    check(refused, "a plugin without a window refuses to show one");
    effect->showWindow(true, "KICK effect · Lead");
    effect->service();
    check(effect->setParameter(7, .25) && effect->parameterValue(7) == .25, "the worker answers with the window open");
    effect->showWindow(true, "KICK effect · Bass");
    effect->showWindow(false);
    effect->showWindow(true, "KICK effect");
    effect.reset(); // the node goes, and its window with it
}

// RFC 0019 step 4's gate: a plugin's window opens, edits and closes without stopping audio, also when its worker restarts.
// The fixture turns its gain up from its window's timer. Its worker runs that by itself: nothing here calls service()
// while it plays, as an engine's slow services must not hold a window up. A block the window made late would be silent.
void editing(const std::string& worker, const std::string& fixture)
{
    constexpr uint32_t frames = 128;
    ::setenv("KICK_FIXTURE_GUI_TURN", "1", 1);
    ::setenv("OSCAIRN_WORKER_BUDGET_US", "50000", 1); // for a busy machine, as worker-recovery's
    auto effect = oscairn::loadPluginInWorker(worker, fixture, "org.kick.test.effect", 48000, frames);
    ::unsetenv("OSCAIRN_WORKER_BUDGET_US");
    std::atomic<bool> stop{false}, restarting{false}; std::atomic<float> level{0}; std::atomic<int> silent{0}, blocks{0};
    std::thread audio([&] {
        std::vector<float> in(frames, 1.f), l(frames), r(frames); const float* ins[]{in.data(), in.data()}; float* outs[]{l.data(), r.data()};
        for(auto next = std::chrono::steady_clock::now(); !stop; std::this_thread::sleep_until(next += std::chrono::microseconds(2667)))
        {
            const bool ok = effect->process(ins, 2, outs, 2, frames, nullptr, 0, nullptr);
            level = l[frames - 1]; ++blocks;
            if(!restarting && (!ok || l[0] <= 0 || l[frames - 1] <= 0)) ++silent;
        }
    });
    auto until = [](auto done) { for(int i = 0; i < 5000 && !done(); ++i) std::this_thread::sleep_for(std::chrono::milliseconds(2)); return done(); };
    check(until([&] { return level == .5f; }), "it plays at its own level before its window opens");
    silent = 0; // the first blocks, before the worker's first answer
    effect->showWindow(true, "KICK effect");
    check(until([&] { return level > .55f; }), "turned up in its window, it plays louder: " + std::to_string(level));
    check(until([&] { return effect->parameterValue(7) > .55; }), "and the engine reads the edited value");
    effect->showWindow(false);
    std::this_thread::sleep_for(std::chrono::milliseconds(50));
    const float closed = level; const int then = blocks;
    check(until([&] { return blocks > then + 20; }) && level == closed, "closed, it plays on as it was left");
    effect->service(); // the engine learns the value: a restart restores it
    effect->showWindow(true, "KICK effect");
    check(silent == 0, "no block was silent while its window opened, edited and closed: " + std::to_string(silent) + " of " + std::to_string(blocks));
    restarting = true;
    check(::kill(pid_t(effect->workerPid()), SIGKILL) == 0, "its worker killed");
    check(until([&] { return effect->statistics().restarts == 1 && level > 0; }), "its worker restarted: " + effect->failure());
    std::this_thread::sleep_for(std::chrono::milliseconds(50)); // past the fade-in
    restarting = false;
    const float back = level;
    check(until([&] { return level > back + .05f; }), "its window is back, still turning it up: " + std::to_string(back) + " to " + std::to_string(level));
    check(silent == 0, "and no block silent since: " + std::to_string(silent));
    stop = true; audio.join();
    ::unsetenv("KICK_FIXTURE_GUI_TURN");
}

// CLAP render: an offline render tells the plugin CLAP_RENDER_OFFLINE, in the engine and through a
// worker; a realtime one, or a plugin that must run in real time, CLAP_RENDER_REALTIME.
void renderMode(const std::string& worker, const std::string& fixture)
{
    const auto log = std::filesystem::temp_directory_path() / ("oscairn-render-mode-" + std::to_string(getpid()));
    ::setenv("KICK_FIXTURE_RENDER_LOG", log.c_str(), 1);
    auto told = [&](bool inWorker, oscairn::ProcessingMode mode) {
        std::filesystem::remove(log);
        if(inWorker) oscairn::loadPluginInWorker(worker, fixture, "org.kick.test.effect", 48000, 64, mode);
        else oscairn::loadPlugin(fixture, "org.kick.test.effect", 48000, 64, mode);
        std::ifstream in(log); std::stringstream text; text << in.rdbuf(); return text.str();
    };
    using M = oscairn::ProcessingMode;
    check(told(false, M::Offline) == "offline\n", "offline in the engine");
    check(told(false, M::Realtime) == "realtime\n", "realtime in the engine");
    check(told(true, M::Offline) == "offline\n", "offline in a worker");
    check(told(true, M::Realtime) == "realtime\n", "realtime in a worker");
    ::setenv("KICK_FIXTURE_HARD_REALTIME", "1", 1);
    check(told(false, M::Offline) == "realtime\n", "a plugin that must run in real time stays realtime");
    ::unsetenv("KICK_FIXTURE_HARD_REALTIME"); ::unsetenv("KICK_FIXTURE_RENDER_LOG");
    std::filesystem::remove(log);
}

// oscairn.assets draft 2's library_root answers a plugin in a worker as it answers one in the
// engine, through the engine's store: an installed library's folder, false for a missing one and
// for one older than the version asked for. The fixture's state asks it and saves the answer.
void libraryRoot(const std::string& worker, const std::string& fixture)
{
    const auto dir = std::filesystem::temp_directory_path() / ("oscairn-library-root-" + std::to_string(getpid()));
    std::filesystem::remove_all(dir);
    oscairn::assets::Store store(dir / "data" / "assets");
    store.installLibrary("org.kick.test.factory", "1.2", "Factory", {});
    const auto installed = store.libraryRoot("org.kick.test.factory", "1.0");
    check(!installed.empty(), "the library is installed");
    auto answer = [&](const std::shared_ptr<oscairn::PluginHost>& host, const std::string& library, const std::string& minVersion) {
        const auto state = dir / "state";
        std::filesystem::remove_all(state); std::filesystem::create_directories(state);
        { std::ofstream(state / "plugin.id") << "org.kick.test.midi"; const double gain = .5; std::ofstream bytes(state / "state.clap", std::ios::binary);
          bytes.write(reinterpret_cast<const char*>(&gain), sizeof gain); bytes << '\x02' << library << '\0' << minVersion; }
        host->loadState(state.string());
        std::filesystem::remove_all(state); host->saveState(state.string());
        std::ifstream in(state / "state.clap", std::ios::binary); std::stringstream text; text << in.rdbuf();
        const auto saved = text.str(); const auto at = saved.find('\0', sizeof(double) + 1);
        return at == std::string::npos ? std::string("(no answer)") : saved.substr(saved.find('\0', at + 1) + 1);
    };
    auto local = oscairn::loadPlugin(fixture, "org.kick.test.midi", 48000, 64, oscairn::ProcessingMode::Offline);
    auto remote = oscairn::loadPluginInWorker(worker, fixture, "org.kick.test.midi", 48000, 64, oscairn::ProcessingMode::Offline);
    local->setAssets(&store); remote->setAssets(&store);
    for(const auto& [library, minVersion, expected] : std::vector<std::tuple<std::string, std::string, std::string>>{
            {"org.kick.test.factory", "1.0", installed}, {"org.kick.test.factory", "", installed},
            {"org.kick.test.missing", "", ""}, {"org.kick.test.factory", "2.0", ""}})
    {
        const auto inEngine = answer(local, library, minVersion), inWorker = answer(remote, library, minVersion);
        check(inEngine == expected, "library_root in the engine for " + library + " " + minVersion + ": " + inEngine);
        check(inWorker == inEngine, "library_root in a worker for " + library + " " + minVersion + ": " + inWorker + ", in the engine: " + inEngine);
    }
    std::filesystem::remove_all(dir);
}

// The sizes the shared block carries (maxFrames, inputChannels, outputChannels) are the engine's
// own: a worker that writes huge numbers into them after every block (oscairn-size-hostile-worker)
// must not make the engine's audio thread read or write past the shared mapping, and the plugin
// must still render exactly what it renders in the engine.
void hostileSizes(const std::string& worker, const std::string& fixture)
{
    constexpr uint32_t frames = 64;
    auto local = oscairn::loadPlugin(fixture, "org.kick.test.effect", 48000, frames, oscairn::ProcessingMode::Offline);
    auto remote = oscairn::loadPluginInWorker(worker, fixture, "org.kick.test.effect", 48000, frames, oscairn::ProcessingMode::Offline);
    check(local->setParameter(7, .25) && remote->setParameter(7, .25), "set the gain in the size-hostile worker");
    std::vector<std::vector<float>> in(2, std::vector<float>(frames));
    std::vector<float> la(frames), ra(frames), lb(frames), rb(frames);
    const float* inputs[]{in[0].data(), in[1].data()}; float* outA[]{la.data(), ra.data()}; float* outB[]{lb.data(), rb.data()};
    for(uint32_t block = 0; block < 20; ++block)
    {
        for(uint32_t i = 0; i < frames; ++i) { in[0][i] = float(std::sin(.05 * (block * frames + i))); in[1][i] = float(std::cos(.03 * (block * frames + i))); }
        check(local->process(inputs, 2, outA, 2, frames, nullptr, 0, nullptr) && remote->process(inputs, 2, outB, 2, frames, nullptr, 0, nullptr),
              "block " + std::to_string(block) + " through the size-hostile worker");
        check(la == lb && ra == rb, "block " + std::to_string(block) + ": the size-hostile worker's output matches the engine's");
    }
    check(remote->failure().empty(), "the size-hostile worker kept running: " + remote->failure());
}

int main(int argc, char** argv)
{
    if(argc < 4) { std::fprintf(stderr, "usage: %s WORKER PLUGIN... SIZE-HOSTILE-WORKER\n", argv[0]); return 2; }
    try
    {
        if(std::string(argv[3]) == "editing") { editing(argv[1], argv[2]); return failures ? 1 : 0; } // apart: worker-host's transcripts are held to recorded ones
        libraryRoot(argv[1], argv[2]); renderMode(argv[1], argv[2]); sleeping(argv[1], argv[2]); roundTrips(argv[1], argv[2]); allowance(argv[1], argv[2]); rescan(argv[1], argv[2]); window(argv[1], argv[2]); for(int i = 2; i < argc - 1; ++i) compare(argv[1], argv[i]); hostileSizes(argv[argc - 1], argv[2]);
    }
    catch(const std::exception& e) { std::fprintf(stderr, "FAIL: %s\n", e.what()); return 1; }
    return failures ? 1 : 0;
}
