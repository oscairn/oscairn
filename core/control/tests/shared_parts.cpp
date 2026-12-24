// SPDX-License-Identifier: AGPL-3.0-or-later
//
// RFC 0021 slice 3: parts sharing one engine, through the Session. Usage: shared-parts basic-synth [fixture].
//
// With sharing asked for (OSCAIRN_SHARING=memory), parts whose instruments are Basic Synths share one
// instance on their own. Three parts saved with an instance each open on one instance and sound as the
// three instances did; saved again they keep the shared layout and reopen the same; apart (the default)
// that Performance is split as it opens, an instance each, and sounds the same. Nine such parts open on two instances (the ninth spills),
// and so do nine added one by one. Adding a Basic Synth joins the instance one plays; undoing and
// redoing it, and removing a sharing part, sound as before. A sharing part saves as a Sound of its
// own, which joins an instance where it is loaded. Changes between the layouts put the incoming
// sounds into the playing instance and sound as each opened fresh. Asked for, a share spills the
// same way, and the protocol shares and lists the shares. With the fixture (RFC 0045): five parts and
// an effect open in the same layout fresh, after a Performance whose playing instance has room for
// only some of them, reopened while they play several times, and in a new Session, sharing or
// (OSCAIRN_SHARING=cpu) not, the synth's path hint a bare file name. Each sharing part's own meter
// is checked as well as the master (the synth plays a bus the host has not activated into main),
// and a node with a wire from a bus is never grouped.
#include "oscairn/session.h"
#include "oscairn/json_rpc.h"
#include "oscairn/plugin_host.h"
#include "AllocationGuard.h"
#include "../../plugin-host/src/StateFiles.h"
#include <algorithm>
#include <chrono>
#include <cmath>
#include <csignal>
#include <cstdio>
#include <cstdlib>
#include <fstream>
#include <functional>
#include <map>
#include <memory>
#include <set>
#include <sstream>
#include <string>
#include <thread>
#include <vector>
#ifndef _WIN32
#include <unistd.h>
#endif

using namespace oscairn;
namespace fs = std::filesystem;

namespace
{
    int failures = 0;
    void check(bool ok, const std::string& what) { if(!ok) { std::fprintf(stderr, "FAIL: %s\n", what.c_str()); ++failures; } }
    constexpr uint32_t frames = 128;
    const char* synth = nullptr;

    void block(Session& s, std::vector<float>* into = nullptr, std::span<const kick::clap::Event> events = {})
    {
        std::array<float, frames> l{}, r{}; float* out[2]{l.data(), r.data()};
        s.service(); forbidAllocation = true;
        const bool ok = s.process(out, frames, events);
        forbidAllocation = false; check(ok, "render");
        if(into) { into->insert(into->end(), l.begin(), l.end()); into->insert(into->end(), r.begin(), r.end()); }
    }
    void quiet(Session& s) { for(int i = 0; i < int(48000 * 3.2 / frames); ++i) block(s); }
    // Until the last Performance's nodes have rung out and gone.
    void gone(Session& s) { for(int i = 0; i < int(48000 * 31 / frames) && s.leaving(); ++i) block(s); block(s); block(s); }
    using Peaks = std::map<std::string, double>; // each part's own meter, by name, the largest heard
    // A note in each of three parts' keys, held, then released, with a bend on the keyboard's channel.
    // With `meters`, each part's own meter as it plays; `at`, called before the block it names.
    std::vector<float> play(Session& s, int blocks = 300, Peaks* meters = nullptr, int at = -1, const std::function<void()>& then = {})
    {
        std::vector<float> out;
        for(int i = 0; i < blocks; ++i)
        {
            if(i == at) then();
            std::vector<kick::clap::Event> e;
            if(i == 1) for(int k : {20, 60, 100}) e.push_back(kick::clap::Event::note(true, k, .8));
            if(i == 30) e.push_back(kick::clap::Event::midi(0xe0, 0, 90));
            if(i == 120) for(int k : {20, 60, 100}) e.push_back(kick::clap::Event::note(false, k, 0));
            if(i == 200) e.push_back(kick::clap::Event::midi(0xe0, 0, 64));
            block(s, &out, e);
            if(meters) for(const auto& m : s.partMeters()) for(const auto& p : s.parts()) if(p.id == m.part) (*meters)[p.name] = std::max((*meters)[p.name], m.peak);
        }
        return out;
    }
    Peaks heard(Session& s) { Peaks p; play(s, 300, &p); return p; }
    // Each part's own meter as in `expected`, each sounding: a shared sound on another part's port
    // (its bus not activated, so the plugin plays it into main) shows on that part, not its own.
    void same(const Peaks& expected, const Peaks& got, const std::string& what)
    {
        std::string text;
        for(const auto& [name, peak] : got) text += " " + name + "=" + std::to_string(peak);
        bool ok = expected.size() == got.size();
        for(const auto& [name, peak] : expected) ok = ok && peak > 1e-3 && got.count(name) && std::abs(got.at(name) - peak) < 1e-6;
        check(ok, what + ": each part's own meter as expected:" + text);
    }
    // Levels on two parts and an insert halving the third's sound, so a sound on a wrong port is heard.
    void dress(Session& s, const char* fixture)
    {
        const auto parts = s.parts();
        s.setPartLevel(parts[0].id, .5, false); s.setPartLevel(parts[1].id, .25, false);
        s.insertIntoPart(parts[2].id, 1, s.add("insert", fixture, "org.kick.test.effect"));
        s.commit(); block(s); block(s);
    }
#ifndef _WIN32
    // The Session's plugin workers killed, then restarted; the blocks with one down render nothing and go unchecked.
    void restart(Session& s)
    {
        int killed = 0;
        if(FILE* list = popen(("pgrep -P " + std::to_string(::getpid()) + " -f oscairn-plugin-worker").c_str(), "r"))
        {
            char line[32];
            while(std::fgets(line, sizeof line, list)) if(::kill(std::atoi(line), SIGKILL) == 0) ++killed;
            pclose(list);
        }
        check(killed > 0, "a worker to kill");
        auto wait = [&] { std::this_thread::sleep_for(std::chrono::milliseconds(10)); std::array<float, frames> l{}, r{}; float* out[2]{l.data(), r.data()}; s.service(); s.process(out, frames, {}); };
        for(int i = 0; i < 500 && s.sessionStatus().failures.empty(); ++i) wait(); // the crash reported
        for(int i = 0; i < 1000 && !s.sessionStatus().failures.empty(); ++i) wait(); // the restart over
        quiet(s);
    }
#endif
    double difference(const std::vector<float>& a, const std::vector<float>& b)
    {
        if(a.size() != b.size()) return 1e9;
        double worst = 0; for(size_t i = 0; i < a.size(); ++i) worst = std::max(worst, double(std::abs(a[i] - b[i])));
        return worst;
    }
    bool sounds(const std::vector<float>& a) { return std::any_of(a.begin(), a.end(), [](float x) { return x != 0; }); }
    const std::vector<std::vector<oscairn_sound_parameter_t>> patches{{{1, .3}, {4, 1}, {5, 11}}, {{1, .7}, {4, 2}, {5, 4}}, {{1, .5}, {4, 0}, {5, 20}, {7, 30}}};
    PartInput keysOf(uint32_t i, uint32_t n) { const uint32_t w = n == 3 ? 43 : 128 / n; PartInput k; k.zones = {NoteZone{uint8_t(w * i), uint8_t(i + 1 == n ? 127 : std::min(127u, w * i + w - 1))}}; return k; }
    size_t engines(const Session& s) { std::set<NodeId> e; for(const auto& [n, x] : s.graphState().shared) e.insert(x.engine); return e.size(); }

