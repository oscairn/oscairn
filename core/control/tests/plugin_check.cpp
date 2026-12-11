// SPDX-License-Identifier: AGPL-3.0-or-later
//
// A third-party plugin through the whole path a musician's sound takes (RFC 0006): played in a
// part, saved to the library and opened again, exported with its build, installed on a fresh
// device and opened from the plugin store (CLAP: archives do not carry LV2, installed on each device, so an LV2 plugin
// stops after the export). Opt-in, for plugins not in this repository:
//   oscairn-plugin-check PLUGIN ID synth|effect [--param ID=VALUE] [--juce-state NAME=VALUE]
//                        [--add-build PLATFORM=PATH] [--keep-archive FILE]
//                        [--state FILE] [--asset NAME=FILE] [--library FILE] [--sound ITEM]
//   oscairn-plugin-check --install FILE synth|effect
//   oscairn-plugin-check PLUGIN ID synth|effect --state-from OLD-BUILD OLD-VERSION [--param ID=VALUE] [--sound-changes]
// --state-from checks a publisher's claim that PLUGIN opens the state OLD-BUILD saved (RFC 0043):
// each test state (the defaults, and every --param set) is played and saved with the old build,
// moved to PLUGIN as a musician's move does (versions.move, which opens it with the new build and
// saves it again there), opened and played. It fails when a state does not move, its ports change
// or a parameter reads back differently (named), or, without --sound-changes, when the render
// differs by more than -60 dB below the old render's level; with --sound-changes (the release says
// what sounds different) the difference is reported. Both builds install unsigned into a fresh store.
// OLD-VERSION is the plugin's own version in OLD-BUILD, not a package's that bundles several plugins.
// A parameter only PLUGIN has is a note, not a failure, while it sits at its default with the old state
// loaded and the render (or the notes) is the same; a dropped parameter or a changed value fails.
// --state, --asset, --library and --sound make the test state with --state-from too: the content goes into
// the store beside both builds, and OLD-BUILD plays it (--param edits it), so a sampler can be checked on a sound that plays.
// --add-build adds another platform's build before the export; --keep-archive keeps the export,
// for --install on that platform: installed fresh there, it must open from the store and play.
// --juce-state sets an attribute in a JUCE plugin's saved state (its binary XML), as choosing a
// program in its window would; Airwindows Consolidated picks its effect this way
// (currentProcessorName=Chorus). Each build is checked for libraries it loads from outside the
// system and its bundle, as oscairn-sign refuses them. Prints one line per check and the renders' levels.
// --state and --asset are for an instrument that is silent until it has content (the Sampler plays
// nothing with no sound): FILE is the plugin's state, as it saves one (CLAP state, any bytes), and each
// --asset is a sample (NAME.osp, a one-record Oscairn Sample Pack named by its sample id) or waveform
// (.owf) the state names, "sample:<id>" or "waveform:<id>" in the plugin's asset dependencies. The
// samples are installed as a sample package is, with the item types that declare them, before the
// plugin is loaded; once it is in its part the state is put in the saved Performance's snapshot and the
// Performance opened, so the state reaches the plugin through the path a saved sound takes. The first
// render, the edits, the save, the export (which carries the samples and waveforms the plugin lists as
// its dependencies, and the types) and the install on a fresh device all follow with that content, and
// the audio check is not relaxed: with content and still silent it fails, saying so. NAME is for
// the report only; an item is known by its content. An installed archive (--install) holds the content.
// --library FILE installs a library archive (as a locked library) and --sound ITEM makes the part from
// that Sound, as the library does; it opens only with the plugin here at the version it names.
// A note effect (CLAP feature note-effect, or notes in and out with no audio output) makes no
// sound: it is played notes, as a synth is, and checked for notes out instead, through its part's MIDI out.
#include "oscairn/session.h"
#include "oscairn/package.h"
#include "oscairn/assets.h"
#include "oscairn/layout.h"
#include "../../plugin-host/src/StateFiles.h"
#include <algorithm>
#include <cmath>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <fstream>
#include <sstream>
#include <thread>
#include <limits>
#include <chrono>

using namespace oscairn;
namespace fs = std::filesystem;

namespace
{
    int failures = 0;
    void check(bool ok, const std::string& what) { std::printf("%s: %s\n", ok ? "ok" : "FAIL", what.c_str()); if(!ok) ++failures; }
    bool inSound = false; // --sound: the part came from a library Sound
    bool content = false; // --state or --asset given: a silent render says the content made no sound
    std::string read(const fs::path& f) { std::ifstream in(f, std::ios::binary); std::ostringstream out; out << in.rdbuf(); return out.str(); }
    void write(const fs::path& f, const std::string& text) { std::ofstream(f, std::ios::binary | std::ios::trunc) << text; }
    void device(const fs::path& home) { fs::create_directories(home); ::setenv("OSCAIRN_DATA_HOME", home.c_str(), 1); }
    constexpr uint32_t block = 256, rate = 48000, seconds = 2;
    const AudioLayout stereoIn{{{0, "In", 2, 0}}, {{0, "Main", 2, 0}}};
    uint32_t notesOut = 0; // note ons the last render's parts sent to MIDI out
    std::vector<std::string> notesSent; // every MIDI message the last render's parts sent out, with its block: a note effect's output

