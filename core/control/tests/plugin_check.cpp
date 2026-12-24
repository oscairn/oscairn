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
// Rendering is told clap.render offline when the plugin offers that extension without a hard real-time requirement (the check
// renders faster than real time, so a plugin that streams from disk waits for its data); the output says which mode it used.
// A read-only parameter is an output, not a saved setting: it is left out of the parameter comparisons and listed in the report.
// An effect's side inputs (every audio input port but the main one) are fed a second signal, wired in the Performance as Part
// Edit's Sidechain does, so an effect that needs one to sound (a vocoder's modulator) is checked with it; the output names them.
// A note effect (CLAP feature note-effect, or notes in and out with no audio output) makes no
// sound: it is played notes, as a synth is, and checked for notes out instead, through its part's MIDI out.
#include "oscairn/session.h"
#include "oscairn/package.h"
#include "oscairn/assets.h"
#include "oscairn/layout.h"
#include "oscairn/plugin_host.h"
#include "JsonInput.h"
#include "build_paths.h"
#include "sheredom/json.h"
#include "library_package4.h"
#include "../../plugin-host/src/StateFiles.h"
#include <algorithm>
#include <cmath>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <fstream>
#include <sstream>
#include <set>
#include <thread>
#include <limits>
#include <memory>
#include <chrono>
#ifdef _WIN32
#define NOMINMAX
#include <windows.h>
#else
#include <dlfcn.h>
#include <poll.h>
#include <cerrno>
#ifdef __APPLE__
#include <libproc.h>
#endif
#include <signal.h>
#include <sys/resource.h>
#include <sys/wait.h>
#include <unistd.h>
#endif
#include <clap/clap.h>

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
    const AudioLayout stereoIn{{{0, "In", 2, 0}, {1, "Sidechain", 2, 0}}, {{0, "Main", 2, 0}}};
    uint32_t notesOut = 0; // note ons the last render's parts sent to MIDI out
    std::vector<std::string> notesSent; // every MIDI message the last render's parts sent out, with its block: a note effect's output

    // Two seconds: notes at .1 to .6 s and .8 to 1.1 s for a synth; for an effect a two-tone
    // signal that drops at .6 s and stops at 1.2 s, and for its side inputs (wireSidechains) a 110 Hz
    // sawtooth, rich in harmonics, as loud and as long. Interleaved stereo.
    std::vector<float> render(Session& s, bool synth, bool dry = false)
    {
        std::vector<float> inL(block), inR(block), side(block), l(block), r(block), out;
        const float* in[4]{inL.data(), inR.data(), side.data(), side.data()};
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
                side[i] = t < 1.2 ? float((2 * std::fmod(110 * t, 1.) - 1) * (t < .6 ? .3 : .075)) : 0.f;
            }
            s.service();
            if(!s.process(synth ? nullptr : in, synth ? 0 : 4, o, 2, block, events)) { check(false, "render"); return out; }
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
    // An effect's side inputs (every audio input but its main one) fed the check's sidechain signal by wires, as Part Edit's
    // Sidechain makes them: a vocoder or a ducker at 100% wet is silent, or does nothing, without one (#830). Saved with the part.
    void wireSidechains(Session& s, NodeId node)
    {
        for(const auto& n : s.graphState().topology.nodes)
        {
            if(n.id != node) continue;
            const auto main = std::find_if(n.inputs.begin(), n.inputs.end(), [](const auto& p) { return p.flags & CLAP_AUDIO_PORT_IS_MAIN; });
            const size_t skip = main == n.inputs.end() ? 0 : size_t(main - n.inputs.begin());
            for(size_t i = 0; i < n.inputs.size(); ++i)
            {
                const auto& port = n.inputs[i];
                if(i == skip || !port.channels) continue;
                Wire w; w.from = graphInput; w.to = node; w.fromPort = 1; w.toPort = port.id;
                for(uint32_t c = 0; c < port.channels; ++c) w.channels.emplace_back(c % 2, c);
                s.connectPorts(w);
                std::printf("side input %u (%s): fed a 110 Hz sawtooth\n", port.id, port.name.c_str());
            }
        }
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
            const auto entry = std::string(f.extension() == ".osp" ? "Items/org.oscairn.sample-types.sample/" : "Items/org.oscairn.sample-types.waveform/") + f.filename().string();
            fs::create_directories((stage / entry).parent_path()); fs::copy_file(f, stage / entry);
        }
        test::writeLibrary4(archive, p, stage);
    }
    // The plugin as a plugin package, as oscairn-sign plugin-package makes one (its license is a stand-in: only this check installs it).
    void pluginPackage(const fs::path& archive, const std::string& plugin, const std::string& id, const std::string& version, const fs::path& stage)
    {
        // Format 4 (RFC 0050): one build part for this platform, the bundle at the top of its folder.
        const fs::path build = plugin;
        fs::create_directories(stage);
        fs::copy(build, stage / build.filename(), fs::copy_options::recursive);
        using test::jsonText;
        const auto plugin4 = "{\"format\":\"clap\",\"id\":" + jsonText(id) + ",\"version\":" + jsonText(version);
        writePackage4(archive, "{\"format\":\"oscairn.package\",\"version\":4,\"id\":" + jsonText(id) + ",\"name\":" + jsonText(id) + ",\"release\":" + jsonText(version) +
                      ",\"license\":\"MIT\",\"plugins\":[" + plugin4 + ",\"name\":" + jsonText(id) + "}],\"parts\":[{\"kind\":\"build\",\"role\":\"required\",\"platform\":" + jsonText(platform()) +
                      ",\"license\":\"MIT\",\"listing\":{\"sha256\":\"" + std::string(63, '0') + "1\",\"size\":1},\"installed\":1,\"builds\":[" + plugin4 + ",\"path\":" +
                      jsonText(build.filename().generic_string()) + ",\"sha256\":" + jsonText(bundleDigest(build)) + ",\"signatures\":[]}]}]}", {stage});
    }
    // Opened without a stand-in: the plugin itself, not a silent placeholder.
    void opened(Session& s, const std::string& what)
    {
        std::string why;
        for(const auto& f : s.sessionStatus().failures) why += " " + f.name + ": " + f.reason;
        check(why.empty(), what + why);
    }
    // The settings a Performance saves. A read-only parameter is an output (a meter, a count of late reads), not a setting: it is
    // left out of every comparison and listed by outputs().
    std::vector<double> values(Session& s, NodeId node)
    {
        std::vector<double> out;
        for(const auto& p : s.parameters(node)) if(!(p.flags & CLAP_PARAM_IS_READONLY)) out.push_back(s.parameter(node, p.id));
        return out;
    }
    void outputs(Session& s, NodeId node, const std::string& when)
    {
        for(const auto& p : s.parameters(node)) if(p.flags & CLAP_PARAM_IS_READONLY) std::printf("read-only parameter %u (%s) %s: %g (an output, not compared)\n", p.id, p.name.c_str(), when.c_str(), s.parameter(node, p.id));
    }
    // clap.render (RFC 0006's check renders faster than real time): when the plugin offers it and has no hard real-time requirement,
    // every Session of the check tells it offline, so a plugin that waits for its streams does (the host sets the mode, as it does for
    // any offline render). Asked of an instance of the plugin made here, as the host does; otherwise the check renders as it always has.
    ProcessingMode mode = ProcessingMode::Realtime;
    std::vector<std::string> bundleIds; // every plugin id the bundle's factory lists (chooseMode), for its Layouts/ folders
    void chooseMode(const std::string& plugin, const std::string& id)
    {
        std::string why = "no clap.render extension";
        fs::path file = plugin;
        if(fs::is_directory(file))
            for(const auto& e : fs::recursive_directory_iterator(file)) if(e.is_regular_file() && e.path().parent_path().filename() == "MacOS") { file = e.path(); break; }
        const auto* entry = [&]() -> const clap_plugin_entry_t* {
#ifdef _WIN32
            HMODULE lib = LoadLibraryW(file.wstring().c_str());
            return lib ? reinterpret_cast<const clap_plugin_entry_t*>(GetProcAddress(lib, "clap_entry")) : nullptr;
#else
            void* lib = dlopen(file.c_str(), RTLD_NOW | RTLD_LOCAL);
            return lib ? static_cast<const clap_plugin_entry_t*>(dlsym(lib, "clap_entry")) : nullptr;
#endif
        }(); // stays loaded: the Sessions load it again
        if(entry && entry->init(plugin.c_str()))
        {
            const auto* ids = static_cast<const clap_plugin_factory_t*>(entry->get_factory(CLAP_PLUGIN_FACTORY_ID));
            for(uint32_t k = 0; ids && k < ids->get_plugin_count(ids); ++k)
                if(const auto* d = ids->get_plugin_descriptor(ids, k); d && d->id) bundleIds.push_back(d->id);
            static const clap_host_t host{CLAP_VERSION, nullptr, "oscairn-plugin-check", "Oscairn", "", "1", [](const clap_host_t*, const char*) -> const void* { return nullptr; }, [](const clap_host_t*) {}, [](const clap_host_t*) {}, [](const clap_host_t*) {}};
            const auto* factory = static_cast<const clap_plugin_factory_t*>(entry->get_factory(CLAP_PLUGIN_FACTORY_ID));
            if(const auto* p = factory ? factory->create_plugin(factory, &host, id.c_str()) : nullptr)
            {
                if(p->init(p))
                    if(const auto* render = static_cast<const clap_plugin_render_t*>(p->get_extension(p, CLAP_EXT_RENDER)); render && render->set)
                    {
                        const bool hard = render->has_hard_realtime_requirement && render->has_hard_realtime_requirement(p);
                        if(hard) why = "clap.render says it has a hard real-time requirement"; else { mode = ProcessingMode::Offline; why.clear(); }
                    }
                p->destroy(p);
            }
            entry->deinit();
        }
        if(why.empty()) std::printf("render mode: clap.render offline (the plugin offers clap.render with no hard real-time requirement)\n");
        else std::printf("render mode: real time, as before (%s)\n", why.c_str());
    }
    // The widget checker: oscairn-ui built with widgets (RFC 0051), OSCAIRN_WIDGET_CHECK or the one this build made.
    fs::path widgetChecker()
    {
        if(const char* env = std::getenv("OSCAIRN_WIDGET_CHECK"); env && *env) return env;
#ifdef OSCAIRN_UI_BINARY
        if(fs::is_regular_file(OSCAIRN_UI_BINARY)) return OSCAIRN_UI_BINARY;
#endif
        return {};
    }
    // A layout's widgets (RFC 0051 step 5, #625), checked by the Rust widget checker (oscairn-ui --check-widgets: the
    // runtime's own loader, audit and limits) in a child process: 5 s for each widget file in the folder, at most 256 MiB
    // of memory, its stderr kept for the report. Its lines are this check's: ok, FAIL or warning.
    void widgetCheck(const fs::path& layout)
    {
        const std::string name = layout.filename().string();
        const fs::path ui = widgetChecker();
        if(ui.empty()) { std::printf("warning: widgets of %s not checked: no oscairn-ui built with widgets (set OSCAIRN_WIDGET_CHECK to one)\n", name.c_str()); return; }
        std::size_t files = 0;
        std::error_code e;
        for(fs::recursive_directory_iterator it(layout.parent_path() / "widgets", e), end; !e && it != end; it.increment(e))
            if(it->path().extension() == ".slint") ++files;
        const int seconds = 5 * int(std::max<std::size_t>(1, std::min<std::size_t>(files, 32)));
        std::string said, errors, how; // how: the way it ended, when not by an exit of its own
        bool late = false, big = false;
        int code = 0;
#ifdef _WIN32
        // Its output goes to files, which never fill and stop it as a pipe nobody reads would. It limits its own memory
        // (ui/src/widgets.rs `limit_memory`).
        const fs::path kept[2] = {fs::temp_directory_path() / ("oscairn-widget-check-" + std::to_string(GetCurrentProcessId()) + ".out"),
                                  fs::temp_directory_path() / ("oscairn-widget-check-" + std::to_string(GetCurrentProcessId()) + ".err")};
        SECURITY_ATTRIBUTES inherited{sizeof(SECURITY_ATTRIBUTES), nullptr, TRUE};
        HANDLE to[2];
        for(int i = 0; i < 2; ++i) to[i] = CreateFileW(kept[i].c_str(), GENERIC_WRITE, FILE_SHARE_READ, &inherited, CREATE_ALWAYS, FILE_ATTRIBUTE_TEMPORARY, nullptr);
        STARTUPINFOW start{};
        start.cb = sizeof start;
        start.dwFlags = STARTF_USESTDHANDLES;
        start.hStdOutput = to[0];
        start.hStdError = to[1];
        PROCESS_INFORMATION child{};
        std::wstring command = L"\"" + ui.wstring() + L"\" --check-widgets \"" + layout.wstring() + L"\"";
        const bool started = to[0] != INVALID_HANDLE_VALUE && to[1] != INVALID_HANDLE_VALUE
            && CreateProcessW(ui.c_str(), command.data(), nullptr, nullptr, TRUE, CREATE_NO_WINDOW, nullptr, nullptr, &start, &child);
        const DWORD error = started ? 0 : GetLastError();
        for(const HANDLE h : to) if(h != INVALID_HANDLE_VALUE) CloseHandle(h);
        if(started)
        {
            late = WaitForSingleObject(child.hProcess, DWORD(seconds) * 1000) != WAIT_OBJECT_0;
            if(late) { TerminateProcess(child.hProcess, 1); WaitForSingleObject(child.hProcess, INFINITE); }
            DWORD status = 0;
            GetExitCodeProcess(child.hProcess, &status);
            code = int(status);
            CloseHandle(child.hThread);
            CloseHandle(child.hProcess);
        }
        for(int i = 0; i < 2; ++i)
        {
            std::ifstream in(kept[i], std::ios::binary);
            std::string text(1u << 20, '\0'); // at most 1 MiB of each, as from the pipes
            in.read(text.data(), std::streamsize(text.size()));
            text.resize(std::size_t(in.gcount()));
            std::erase(text, '\r');
            (i == 0 ? said : errors) = std::move(text);
            in.close();
            std::error_code gone;
            fs::remove(kept[i], gone);
        }
        if(!started) { check(false, "widgets of " + name + ": the widget check could not start (error " + std::to_string(error) + ")"); return; }
#else
        int out[2], err[2];
        if(pipe(out) != 0 || pipe(err) != 0) { check(false, "widgets of " + name + ": no pipe for the widget check"); return; }
        const pid_t pid = fork();
        if(pid == 0)
        {
            dup2(out[1], 1);
            dup2(err[1], 2);
            close(out[0]); close(out[1]); close(err[0]); close(err[1]);
#ifdef __linux__
            const rlimit limit{256u << 20, 256u << 20};
            setrlimit(RLIMIT_DATA, &limit);
#endif
            execl(ui.c_str(), ui.c_str(), "--check-widgets", layout.c_str(), static_cast<char*>(nullptr));
            _exit(127);
        }
        close(out[1]);
        close(err[1]);
        const auto deadline = std::chrono::steady_clock::now() + std::chrono::seconds(seconds);
        constexpr uint64_t most = 256u << 20;
        pollfd fds[2] = {{out[0], POLLIN, 0}, {err[0], POLLIN, 0}};
        while(fds[0].fd >= 0 || fds[1].fd >= 0)
        {
            const auto left = std::chrono::duration_cast<std::chrono::milliseconds>(deadline - std::chrono::steady_clock::now()).count();
            if(left <= 0) { late = true; kill(pid, SIGKILL); break; }
#ifdef __APPLE__
            // RLIMIT_DATA does not hold on macOS: its footprint is read every 20 ms and the child killed past the limit.
            rusage_info_v4 info{};
            if(proc_pid_rusage(pid, RUSAGE_INFO_V4, reinterpret_cast<rusage_info_t*>(&info)) == 0 && info.ri_phys_footprint > most) { big = true; kill(pid, SIGKILL); break; }
#endif
            if(poll(fds, 2, int(std::min<long long>(left, 20))) < 0)
            {
                if(errno == EINTR) continue;
                kill(pid, SIGKILL); // never left running while waitpid waits for it
                break;
            }
            for(auto& f : fds)
                if(f.fd >= 0 && f.revents)
                {
                    char buffer[4096];
                    const auto n = ::read(f.fd, buffer, sizeof buffer);
                    if(n <= 0) { close(f.fd); f.fd = -1; continue; }
                    auto& to = &f == &fds[0] ? said : errors;
                    if(to.size() < (1u << 20)) to.append(buffer, std::size_t(n));
                }
        }
        for(const auto& f : fds) if(f.fd >= 0) close(f.fd);
        int status = 0;
        waitpid(pid, &status, 0);
        if(WIFEXITED(status)) code = WEXITSTATUS(status);
        else how = "signal " + std::to_string(WTERMSIG(status));
#endif
        std::istringstream lines(said);
        bool failed = false, answered = false;
        for(std::string line; std::getline(lines, line);)
        {
            if(line.rfind("ok: ", 0) == 0) { check(true, line.substr(4)); answered = true; }
            else if(line.rfind("FAIL: ", 0) == 0) { check(false, line.substr(6)); failed = answered = true; }
            else if(line.rfind("warning: ", 0) == 0) { std::printf("%s\n", line.c_str()); answered = true; }
        }
        const auto tail = errors.substr(errors.size() > 600 ? errors.size() - 600 : 0);
        if(big) check(false, "widgets of " + name + ": the widget check used more than 256 MiB");
        else if(late) check(false, "widgets of " + name + ": the widget check took longer than " + std::to_string(seconds) + " s");
        else if(!how.empty() || (code != 0 && !failed))
            check(false, "widgets of " + name + ": the widget check ended abnormally (" + (how.empty() ? "status " + std::to_string(code) : how) + "): " + tail);
        else if(!answered) check(false, "widgets of " + name + ": the widget check said nothing of them");
    }
    struct Picker { std::string id, type; };

    // The layout validator has already checked the document before this is called. Walk its JSON
    // rather than searching text: pickers can be nested in pages, details and widget fallbacks.
    void collectPickers(const json_value_s* value, std::vector<Picker>& out)
    {
        if(!value) return;
        if(value->type == json_type_object)
        {
            if(const auto* kind = detail::member(value, "element"); kind && kind->type == json_type_string)
            {
                const auto* k = static_cast<const json_string_s*>(kind->payload);
                if(std::string(k->string, k->string_size) == "item-picker")
                {
                    const auto* id = detail::member(value, "id");
                    const auto* type = detail::member(value, "type");
                    if(id && id->type == json_type_string && type && type->type == json_type_string)
                    {
                        const auto* i = static_cast<const json_string_s*>(id->payload);
                        const auto* t = static_cast<const json_string_s*>(type->payload);
                        out.push_back({std::string(i->string, i->string_size), std::string(t->string, t->string_size)});
                    }
                }
            }
            for(auto* e = static_cast<const json_object_s*>(value->payload)->start; e; e = e->next) collectPickers(e->value, out);
        }
        else if(value->type == json_type_array)
            for(auto* e = static_cast<const json_array_s*>(value->payload)->start; e; e = e->next) collectPickers(e->value, out);
    }

    std::vector<Picker> pickersIn(const std::string& text)
    {
        if(!detail::jsonPreflight(text, 40).empty()) return {};
        const std::unique_ptr<json_value_s, decltype(&std::free)> doc{json_parse(text.data(), text.size()), &std::free};
        std::vector<Picker> out;
        collectPickers(doc.get(), out);
        return out;
    }

    std::vector<Control::ParamInfo> parametersOf(const PluginHost& host)
    {
        std::vector<Control::ParamInfo> out;
        for(const auto& p : host.parameters()) out.push_back(
            {p.id, p.name, p.minimum, p.maximum, p.defaultValue, (p.flags & CLAP_PARAM_IS_STEPPED) != 0, p.flags,
             p.module, p.widget, p.priority, p.rangeHigh, p.group, p.role, p.view, p.field, p.index, p.algorithms, p.seconds});
        return out;
    }

    // A plugin's layout files (RFC 0048, "Layout files: a plugin's screen as data";
    // docs/layout-file.md, schema docs/layout-file.schema.json): versioned JSON files, one per screen
    // mode, in a Layouts/ folder beside its build, checked at install so a file can never crash the
    // host that draws it. Each *.json there must match the schema, name a rich view oscairn.ui draws
    // and a screen mode the RFC defines, and bind only parameters the plugin really declares (by
    // module path, oscairn.ui field and index); a problem is refused, naming the file, the JSON path
    // and the trouble. A plugin with no Layouts/ folder carries no layout and is not touched. In a
    // bundle of several plugins, Layouts/<plugin id>/ holds one plugin's files (#699), checked for
    // that plugin; a folder there whose name cannot be a plugin id is refused, but for widgets/,
    // and so is a link, and a folder that is the id but for case.
    void layoutCheck(const std::vector<Control::ParamInfo>& parameters, const fs::path& build, const std::string& id,
                     const std::set<std::string>* declaredTypes = nullptr, const std::shared_ptr<PluginHost>& host = {})
    {
        const fs::path layouts = layoutFolder(build, ""); // no id: the plain folder
        if(fs::is_symlink(layouts)) { check(false, "layout folder " + layouts.string() + " is a link: a layout folder is never one"); return; }
        if(!fs::is_directory(layouts)) return; // no layout files in this plugin
        const fs::path own = layoutFolder(build, id);
        // A link anywhere is refused (one plugin's folder must not read another's files); a folder's name is compared
        // as listed, so one a case-insensitive file system (macOS, Windows) would match, but a device would not, is refused.
        const auto folders = [&](const fs::path& in, bool top) {
            for(const auto& e : fs::directory_iterator(in))
            {
                const std::string name = e.path().filename().string(), at = e.path().string();
                if(e.is_symlink()) { check(false, "layout entry " + at + " is a link: links are never followed"); continue; }
                if(!e.is_directory()) continue;
                if(name == "widgets") continue; // RFC 0051's widget files beside these layouts
                if(layoutNamesAlike(name, "widgets")) { check(false, "layout folder " + at + ": write widgets/ in lower case"); continue; }
                if(!top) continue;
                if(!layoutFolderName(name)) { check(false, "layout folder " + at + ": not a plugin id (letters, digits, '.', '-' and '_', at most 128, not ending in a dot)"); continue; }
                if(name != id && layoutNamesAlike(name, id)) { check(false, "layout folder " + at + ": not " + id + ", which differs only in case; a device reads names exactly"); continue; }
                if(name == id) check(true, "layout folder " + at + " is " + id + "'s");
                else if(!bundleIds.empty() && std::find(bundleIds.begin(), bundleIds.end(), name) == bundleIds.end())
                    std::printf("warning: layout folder %s names no plugin of this bundle; its files are never read\n", at.c_str());
            }
        };
        folders(layouts, true);
        if(own != layouts) folders(own, false);
        std::vector<std::string> files;
        for(const auto& e : fs::directory_iterator(own))
            if(e.path().extension() == ".json")
            {
                if(e.is_symlink()) continue; // refused above
                if(e.is_regular_file()) files.push_back(e.path().string());
            }
        std::sort(files.begin(), files.end());
        std::map<std::string, std::string> seenPickers;
        std::vector<Picker> pickers;
        for(const auto& file : files)
        {
            const auto text = read(file);
            // Each layout file is an alternative screen-size layout for this plugin (e.g. organ.json and
            // organ-compact.json), so picker IDs must be unique within a file, not across screen-size files.
            const std::string problem = layoutError(text, fs::path(file).filename().string(), parameters);
            check(problem.empty(), "layout " + file + (problem.empty() ? " is valid" : ": " + problem));
            if(problem.empty())
            {
                const auto found = pickersIn(text);
                for(const auto& picker : found)
                {
                    if(const auto it = seenPickers.find(picker.id); it != seenPickers.end())
                    {
                        if(it->second != picker.type)
                            check(false, "layout " + file + ": item-picker \"" + picker.id + "\" uses type \"" + picker.type +
                                  "\" but another layout file uses \"" + it->second + "\"");
                    }
                    else
                    {
                        seenPickers.emplace(picker.id, picker.type);
                        pickers.push_back(picker);
                    }
                }
                if(declaredTypes) for(const auto& picker : found)
                    if(!declaredTypes->count(picker.type))
                        check(false, "layout " + file + ": item-picker \"" + picker.id + "\" type \"" + picker.type +
                              "\" is not declared by the package or its dependencies");
                // Its widgets (RFC 0051), once the file is valid: a file naming none is not run.
                if(text.find("\"widget\"") != std::string::npos) widgetCheck(file);
            }
        }
        if(pickers.empty()) return;
        // RFC 0052: a picker needs draft 1, and NULL must select its built-in without a refusal.
        auto choice = host ? host : loadPlugin(build.string(), id, rate, block, mode);
        const bool itemChoice = choice->hasItemChoice();
        check(itemChoice, "layout " + build.string() + (itemChoice ? " answers oscairn.item-choice/draft-1" : " has an item-picker but does not answer oscairn.item-choice/draft-1"));
        if(!itemChoice) return;
        for(const auto& picker : pickers)
            try
            {
                choice->setItem(picker.id, picker.type, nullptr);
                const auto current = choice->getItem(picker.id);
                check(!current.has_value(), "layout " + build.string() + (current.has_value() ? std::string(": get_item after set_item(NULL) returned a choice for \"") + picker.id + "\"" : std::string(": get_item after set_item(NULL) returned the built-in")));
            }
            catch(const std::exception& e)
            {
                check(false, "layout " + build.string() + ": set_item(NULL) for picker \"" + picker.id + "\" was refused: " + e.what());
            }
    }
    bool hasLayoutFiles(const fs::path& build, const std::string& id)
    {
        for(const auto& folder : {layoutFolder(build, ""), layoutFolder(build, id)})
        {
            std::error_code e;
            const auto status = fs::symlink_status(folder, e);
            if(fs::is_symlink(status)) return true; // let layoutCheck refuse the link
            if(!fs::is_directory(status)) continue;
            for(fs::directory_iterator it(folder, e), end; !e && it != end; it.increment(e))
                if(it->path().extension() == ".json") return true;
        }
        return false;
    }

    // Check a package before installing it. Format 4's required library parts are the only own
    // declarations that count; a dependency's installed type must belong to that dependency.
    void checkPackageLayouts(const fs::path& archive)
    {
        const auto checkBuild = [&](const fs::path& build, const std::string& id, const std::set<std::string>& declared) {
            if(!hasLayoutFiles(build, id)) return; // no plugin instance is needed without layouts
            auto host = loadPlugin(build.string(), id, rate, block, mode);
            const int before = failures;
            layoutCheck(parametersOf(*host), build, id, &declared, host);
            if(failures != before) throw std::runtime_error("package item-picker check refused " + id);
        };
        const auto dependencyTypes = [&](const std::vector<Package::Dependency>& dependencies, std::set<std::string>& declared) {
            for(const auto& type : itemTypes())
                if(!type.owner.empty() && std::any_of(dependencies.begin(), dependencies.end(), [&](const auto& d) { return d.id == type.owner; }))
                    declared.insert(type.id);
        };
        if(const auto opened = openPackage4(archive))
        {
            state_files::TemporaryDirectory temp;
            std::vector<std::string> optional;
            for(const auto& part : opened->parts)
                if(part.optional && part.root != "-") optional.push_back(part.id);
            auto p = readPackage4({archive, {}, {}}, temp.path / "parts", platform(), optional);
            std::set<std::string> declared;
            for(const auto& part : p.parts)
                if(part.kind == "library" && !part.optional)
                {
                    auto library = libraryPart(p, part);
                    for(const auto& type : library.types) declared.insert(type.id);
                }
            dependencyTypes(p.dependencies, declared);
            for(const auto& part : p.parts)
                if(part.kind == "build" && part.platform == platform() && !part.root.empty() && part.root != "-")
                    for(const auto& build : part.builds) checkBuild(part.root / build.path, build.id, declared);
            return;
        }
        state_files::TemporaryDirectory temp;
        const auto p = readPackage(archive, temp.path / "tree");
        std::set<std::string> declared;
        for(const auto& type : p.types) declared.insert(type.id);
        dependencyTypes(p.packageDependencies, declared);
        for(const auto& plugin : p.plugins)
            for(const auto& build : plugin.builds)
                if(build.platform == platform()) checkBuild(temp.path / "tree" / build.path, plugin.id, declared);
    }

}