    // `n` Basic Synth parts, each its keys, playing its sound (the first three patches in turn) on
    // its Default, on an instance of its own: each instance is full (seven more sounds prepared) when
    // the next is added, so none is shared, then the extra sounds go. Saved, a Performance with an
    // instance per part, as one from before parts shared or a converted one.
    std::vector<NodeId> separately(Session& s, uint32_t n)
    {
        std::vector<NodeId> nodes;
        for(uint32_t i = 0; i < n; ++i)
        {
            const auto node = s.add("synth " + std::to_string(i), synth);
            const auto part = s.addPart("Part " + std::to_string(i), keysOf(i, n));
            s.insertIntoPart(part, 0, node); s.commit();
            for(const auto& p : patches[i % 3]) check(s.setParameter(node, p.id, p.value), "a value of part " + std::to_string(i));
            for(int k = 0; k < 7; ++k) s.prepareSound(node, "filler", {});
            nodes.push_back(node);
        }
        block(s); block(s);
        for(const auto node : nodes) for(const auto& c : s.sounds(node).contexts) if(c.name == "filler") check(s.discardSound(node, c.id), "a filler discarded");
        block(s);
        check(s.graphState().shared.empty(), "an instance each");
        return nodes;
    }
    // Three parts as `separately`, each sound prepared and selected; the second and third added (on
    // their own, sharing the first's instance) or shared on request.
    std::vector<NodeId> build(Session& s, bool asked)
    {
        std::vector<NodeId> nodes;
        for(uint32_t i = 0; i < 3; ++i)
        {
            const auto name = "synth " + std::to_string(i);
            const auto n = asked && i ? s.shareInstrument(name, nodes.front()) : s.add(name, synth);
            const auto part = s.addPart("Part " + std::to_string(i), keysOf(i, 3));
            s.insertIntoPart(part, 0, n); s.commit();
            check(s.selectSound(n, s.prepareSound(n, "Sound " + std::to_string(i), patches[i])), "a sound for part " + std::to_string(i));
            nodes.push_back(n);
        }
        block(s); block(s);
        return nodes;
    }
    std::string slurp(const fs::path& file) { std::ifstream in(file); std::stringstream b; b << in.rdbuf(); return b.str(); }
    size_t count(const std::string& text, const std::string& what) { size_t n = 0; for(auto at = text.find(what); at != std::string::npos; at = text.find(what, at + 1)) ++n; return n; }
    // The open Performance's layout as engine.timing lists it (RFC 0045): each instance in use, its plugin, worker,
    // nodes and parts. Plugin hosts place by measured cost and what is loaded already, so there the worker is left out.
    std::string layout(Session& s)
    {
        std::string out;
        for(const auto& i : s.engineTiming(false).instances)
        {
            if(!i.inUse) continue;
            out += i.plugin + " on " + (placementPolicy().hosts ? std::string("a host") : i.worker) + ":";
            for(const auto& n : i.nodes) out += " " + n;
            out += " |";
            for(const auto& p : i.parts) out += " " + p;
            out += "\n";
        }
        return out;
    }
}