    // Two seconds: notes at .1 to .6 s and .8 to 1.1 s for a synth; for an effect a two-tone
    // signal that drops at .6 s and stops at 1.2 s. Interleaved stereo.
    std::vector<float> render(Session& s, bool synth, bool dry = false)
    {
        std::vector<float> inL(block), inR(block), l(block), r(block), out;
        const float* in[2]{inL.data(), inR.data()};
        float* o[2]{l.data(), r.data()};
        notesOut = 0; notesSent.clear();
        for(uint32_t at = 0; at < rate * seconds; at += block)
        {
            std::vector<kick::clap::Event> events;
            const double times[]{.1, .6, .8, 1.1};
            for(int i = 0; i < 4 && synth; ++i)
                if(const auto t = uint32_t(times[i] * rate); t >= at && t < at + block) events.push_back(kick::clap::Event::note(i % 2 == 0, i < 2 ? 60 : 67, .8, t - at));
            for(uint32_t i = 0; i < block; ++i)
            {
                const double t = double(at + i) / rate;
                const float v = t < 1.2 ? float((.2 * std::sin(6.283185307179586 * 220 * t) + .1 * std::sin(6.283185307179586 * 1700 * t)) * (t < .6 ? 1 : .25)) : 0.f;
                inL[i] = inR[i] = v;
            }
            s.service();
            if(!s.process(synth ? nullptr : in, synth ? 0 : 2, o, 2, block, events)) { check(false, "render"); return out; }
            for(uint32_t i = 0; i < block; ++i) { out.push_back(dry ? inL[i] : l[i]); out.push_back(dry ? inR[i] : r[i]); }
            for(const auto& m : s.midiOutput())
            {
                notesOut += m.size == 3 && (m.bytes[0] & 0xF0) == 0x90 && m.bytes[2] > 0;
                std::string message = std::to_string(at) + ":";
                for(size_t k = 0; k < m.size && k < 3; ++k) message += " " + std::to_string(m.bytes[k]);
                notesSent.push_back(message);
            }
        }
        return out;
    }
    double rms(const std::vector<float>& a) { double p = 0; for(const auto x : a) p += double(x) * x; return a.empty() ? 0 : std::sqrt(p / a.size()); }
    double difference(const std::vector<float>& a, const std::vector<float>& b)
    {
        double p = 0; const auto n = std::min(a.size(), b.size());
        for(size_t i = 0; i < n; ++i) p += std::pow(double(a[i]) - b[i], 2);
        return n ? std::sqrt(p / n) : 1;
    }
    bool finite(const std::vector<float>& a) { for(const auto x : a) if(!std::isfinite(x)) return false; return true; }
    bool isNoteEffect(Session& s)
    {
        const auto n = s.graphState().topology.nodes.at(0);
        return std::count(n.plugin.features.begin(), n.plugin.features.end(), "note-effect") || (n.noteInputs && n.noteOutputs && n.outputs.empty());
    }
    // A render's check: sound, or for a note effect the notes it sent on.
    void plays(const std::vector<float>& r, bool noteEffect, const std::string& what)
    {
        if(noteEffect) check(notesOut > 0, what + " (transforms notes): " + std::to_string(notesOut) + " note ons out");
        else if(content && finite(r) && rms(r) <= 1e-6) check(false, what + ": the content (state and assets) did not produce sound: rms " + std::to_string(rms(r)));
        else check(finite(r) && rms(r) > 1e-6, what + ": rms " + std::to_string(rms(r)));
    }
    // A MIDI output for a part's MIDI out to reach, so a note effect's notes can be seen.
    void midiOutput(Session& s) { Control::SessionStatus status; status.midiOutputs = {{MidiEndpoint::Kind::Usb, 1, "Check"}}; s.setHostStatus(status); }