// Device B: the archive installed fresh, the plugin found in the store. The pathHint is made
// to miss (plugin, when it is here) so the store is what opens it. Returns its render.
std::vector<float> installAndOpen(const fs::path& archive, const fs::path& home, const std::string& plugin, bool synth, const std::vector<double>* savedValues, bool checkPackage = false)
{
    if(checkPackage) checkPackageLayouts(archive);
    device(home);
    Session b(rate, block, {}, stereoIn, mode);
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
    check(b.sessionStatus().failures.empty() && detail::inside(detail::written(node.plugin.path), detail::realFolder(home / "Plugins")), "opens from the plugin store: " + node.plugin.path);
    if(savedValues) check(values(b, node.id) == *savedValues, "every parameter as saved");
    const bool noteEffect = isNoteEffect(b);
    const auto there = render(b, synth || noteEffect);
    plays(there, noteEffect, "plays there");
    outputs(b, node.id, "there");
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
        Session probe(rate, block, {}, stereoIn, mode);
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
        Session store(rate, block, {}, stereoIn, mode);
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
        Session s(rate, block, {}, stereoIn, mode); // a Performance of its own for each state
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
        if(!notes) wireSidechains(s, node);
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
        // Each render the check compares is a Session of its own: an earlier render's retired instance keeps ringing into the next one otherwise.
        const auto renderFresh = [&](bool moved) {
            Session fresh(rate, block, {}, stereoIn, mode);
            midiOutput(fresh);
            fresh.libraryRescan();
            fresh.loadPerformanceFromLibrary(item);
            if(moved) opened(fresh, what + ": opens again in " + version + " for its render");
            return render(fresh, notes);
        };
        const auto before = renderFresh(false);
        const auto notesBefore = notesSent;
        // A pass must mean something: the old build plays the test state (sound, or notes for a note effect).
        constexpr double floor = 1e-4; // -80 dB
        if(noteEffect ? notesBefore.empty() : !(finite(before) && rms(before) > floor)) { check(false, what + ": the test state is silent in " + oldVersion + ", so it proves nothing"); continue; }
        // Moved by a session where it is not the open Performance, as a library move of the open one is refused.
        Control::VersionJob done;
        {
            Session mover(rate, block, {}, stereoIn, mode);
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
        const auto after = renderFresh(true);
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
        try { state_files::TemporaryDirectory temp; installAndOpen(fs::absolute(argv[2]), temp.path / "b", {}, std::string(argv[3]) == "synth", nullptr, true); }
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
    if(!lv2) chooseMode(plugin, id);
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
                Session probe(rate, block, {}, stereoIn, mode);
                probe.add("plugin", plugin, id);
                pluginArchive = temp.path / "plugin.olib";
                pluginPackage(pluginArchive, plugin, id, probe.graphState().topology.nodes.at(0).plugin.version, temp.path / "plugin.stage");
            }
            device(temp.path / "a");
            Session a(rate, block, {}, stereoIn, mode);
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
            if(!synth) wireSidechains(a, node);
            if(noteEffect) a.setPartMidiOut(part, {{{DeviceRule::Kind::All}}, 0});
            a.commit();
            check(a.sessionStatus().failures.empty(), "loads in a part");
            layoutCheck(a.parameters(node), fs::path(plugin), id); // its Layouts/ files, checked at install (RFC 0048)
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
            outputs(a, once, "as saved");
            plays(saved, noteEffect, "plays as saved");
            for(const auto& [param, value] : params) check(std::abs(a.parameter(once, param) - value) < 1e-6, "parameter " + std::to_string(param) + " as edited");
            a.loadPerformanceFromLibrary(performance);
            const auto again = render(a, synth);
            check(values(a, a.graphState().topology.nodes.at(0).id) == savedValues, "opened again, every parameter as saved");
            outputs(a, a.graphState().topology.nodes.at(0).id, "opened again");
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