int main(int argc, char** argv)
{
    if(argc != 2 && argc != 3) return 2;
    synth = argv[1];
    const char* fixture = argc == 3 ? argv[2] : nullptr;
    state_files::TemporaryDirectory temp, home;
    fs::permissions(temp.path, fs::perms::all); // a root engine's plugins are other users (#648)
    ::setenv("OSCAIRN_DATA_HOME", home.path.c_str(), 1); // a library of its own, for the Sounds
    // Performances are compared sample for sample, which tests rendering, not load; on a machine too slow for real time (a sanitizer build,
    // a shared runner) the load guard gives notes up unevenly.
    ::setenv("OSCAIRN_LOAD_GUARD", "off", 1);
    ::setenv("OSCAIRN_SHARING", "memory", 1); // RFC 0045: sharing asked for; apart is the default since 2026-11-17
    const auto separate = temp.path / "separate", shared = temp.path / "shared", again = temp.path / "again", nine = temp.path / "nine";

    // Saved with an instance per part, and what those instances play.
    std::vector<float> reference, reference9;
    {
        Session s(48000, frames); separately(s, 3); s.savePerformance(separate.string());
        reference = play(s);
    }
    check(sounds(reference), "the separate layout sounds");
    check(count(slurp(separate / "performance.json"), "\"sound\":null") == 3, "saved with an instance each");
    {
        Session s(48000, frames); separately(s, 9); s.savePerformance(nine.string());
        reference9 = play(s);
    }

    // Opened, the three form one engine on their own and sound as the three instances did.
    {
        Session s(48000, frames);
        const auto before = pluginInstancesLoaded();
        s.loadPerformance(separate.string()); block(s);
        check(pluginInstancesLoaded() - before == 1, "three parts saved separately open on one instance: " + std::to_string(pluginInstancesLoaded() - before));
        const auto g = s.graphState();
        check(g.shared.size() == 3 && engines(s) == 1, "the three as one engine");
        const auto second = s.parts()[1].chain.front();
        check(std::abs(s.parameter(second, 1) - .7) < 1e-9 && std::abs(s.parameter(second, 5) - 4) < 1e-9, "a sharing part shows its own sound's values: " + std::to_string(s.parameter(second, 1)));
        const auto fresh = play(s);
        std::printf("shared parts: largest difference from separate instances %.3g\n", difference(reference, fresh));
        check(difference(reference, fresh) < 1e-6, "three parts on one instance sound as three instances");
        quiet(s);
        s.savePerformance(shared.string());
        const auto document = slurp(shared / "performance.json");
        check(document.find("\"version\":14") != std::string::npos, "version 14");
        check(count(document, "\"engine\":\"node-1\"") == 3 && count(document, "\"sound\":{\"channel\":") == 3, "saved shared: three nodes, one engine, each its sound");
        check(fs::exists(shared / "nodes" / "node-1" / "engine" / "snapshot") && !fs::exists(shared / "nodes" / "node-2" / "engine"), "the engine's state with its first node");
    }
    {
        Session s(48000, frames);
        const auto before = pluginInstancesLoaded();
        s.loadPerformance(shared.string()); block(s);
        check(pluginInstancesLoaded() - before == 1, "reopened on one instance");
        check(difference(reference, play(s)) < 1e-6, "reopened, the same");
        quiet(s);
        s.savePerformance(again.string());
        check(count(slurp(again / "performance.json"), "\"sound\":{\"channel\":") == 3, "saved again, still one engine");
    }
    // Apart (OSCAIRN_SHARING unset, the default since 2026-11-17): the Performance saved shared is split as it opens, each part
    // an instance of its own given its sound saved on its own from the engine's state, each showing its own values, and it
    // sounds as the shared and the separate instances did; saved again, an instance each.
    {
        ::unsetenv("OSCAIRN_SHARING");
        const auto split = temp.path / "split";
        {
            Session s(48000, frames);
            const auto before = pluginInstancesLoaded();
            s.loadPerformance(shared.string()); block(s);
            check(pluginInstancesLoaded() - before == 3 && s.graphState().shared.empty(), "saved shared, opened apart on three instances: " + std::to_string(pluginInstancesLoaded() - before));
            const auto second = s.parts()[1].chain.front();
            check(std::abs(s.parameter(second, 1) - .7) < 1e-9 && std::abs(s.parameter(second, 5) - 4) < 1e-9, "a split part shows its own sound's values: " + std::to_string(s.parameter(second, 1)));
            const auto heard = play(s);
            std::printf("split parts: largest difference from separate instances %.3g\n", difference(reference, heard));
            check(difference(reference, heard) < 1e-6, "split, it sounds as the shared instance did");
            quiet(s);
            s.savePerformance(split.string());
            check(count(slurp(split / "performance.json"), "\"sound\":null") == 3, "split and saved again: an instance each");
        }
        { Session s(48000, frames); s.loadPerformance(split.string()); block(s); check(difference(reference, play(s)) < 1e-6, "split, saved and reopened, the same"); }
        ::setenv("OSCAIRN_SHARING", "memory", 1);
    }

    // The engine's saved state damaged (#331): its parts open failed and silent, the part beside them plays, and a save keeps
    // the state as it was; shared and split alike.
    if(fixture) for(const bool sharing : {true, false})
    {
        const std::string how = sharing ? "a damaged engine, shared: " : "a damaged engine, split: ";
        const auto mixed = temp.path / (sharing ? "mixed" : "mixed-split"), kept = temp.path / (sharing ? "kept" : "kept-split");
        {
            Session s(48000, frames); s.loadPerformance(shared.string());
            const auto n = s.add("bare", fixture, "org.kick.test.no-state");
            s.insertIntoPart(s.addPart("Bare"), 0, n); s.commit(); block(s);
            s.savePerformance(mixed.string());
        }
        if(!sharing) ::unsetenv("OSCAIRN_SHARING");
        const auto engine = fs::path("nodes") / "node-1" / "engine";
        const auto snapshot = slurp(mixed / engine / "snapshot"), state = slurp(mixed / engine / "state" / "state.clap");
        check(!snapshot.empty() && !state.empty(), how + "saved with an engine state");
        for(const auto& [file, bytes] : std::vector<std::pair<fs::path, std::string>>{{"snapshot", ""}, {"snapshot", "sta"}, {fs::path("state") / "plugin.id", "org.other"},
                {fs::path("state") / "state.clap", ""}, {fs::path("state") / "state.clap", state.substr(0, state.size() / 2)}, {fs::path("state") / "state.clap", "\xff\xfe junk"}})
        {
            const auto what = how + file.string() + " of " + std::to_string(bytes.size()) + " bytes: ";
            const auto was = slurp(mixed / engine / file);
            std::ofstream(mixed / engine / file, std::ios::binary | std::ios::trunc) << bytes;
            try
            {
                Session s(48000, frames);
                s.add("bare", fixture, "org.kick.test.no-state"); s.add("synth", synth); // a saved path is loaded where a Session added it
                s.loadPerformance(mixed.string()); block(s);
                std::set<std::string> failed;
                for(const auto& f : s.sessionStatus().failures) failed.insert(f.name);
                std::string names; for(const auto& f : failed) names += " " + f;
                check(failed == std::set<std::string>{"synth 0", "synth 1", "synth 2"}, what + "its three parts failed, no other:" + names);
                check(s.parts().size() == 4, what + "every part is there");
                std::string notices; for(const auto& n : s.sessionStatus().notices) notices += n + "\n";
                check(notices.find("synth 0 (org.oscairn.basic-synth) ") != std::string::npos && notices.find("silent") != std::string::npos, what + "the notice says so: " + notices);
                play(s);
                fs::remove_all(kept); s.savePerformance(kept.string());
                for(const auto& f : {fs::path("snapshot"), fs::path("state") / "plugin.id", fs::path("state") / "state.clap"})
                    check(slurp(kept / engine / f) == slurp(mixed / engine / f), what + "a save keeps " + f.string());
            }
            catch(const std::exception& e) { check(false, what + "opens: " + e.what()); }
            std::ofstream(mixed / engine / file, std::ios::binary | std::ios::trunc) << was;
        }
        ::setenv("OSCAIRN_SHARING", "memory", 1);
    }

    // Spilling as it is read: an instance holds eight sounds, so the ninth part opens on a second one.
    {
        Session s(48000, frames);
        const auto before = pluginInstancesLoaded();
        s.loadPerformance(nine.string()); block(s);
        check(pluginInstancesLoaded() - before == 2 && s.graphState().shared.size() == 9 && engines(s) == 2, "nine parts open on two instances: " + std::to_string(pluginInstancesLoaded() - before));
        check(difference(reference9, play(s)) < 1e-6, "and sound as nine instances");
    }
    // And added one by one: the ninth has an instance of its own, which the tenth joins.
    {
        Session s(48000, frames);
        const auto before = pluginInstancesLoaded();
        std::vector<NodeId> all;
        for(int i = 0; i < 9; ++i) all.push_back(s.add("synth " + std::to_string(i), synth));
        s.commit();
        auto g = s.graphState();
        check(pluginInstancesLoaded() - before == 2 && g.shared.size() == 8 && !g.shared.count(all[8]), "nine added: eight on one instance, the ninth on its own");
        all.push_back(s.add("synth 9", synth)); s.commit();
        g = s.graphState();
        check(pluginInstancesLoaded() - before == 2 && g.shared.size() == 10 && g.shared.at(all[9]).engine == all[8], "the tenth joins the ninth");
    }

    // Adding a plugin joins the instance one plays, as a sound of its own; undone and redone.
    {
        Session s(48000, frames);
        const auto before = pluginInstancesLoaded();
        const auto nodes = build(s, false);
        check(pluginInstancesLoaded() - before == 1, "three added on one instance: " + std::to_string(pluginInstancesLoaded() - before));
        const auto g = s.graphState();
        check(g.shared.size() == 3 && g.shared.at(nodes[1]).engine == nodes[0] && g.shared.at(nodes[2]).engine == nodes[0], "the graph lists the three as one engine");
        check(g.shared.at(nodes[0]).channel == 0 && g.shared.at(nodes[1]).channel == 1 && g.shared.at(nodes[2]).channel == 2, "a channel each");
        check(g.shared.at(nodes[0]).bus == 0 && g.shared.at(nodes[1]).bus == 1 && g.shared.at(nodes[2]).bus == 2, "the first keeps the main output; the others a bus each");
        check(difference(reference, play(s)) < 1e-6, "added, they sound as three instances");
        quiet(s);
        while(s.hasNode(nodes[2]) && s.undo()) {}
        block(s);
        check(s.graphState().shared.size() == 2, "the third add undone");
        while(!s.hasNode(nodes[2]) && s.redo()) {}
        while(s.parts().size() < 3 && s.redo()) {}
        block(s);
        check(s.hasNode(nodes[2]) && s.graphState().shared.size() == 3, "and redone");
        check(difference(reference, play(s)) < 1e-6, "redone, as before");

        // Undoing the add that made the first node its engine's gives it its own instance back.
        Session u(48000, frames);
        const auto alone = u.add("alone", synth);
        const auto own = u.addPart("Alone", PartInput{}); u.insertIntoPart(own, 0, alone); u.commit(); block(u);
        check(u.graphState().shared.empty(), "one Basic Synth alone keeps an instance of its own");
        const auto solo = play(u); quiet(u);
        const auto joined = u.add("joined", synth); u.commit(); block(u);
        check(u.graphState().shared.size() == 2, "the second add makes the first its engine's first node");
        while(u.hasNode(joined) && u.undo()) {}
        block(u);
        check(u.graphState().shared.empty(), "undone, the first has its own instance again");
        check(difference(solo, play(u)) < 1e-6, "and sounds as before");
    }

    // Removing the second part and its node, then undoing.
    {
        Session t(48000, frames); t.loadPerformance(shared.string()); block(t);
        const auto second = t.parts()[1];
        const auto node = second.chain.front();
        t.removePart(second.id); t.remove(node); t.commit(); block(t);
        check(!t.hasNode(node) && t.graphState().shared.size() == 2, "the second part and its node removed");
        check(difference(reference, play(t)) > 1e-3, "without it the output differs");
        quiet(t);
        while((!t.hasNode(node) || t.parts().size() < 3) && t.undo()) {}
        block(t);
        check(t.hasNode(node) && t.parts().size() == 3 && t.graphState().shared.size() == 3, "undone, it is back on the instance");
        check(difference(reference, play(t)) < 1e-6, "and sounds as before");
    }

    // A sharing part saved as a Sound of its own, which joins the instance where it is loaded.
    {
        Session s(48000, frames); s.loadPerformance(separate.string()); block(s);
        const auto saved = s.savePartAsSound(s.parts()[1].id, "Second");
        const auto sound = slurp(home.path / "Sounds" / "Second.osound" / "sound.json");
        check(!saved.id.empty() && count(sound, "\"sound\":null") == 1 && sound.find("\"engine\":\"node-1\"") != std::string::npos, "a sharing part saved as a Sound, its sound on its own");
        Session t(48000, frames); t.loadPerformance(separate.string()); block(t);
        const auto before = pluginInstancesLoaded();
        const auto part = t.partFromSound(saved.id); block(t);
        const auto node = t.parts().back().chain.front();
        check(t.parts().back().id == part && pluginInstancesLoaded() == before && t.graphState().shared.size() == 4 && engines(t) == 1, "loaded, it joins the playing instance");
        check(std::abs(t.parameter(node, 1) - .7) < 1e-9, "showing its own sound's values");
        Session u(48000, frames);
        u.partFromSound(saved.id); block(u);
        check(u.graphState().shared.empty(), "alone, it has an instance of its own");
        // Apart (the default): loaded beside the three, it has an instance of its own, showing its own values.
        ::unsetenv("OSCAIRN_SHARING");
        Session v(48000, frames); v.loadPerformance(separate.string()); block(v);
        const auto loaded = pluginInstancesLoaded();
        v.partFromSound(saved.id); block(v);
        check(pluginInstancesLoaded() == loaded + 1 && v.graphState().shared.empty() && std::abs(v.parameter(v.parts().back().chain.front(), 1) - .7) < 1e-9, "apart, loaded beside other parts, it has an instance of its own");
        ::setenv("OSCAIRN_SHARING", "memory", 1);
    }

    // Performance changes between the layouts: the incoming sounds go into the playing instance.
    {
        Session s(48000, frames); s.loadPerformance(separate.string()); block(s);
        play(s); quiet(s);
        auto before = pluginInstancesLoaded();
        s.loadPerformance(again.string()); gone(s);
        check(pluginInstancesLoaded() == before && s.graphState().shared.size() == 3 && engines(s) == 1, "into the saved shared layout, in the playing instance");
        check(difference(reference, play(s)) < 1e-6, "sounding as it does opened fresh");
        quiet(s);
        before = pluginInstancesLoaded();
        s.loadPerformance(separate.string()); gone(s);
        check(pluginInstancesLoaded() == before && s.graphState().shared.size() == 3 && engines(s) == 1, "and to the separate layout, its parts joining the playing instance");
        check(difference(reference, play(s)) < 1e-6, "sounding as the separate layout opened fresh");
    }

    // Asked for: instruments.share spills past an instance's room, and the protocol lists the shares.
    {
        Session s(48000, frames);
        const auto first = s.add("one", synth);
        std::vector<NodeId> all{first};
        const auto before = pluginInstancesLoaded();
        for(int i = 0; i < 9; ++i) all.push_back(s.shareInstrument("more " + std::to_string(i), first));
        s.commit();
        check(pluginInstancesLoaded() - before == 1, "ten parts on two instances: " + std::to_string(pluginInstancesLoaded() - before));
        const auto g = s.graphState();
        check(g.shared.at(all[7]).engine == first && g.shared.at(all[8]).engine == all[8] && g.shared.at(all[9]).engine == all[8], "the eighth share spills to an instance of its own, the ninth joins it");
        s.savePerformance((temp.path / "spill").string());
        Session t(48000, frames);
        const auto opened = pluginInstancesLoaded();
        t.loadPerformance((temp.path / "spill").string());
        check(pluginInstancesLoaded() - opened == 2, "reopened on two instances");
    }
    {
        Session s(48000, frames);
        JsonRpc rpc(s);
        const auto first = s.add("lead", synth); s.commit();
        const auto reply = rpc.dispatch(R"({"jsonrpc":"2.0","id":1,"method":"instruments.share","params":{"source":"lead","name":"pad"}})");
        check(reply && reply->find("\"node\":") != std::string::npos, "instruments.share answers the new node: " + reply.value_or(""));
        s.commit();
        const auto graph = rpc.dispatch(R"({"jsonrpc":"2.0","id":2,"method":"graph.get"})");
        check(graph && graph->find("\"shared\":{\"engine\":" + std::to_string(first) + ",\"channel\":1,\"bus\":1}") != std::string::npos, "graph.get lists the share");
        const auto refused = rpc.dispatch(R"({"jsonrpc":"2.0","id":3,"method":"instruments.share","params":{"source":"nobody"}})");
        check(refused && refused->find("\"error\"") != std::string::npos, "an unknown source is refused");
        const auto added = rpc.dispatch(R"({"jsonrpc":"2.0","id":4,"method":"graph.add","params":{"name":"bass","path":")" + std::string(synth) + R"("}})");
        s.commit();
        const auto listed = rpc.dispatch(R"({"jsonrpc":"2.0","id":5,"method":"graph.get"})");
        check(added && added->find("\"node\":") != std::string::npos && listed && count(*listed, "\"shared\":{\"engine\":" + std::to_string(first)) == 3, "graph.add of a Basic Synth joins the instance");
    }

    // A node with a wire leaving another output than main (a ports split's lane, a wire drawn in
    // Routing) is never grouped, so a port is never a sound's bus and a lane on one instance: neither
    // when the plugin is added beside it nor when its Performance opens. The others share as before.
    {
        const auto lanes = temp.path / "lanes";
        Session s(48000, frames);
        const auto lone = s.add("lanes", synth);
        const auto part = s.addPart("Lanes"); s.insertIntoPart(part, 0, lone);
        Wire w; w.from = lone; w.fromPort = 3; w.to = graphOutput; w.toPort = s.parts()[0].output;
        s.connectPorts(w); s.commit(); block(s);
        const auto other = s.add("other", synth); s.commit();
        const auto third = s.add("third", synth); s.commit(); block(s);
        auto g = s.graphState();
        check(!g.shared.count(lone) && g.shared.size() == 2 && g.shared.at(third).engine == other, "added beside a Basic Synth with a wire from a bus, the others share without it");
        auto offMain = [](const Session& x, NodeId n) { return std::any_of(x.wires().begin(), x.wires().end(), [&](const Wire& v) { return v.from == n && v.fromPort == 3; }); };
        check(offMain(s, lone), "its wire from the bus kept");
        s.savePerformance(lanes.string());
        Session t(48000, frames); t.loadPerformance(lanes.string()); block(t);
        g = t.graphState();
        const auto opened = t.nodeId("lanes");
        check(!g.shared.count(opened) && g.shared.size() == 2 && offMain(t, opened), "opened, it is alone on its instance, its wire kept, the others sharing");
    }

    // Each part's own meter, not only the master: the Basic Synth plays a sound whose bus the host has
    // not activated (clap.audio-ports-activation) into main, as the porting guide says, so an instance
    // parts share must be told every sound's bus, or each joiner plays through the first part, past its
    // own level and inserts, and its meter reads nothing; at unity levels the master hid it.
    if(fixture)
    {
        const auto dressed = temp.path / "dressed", leftover = temp.path / "leftover";
        Peaks expected, left;
        {
            Session s(48000, frames); separately(s, 3); dress(s, fixture); s.savePerformance(dressed.string());
            expected = heard(s); quiet(s);
            const auto parts = s.parts(); // the third part alone
            for(int i = 0; i < 2; ++i) { s.removePart(parts[i].id); s.remove(parts[i].chain.front()); }
            s.commit(); block(s); block(s);
            left = heard(s);
        }
        {
            // Opened: the joiners prepared from their snapshots, each on its own bus.
            Session s(48000, frames); s.loadPerformance(dressed.string()); block(s);
            check(engines(s) == 1 && s.graphState().shared.size() == 3, "the dressed parts open on one instance");
            same(expected, heard(s), "opened sharing");
            quiet(s);
            // Opened again as it rings out: the incoming sounds join the playing instance on buses of their
            // own while the retiring ones ring out on theirs, through their own parts as before the change.
            const auto rung = play(s);
            quiet(s);
            const auto changed = play(s, 300, nullptr, 125, [&] { s.loadPerformance(dressed.string()); });
            std::printf("rung out across a change: largest difference %.3g\n", difference(rung, changed));
            check(difference(rung, changed) < 1e-6, "the retiring sounds ring out on their own parts across a change");
            check(s.leaving() > 0 && engines(s) == 1, "the incoming parts in the playing instance beside the retiring ones");
            same(expected, heard(s), "the incoming parts beside the retiring ones");
            gone(s);
            same(expected, heard(s), "the retiring ones gone");
            // The first two parts removed: the third alone on the instance, on its bus.
            quiet(s);
            const auto parts = s.parts();
            for(int i = 0; i < 2; ++i) { s.removePart(parts[i].id); s.remove(parts[i].chain.front()); }
            s.commit(); block(s); block(s);
            check(s.graphState().shared.size() == 1, "one sound left on the instance");
            same(left, heard(s), "a shared instance left with one sound");
            quiet(s); s.savePerformance(leftover.string());
        }
        { Session s(48000, frames); s.loadPerformance(leftover.string()); block(s); same(left, heard(s), "the instance left with one sound reopened"); }
        {
            // A solo instance joined, then the join undone: an instance of its own again, whose wires
            // take its main output only, and so main only is active, its sound back in main.
            Peaks two;
            ::setenv("OSCAIRN_SHARING", "cpu", 1);
            {
                Session s(48000, frames);
                const auto a = s.addPart("A"); s.insertIntoPart(a, 0, s.add("a", synth)); s.setPartLevel(a, .5, false);
                const auto b = s.addPart("B"); s.insertIntoPart(b, 0, s.add("b", synth)); s.setPartLevel(b, .25, false); s.commit(); block(s);
                two = heard(s);
            }
            ::setenv("OSCAIRN_SHARING", "memory", 1);
            Session s(48000, frames);
            const auto a = s.addPart("A"); s.insertIntoPart(a, 0, s.add("a", synth)); s.setPartLevel(a, .5, false); s.commit(); block(s);
            const auto solo = heard(s); quiet(s);
            const auto b = s.addPart("B"); const auto joined = s.add("b", synth); s.insertIntoPart(b, 0, joined); s.setPartLevel(b, .25, false); s.commit(); block(s);
            check(s.graphState().shared.size() == 2, "the solo instance joined");
            same(two, heard(s), "a solo instance joined");
            quiet(s);
            while((s.hasNode(joined) || s.parts().size() > 1) && s.undo()) {}
            block(s);
            check(s.graphState().shared.empty(), "the join undone: an instance of its own");
            same(solo, heard(s), "the join undone");
        }
        // Added in a running session, on their own and asked for: the first alone (told main only), then joined.
        Peaks added;
        ::setenv("OSCAIRN_SHARING", "cpu", 1);
        { Session s(48000, frames); build(s, false); check(s.graphState().shared.empty(), "cpu: an instance each"); dress(s, fixture); added = heard(s); }
        ::setenv("OSCAIRN_SHARING", "memory", 1);
        for(const bool asked : {false, true})
        {
            Session s(48000, frames); build(s, asked); dress(s, fixture);
            check(engines(s) == 1 && s.graphState().shared.size() == 3, "added on one instance");
            same(added, heard(s), asked ? "shared on request" : "added sharing");
        }
#ifndef _WIN32
        // A shared instance whose worker restarts sounds as it did before, notes apart: every sound
        // prepared, selected on its channel, on its bus, with its current values (a joiner's level edited
        // since it was made, a control's value on one joiner and its modulation of the other) and the mod
        // wheel where it was. Opened from a saved Performance, built by adding parts, and taken over by a
        // Performance change.
        if(!placementPolicy().worker.empty())
        {
            auto restored = [&](Session& s, const std::string& what) {
                check(engines(s) == 1 && s.graphState().shared.size() == 3, what + ": one instance");
                const auto one = s.parts()[1].chain.front(), two = s.parts()[2].chain.front();
                check(s.setParameter(one, 2, .6), what + ": a joiner's level edited");
                // A control setting one joiner's Brightness and modulating the other's, and the mod wheel up.
                const auto knob = s.addMacro("Knob");
                s.setMacroTargets(knob, {MacroTarget{.node = one, .param = 1, .start = .2, .end = .8}, MacroTarget{.node = two, .param = 1, .start = .1, .end = .9, .relative = true}});
                s.setMacro(knob, .2); s.commit();
                const auto wheel = kick::clap::Event::midi(0xb0, 1, 100);
                block(s, nullptr, {&wheel, 1}); quiet(s);
                const auto before = heard(s);                quiet(s); restart(s);
                same(before, heard(s), what + ", after its worker restarts");
            };
            { Session s(48000, frames); s.loadPerformance(dressed.string()); block(s); restored(s, "opened"); }
            { Session s(48000, frames); build(s, false); dress(s, fixture); restored(s, "added"); }
            {
                Session s(48000, frames); s.loadPerformance(separate.string()); block(s); play(s); quiet(s);
                s.loadPerformance(dressed.string()); gone(s);
                restored(s, "taken over");
            }
        }
#endif
    }

    // RFC 0045: the same layout on every load, whatever played before and whatever is loaded already.
    // Saved with the Basic Synth's path hint a bare file name, as a Performance converted elsewhere and
    // carried to the unit names its plugin, so the synth loads from the bundled plugins' folder.
    if(fixture)
    {
        const auto bundled = temp.path / "bundled";
        fs::create_directories(bundled);
        fs::copy(synth, bundled / fs::path(synth).filename(), fs::copy_options::recursive);
        auto session = [&] { auto s = std::make_unique<Session>(48000, frames); s->setBundledPlugins(bundled); return s; };
        for(const bool cpu : {false, true})
        {
            if(cpu) ::setenv("OSCAIRN_SHARING", "cpu", 1);
            const auto five = temp.path / (cpu ? "five-cpu" : "five");
            {
                Session s(48000, frames); separately(s, 5);
                const auto part = s.addPart("Effect"); s.insertIntoPart(part, 0, s.add("effect", fixture, "org.kick.test.effect")); s.commit();
                s.savePerformance(five.string());
                auto document = slurp(five / "performance.json");
                const std::string hint = "\"pathHint\":\"" + std::string(synth) + "\"";
                for(auto at = document.find(hint); at != std::string::npos; at = document.find(hint, at))
                    document.replace(at, hint.size(), "\"pathHint\":\"" + fs::path(synth).filename().string() + "\"");
                std::ofstream(five / "performance.json") << document;
            }
            const std::string bias = cpu ? "OSCAIRN_SHARING=cpu: " : "";
            std::string fresh;
            {
                auto p = session(); auto& s = *p;
                s.loadPerformance(five.string()); block(s);
                fresh = layout(s);
                std::printf("%sthe layout opened fresh:\n%s", bias.c_str(), fresh.c_str());
                check(cpu ? s.graphState().shared.empty() : engines(s) == 1 && s.graphState().shared.size() == 5, bias + "five parts on " + (cpu ? "an instance each" : "one instance"));
                // Three parts playing on one instance (sharing), whose room is four: four of five used to join it, the fifth on an instance of its own.
                s.loadPerformance(separate.string()); gone(s); quiet(s);
                s.loadPerformance(five.string()); gone(s);
                check(layout(s) == fresh, bias + "the same layout after a Performance with room for some of it:\n" + layout(s));
                // Reopened while it plays, several times: its instance with room for two, two used to join it and the other
                // three go on a new one; on the unit, with the hint not where the plugin loads, each reopen alternated layouts.
                for(int reopen = 1; reopen <= 4; ++reopen)
                {
                    quiet(s);
                    s.loadPerformance(five.string()); gone(s);
                    check(layout(s) == fresh, bias + "the same layout reopened while it plays, time " + std::to_string(reopen) + ":\n" + layout(s));
                }
            }
            {
                auto p = session(); auto& s = *p;
                s.loadPerformance(five.string()); block(s);
                check(layout(s) == fresh, bias + "the same layout in a new Session:\n" + layout(s));
            }
            ::setenv("OSCAIRN_SHARING", "memory", 1);
        }
    }

#ifndef _WIN32
    // A shared engine's worker that fails and is given up (crashed past its restarts; on the unit,
    // too slow): the Session goes on servicing, its parts silent. An exception from a share's
    // service() used to end the control thread's work, and the engine with it.
    if(!placementPolicy().worker.empty())
    {
        Session s(48000, frames);
        const auto first = s.add("one", synth);
        s.shareInstrument("two", first);
        s.commit();
        std::string why;
        for(int kill = 0; kill < 8 && why.find("not restarted") == std::string::npos; ++kill)
        {
            if(FILE* list = popen(("pgrep -P " + std::to_string(::getpid()) + " -f oscairn-plugin-worker").c_str(), "r"))
            {
                char line[32];
                while(std::fgets(line, sizeof line, list)) ::kill(std::atoi(line), SIGKILL);
                pclose(list);
            }
            // Its restart (or giving up) before the next kill.
            for(int i = 0; i < 300 && why.find("not restarted") == std::string::npos; ++i)
            {
                std::this_thread::sleep_for(std::chrono::milliseconds(10));
                const auto f = s.sessionStatus().failures;
                why = f.empty() ? "" : f[0].reason;
                if(i > 20 && why.empty()) break;
            }
        }
        check(why.find("not restarted") != std::string::npos, "the worker given up: " + why);
        bool serviced = true;
        try { for(int i = 0; i < 3; ++i) s.service(); } catch(const std::exception& e) { serviced = false; std::fprintf(stderr, "service threw: %s\n", e.what()); }
        check(serviced, "a share of a worker given up does not stop the Session's service");
    }
#endif

    if(failures) { std::fprintf(stderr, "%d failures\n", failures); return 1; }
    std::puts("ok: parts sharing one engine");
    return 0;
}