    // JUCE's binary XML: "VC2!", the text's size with its terminator (32-bit little-endian), the text.
    bool setJuceAttribute(std::string& state, const std::string& name, const std::string& value)
    {
        if(state.size() < 8 || state.compare(0, 4, "VC2!") != 0) return false;
        std::string xml = state.substr(8);
        if(const auto end = xml.find('\0'); end != std::string::npos) xml.resize(end);
        const auto at = xml.find(" " + name + "=\"");
        if(at == std::string::npos) return false;
        const auto from = at + name.size() + 3, to = xml.find('"', from);
        xml.replace(from, to - from, value);
        const uint32_t size = uint32_t(xml.size() + 1);
        state = "VC2!" + std::string(reinterpret_cast<const char*>(&size), 4) + xml + '\0';
        return true;
    }
    // The sample item types as a library package declares them (core/control/types), so the samples install as any package's do.
    void sampleArchive(const fs::path& archive, const std::vector<std::pair<std::string, std::string>>& assets, const fs::path& stage)
    {
        fs::create_directories(stage / "Types");
        fs::copy(OSCAIRN_SAMPLE_TYPES_DIR, stage / "Types" / "org.oscairn.sample-types", fs::copy_options::recursive);
        Package p; p.id = "check-content"; p.name = "Check content"; p.kind = "library";
        for(const auto& [name, file] : assets)
        {
            const fs::path f = file;
            if(f.extension() != ".osp" && f.extension() != ".owf") throw std::runtime_error("--asset " + name + ": only samples (.osp) and waveforms (.owf) are supported, not " + f.filename().string());
            const auto entry = std::string(f.extension() == ".osp" ? "Samples/" : "Waveforms/") + f.filename().string();
            fs::create_directories((stage / entry).parent_path()); fs::copy_file(f, stage / entry);
            p.contents.push_back(entry);
        }
        writePackage(archive, p, stage);
    }
    // The plugin as a plugin package, as oscairn-sign plugin-package makes one (its license is a stand-in: only this check installs it).
    void pluginPackage(const fs::path& archive, const std::string& plugin, const std::string& id, const std::string& version, const fs::path& stage)
    {
        const fs::path build = plugin;
        const auto inside = fs::path("Plugins") / "clap" / pluginFolderName(id, version) / platform() / build.filename();
        fs::create_directories((stage / inside).parent_path());
        fs::copy(build, stage / inside, fs::copy_options::recursive);
        Package p; p.kind = "plugin"; p.id = id; p.name = id; p.license = "MIT";
        p.plugins.push_back({"clap", id, version, id, {{platform(), inside.generic_string(), bundleDigest(build), {}, 0, 0}}});
        writePackage(archive, p, stage);
    }
    // Opened without a stand-in: the plugin itself, not a silent placeholder.
    void opened(Session& s, const std::string& what)
    {
        std::string why;
        for(const auto& f : s.sessionStatus().failures) why += " " + f.name + ": " + f.reason;
        check(why.empty(), what + why);
    }
    std::vector<double> values(Session& s, NodeId node)
    {
        std::vector<double> out;
        for(const auto& p : s.parameters(node)) out.push_back(s.parameter(node, p.id));
        return out;
    }
    // A plugin's layout files (RFC 0048, "Layout files: a plugin's screen as data";
    // docs/layout-file.md, schema docs/layout-file.schema.json): versioned JSON files, one per screen
    // mode, in a Layouts/ folder beside its build, checked at install so a file can never crash the
    // host that draws it. Each *.json there must match the schema, name a rich view oscairn.ui draws
    // and a screen mode the RFC defines, and bind only parameters the plugin really declares (by
    // module path, oscairn.ui field and index); a problem is refused, naming the file, the JSON path
    // and the trouble. A plugin with no Layouts/ folder carries no layout and is not touched.
    void layoutCheck(Session& s, NodeId node, const fs::path& build)
    {
        const fs::path layouts = (fs::is_directory(build) ? build : build.parent_path()) / "Layouts";
        if(!fs::is_directory(layouts)) return; // no layout files in this plugin
        std::vector<std::string> files;
        for(const auto& e : fs::directory_iterator(layouts))
            if(e.is_regular_file() && e.path().extension() == ".json") files.push_back(e.path().string());
        std::sort(files.begin(), files.end());
        const auto parameters = s.parameters(node);
        for(const auto& file : files)
        {
            const std::string problem = layoutError(read(file), fs::path(file).filename().string(), parameters);
            check(problem.empty(), "layout " + file + (problem.empty() ? " is valid" : ": " + problem));
        }
    }
}

// Device B: the archive installed fresh, the plugin found in the store. The pathHint is made
// to miss (plugin, when it is here) so the store is what opens it. Returns its render.
std::vector<float> installAndOpen(const fs::path& archive, const fs::path& home, const std::string& plugin, bool synth, const std::vector<double>* savedValues)
{
    device(home);
    Session b(rate, block, {}, stereoIn);
    midiOutput(b);
    const auto installed = b.installArchive(archive.string(), false, {}, true); // the plugin under test is likely unsigned (RFC 0006)
    // An export names the package its plugin came from (RFC 0050, dependencies.packages); a fresh device says it lacks that
    // package, which it can install later. Anything else said is a problem.
    std::vector<std::string> said;
    for(const auto& n : installed.notes) if(n.find("needs the package") == std::string::npos) said.push_back(n);
    check(said.empty(), "installs with nothing to report" + (said.empty() ? std::string() : ": " + said[0]));
    Control::LibraryQuery q; q.kind = "performance";
    const auto item = b.libraryQuery(q).items.at(0);
    if(!plugin.empty())
    {
        const auto doc = fs::path(item.path) / "performance.json";
        auto text = read(doc);
        for(auto at = text.find(plugin); at != std::string::npos; at = text.find(plugin)) text.replace(at, plugin.size(), "/nowhere/plugin.clap");
        write(doc, text);
        b.libraryRescan();
    }
    b.loadPerformanceFromLibrary(item.id);
    const auto node = b.graphState().topology.nodes.at(0);
    check(b.sessionStatus().failures.empty() && node.plugin.path.rfind((home / "Plugins").string(), 0) == 0, "opens from the plugin store: " + node.plugin.path);
    if(savedValues) check(values(b, node.id) == *savedValues, "every parameter as saved");
    const bool noteEffect = isNoteEffect(b);
    const auto there = render(b, synth || noteEffect);
    plays(there, noteEffect, "plays there");
    const auto store = b.installedPlugins();
    // The Sound a --sound opened from is an item of the export too: it uses the plugin as the Performance does.
    // This plugin's entry (a bundle may hold others, each listed): the open Performance plays it, the export's items use it.
    const auto entry = std::find_if(store.begin(), store.end(), [&](const auto& p) { return p.id == node.plugin.id && p.version == node.plugin.version; });
    check(entry != store.end() && entry->open && entry->usedBy.size() == (inSound ? 2u : 1u), "the store says the open Performance plays it" +
          (entry == store.end() ? " (not listed among " + std::to_string(store.size()) + ")" : std::string(entry->open ? "" : " (not open)") + " (used by " + std::to_string(entry->usedBy.size()) + ")"));
    std::string platforms;
    for(const auto& s : entry == store.end() ? std::vector<std::string>{} : entry->platforms) platforms += " " + s;
    std::printf("builds in the store:%s\n", platforms.c_str());
    return there;
}

// --state-from (RFC 0043): each test state played and saved with the old build, moved to the new one, played again.
void stateFrom(const std::string& plugin, const std::string& id, bool synth, const std::string& oldBuild, const std::string& oldVersion,
               const std::vector<std::pair<uint32_t, double>>& params, bool soundChanges, const fs::path& stateFile,
               const std::vector<std::pair<std::string, std::string>>& assets, const std::vector<fs::path>& libraries, const std::string& sound)
{
    state_files::TemporaryDirectory temp;
    const auto versionOf = [&](const std::string& build) {
        device(temp.path / "probe");
        Session probe(rate, block, {}, stereoIn);
        probe.add("plugin", build, id);
        return probe.graphState().topology.nodes.at(0).plugin.version;
    };
    const auto version = versionOf(plugin), own = versionOf(oldBuild);
    // A package that bundles several plugins has its own version, which is not each plugin's: the check goes by the plugin's.
    if(own != oldVersion) { check(false, "give the plugin's own version, not the package's: " + id + " is " + own + " in that archive, not " + oldVersion); return; }
    device(temp.path / "s");
    // Both builds into the store, as plugin packages install them: a move takes builds from there.
    pluginPackage(temp.path / "old.olib", oldBuild, id, oldVersion, temp.path / "old.stage");
    pluginPackage(temp.path / "new.olib", plugin, id, version, temp.path / "new.stage");
    {
        Session store(rate, block, {}, stereoIn);
        check(store.installArchive((temp.path / "old.olib").string(), false, {}, true).notes.empty() && store.installArchive((temp.path / "new.olib").string(), false, {}, true).notes.empty(),
              "both builds install");
        // What a device would have beside both builds: the samples, the libraries (locked, their items keeping their IDs), as --asset and --library give them.
        if(!assets.empty())
        {
            sampleArchive(temp.path / "content.olib", assets, temp.path / "content.stage");
            check(store.installArchive((temp.path / "content.olib").string(), false, {}, true).notes.empty(), "the assets install as a sample package does: " + std::to_string(assets.size()) + " files");
        }
        for(const auto& library : libraries)
        {
            const auto done = store.installArchive(library.string(), true, {}, true);
            check(done.notes.empty(), "the library installs: " + library.filename().string() + (done.notes.empty() ? std::string() : " " + done.notes[0]));
        }
    }
    check(assets::older(oldVersion, version), "version " + version + " is newer than " + oldVersion);
    const auto stored = temp.path / "s" / "Plugins" / "clap" / pluginFolderName(id, oldVersion) / platform() / fs::path(oldBuild).filename();
    // With --state, --asset, --library or --sound the test state is that content (the defaults of a sampler are silent); --param edits it.
    const bool given = !stateFile.empty() || !assets.empty() || !libraries.empty() || !sound.empty();
    std::vector<std::pair<std::string, std::vector<std::pair<uint32_t, double>>>> states{{given ? "the given state" : "the defaults", {}}};
    if(!params.empty()) states.push_back({given ? "the given state with every --param" : "with every --param", params});
    for(const auto& [what, set] : states)
    {
        Session s(rate, block, {}, stereoIn); // a Performance of its own for each state
        midiOutput(s);
        // --sound: the part the library makes from that Sound, with the plugin version it names (both are in the store).
        NodeId node = sound.empty() ? s.add("plugin", stored.string(), id) : 0;
        uint32_t part = sound.empty() ? 0 : s.partFromSound(sound);
        if(!sound.empty()) node = s.graphState().topology.nodes.at(0).id;
        // A note effect makes no sound: the notes it sends are compared instead, through its part's MIDI out.
        const bool noteEffect = isNoteEffect(s), notes = synth || noteEffect;
        if(sound.empty())
        {
            part = s.addPart("Part", notes ? PartInput{} : PartInput{PartInput::Kind::Audio, 0});
            s.insertIntoPart(part, 0, node);
        }
        if(noteEffect) s.setPartMidiOut(part, {{{DeviceRule::Kind::All}}, 0});
        s.commit();
        if(!stateFile.empty())
        {
            // The state put in the saved Performance's snapshot and opened, the path a saved sound's state takes to the plugin.
            const auto stateItem = s.savePerformanceToLibrary(what + " state", true);
            int replaced = 0;
            for(const auto& entry : s.libraryQuery({}).items)
                if(entry.id == stateItem)
                    for(const auto& f : fs::recursive_directory_iterator(fs::path(entry.path) / "nodes"))
                        if(f.is_regular_file() && f.path().filename() == "state.clap") { write(f.path(), read(stateFile)); ++replaced; }
            check(replaced > 0, what + ": the plugin saves a state, replaced by " + stateFile.filename().string());
            s.libraryRescan();
            s.loadPerformanceFromLibrary(stateItem);
            opened(s, what + ": opens with that state");
            node = s.graphState().topology.nodes.at(0).id;
        }
        for(const auto& [param, value] : set) check(s.setParameter(node, param, value), what + ": parameter " + std::to_string(param) + " set");
        render(s, synth); // edits reach the plugin at service(), which a render does
        const auto item = s.savePerformanceToLibrary(what, true);
        s.loadPerformanceFromLibrary(item);
        const auto before = render(s, notes);
        const auto notesBefore = notesSent;
        // A pass must mean something: the old build plays the test state (sound, or notes for a note effect).
        constexpr double floor = 1e-4; // -80 dB
        if(noteEffect ? notesBefore.empty() : !(finite(before) && rms(before) > floor)) { check(false, what + ": the test state is silent in " + oldVersion + ", so it proves nothing"); continue; }
        // Moved by a session where it is not the open Performance, as a library move of the open one is refused.
        Control::VersionJob done;
        {
            Session mover(rate, block, {}, stereoIn);
            auto job = mover.moveVersions({"clap", id, oldVersion}, version, {item}, true);
            for(int i = 0; i < 6000 && (done = mover.versionJob(job)).state == "running"; ++i) std::this_thread::sleep_for(std::chrono::milliseconds(20));
        }
        s.libraryRescan();
        const auto moved = std::find_if(done.items.begin(), done.items.end(), [&](const auto& i) { return i.id == item; });
        if(moved == done.items.end() || moved->status != "moved") { check(false, what + ": moves to " + version + ": " + (moved == done.items.end() ? done.state : moved->status + " " + moved->reason)); continue; }
        s.loadPerformanceFromLibrary(item);
        opened(s, what + ": the moved Performance opens with " + version);
        // A parameter only the new version has is not a change the promise forbids while it sits at its default here and the render
        // (or the notes) is the same, which is checked below: it is a note. A dropped one, or a value that moved, fails.
        bool addedOnly = true;
        for(const auto& c : moved->changes)
        {
            const auto info = c.after && !c.before ? s.parameters(s.graphState().topology.nodes.at(0).id) : std::vector<Control::ParamInfo>{};
            const auto at = std::find_if(info.begin(), info.end(), [&](const auto& p) { return p.id == c.param; });
            if(at != info.end() && std::abs(*c.after - at->defaultValue) < 1e-9) { std::printf("note: %s: new parameter %u (%s) at its default (%g)\n", what.c_str(), c.param, c.name.c_str(), at->defaultValue); continue; }
            addedOnly = false;
            check(false, what + ": parameter " + std::to_string(c.param) + " (" + c.name + ") reads " + (c.after ? std::to_string(*c.after) : "nothing (gone)") + " in " + version +
                             ", " + (c.before ? std::to_string(*c.before) : "nothing (new)") + " in " + oldVersion + (c.after && !c.before ? " (new, and not at its default)" : ""));
        }
        if(addedOnly) check(true, what + ": opens in " + version + " with every parameter as " + oldVersion + " reads it");
        // The old render came after a first one on the same instance (the parameters set above), so a plugin whose sound runs on
        // (a random source, an LFO phase) is compared from the same point: this one is played once first, the same as that.
        render(s, synth);
        const auto after = render(s, notes);
        if(noteEffect)
        {
            std::printf("%s: %zu MIDI messages out before, %zu after\n", what.c_str(), notesBefore.size(), notesSent.size());
            if(soundChanges && notesSent != notesBefore) { check(!notesSent.empty(), what + ": sends notes in " + version); std::printf("  reported, not a failure: the release says what sounds different\n"); }
            else check(notesSent == notesBefore, what + ": sends the same notes as " + oldVersion);
            continue;
        }
        const double level = rms(before), off = difference(before, after);
        const double db = off == 0 ? -std::numeric_limits<double>::infinity() : 20 * std::log10(off / std::max(level, 1e-12));
        std::printf("%s: render differs by %.1f dB below the old render (rms %g, difference %g)\n", what.c_str(), db, level, off);
        if(soundChanges) { check(finite(after) && rms(after) > floor, what + ": the moved state sounds in " + version + ": rms " + std::to_string(rms(after))); std::printf("  reported, not a failure: the release says what sounds different\n"); }
        else check(db <= -60, what + ": renders the same as " + oldVersion + " within -60 dB");
    }
}

int main(int argc, char** argv)
{
    if(argc == 4 && std::string(argv[1]) == "--install")
    {
        try { state_files::TemporaryDirectory temp; installAndOpen(fs::absolute(argv[2]), temp.path / "b", {}, std::string(argv[3]) == "synth", nullptr); }
        catch(const std::exception& e) { check(false, e.what()); }
        std::printf("%s\n", failures ? "FAILED" : "PASSED");
        return failures ? 1 : 0;
    }
    if(argc < 4) { std::fprintf(stderr, "usage: %s PLUGIN ID synth|effect [--param ID=VALUE] [--juce-state NAME=VALUE] [--add-build PLATFORM=PATH] [--keep-archive FILE] [--state FILE] [--asset NAME=FILE] [--library FILE] [--sound ITEM]\n       %s PLUGIN ID synth|effect --state-from OLD-BUILD OLD-VERSION [--param ID=VALUE] [--sound-changes]\n       %s --install FILE synth|effect\n", argv[0], argv[0], argv[0]); return 2; }
    const std::string plugin = fs::absolute(argv[1]).string(), id = argv[2];
    bool synth = std::string(argv[3]) == "synth";
    const bool lv2 = fs::path(plugin).extension() == ".lv2";
    std::vector<std::pair<uint32_t, double>> params;
    std::vector<std::pair<std::string, std::string>> juce, builds, assets;
    std::vector<fs::path> libraries;
    std::string sound;
    fs::path keep, stateFile;
    // --state-from takes two values and --sound-changes none; the rest are pairs.
    std::vector<std::string> args(argv + 4, argv + argc);
    std::string oldBuild, oldVersion;
    bool soundChanges = false;
    for(size_t i = 0; i < args.size();)
        if(args[i] == "--state-from" && i + 2 < args.size()) { oldBuild = fs::absolute(args[i + 1]).string(); oldVersion = args[i + 2]; args.erase(args.begin() + long(i), args.begin() + long(i) + 3); }
        else if(args[i] == "--sound-changes") { soundChanges = true; args.erase(args.begin() + long(i)); }
        else i += 2;
    for(size_t i = 0; i + 1 < args.size(); i += 2)
    {
        const std::string option = args[i], value = args[i + 1];
        if(option == "--keep-archive") { keep = fs::absolute(value); continue; }
        if(option == "--library") { libraries.push_back(fs::absolute(value)); continue; }
        if(option == "--sound") { sound = value; inSound = true; continue; }
        if(option == "--state") { stateFile = fs::absolute(value); continue; }
        const auto eq = value.find('=');
        if(eq == std::string::npos) { std::fprintf(stderr, "%s needs NAME=VALUE\n", option.c_str()); return 2; }
        if(option == "--param") params.push_back({uint32_t(std::stoul(value.substr(0, eq))), std::stod(value.substr(eq + 1))});
        else if(option == "--juce-state") juce.push_back({value.substr(0, eq), value.substr(eq + 1)});
        else if(option == "--asset") assets.push_back({value.substr(0, eq), fs::absolute(value.substr(eq + 1)).string()});
        else if(option == "--add-build") builds.push_back({value.substr(0, eq), fs::absolute(value.substr(eq + 1)).string()});
        else { std::fprintf(stderr, "unknown option %s\n", option.c_str()); return 2; }
    }
    if(!oldBuild.empty())
    {
        try { stateFrom(plugin, id, synth, oldBuild, oldVersion, params, soundChanges, stateFile, assets, libraries, sound); }
        catch(const std::exception& e) { check(false, e.what()); }
        std::printf("%s\n", failures ? "FAILED" : "PASSED");
        return failures ? 1 : 0;
    }
    content = !stateFile.empty() || !assets.empty() || !libraries.empty() || !sound.empty();
    try
    {
        // Libraries from outside the system and the bundle are not on a device (docs/library-archive.md).
        std::vector<std::string> checked{plugin};
        for(const auto& build : builds) checked.push_back(build.second);
        for(const auto& path : checked)
        {
            std::string list;
            for(const auto& problem : outsideLibraries(path)) list += "\n  " + problem;
            check(list.empty(), "loads only the system's libraries and its own bundle: " + path + list);
        }
        state_files::TemporaryDirectory temp;
        const auto archive = temp.path / "Check.olib";
        std::vector<float> saved;
        std::vector<double> savedValues;
        std::string performance, stored; // stored: the plugin's path as the host saves it (resolved, not as typed)
        bool noteEffect = false;
        // Device A: played in a part, saved, opened again, exported.
        {
            // --sound: its plugin is found as a user's is, in the plugin store, so the plugin is installed first as a package.
            fs::path pluginArchive;
            if(!sound.empty())
            {
                device(temp.path / "probe");
                Session probe(rate, block, {}, stereoIn);
                probe.add("plugin", plugin, id);
                pluginArchive = temp.path / "plugin.olib";
                pluginPackage(pluginArchive, plugin, id, probe.graphState().topology.nodes.at(0).plugin.version, temp.path / "plugin.stage");
            }
            device(temp.path / "a");
            Session a(rate, block, {}, stereoIn);
            a.setBudget({64, 0}); // measured as it plays (RFC 0025), never refused: 64 blocks' time
            midiOutput(a);
            if(!assets.empty())
            {
                const auto made = temp.path / "content.olib";
                sampleArchive(made, assets, temp.path / "content.stage");
                const auto done = a.installArchive(made.string(), false, {}, true);
                check(done.notes.empty(), "the assets install as a sample package does: " + std::to_string(assets.size()) + " files");
            }
            if(!pluginArchive.empty())
            {
                const auto done = a.installArchive(pluginArchive.string(), false, {}, true);
                check(done.notes.empty(), "the plugin installs in the store as a package");
            }
            for(const auto& library : libraries)
            {
                const auto done = a.installArchive(library.string(), true, {}, true); // as a locked library, its items keeping their IDs
                check(done.notes.empty(), "the library installs: " + library.filename().string() + (done.notes.empty() ? std::string() : " " + done.notes[0]));
            }
            NodeId node = 0;
            if(sound.empty())
            {
                node = a.add("plugin", plugin, id);
                stored = a.graphState().topology.nodes.at(0).plugin.path;
                noteEffect = isNoteEffect(a);
                if(noteEffect) { synth = true; std::printf("a note effect: checked for the notes it sends, not sound\n"); }
            }
            // --sound: the part the library makes from that Sound, as opening it from the library does.
            const auto part = sound.empty() ? a.addPart("Part", synth ? PartInput{} : PartInput{PartInput::Kind::Audio, 0}) : a.partFromSound(sound);
            if(sound.empty()) a.insertIntoPart(part, 0, node);
            else
            {
                node = a.graphState().topology.nodes.at(0).id;
                stored = a.graphState().topology.nodes.at(0).plugin.path;
            }
            if(noteEffect) a.setPartMidiOut(part, {{{DeviceRule::Kind::All}}, 0});
            a.commit();
            check(a.sessionStatus().failures.empty(), "loads in a part");
            layoutCheck(a, node, fs::path(plugin)); // its Layouts/ files, checked at install (RFC 0048)
            if(!stateFile.empty())
            {
                // The state, put in the saved Performance's snapshot and opened: the path a saved sound's state takes to the plugin.
                const auto stateItem = a.savePerformanceToLibrary("Check");
                const auto item = fs::path(a.libraryQuery({}).items.front().path);
                int replaced = 0;
                // Each snapshot of the node (nodes/<key>/<stamp>/state/state.clap) holds the state as the plugin saved it.
                for(const auto& f : fs::recursive_directory_iterator(item / "nodes"))
                    if(f.is_regular_file() && f.path().filename() == "state.clap") { write(f.path(), read(stateFile)); ++replaced; }
                check(replaced > 0, "the plugin saves a state, replaced by " + stateFile.filename().string());
                a.libraryRescan();
                a.loadPerformanceFromLibrary(stateItem);
                opened(a, "opens with that state");
                node = a.graphState().topology.nodes.at(0).id;
            }
            const auto first = render(a, synth);
            const auto firstNotes = notesSent;
            plays(first, noteEffect, "plays");
            // RFC 0025 step 5: what it cost here, for its plugin package's estimate on this platform.
            const auto cost = a.estimate();
            check(cost.plugins.size() == 1 && cost.plugins[0].measured, "measured while it played");
            if(!cost.plugins.empty())
                std::printf("estimate (%u frames at %u Hz): oscairn-sign plugin-package --estimate %s %.4g %llu\n", block, rate, platform().c_str(), cost.plugins[0].cpu,
                            static_cast<unsigned long long>(cost.plugins[0].memory));
            if(!synth) check(difference(first, render(a, synth, true)) > 1e-6, "changes the signal");
            for(const auto& [param, value] : params) check(a.setParameter(node, param, value), "parameter " + std::to_string(param) + " set");
            // Edits reach the plugin at service(), which a render does: so they are in what is saved.
            // A note effect's edit changes the notes it sends, not a sound.
            if(!params.empty()) { const auto edited = render(a, synth); check(noteEffect ? notesSent != firstNotes : difference(first, edited) > 1e-6, noteEffect ? "the edit changes the notes it sends" : "the edit changes the sound"); }
            performance = a.savePerformanceToLibrary("Check");
            if(!juce.empty())
            {
                // The state as a program would leave it, written into the saved Performance and opened.
                const auto item = fs::path(a.libraryQuery({}).items.front().path);
                bool found = false;
                for(const auto& f : fs::recursive_directory_iterator(item / "nodes"))
                {
                    if(!f.is_regular_file()) continue;
                    auto state = read(f.path());
                    if(state.compare(0, 4, "VC2!") != 0) continue;
                    found = true;
                    for(const auto& [name, value] : juce) check(setJuceAttribute(state, name, value), "state " + name + "=" + value);
                    write(f.path(), state);
                }
                check(found, "a JUCE state in the saved Performance");
                a.libraryRescan();
                a.loadPerformanceFromLibrary(performance);
                opened(a, "opens with that state");
                const auto loaded = a.graphState().topology.nodes.at(0).id;
                const auto chosen = render(a, synth);
                check(finite(chosen) && difference(first, chosen) > 1e-6, "the state changes the sound: rms " + std::to_string(rms(chosen)));
                for(const auto& [param, value] : params) a.setParameter(loaded, param, value);
                if(!params.empty()) check(difference(chosen, render(a, synth)) > 1e-6, "the edit changes the sound");
                performance = a.savePerformanceToLibrary("Check");
            }
            a.loadPerformanceFromLibrary(performance);
            opened(a, "opens as saved");
            const auto once = a.graphState().topology.nodes.at(0).id;
            saved = render(a, synth);
            savedValues = values(a, once);
            plays(saved, noteEffect, "plays as saved");
            for(const auto& [param, value] : params) check(std::abs(a.parameter(once, param) - value) < 1e-6, "parameter " + std::to_string(param) + " as edited");
            a.loadPerformanceFromLibrary(performance);
            const auto again = render(a, synth);
            check(values(a, a.graphState().topology.nodes.at(0).id) == savedValues, "opened again, every parameter as saved");
            std::printf("reopened render differs by rms %g (0: identical)\n", difference(saved, again));
            // Every parameter matched, so what differs is state the plugin keeps but doesn't save.
            if(difference(saved, again) > 0) std::printf("  not a failure: state that isn't saved (an LFO's or rotor's phase, a delay line, randomness) makes reopened renders differ\n");
            for(const auto& [platform, path] : builds) a.addPluginBuild("clap", id, a.graphState().topology.nodes.at(0).plugin.version, platform, path);
            const auto notes = a.exportPerformance(archive.string());
            if(lv2)
            {
                check(notes.size() == 1, "exported, saying the LV2 plugin was left out: " + (notes.empty() ? std::string() : notes[0]));
                std::printf("%s\n", failures ? "FAILED" : "PASSED");
                return failures ? 1 : 0;
            }
            check(notes.empty(), "exported with nothing left out");
            const auto packed = readPackage(archive, {});
            check(packed.plugins.size() == 1 && packed.plugins[0].builds.size() == 1 + builds.size(), "the archive carries the plugin's builds: " + std::to_string(packed.plugins.empty() ? 0 : packed.plugins[0].builds.size()));
            if(!keep.empty()) fs::copy_file(archive, keep, fs::copy_options::overwrite_existing);
        }
        const auto there = installAndOpen(archive, temp.path / "b", stored, synth, &savedValues);
        std::printf("render there differs by rms %g (0: identical)\n", difference(saved, there));
    }
    catch(const std::exception& e) { check(false, e.what()); }
    std::printf("%s\n", failures ? "FAILED" : "PASSED");
    return failures ? 1 : 0;
}
