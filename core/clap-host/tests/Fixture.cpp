// SPDX-License-Identifier: AGPL-3.0-or-later
#include <clap/clap.h>
#include <clap/ext/audio-ports.h>
#include <clap/ext/note-ports.h>
#include <clap/ext/params.h>
#include <clap/ext/state.h>
#include <clap/ext/thread-check.h>
#include <clap/ext/timer-support.h>
#ifdef __linux__
#include <clap/ext/posix-fd-support.h>
#include "X11Editor.h"
#endif
#include <clap/ext/latency.h>
#include <clap/ext/preset-load.h>
#include <clap/ext/gui.h>
#include <clap/ext/render.h>
#include <random>
#include <clap/factory/preset-discovery.h>
#include <oscairn-clap/ui.h>
#include <oscairn-clap/memory.h>
#include <oscairn-clap/effect-contexts.h>
#include <oscairn-clap/assets.h>
#include <oscairn-clap/widget-data.h>
#include <oscairn-clap/ui-channel.h>
#include <filesystem>
#include <fstream>
#include <string>
#include <algorithm>
#include <atomic>
#include <chrono>
#include <cmath>
#include <cstdio>
#include <cstdlib>
#ifdef _WIN32
#define NOMINMAX
#include <windows.h>
#include <process.h>
#define getpid _getpid
#else
#include <unistd.h>
#endif
#include <cstring>
#include <limits>
#include <mutex>
#include <thread>
#include <vector>

namespace {
std::atomic<bool> blockProcess{false}, enteredProcess{false}, releaseProcess{false};
std::atomic<bool> savingState{false}, releaseState{false};
std::atomic<int> threadErrors{0}, entryUsers{0}, processCalls{0}, callbackCalls{0};
std::atomic<double> activatedRate{0}; // the rate the last instance activated at
// A variable a Rust host may set while this is loaded: on Windows std::env::set_var changes the process's environment, not
// the C runtime's copy, which getenv reads. Valid until the thread's next call.
const char* variable(const char* name)
{
#ifdef _WIN32
    thread_local char value[4096];
    const DWORD length = GetEnvironmentVariableA(name, value, sizeof value);
    return length && length < sizeof value ? value : nullptr;
#else
    return std::getenv(name);
#endif
}
// The effect's window (CLAP gui), floating, so a host shows it without drawing anything (on Linux with KICK_FIXTURE_X11
// embedded instead, X11Editor.h): the instance whose window exists, whether it shows, and its suggested title. Main thread.
// KICK_FIXTURE_GUI_TURN: while it exists, someone turns the gain up in it, .001 every 5 ms.
struct Plugin;
#if defined(FIXTURE_v2_added) || defined(FIXTURE_v2_added_loud)
#define FIXTURE_ADDED 1
#ifdef FIXTURE_v2_added_loud
#define FIXTURE_ADDED_DEFAULT .5
#else
#define FIXTURE_ADDED_DEFAULT 0.
#endif
#else
#define FIXTURE_ADDED 0
#endif
Plugin* guiOwner = nullptr;
bool guiShown = false;
std::string guiTitle;
#ifdef _WIN32
// With KICK_FIXTURE_GUI_EMBEDDED, the effect's window goes in the host's: a child of 320 x 200 pixels at 100 %, resizable.
bool guiEmbeds() { return variable("KICK_FIXTURE_GUI_EMBEDDED") != nullptr; }
HWND guiChild = nullptr;
double guiScale = 1;
uint32_t guiWidth = 0, guiHeight = 0;
#elif defined(__linux__)
X11Editor x11;
bool embeds(const char* api) { return std::getenv("KICK_FIXTURE_X11") && api && !std::strcmp(api, CLAP_WINDOW_API_X11); }
#endif
// The memory fixture's engine bytes: one allocation per process (one engine per worker),
// kept alive by every instance of it, as an engine outliving its first context must.
std::shared_ptr<std::vector<char>> engineShared;
std::mutex engineLock; // over engineShared and its bytes: cargo runs tests, each with a main thread of its own, at once
std::atomic<int> memoryInstances{0}; // live memory-fixture instances: an engine's prepared contexts
constexpr const char* ids[]{"org.kick.test.synth", "org.kick.test.effect", "org.kick.test.midi",
                            "org.kick.test.nan", "org.kick.test.error", "org.kick.test.sleep",
                            "org.kick.test.activate-failure", "org.kick.test.start-failure", "org.kick.test.stepped", "org.kick.test.no-state",
                            "org.kick.test.save-failure", "org.kick.test.transport", "org.kick.test.tail", "org.kick.test.memory"};
const char* instrument[]{CLAP_PLUGIN_FEATURE_INSTRUMENT, CLAP_PLUGIN_FEATURE_SYNTHESIZER, nullptr};
const char* effect[]{CLAP_PLUGIN_FEATURE_AUDIO_EFFECT, nullptr};
// The kick-clap-fixture-v2* builds are version 2 of the same plugins (RFC 0043's moves): v2 reads version 1's
// state as it is, v2_changed reads its gain at half, v2_ports has a stereo output where version 1 has mono,
// v2_sound plays 10% quieter with every setting the same (a sound change, oscairn-plugin-check --state-from).
// v2_added adds a parameter (45) that sits at 0 and changes nothing there, v2_added_loud one that sits at .5 and halves the
// level there (oscairn-plugin-check --state-from: an added parameter is a note at its default with the same render, a failure otherwise).
// KICK_FIXTURE_FIXED_TOGGLE makes the stepped fixture's Toggle one a host may set but not automate (a structural choice).
// KICK_FIXTURE_SILENT_DEFAULT starts the gain at 0, silent until a state sets it (a sampler without its sound).
// v2_hang never returns from a state load (two minutes), v2_hog takes 1 GiB in one (a version move's worker limits).
// kick-clap-fixture-at-<version> is the normal fixture with another version string (#988: what a version of the same major plays).
#ifdef FIXTURE_VERSION
#elif defined(FIXTURE_v2) || defined(FIXTURE_v2_changed) || defined(FIXTURE_v2_ports) || defined(FIXTURE_v2_sound) || defined(FIXTURE_v2_added) || defined(FIXTURE_v2_added_loud) || defined(FIXTURE_v2_hang) || defined(FIXTURE_v2_hog)
#define FIXTURE_VERSION "2"
#define FIXTURE_RESOLVES_MODELS 1
#else
#define FIXTURE_VERSION "1"
#endif
const clap_plugin_descriptor_t descriptors[]{
    {CLAP_VERSION, ids[0], "KICK fixture", "KICK", "", "", "", FIXTURE_VERSION, "Test instrument", instrument},
    {CLAP_VERSION, ids[1], "KICK effect", "KICK", "", "", "", FIXTURE_VERSION, "Test effect", effect},
    {CLAP_VERSION, ids[2], "KICK MIDI", "KICK", "", "", "", FIXTURE_VERSION, "MIDI-only instrument", instrument},
    {CLAP_VERSION, ids[3], "KICK NaN", "KICK", "", "", "", FIXTURE_VERSION, "Fault fixture", instrument},
    {CLAP_VERSION, ids[4], "KICK error", "KICK", "", "", "", FIXTURE_VERSION, "Fault fixture", instrument},
    {CLAP_VERSION, ids[5], "KICK sleep", "KICK", "", "", "", FIXTURE_VERSION, "Sleep fixture", instrument},
    {CLAP_VERSION, ids[6], "KICK activation failure", "KICK", "", "", "", FIXTURE_VERSION, "Failure fixture", instrument},
    {CLAP_VERSION, ids[7], "KICK start failure", "KICK", "", "", "", FIXTURE_VERSION, "Failure fixture", instrument},
    {CLAP_VERSION, ids[8], "KICK steps", "KICK", "", "", "", FIXTURE_VERSION, "Stepped fixture", instrument},
    {CLAP_VERSION, ids[9], "KICK no state", "KICK", "", "", "", FIXTURE_VERSION, "Unsupported state fixture", instrument},
    {CLAP_VERSION, ids[10], "KICK save failure", "KICK", "", "", "", FIXTURE_VERSION, "Failed state fixture", instrument},
    {CLAP_VERSION, ids[11], "KICK transport", "KICK", "", "", "", FIXTURE_VERSION, "Transport fixture", instrument},
    {CLAP_VERSION, ids[12], "KICK tail", "KICK", "", "", "", FIXTURE_VERSION, "Release-tail instrument", instrument},
    {CLAP_VERSION, ids[13], "KICK memory", "KICK", "", "", "", FIXTURE_VERSION, "Effect declaring its memory (oscairn.memory)", effect}};
struct Plugin {
    clap_plugin_t api{}, late{}; // late: the functions held back until init (KICK_FIXTURE_LATE_FUNCTIONS)
    const clap_host_t* host;
    const clap_host_thread_check_t* check;
    int kind;
    std::string asset; // main thread: a sound asset its state names ("library\0path"), resolved through oscairn.assets
    // oscairn.assets draft 5 (RFC 0052): the list its state asked for, which process() asks again once; its answers, kept for the save.
    const oscairn_host_assets_t* listing = nullptr;
    char listType[129] = "";
    std::atomic<uint32_t> processCount{UINT32_MAX};
    std::atomic<int> processGot{-1};
    // oscairn.item-choice/draft-1 (RFC 0052): two pickers of one type ("org.kick.test.model"),
    // "primary" (unfiltered, scales left channel) and "filtered" (mode-filtered on param 9, scales
    // right channel), published to process() through one-slot mailboxes with zero RT allocations.
    struct Model {
        float scale = 1.f;
        uint32_t fitsMask = 0x1Fu;
    };
    static Model* clearModelSentinel() { return reinterpret_cast<Model*>(uintptr_t(1)); }
    struct Picker {
        const char* id = "";
        bool modeFiltered = false;
        Model* active = nullptr;
        std::atomic<Model*> pending{nullptr};
        std::atomic<Model*> retired{nullptr};
        std::string chosenId, chosenSha256;
        void reclaim() {
            if (Model* old = retired.exchange(nullptr, std::memory_order_acq_rel)) delete old;
        }
        void drainMain() {
            reclaim();
            if (Model* next = pending.exchange(nullptr, std::memory_order_acq_rel)) {
                delete active;
                active = (next == clearModelSentinel()) ? nullptr : next;
            }
        }
        void destroyAll() {
            reclaim();
            delete active; active = nullptr;
            if (Model* stale = pending.exchange(nullptr, std::memory_order_acq_rel))
                if (stale != clearModelSentinel()) delete stale;
        }
    };
    Picker pickers[2];
    const oscairn_host_widget_data_t* widgetHost = nullptr; // set at init, for feed_changed from process()
    uint32_t framesRead = 0; // main thread: how often the feed "frames" was read
    const oscairn_host_ui_channel_t* uiHost = nullptr; // set at init, for oscairn.ui-channel's writes from process()
    std::atomic<float> selected{0}; // the last float the UI sent on "select"
    uint32_t uiBlocks = 0; // the audio thread's: blocks that wrote to "level" and "notes"
    bool active = false, processing = false, gate = false, held = false, sustain = false;
    // Atomic: CLAP lets the main thread (state save, get_value) read these while
    // the audio thread writes them in process().
    std::atomic<double> gain{std::getenv("KICK_FIXTURE_SILENT_DEFAULT") ? 0. : .5}, toggle{0}, mode{0};
    std::atomic<double> added{
#ifdef FIXTURE_ADDED_DEFAULT
        FIXTURE_ADDED_DEFAULT
#else
        0.
#endif
    }; // parameter 45 (v2_added, v2_added_loud): v2_added's does nothing, v2_added_loud's is the output's level
    std::atomic<bool> selfWoken{false}; // KICK_FIXTURE_SELF_WAKE: asked for a block by itself (request_process), sounded on it
    int bend = 8192, wheel = 0; // audio thread: the last pitch bend and CC 1 heard (KICK_FIXTURE_WHEELS plays them: the MIDI instrument's left channel is bend/16383, its right wheel/127)
    // A different number for each instance: KICK_FIXTURE_RENDER_DRIFT scales the output by it unless the host set clap.render offline
    // (a plugin that sheds voices when its streams are late), KICK_FIXTURE_READONLY_DRIFT reports it as the read-only parameter's value.
    double drift = 1 + std::random_device{}() % 1000 / 1000.;
    std::atomic<bool> offlineRender{false};
    const bool renderDrift = std::getenv("KICK_FIXTURE_RENDER_DRIFT") != nullptr; // read once: getenv on the audio thread is slow on Windows
    // KICK_FIXTURE_NOTE_RANDOM: each note plays at a random level from a generator seeded when a state loads, as a synth's
    // oscillator phase and drift: a render right after loading repeats, a second one plays other levels.
    const bool noteRandom = std::getenv("KICK_FIXTURE_NOTE_RANDOM") != nullptr;
    uint32_t noteSeed = 1; float noteLevel = 1;
    // KICK_FIXTURE_LONG_TAIL: after its note ends the output decays over seconds and the plugin never reports sleep, as a long reverb's tail.
    const bool longTail = std::getenv("KICK_FIXTURE_LONG_TAIL") != nullptr;
    double tail = 0;
    double modulation = 0; // audio thread: the gain's CLAP modulation, added to it in the output
    double shownMode = 0; // main thread: the mode the parameters' info last described
    clap_id timerId = CLAP_INVALID_ID, turning = CLAP_INVALID_ID;
    uint32_t maxFrames = 0, tailFrames=0;
    int down=0; // kind 12 in legato mode (KICK_FIXTURE_LEGATO): keys it believes are down
    clap_event_note_t tailNote{};
    std::shared_ptr<std::vector<char>> shared; std::vector<char> context; // the memory fixture's, allocated when it activates
    // The memory fixture declares 1 MiB shared and, per context, its gain (from its state) times
    // 16 MiB at 48 kHz, more at higher rates, as a reverb's buffers grow with the rate and mode.
    // KICK_FIXTURE_MEMORY_SHARED_MB makes its engine's shared bytes bigger as a sampler's samples.
    // Its effect contexts share them: one engine, one allocation, held while any context lives.
    // A gain above .9 (which its preset-load and the host's restart hook use) switches it to a
    // mode allocating 200 MiB more, as a reverb whose long mode restarts the plugin.
    static uint64_t sharedBytes(double gain) {
        const char* extra = std::getenv("KICK_FIXTURE_MEMORY_SHARED_MB");
        return (size_t(1) << 20) + (extra ? size_t(std::atoi(extra)) << 20 : 0) + (gain > .9 ? size_t(200) << 20 : 0);
    }
    static uint64_t contextBytes(double gain, double rate) { return uint64_t(gain * (16u << 20) * rate / 48000); }
    static Plugin& get(const clap_plugin_t* p) { return *static_cast<Plugin*>(p->plugin_data); }
    void main() const { if (!check || !check->is_main_thread(host)) ++threadErrors; }
    void audio() const { if (!check || !check->is_audio_thread(host)) ++threadErrors; }
    bool setItem(const char* picker, const char* type, const oscairn_item_t* item, char* message, uint32_t message_capacity) {
        main();
        auto fail = [&](const char* reason) {
            if (message && message_capacity > 0) std::snprintf(message, message_capacity, "%s", reason);
            return false;
        };
        if (!picker) return fail("Unknown picker");
        Picker* slot = nullptr;
        for (auto& pk : pickers) if (!std::strcmp(pk.id, picker)) slot = &pk;
        if (!slot) return fail("Unknown picker");
        if (!type || std::strcmp(type, "org.kick.test.model") != 0) return fail("Unsupported item type");
        auto publish = [&](Model* next) {
            slot->reclaim();
            if (!active) {
                delete slot->active;
                slot->active = next;
                if (Model* stale = slot->pending.exchange(nullptr, std::memory_order_acq_rel))
                    if (stale != clearModelSentinel()) delete stale;
            } else {
                Model* token = next ? next : clearModelSentinel();
                if (Model* stale = slot->pending.exchange(token, std::memory_order_acq_rel))
                    if (stale != clearModelSentinel()) delete stale;
            }
            if (auto* hostState = static_cast<const clap_host_state_t*>(host->get_extension(host, CLAP_EXT_STATE)))
                if (hostState->mark_dirty) hostState->mark_dirty(host);
        };
        if (!item) {
            slot->chosenId.clear();
            slot->chosenSha256.clear();
            publish(nullptr);
            return true;
        }
        if (std::strcmp(item->type, "org.kick.test.model") != 0) return fail("Item type mismatch");
        if (item->version > 1) return fail("Unsupported model version");
        if (!item->id[0] || !item->sha256[0] || !item->path[0]) return fail("Incomplete item");
        std::error_code ec;
        const auto size = std::filesystem::file_size(item->path, ec);
        if (ec || size == 0 || size > (4u << 20)) return fail("Cannot read model file");
        std::ifstream f(item->path, std::ios::binary);
        if (!f) return fail("Cannot read model file");
        std::string doc(size_t(size), '\0');
        if (!f.read(doc.data(), std::streamsize(doc.size()))) return fail("Cannot read model file");
        Model parsed{};
        const auto scaleKey = doc.find("\"scale\"");
        if (scaleKey == std::string::npos) return fail("Malformed model document");
        const auto colon = doc.find(':', scaleKey + 7);
        if (colon == std::string::npos) return fail("Malformed model document");
        char* end = nullptr;
        const float scale = std::strtof(doc.c_str() + colon + 1, &end);
        if (!end || end == doc.c_str() + colon + 1 || !std::isfinite(scale) || scale <= 0.f || scale > 4.f)
            return fail("Malformed model document");
        parsed.scale = scale;
        const auto fitsKey = doc.find("\"fits\"");
        if (fitsKey != std::string::npos) {
            const auto fc = doc.find(':', fitsKey + 6);
            if (fc == std::string::npos) return fail("Malformed model document");
            size_t pos = fc + 1;
            auto blanks = [&] { while (pos < doc.size() && (doc[pos] == ' ' || doc[pos] == '\t' || doc[pos] == '\r' || doc[pos] == '\n')) ++pos; };
            blanks();
            bool every = false; // RFC 0052's info.fits names its field: {"mode": 2}; without "mode" it fits every mode
            if (pos < doc.size() && doc[pos] == '{') {
                const auto close = doc.find('}', pos), key = doc.find("\"mode\"", pos);
                if (key == std::string::npos || key > close) every = true;
                else if (const auto c = doc.find(':', key + 6); c == std::string::npos) return fail("Malformed model document");
                else { pos = c + 1; blanks(); }
            }
            parsed.fitsMask = every ? 0x1Fu : 0;
            if (every) {}
            else if (pos < doc.size() && doc[pos] == '[') {
                ++pos;
                int count = 0;
                while (pos < doc.size()) {
                    while (pos < doc.size() && (doc[pos] == ' ' || doc[pos] == '\t' || doc[pos] == '\r' || doc[pos] == '\n' || doc[pos] == ',')) ++pos;
                    if (pos < doc.size() && doc[pos] == ']') { ++pos; break; }
                    char* ne = nullptr;
                    const long v = std::strtol(doc.c_str() + pos, &ne, 10);
                    if (!ne || ne == doc.c_str() + pos || v < 0 || v > 4 || ++count > 64) return fail("Malformed model document");
                    parsed.fitsMask |= (1u << v);
                    pos = size_t(ne - doc.c_str());
                }
                if (count == 0) return fail("Malformed model document");
            } else {
                char* ne = nullptr;
                const long v = std::strtol(doc.c_str() + pos, &ne, 10);
                if (!ne || ne == doc.c_str() + pos || v < 0 || v > 4) return fail("Malformed model document");
                parsed.fitsMask = (1u << v);
            }
        }
        if (slot->modeFiltered) {
            const int curMode = int(std::lround(mode.load(std::memory_order_acquire)));
            if (curMode < 0 || curMode >= 32 || !(parsed.fitsMask & (1u << curMode)))
                return fail("Model does not fit the current mode");
        }
        slot->chosenId = item->id;
        slot->chosenSha256 = item->sha256;
        publish(new Model(parsed));
        return true;
    }
    // Restore a state's {picker,type,id,sha256}. v1 keeps the saved hash for the move comparison;
    // v2 resolves it through draft-5 by RFC 0052's four steps, falling back to the built-in.
    bool restore(const std::string& picker, const std::string& type, const std::string& id, const std::string& sha256, bool resolve) {
        Picker* slot = nullptr;
        for (auto& pk : pickers) if (pk.id == picker) slot = &pk;
        if (!slot) return true; // a picker absent from this version's layout is not a load failure
        if (type != "org.kick.test.model" || id.empty() || sha256.size() != 64) return false;
        if (!resolve) {
            slot->chosenId = id;
            slot->chosenSha256 = sha256;
            return true;
        }
        const auto* assets = static_cast<const oscairn_host_assets_t*>(host->get_extension(host, OSCAIRN_EXT_ASSETS));
        if (!assets || !assets->item_count || !assets->item_get) return setItem(picker.c_str(), type.c_str(), nullptr, nullptr, 0);
        const uint32_t n = assets->item_count(host, type.c_str(), 1); // this fixture reads model document version 1
        oscairn_item_t exact{}, byHash{}, byId{};
        bool haveExact = false, haveHash = false, haveId = false;
        for (uint32_t i = 0; i < n; ++i) {
            oscairn_item_t item{};
            if (!assets->item_get(host, i, &item)) return false;
            if (!haveExact && id == item.id && sha256 == item.sha256) { exact = item; haveExact = true; break; }
            if (!haveHash && sha256 == item.sha256) { byHash = item; haveHash = true; }
            if (!haveId && id == item.id) { byId = item; haveId = true; }
        }
        const oscairn_item_t* chosen = haveExact ? &exact : haveHash ? &byHash : haveId ? &byId : nullptr;
        return setItem(picker.c_str(), type.c_str(), chosen, nullptr, 0);
    }
    Plugin(const clap_host_t* h, int k) : host(h), check(nullptr), kind(k) {
        pickers[0].id = "primary"; pickers[0].modeFiltered = false;
        pickers[1].id = "filtered"; pickers[1].modeFiltered = true;
        if (k == 13) ++memoryInstances;
        api.desc = &descriptors[k]; api.plugin_data = this;
        api.init = [](const clap_plugin_t* p) {
#ifdef FIXTURE_noisy
            std::fputs("noisy loads\n", stderr);
#endif
            auto& s = get(p);
            if (s.late.process) s.api = s.late;
            s.check = static_cast<const clap_host_thread_check_t*>(s.host->get_extension(s.host, CLAP_EXT_THREAD_CHECK));
            s.main(); s.host->request_callback(s.host);
            if (s.kind == 8) s.widgetHost = static_cast<const oscairn_host_widget_data_t*>(s.host->get_extension(s.host, OSCAIRN_EXT_WIDGET_DATA));
            if (s.kind == 8) s.uiHost = static_cast<const oscairn_host_ui_channel_t*>(s.host->get_extension(s.host, OSCAIRN_EXT_UI_CHANNEL));
            if (auto* timer = static_cast<const clap_host_timer_support_t*>(s.host->get_extension(s.host, CLAP_EXT_TIMER_SUPPORT)))
                timer->register_timer(s.host, 1, &s.timerId);
            // oscairn.assets draft 5 during plugin->init() (RFC 0052): list items when KICK_FIXTURE_LIST_ON_INIT names a type,
            // kept in s.asset prefixed with '\x04' so saveState exposes what init() saw without any state->load().
            if (const char* initList = std::getenv("KICK_FIXTURE_LIST_ON_INIT")) {
                if (const auto* assets = static_cast<const oscairn_host_assets_t*>(s.host->get_extension(s.host, OSCAIRN_EXT_ASSETS))) {
                    if (assets->item_count && assets->item_get) {
                        const char* ver = std::getenv("KICK_FIXTURE_LIST_MAX_VERSION");
                        const uint32_t maxVersion = ver ? uint32_t(std::strtoul(ver, nullptr, 10)) : 0;
                        const auto n = assets->item_count(s.host, initList, maxVersion);
                        std::string listed = std::to_string(n) + '\n';
                        oscairn_item_t item;
                        bool ok = true;
                        for (uint32_t i = 0; i < n; ++i) {
                            if (!assets->item_get(s.host, i, &item)) { ok = false; break; }
                            for (const char* f : {item.type, item.id, item.name, item.sha256, item.library, item.path}) listed += std::string(f) + '\t';
                            listed += std::to_string(item.version) + '\n';
                        }
                        if (ok) {
                            listed += std::string("past ") + (assets->item_get(s.host, n, &item) ? "1" : "0") + '\n';
                            s.asset = '\x04' + listed;
                        }
                    }
                }
            }
            // Test hook: choose a saved reference at init so the fixture can write a state naming a model.
            if (const char* pick = std::getenv("KICK_FIXTURE_PICK_ON_INIT")) {
                const std::string spec(pick);
                const auto first = spec.find(':'), second = spec.find(':', first + 1), third = spec.find(':', second + 1);
                if (first == std::string::npos || second == std::string::npos || third == std::string::npos || spec.find(':', third + 1) != std::string::npos) return false;
                if (!s.restore(spec.substr(0, first), spec.substr(first + 1, second - first - 1), spec.substr(second + 1, third - second - 1), spec.substr(third + 1), true)) return false;
            }
            return true;
        };
        api.destroy = [](const clap_plugin_t* p) { auto& s = get(p); s.main(); for (auto& pk : s.pickers) pk.destroyAll(); if (s.kind == 13) --memoryInstances; if (s.active || s.processing || guiOwner == &s) ++threadErrors; delete &s; };
        api.activate = [](const clap_plugin_t* p, double rate, uint32_t, uint32_t max) {
            auto& s = get(p); s.main(); if (s.kind == 6) return false;
            if (s.kind == 8 && s.shownMode != 0) ++threadErrors; // its info rescan must not restart it
            if (s.kind == 13) {
                // KICK_FIXTURE_MEMORY_EXTRA_MB: a wrong declaration, holding that much more than it declares.
                const char* extra = std::getenv("KICK_FIXTURE_MEMORY_EXTRA_MB");
                std::lock_guard held(engineLock);
                if (!engineShared) engineShared = std::make_shared<std::vector<char>>();
                const size_t bytes = sharedBytes(s.gain) + (extra ? size_t(std::atoi(extra)) << 20 : 0);
                // KICK_FIXTURE_MEMORY_SLOW_MS: the shared bytes allocated over that long, in 8 MiB steps, as a sampler loading.
                if (const char* slow = variable("KICK_FIXTURE_MEMORY_SLOW_MS")) {
                    engineShared->clear(); engineShared->reserve(bytes);
                    const size_t step = size_t(8) << 20, steps = (bytes + step - 1) / step;
                    while (engineShared->size() < bytes) {
                        engineShared->insert(engineShared->end(), std::min(step, bytes - engineShared->size()), char(1));
                        std::this_thread::sleep_for(std::chrono::milliseconds(std::atoi(slow) / int(steps)));
                    }
                } else engineShared->assign(bytes, 1);
                s.shared = engineShared; s.context.assign(contextBytes(s.gain, rate), 1);
            }
#ifdef FIXTURE_noisy
            // Prints as fast as it can, from a thread of its own, for the process's life (worker_logs.cpp).
            static const bool printing = [] { std::thread([] { const std::string lines = [] { std::string s; for(int i = 0; i < 64; ++i) s += "<4>noise noise noise noise noise noise noise noise noise noise\n"; return s; }();
                                                               while(std::fwrite(lines.data(), 1, lines.size(), stderr)) {} }).detach(); return true; }(); (void)printing;
#endif
            s.active = true; s.maxFrames = max; activatedRate = rate; return true;
        };
        api.deactivate = [](const clap_plugin_t* p) { auto& s = get(p); s.main(); if (s.processing) ++threadErrors; s.active = false; for (auto& pk : s.pickers) pk.drainMain(); s.shared.reset(); std::vector<char>().swap(s.context); };
        api.start_processing = [](const clap_plugin_t* p) { auto& s = get(p); s.audio(); if (!s.active) ++threadErrors; if (s.kind == 7) return false; s.processing = true; return true; };
        api.stop_processing = [](const clap_plugin_t* p) { auto& s = get(p); s.audio(); if (!s.processing) ++threadErrors; s.processing = false; };
        api.reset = [](const clap_plugin_t* p) { auto& s = get(p); s.audio(); s.gate = s.held = s.sustain = false;s.tailFrames=0;s.down=0; };
        api.process = process;
        api.get_extension = extension;
        api.on_main_thread = [](const clap_plugin_t* p) {
            auto& s = get(p); s.main(); ++callbackCalls;
            for (auto& pk : s.pickers) pk.reclaim();
            if (s.kind == 8 && s.shownMode != s.mode.load()) {
                s.shownMode = s.mode.load();
                if (auto* params = static_cast<const clap_host_params_t*>(s.host->get_extension(s.host, CLAP_EXT_PARAMS))) params->rescan(s.host, CLAP_PARAM_RESCAN_INFO);
            }
            if (auto* params = static_cast<const clap_host_params_t*>(s.host->get_extension(s.host, CLAP_EXT_PARAMS))) params->request_flush(s.host);
        };
        // As plugins built on clap-helpers do: only init and destroy until init fills in the rest.
        if (std::getenv("KICK_FIXTURE_LATE_FUNCTIONS")) {
            late = api;
            api.activate = nullptr; api.deactivate = nullptr; api.start_processing = nullptr; api.stop_processing = nullptr;
            api.reset = nullptr; api.process = nullptr; api.get_extension = nullptr; api.on_main_thread = nullptr;
        }
    }
    void event(const clap_event_header_t* e) {
        if (!e) { ++threadErrors; return; }
#ifdef FIXTURE_note_crash
        if (e->type == CLAP_EVENT_NOTE_ON && reinterpret_cast<const clap_event_note_t*>(e)->key == 0) std::abort();
#endif
        if (e->type == CLAP_EVENT_NOTE_ON) { if (kind == 2) ++threadErrors; gate = true; }
        if (noteRandom && e->type == CLAP_EVENT_NOTE_ON) { noteSeed = noteSeed * 1664525u + 1013904223u; noteLevel = .5f + float(noteSeed >> 8) / float(1u << 25); }
        // KICK_FIXTURE_STUCK: a voice that never ends, deaf to releases and chokes; only a reset stops it.
        if (e->type == CLAP_EVENT_NOTE_OFF || e->type == CLAP_EVENT_NOTE_CHOKE) { if (kind == 2) ++threadErrors; else if (!std::getenv("KICK_FIXTURE_STUCK")) gate = false; }
        if (e->type == CLAP_EVENT_MIDI) {
            const auto* m = reinterpret_cast<const clap_event_midi_t*>(e);
            const auto kind=m->data[0]&0xf0;
#ifdef FIXTURE_note_crash
            if (kind==0x90 && m->data[1]==0 && m->data[2]) std::abort();
#endif
            if (kind==0x90 && m->data[2]) held=gate=true;
            if (m->data[1] > 127 || m->data[2] > 127) ++threadErrors;
            if (std::getenv("KICK_FIXTURE_STUCK")) return; // deaf to MIDI's releases too: a key-up, a pedal-up, all notes off
            if (kind==0x80 || (kind==0x90 && !m->data[2])) {held=false;if(!sustain)gate=false;}
            if (kind==0xe0) bend = m->data[1] | m->data[2] << 7;
            if (kind==0xb0 && m->data[1]==1) wheel = m->data[2];
            if (kind==0xb0 && m->data[1]==64) {sustain=m->data[2]>=64;if(!sustain && !held)gate=false;}
            if (kind==0xb0 && m->data[1]==120) gate=held=false;
            if (kind==0xb0 && m->data[1]==123) {held=false;if(!sustain)gate=false;}
        }
        if (e->type == CLAP_EVENT_PARAM_MOD && reinterpret_cast<const clap_event_param_mod_t*>(e)->param_id == 7)
            modulation = reinterpret_cast<const clap_event_param_mod_t*>(e)->amount;
        if (e->type == CLAP_EVENT_PARAM_VALUE) {
            const auto* value = reinterpret_cast<const clap_event_param_value_t*>(e);
            if (value->param_id == 8) toggle = value->value;
            if (value->param_id == 45) added = value->value;
            if (value->param_id == 9) { mode = value->value; if (kind == 8) { host->request_callback(host); if (widgetHost) widgetHost->feed_changed(host, 41); } } // the toggle shows or hides with it
            if (value->param_id == 7) {
                gain = value->value; if (value->cookie != this) ++threadErrors;
                if (gain > .9) { host->request_restart(host); host->request_callback(host); }
            }
        }
    }
    static clap_process_status process(const clap_plugin_t* p, const clap_process_t* b) {
#ifdef FIXTURE_slow
        std::this_thread::sleep_for(std::chrono::milliseconds(2));
#endif
#ifdef FIXTURE_process_crash
        std::abort();
#endif
#ifdef FIXTURE_process_hang
        std::this_thread::sleep_for(std::chrono::seconds(20));
#endif
#ifdef FIXTURE_leak
        { auto* memory = new char[size_t(1) << 20]; std::memset(memory, 1, size_t(1) << 20); static volatile char* keep; keep = memory; } // 1 MiB a block, never freed
#endif
        auto& s = get(p); s.audio(); ++processCalls;
        // KICK_FIXTURE_STALL=CALL:MICROSECONDS[:KIB[:SPIN]]: the process call numbered CALL (from 1, in this process) takes
        // that long more (asleep, or computing when SPIN is 1), and first touches KIB of memory it never touched before
        // (kept, so each page is a fault).
        struct Stall { long call = 0, us = 0, kib = 0, spin = 0; };
        static const Stall stall = [] { Stall s; if (const char* v = std::getenv("KICK_FIXTURE_STALL")) std::sscanf(v, "%ld:%ld:%ld:%ld", &s.call, &s.us, &s.kib, &s.spin); return s; }();
        if (stall.call == processCalls.load()) {
            if (stall.kib > 0) { static volatile char* kept; kept = static_cast<char*>(std::malloc(size_t(stall.kib) << 10)); for (long i = 0; kept && i < stall.kib << 10; i += 4096) kept[i] = 1; }
            if (stall.spin) { const auto until = std::chrono::steady_clock::now() + std::chrono::microseconds(stall.us); while (std::chrono::steady_clock::now() < until) {} }
            else std::this_thread::sleep_for(std::chrono::microseconds(stall.us));
        }
        // KICK_FIXTURE_WORK_US=MICROSECONDS: every process call computes that long, a plugin's steady work (worker-bench).
        static const long work = [] { const char* v = std::getenv("KICK_FIXTURE_WORK_US"); return v ? std::atol(v) : 0L; }();
        if (work > 0) { const auto until = std::chrono::steady_clock::now() + std::chrono::microseconds(work); while (std::chrono::steady_clock::now() < until) {} }
        if (blockProcess.exchange(false)) { enteredProcess=true; while (!releaseProcess.load()) std::this_thread::yield(); }
        if (s.listing && s.processCount.load() == UINT32_MAX) { // the list asked from process(), where it must give nothing
            oscairn_item_t item;
            s.processGot = s.listing->item_get(s.host, 0, &item) ? 1 : 0;
            s.processCount = s.listing->item_count(s.host, s.listType, 0);
        }
        // oscairn.ui-channel: every block floods "level" (latest) and "notes" (a queue); mode 3 also writes what must be refused.
        if (s.kind == 8 && s.uiHost) {
            ++s.uiBlocks;
            const float level[2]{float(s.uiBlocks), s.selected.load()};
            s.uiHost->write(s.host, 50, level, sizeof level);
            s.uiHost->write(s.host, 51, &s.uiBlocks, sizeof s.uiBlocks);
            if (s.mode.load() == 3) {
                const float bad[3]{std::numeric_limits<float>::quiet_NaN(), 0, 0};
                if (s.uiHost->write(s.host, 50, bad, 4) || s.uiHost->write(s.host, 50, bad, sizeof bad) || s.uiHost->write(s.host, 99, bad, 4)
                    || s.uiHost->write(s.host, 52, bad + 1, 4) || s.uiHost->write(s.host, 51, nullptr, 4))
                    ++threadErrors;
            }
        }
        if (s.kind == 8) {
            for (auto& pk : s.pickers) {
                if (pk.pending.load(std::memory_order_acquire) != nullptr &&
                    pk.retired.load(std::memory_order_acquire) == nullptr) {
                    if (Model* next = pk.pending.exchange(nullptr, std::memory_order_acq_rel)) {
                        Model* old = pk.active;
                        pk.active = (next == clearModelSentinel()) ? nullptr : next;
                        if (old != nullptr) {
                            pk.retired.store(old, std::memory_order_release);
                            s.host->request_callback(s.host);
                        }
                    }
                }
            }
        }
        if (!s.active || !s.processing || !b->frames_count || b->frames_count > s.maxFrames) ++threadErrors;
        if (s.kind == 4) return CLAP_PROCESS_ERROR;
        if (s.kind == 11) s.gate = b->transport && (b->transport->flags & CLAP_TRANSPORT_IS_PLAYING);
        const bool wheels = std::getenv("KICK_FIXTURE_WHEELS") != nullptr;
        uint32_t event = 0;
        const auto count = b->in_events->size(b->in_events);
        for (uint32_t i = 0; i < b->frames_count; ++i) {
            while (event < count) {
                const auto* e = b->in_events->get(b->in_events, event);
                if (e->time < i || e->time >= b->frames_count) ++threadErrors;
                if (e->time > i) break;
                s.event(e);
                // Legato, as a mono synth slides one voice: a key down while another is held ends the new
                // note's ID at once, though its key stays down; the plugin sounds while it believes a key is.
                static const bool legato=std::getenv("KICK_FIXTURE_LEGATO")!=nullptr;
                if(s.kind==12 && legato && e->type==CLAP_EVENT_NOTE_ON && s.down++>0){auto end=*reinterpret_cast<const clap_event_note_t*>(e);end.header.type=CLAP_EVENT_NOTE_END;end.header.time=i;b->out_events->try_push(b->out_events,&end.header);}
                if(s.kind==12 && legato && (e->type==CLAP_EVENT_NOTE_OFF || e->type==CLAP_EVENT_NOTE_CHOKE) && s.down>0)--s.down;
                if(s.kind==12 && e->type==CLAP_EVENT_NOTE_ON && !(legato && s.down>1)){s.tailNote=*reinterpret_cast<const clap_event_note_t*>(e);s.tailFrames=0;}
                if(s.kind==12 && (e->type==CLAP_EVENT_NOTE_OFF || e->type==CLAP_EVENT_NOTE_CHOKE) && !(legato && s.down>0))s.tailFrames=e->type==CLAP_EVENT_NOTE_OFF?1024:1;
                ++event;
            }
            for (uint32_t c = 0; c < b->audio_outputs[0].channel_count; ++c) {
                float value = s.gate || s.down>0 ? static_cast<float>(s.gain + s.modulation) : static_cast<float>(s.gain + s.modulation)*s.tailFrames/1024.f;
                if (s.kind == 2 && wheels) value = c == 0 ? s.bend / 16383.f : s.wheel / 127.f;
                if (s.kind == 1) value = b->audio_inputs[0].data32[c][i] * static_cast<float>(s.gain);
                if (s.kind == 8) {
                    if (c == 0 && s.pickers[0].active) value *= s.pickers[0].active->scale;
                    if (c == 1 && s.pickers[1].active) {
                        const int curMode = int(std::lround(s.mode.load(std::memory_order_relaxed)));
                        if (curMode >= 0 && curMode < 32 && (s.pickers[1].active->fitsMask & (1u << curMode)))
                            value *= s.pickers[1].active->scale;
                    }
                }
                if (s.kind == 3) value = std::numeric_limits<float>::quiet_NaN();
                if (s.renderDrift && !s.offlineRender) value *= static_cast<float>(s.drift) / 2;
                if (s.noteRandom) value *= s.noteLevel;
                if (s.longTail && s.kind == 0) { if (c == 0) { if (s.gate) s.tail = value; else s.tail *= .99999; } value = s.gate ? value : static_cast<float>(s.tail); }
#ifdef FIXTURE_v2_sound
                value *= .9f;
#endif
#ifdef FIXTURE_v2_added_loud
                value *= static_cast<float>(s.added);
#endif
                b->audio_outputs[0].data32[c][i] = value;
            }
            if(s.tailFrames && !--s.tailFrames){s.tailNote.header.type=CLAP_EVENT_NOTE_END;s.tailNote.header.time=i;b->out_events->try_push(b->out_events,&s.tailNote.header);}
        }
        clap_event_param_value_t value{};
        value.header = {sizeof(value), 0, CLAP_CORE_EVENT_SPACE_ID, CLAP_EVENT_PARAM_VALUE, 0};
        value.param_id = 7; value.value = s.gain;
        b->out_events->try_push(b->out_events, &value.header);
        // KICK_FIXTURE_EFFECT_SLEEP: the effect sleeps after a block of silent input, as a real effect with no tail (worker-wake).
        static const bool effectSleeps = std::getenv("KICK_FIXTURE_EFFECT_SLEEP") != nullptr;
        if (s.kind == 1 && effectSleeps) {
            bool silent = true;
            for (uint32_t c = 0; c < b->audio_inputs[0].channel_count; ++c)
                for (uint32_t i = 0; i < b->frames_count; ++i) silent &= b->audio_inputs[0].data32[c][i] == 0.f;
            if (silent) return CLAP_PROCESS_SLEEP;
        }
        if (s.selfWoken.exchange(false))
            for (uint32_t c = 0; c < b->audio_outputs[0].channel_count; ++c) for (uint32_t i = 0; i < b->frames_count; ++i) b->audio_outputs[0].data32[c][i] = .25f;
        return !s.gate && (s.kind == 5 || s.kind == 11) ? CLAP_PROCESS_SLEEP : CLAP_PROCESS_CONTINUE;
    }
    static const void* extension(const clap_plugin_t* plugin, const char* id) {
        static const clap_plugin_audio_ports_t audio{
            [](const clap_plugin_t* p, bool input) -> uint32_t {
                get(p).main();
                const uint32_t base = input ? (get(p).kind == 1 || get(p).kind == 13 ? 1 : 0) : 1;
                const char* env = std::strcmp(FIXTURE_VERSION, "2") == 0
                    ? (input ? std::getenv("KICK_FIXTURE_V2_EXTRA_INS") : std::getenv("KICK_FIXTURE_V2_EXTRA_OUTS"))
                    : (input ? std::getenv("KICK_FIXTURE_V1_EXTRA_INS") : std::getenv("KICK_FIXTURE_V1_EXTRA_OUTS"));
                const unsigned long raw = env ? std::strtoul(env, nullptr, 10) : 0UL;
                const uint32_t extra = static_cast<uint32_t>(raw > 16UL ? 16UL : raw);
                return base + extra;
            },
            [](const clap_plugin_t* p, uint32_t i, bool input, clap_audio_port_info_t* out) {
                auto& s = get(p); s.main();
                const uint32_t base = input ? (s.kind == 1 || s.kind == 13 ? 1 : 0) : 1;
                const char* env = std::strcmp(FIXTURE_VERSION, "2") == 0
                    ? (input ? std::getenv("KICK_FIXTURE_V2_EXTRA_INS") : std::getenv("KICK_FIXTURE_V2_EXTRA_OUTS"))
                    : (input ? std::getenv("KICK_FIXTURE_V1_EXTRA_INS") : std::getenv("KICK_FIXTURE_V1_EXTRA_OUTS"));
                const unsigned long raw = env ? std::strtoul(env, nullptr, 10) : 0UL;
                const uint32_t extra = static_cast<uint32_t>(raw > 16UL ? 16UL : raw);
                const uint32_t total = base + extra;
                if (i >= total) return false;
                *out = {};
                if (i < base) {
                    out->id = 0; std::strcpy(out->name, "Main"); out->flags = CLAP_AUDIO_PORT_IS_MAIN;
#ifdef FIXTURE_v2_ports
                    const bool mono = false;
#else
                    const bool mono = s.kind == 0;
#endif
                    out->channel_count = mono ? 1 : 2; out->port_type = mono ? CLAP_PORT_MONO : CLAP_PORT_STEREO;
                } else {
                    const uint32_t n = i - base + 1;
                    out->id = n;
                    std::snprintf(out->name, sizeof(out->name), "%s %u", input ? "Side" : "Bus", n);
                    out->flags = 0;
                    out->channel_count = 2; out->port_type = CLAP_PORT_STEREO;
                }
                out->in_place_pair = CLAP_INVALID_ID; return true;
            }};
        static const clap_plugin_note_ports_t notes{
            [](const clap_plugin_t*, bool input) -> uint32_t { return input ? 1 : 0; },
            [](const clap_plugin_t* p, uint32_t i, bool input, clap_note_port_info_t* out) {
                if (i || !input) return false;
                *out = {}; out->id = 0;
                // KICK_FIXTURE_PREFER_CLAP: the MIDI instrument declares both dialects and prefers CLAP, as the first-party engines do.
                const bool midiOnly = get(p).kind == 2 && !std::getenv("KICK_FIXTURE_PREFER_CLAP");
                out->supported_dialects = midiOnly ? CLAP_NOTE_DIALECT_MIDI : CLAP_NOTE_DIALECT_CLAP | CLAP_NOTE_DIALECT_MIDI;
                out->preferred_dialect = midiOnly ? CLAP_NOTE_DIALECT_MIDI : CLAP_NOTE_DIALECT_CLAP;
                return true;
            }};
        static const clap_plugin_params_t params{
            [](const clap_plugin_t* p) -> uint32_t { return get(p).kind == 8 ? 4 : 2 + FIXTURE_ADDED; },
            [](const clap_plugin_t* p, uint32_t index, clap_param_info_t* out) {
                get(p).main();
                if (get(p).kind == 8 && (index == 2 || index == 3)) {
                    *out = {}; out->id = index == 2 ? 8 : 9; out->cookie = &get(p);
                    std::strcpy(out->name, index == 2 ? "Toggle" : "Mode");
                    out->flags = CLAP_PARAM_IS_STEPPED | CLAP_PARAM_IS_AUTOMATABLE;
                    if (index == 2 && get(p).shownMode >= 2) out->flags |= CLAP_PARAM_IS_HIDDEN; // modes 2 and up have no toggle
                    if (index == 3) out->flags |= CLAP_PARAM_IS_ENUM;
                    if (index == 2 && variable("KICK_FIXTURE_FIXED_TOGGLE")) out->flags &= ~CLAP_PARAM_IS_AUTOMATABLE;
                    if (index == 2 && get(p).shownMode == 3 && variable("KICK_FIXTURE_UI_TABS")) out->default_value = 1; // mode 3's own default, as a loaded model's
                    out->min_value = 0; out->max_value = index == 2 ? 1 : 4; return true;
                }
#if defined(FIXTURE_v2_added) || defined(FIXTURE_v2_added_loud)
                if (index == 2 && get(p).kind != 8) {
                    *out = {}; out->id = 45; out->cookie = &get(p); std::strcpy(out->name, "Added");
                    out->min_value = 0; out->max_value = 1; out->default_value = FIXTURE_ADDED_DEFAULT; out->flags = CLAP_PARAM_IS_AUTOMATABLE; return true;
                }
#endif
                if (index > 1) return false;
                *out = {}; out->id = index ? 99 : 7; out->cookie = &get(p);
                std::strcpy(out->name, index ? "Read only" : "Gain");
                out->min_value = 0; out->max_value = 1; out->default_value = .5;
                if (std::getenv("KICK_FIXTURE_BAD_DEFAULT")) out->default_value = index ? 1e34 : std::numeric_limits<double>::quiet_NaN();
                // The effect never adds its gain's modulation, so it does not claim to take it.
                out->flags = index ? CLAP_PARAM_IS_READONLY : CLAP_PARAM_IS_AUTOMATABLE | (get(p).kind == 1 ? 0 : CLAP_PARAM_IS_MODULATABLE);
                return true;
            },
            [](const clap_plugin_t* p, clap_id id, double* value) { get(p).main(); if (id == 8) *value = get(p).toggle; else if (id == 9) *value = get(p).mode; else if (id == 99 && std::getenv("KICK_FIXTURE_READONLY_DRIFT")) *value = get(p).drift - 1; else if (id == 7 || id == 99) *value = get(p).gain; else if (id == 45 && FIXTURE_ADDED) *value = get(p).added; else return false; return true; },
            [](const clap_plugin_t* p, clap_id id, double value, char* out, uint32_t size) {
                if (id == 8 && get(p).kind == 8) std::snprintf(out, size, "%s", value > .5 ? "1.5 s" : "250 ms"); // its stage's time, with units
                else std::snprintf(out, size, "%.2f", value);
                // KICK_FIXTURE_SELF_WAKE: the sleep instrument wakes itself, as a plugin whose own thread has something to
                // play (worker-rest-diff): asked for a text on the main thread, it asks for a block and sounds .25 in it.
                // With the variable "flush" it asks for a parameter flush instead (worker-sleep).
                if (const char* wake = get(p).kind == 5 ? std::getenv("KICK_FIXTURE_SELF_WAKE") : nullptr) {
                    auto& s = get(p); s.selfWoken = true;
                    if (std::strcmp(wake, "flush")) s.host->request_process(s.host);
                    else static_cast<const clap_host_params_t*>(s.host->get_extension(s.host, CLAP_EXT_PARAMS))->request_flush(s.host);
                }
                return true;
            },
            [](const clap_plugin_t*, clap_id, const char* text, double* value) { *value = std::atof(text); return true; },
            [](const clap_plugin_t* p, const clap_input_events_t* in, const clap_output_events_t*) {
                get(p).audio(); for (uint32_t i = 0; i < in->size(in); ++i) get(p).event(in->get(in, i));
            }};
        static const clap_plugin_state_t state{
            [](const clap_plugin_t* p, const clap_ostream_t* out) {
                get(p).main();
#ifdef FIXTURE_held_state
                savingState.store(true);
                while (!releaseState.load()) std::this_thread::yield();
                savingState.store(false);
#endif
                // Exercise short writes and a genuinely opaque payload.
                const double value = get(p).gain;
                const auto* bytes = reinterpret_cast<const uint8_t*>(&value);
                for (size_t i = 0; i < sizeof(value); ++i) if (out->write(out, bytes + i, 1) != 1) return false;
                auto asset = get(p).asset;
                if (!asset.empty() && asset[0] == '\x03') asset += "process " + std::to_string(get(p).processCount.load()) + ' ' + std::to_string(get(p).processGot.load()) + '\n';
                std::string choices;
                for (const auto& pk : get(p).pickers) if (!pk.chosenId.empty()) {
                    choices += pk.id; choices.push_back('\0');
                    choices += "org.kick.test.model"; choices.push_back('\0');
                    choices += pk.chosenId; choices.push_back('\0');
                    choices += pk.chosenSha256; choices.push_back('\0');
                }
                if (!choices.empty()) asset = '\x06' + choices + (asset.empty() ? std::string() : '\x07' + asset);
                if (!asset.empty() && out->write(out, asset.data(), asset.size()) != int64_t(asset.size())) return false;
                return !(get(p).kind == 10 && value > .65);
            },
            [](const clap_plugin_t* p, const clap_istream_t* in) {
                auto& s = get(p); s.main(); if (s.active) ++threadErrors;
                // One slow load, for hosts' reply timeouts: when the file named here exists, it is removed and the load takes 6 s.
                if (const char* once = variable("KICK_FIXTURE_SLOW_LOAD_ONCE")) if (std::remove(once) == 0) std::this_thread::sleep_for(std::chrono::seconds(6));
                // Refuses every load while the file named here exists, for tests of what a host does with a refused state. A file
                // holding a number refuses that many loads, then removes itself: a test that must not race a restarting worker's
                // retries (a host gives up after a few within a minute) lets it take the state on its own.
                // Refuses only the Nth load from now while the file named here holds N (each load counts it down, in any process).
                if (const char* nth = std::getenv("KICK_FIXTURE_REFUSE_NTH")) if (std::filesystem::exists(nth))
                {
                    int left = 0; { std::ifstream f(nth); f >> left; }
                    { std::ofstream f(nth, std::ios::trunc); f << left - 1; }
                    if (left == 1) return false;
                }
                // KICK_FIXTURE_CRASH_STATE=FILE: while the file exists, a state load ends the process (in a worker only).
                if (const char* crash = std::getenv("KICK_FIXTURE_CRASH_STATE")) if (std::filesystem::exists(crash)) std::_Exit(3);
                if (const char* refuse = std::getenv("KICK_FIXTURE_REFUSE_STATE")) if (std::filesystem::exists(refuse))
                {
                    int left = 0; { std::ifstream f(refuse); f >> left; }
                    if (left == 1) std::filesystem::remove(refuse); else if (left > 1) { std::ofstream f(refuse, std::ios::trunc); f << left - 1; }
                    return false;
                }
                double value = 0;
                if (in->read(in, &value, sizeof(value)) != sizeof(value) || !std::isfinite(value)) return false;
                s.noteSeed = 1; // loaded inactive (checked above), so the audio thread is not running
#ifdef FIXTURE_v2_changed
                value *= .5;
#endif
#ifdef FIXTURE_v2_hang
                std::this_thread::sleep_for(std::chrono::seconds(120));
#endif
#ifdef FIXTURE_v2_hog
                { const size_t n = size_t(1) << 30; auto* m = new char[n]; for(size_t i = 0; i < n; i += 4096) m[i] = 1; static volatile char* keep; keep = m; std::this_thread::sleep_for(std::chrono::seconds(5)); }
#endif
                // After the gain, optionally a sound asset ("library\0path"), which must resolve, as a
                // sampler's state with a library reference must (RFC 0009).
                std::string asset; char chunk[256]; int64_t got;
                while ((got = in->read(in, chunk, sizeof chunk)) > 0) asset.append(chunk, size_t(got));
                // A private picker block: four NUL-ended fields per choice, then an optional old asset after \x07.
                if (!asset.empty() && asset[0] == '\x06') {
#ifdef FIXTURE_RESOLVES_MODELS
                    const bool resolve = true;
#else
                    const bool resolve = false;
#endif
                    size_t cursor = 1;
                    auto field = [&](size_t& at, std::string& out) {
                        if (at >= asset.size()) return false;
                        const auto end = asset.find('\0', at);
                        if (end == std::string::npos) return false;
                        out = asset.substr(at, end - at);
                        at = end + 1;
                        return true;
                    };
                    while (cursor < asset.size() && asset[cursor] != '\x07') {
                        std::string picker, type, id, sha256;
                        if (!field(cursor, picker) || !field(cursor, type) || !field(cursor, id) || !field(cursor, sha256) ||
                            picker.empty() || type.empty() || id.empty() || sha256.empty()) return false;
                        if (!s.restore(picker, type, id, sha256, resolve)) return false;
                    }
                    if (cursor < asset.size() && asset[cursor] == '\x07') ++cursor;
                    asset = asset.substr(cursor);
                }
                // Or "\x01" and a file's absolute path: a file it makes ("recorded take", if none is there), kept through oscairn.assets
                // draft 3's create, its state naming the reference from then on.
                if (asset.size() > 1 && asset[0] == '\x01') {
                    const auto* assets = static_cast<const oscairn_host_assets_t*>(s.host->get_extension(s.host, OSCAIRN_EXT_ASSETS));
                    oscairn_asset_ref_t ref{}; char message[256];
                    if (!std::ifstream(asset.c_str() + 1)) std::ofstream(asset.c_str() + 1) << "recorded take";
                    if (!assets || !assets->create || !assets->create(s.host, asset.c_str() + 1, &ref, message, sizeof message)) return false;
                    asset = std::string(ref.library) + '\0' + ref.path;
                }
                // Or "\x02", a library ID, NUL and a minimum version: asked of oscairn.assets'
                // library_root, its answer (empty when it returned false) kept after another NUL,
                // so the saved state shows what the host said.
                if (asset.size() > 1 && asset[0] == '\x02') {
                    const auto* assets = static_cast<const oscairn_host_assets_t*>(s.host->get_extension(s.host, OSCAIRN_EXT_ASSETS));
                    const auto zero = asset.find('\0'), end = asset.find('\0', zero == std::string::npos ? zero : zero + 1);
                    if (!assets || !assets->library_root || zero == std::string::npos) return false;
                    const auto library = asset.substr(1, zero - 1), minVersion = asset.substr(zero + 1, end == std::string::npos ? end : end - zero - 1);
                    char root[2048];
                    const bool found = assets->library_root(s.host, library.c_str(), minVersion.c_str(), root, sizeof root);
                    s.gain = value; s.asset = '\x02' + library + '\0' + minVersion + '\0' + (found ? root : ""); return true;
                }
                // Or "\x03", an item type's ID, NUL and a highest version: listed through oscairn.assets draft 5's
                // item_count and item_get, each item's fields kept after another NUL (one line each, tab-separated, then
                // whether item_get past the end said true), and asked again from process(), whose answers the save adds.
                if (asset.size() > 1 && asset[0] == '\x03') {
                    const auto* assets = static_cast<const oscairn_host_assets_t*>(s.host->get_extension(s.host, OSCAIRN_EXT_ASSETS));
                    const auto zero = asset.find('\0'), end = asset.find('\0', zero == std::string::npos ? zero : zero + 1);
                    if (!assets || !assets->item_count || !assets->item_get || zero == std::string::npos) return false;
                    const auto type = asset.substr(1, zero - 1), maxVersion = asset.substr(zero + 1, end == std::string::npos ? end : end - zero - 1);
                    const auto n = assets->item_count(s.host, type.c_str(), uint32_t(std::strtoul(maxVersion.c_str(), nullptr, 10)));
                    std::string listed = std::to_string(n) + '\n';
                    oscairn_item_t item;
                    for (uint32_t i = 0; i < n; ++i) {
                        if (!assets->item_get(s.host, i, &item)) return false;
                        for (const char* f : {item.type, item.id, item.name, item.sha256, item.library, item.path}) listed += std::string(f) + '\t';
                        listed += std::to_string(item.version) + '\n';
                    }
                    listed += std::string("past ") + (assets->item_get(s.host, n, &item) ? "1" : "0") + '\n';
                    s.listing = assets; std::snprintf(s.listType, sizeof s.listType, "%s", type.c_str());
                    s.processCount = UINT32_MAX; s.processGot = -1;
                    s.gain = value; s.asset = '\x03' + type + '\0' + maxVersion + '\0' + listed; return true;
                }
                if (!asset.empty()) {
                    const auto zero = asset.find('\0');
                    const auto* assets = static_cast<const oscairn_host_assets_t*>(s.host->get_extension(s.host, OSCAIRN_EXT_ASSETS));
                    if (zero == std::string::npos || !assets) return false;
                    oscairn_asset_ref_t ref{}; char path[2048], message[256];
                    std::snprintf(ref.library, sizeof ref.library, "%s", asset.substr(0, zero).c_str());
                    std::snprintf(ref.path, sizeof ref.path, "%s", asset.substr(zero + 1).c_str());
                    if (!assets->resolve(s.host, &ref, path, sizeof path, message, sizeof message)) return false;
                }
                s.gain = value; s.asset = asset; return true;
            }};
        static const clap_plugin_latency_t latency{[](const clap_plugin_t*) -> uint32_t { return 13; }};
        static const clap_plugin_timer_support_t timers{[](const clap_plugin_t* p, clap_id id) {
            auto& s = get(p); s.main();
            auto* hostTimers = static_cast<const clap_host_timer_support_t*>(s.host->get_extension(s.host, CLAP_EXT_TIMER_SUPPORT));
            if (id == s.turning) {
                // An ask of the engine from the window: refused in a worker between requests, whose socket it would break.
                const auto* assets = static_cast<const oscairn_host_assets_t*>(s.host->get_extension(s.host, OSCAIRN_EXT_ASSETS));
                char root[64]; if (assets && assets->library_root) assets->library_root(s.host, "org.kick.test.none", "", root, sizeof root);
                s.gain = std::min(.9, s.gain + .001); return;
            }
            if (!hostTimers->unregister_timer(s.host, id)) ++threadErrors;
            ++callbackCalls;
        }};
        if (!std::strcmp(id, CLAP_EXT_AUDIO_PORTS)) return &audio;
        if (!std::strcmp(id, CLAP_EXT_NOTE_PORTS)) return &notes;
        if (!std::strcmp(id, CLAP_EXT_PARAMS)) return &params;
        // The stepped fixture's editor hints, some that fit their parameters and some that do
        // not, which the host must replace with "the host decides". Its Mode is an FM view's
        // algorithm, whose routing has operator 2 modulate operator 1 at odd values, and its
        // Toggle the time of operator 2's first envelope stage: 250 ms off and 2 s on (its value
        // text says 1.5 s, so a host reading seconds() and one reading the texts differ).
        static const oscairn_plugin_ui_t ui{[](const clap_plugin_t*, clap_id id, oscairn_param_hint_t* hint) {
            if (std::getenv("KICK_FIXTURE_UI_INDEX")) { // indexes past an operator's eighth: a zone's or an element's to 32 are kept, an operator's and any past 32 are not
                switch (id) {
                case 7: *hint = {OSCAIRN_WIDGET_AUTO, 0, CLAP_INVALID_ID, 0, 0, 3, OSCAIRN_FIELD_KEY_LOW, 12}; return true;
                case 8: *hint = {OSCAIRN_WIDGET_AUTO, 0, CLAP_INVALID_ID, 0, 0, 3, OSCAIRN_FIELD_LEFT_CURVE, 32}; return true;
                case 9: *hint = {OSCAIRN_WIDGET_AUTO, 0, CLAP_INVALID_ID, 0, 0, 3, OSCAIRN_FIELD_OPERATOR_LEVEL, 12}; return true;
                case 99: *hint = {OSCAIRN_WIDGET_AUTO, 0, CLAP_INVALID_ID, 0, 0, 3, OSCAIRN_FIELD_BREAKPOINT, 33}; return true;
                default: return false;
                }
            }
            switch (id) {
            case 7: *hint = {OSCAIRN_WIDGET_RANGE, 1, 99, 0, OSCAIRN_ROLE_CUTOFF, 2, 4242, 0}; return true; // a range up to "Read only": fits; the cutoff; no such field
            case 8: *hint = {OSCAIRN_WIDGET_SWITCH, 2, CLAP_INVALID_ID, 5, 0, 1, OSCAIRN_FIELD_TIME_1, 2}; return true; // two values: fits; grouped
            case 9: *hint = {OSCAIRN_WIDGET_SWITCH, 3, CLAP_INVALID_ID, 5, 0, 1, OSCAIRN_FIELD_ALGORITHM, 0}; return true; // five values: no switch
            case 99: *hint = {42, 0, CLAP_INVALID_ID, 0, 4242, 1, OSCAIRN_FIELD_ALGORITHM, 9}; return true; // no such widget, role or operator; not stepped
            default: return false;
            }
        }, [](const clap_plugin_t*, clap_id id, uint32_t value, oscairn_fm_algorithm_t* a) {
            if (id != 9 || value > 4) return false;
            *a = {}; a->inputs[0] = value % 2 ? 2 : 0; a->carriers = value % 2 ? 1 : 3; a->feedback_from = a->feedback_to = 2;
            return true;
        }, [](const clap_plugin_t*, clap_id id, double value, double* seconds) {
            if (id != 8) return false;
            *seconds = value > .5 ? 2 : .25;
            return true;
        }, [](const clap_plugin_t*) -> uint32_t { return variable("KICK_FIXTURE_UI_TABS") ? 5 : 0; },
        // KICK_FIXTURE_UI_TABS: two pages, the first with two tabs (the second's name mode 3's own), and an entry it has none for;
        // Gain on the page itself, Toggle and Mode on the tabs; icons for Mode's values, one the host does not know, and
        // for Gain, which is not stepped.
        [](const clap_plugin_t* p, uint32_t index, oscairn_ui_tab_t* tab) {
            static const struct { uint32_t id, parent; const char* name; } entries[]{{1, 0, "Tone"}, {11, 1, "Switch"}, {2, 0, "Drive"}, {12, 1, "Modes"}};
            if (index >= 4) return false;
            *tab = {entries[index].id, entries[index].parent, {}};
            std::strcpy(tab->name, index == 3 && get(p).shownMode == 3 ? "Mode 3" : entries[index].name);
            return true;
        }, [](const clap_plugin_t*, clap_id id, uint32_t* tab) {
            if (id != 7 && id != 8 && id != 9) return false;
            *tab = id == 7 ? 1 : id == 8 ? 11 : 12;
            return true;
        }, [](const clap_plugin_t*, clap_id id, double value, uint32_t* icon) {
            static const uint32_t icons[]{OSCAIRN_ICON_SINE, OSCAIRN_ICON_SAW, 4242, OSCAIRN_ICON_NOISE};
            if (!variable("KICK_FIXTURE_UI_TABS") || (id != 7 && id != 9) || value > 3) return false;
            *icon = icons[int(value)];
            return true;
        }};
        // KICK_FIXTURE_UI_DRAFT_3, _4 and _5: offered as draft 3, 4 or 5, as a plugin built before views,
        // before seconds() or before tabs and icons (draft 6's members); its prefix is the same.
        const char* draft = std::getenv("KICK_FIXTURE_UI_DRAFT_3") ? OSCAIRN_EXT_UI_DRAFT_3 : std::getenv("KICK_FIXTURE_UI_DRAFT_4") ? OSCAIRN_EXT_UI_DRAFT_4
                          : std::getenv("KICK_FIXTURE_UI_DRAFT_5") ? OSCAIRN_EXT_UI_DRAFT_5 : OSCAIRN_EXT_UI;
        if (!std::strcmp(id, draft)) return get(plugin).kind == 8 ? &ui : nullptr;
        if (!std::strcmp(id, CLAP_EXT_STATE)) return get(plugin).kind == 9 ? nullptr : &state;
        if (!std::strcmp(id, CLAP_EXT_LATENCY)) return &latency;
        if (!std::strcmp(id, CLAP_EXT_TIMER_SUPPORT)) return &timers;
        // Presets: "quiet" and "bright" inside the plugin; a preset file holds its gain as text.
        static const clap_plugin_preset_load_t presets{[](const clap_plugin_t* p, uint32_t kind, const char* location, const char* key) {
            auto& s = get(p); s.main();
            double value = -1;
            if (kind == CLAP_PRESET_DISCOVERY_LOCATION_PLUGIN && key) value = !std::strcmp(key, "quiet") ? .25 : !std::strcmp(key, "bright") ? .75 : -1;
            else if (kind == CLAP_PRESET_DISCOVERY_LOCATION_FILE && location) { std::ifstream file(location); file >> value; }
            auto* host = static_cast<const clap_host_preset_load_t*>(s.host->get_extension(s.host, CLAP_EXT_PRESET_LOAD));
            if (!(value >= 0 && value <= 1)) { if (host) host->on_error(s.host, kind, location, key, 0, "no such preset"); return false; }
            s.gain = value;
            if (host) host->loaded(s.host, kind, location, key);
            return true;
        }};
        if (!std::strcmp(id, CLAP_EXT_PRESET_LOAD)) return &presets;
        // clap.render: each mode the host sets is appended, as a line, to the file
        // KICK_FIXTURE_RENDER_LOG names; KICK_FIXTURE_HARD_REALTIME: it must run in real time.
        static const clap_plugin_render_t render{
            [](const clap_plugin_t* p) { get(p).main(); return std::getenv("KICK_FIXTURE_HARD_REALTIME") != nullptr; },
            [](const clap_plugin_t* p, clap_plugin_render_mode mode) {
                auto& s = get(p); s.main(); if (s.processing) ++threadErrors;
                s.offlineRender = mode == CLAP_RENDER_OFFLINE;
                if (const char* log = std::getenv("KICK_FIXTURE_RENDER_LOG"))
                    std::ofstream(log, std::ios::app) << (mode == CLAP_RENDER_OFFLINE ? "offline" : "realtime") << '\n';
                return true;
            }};
        if (!std::strcmp(id, CLAP_EXT_RENDER)) return &render;
        static const oscairn_plugin_memory_t memory{
            [](const clap_plugin_t* p, double rate, uint32_t, oscairn_memory_t* out) {
                auto& s = get(p); s.main(); if (s.active) ++threadErrors;
                *out = {sharedBytes(s.gain), contextBytes(s.gain, rate), 0}; return true;
            },
            [](const clap_plugin_t* p, oscairn_memory_t* out) {
                auto& s = get(p); s.main(); if (!s.active) return false;
                std::lock_guard held(engineLock);
                *out = {s.shared ? s.shared->size() : 0, s.context.size(), 0}; return true;
            }};
        if (!std::strcmp(id, OSCAIRN_EXT_MEMORY)) return get(plugin).kind == 13 ? &memory : nullptr;
        // With KICK_FIXTURE_MEMORY_CONTEXTS, the memory fixture is also an engine: its effect
        // contexts share the engine's bytes and keep them alive after the originating instance is
        // destroyed (oscairn.effect-contexts). Gated: a host's effect-context accounting differs.
        static const oscairn_plugin_effect_contexts_t contexts{
            [](const clap_plugin_t* p, const clap_host_t* host) -> const clap_plugin_t* {
                auto& parent = get(p); if (parent.kind != 13) return nullptr;
                return &(new Plugin(host, 13))->api;
            },
            [](const clap_plugin_t* p, oscairn_effect_resources_t* out) {
                auto& s = get(p); s.main();
                *out = {sharedBytes(s.gain), s.context.size(), 4, unsigned(memoryInstances.load()), s.active}; return true;
            }};
        if (!std::strcmp(id, OSCAIRN_EXT_EFFECT_CONTEXTS))
            return get(plugin).kind == 13 && std::getenv("KICK_FIXTURE_MEMORY_CONTEXTS") ? &contexts : nullptr;
        static const clap_plugin_gui_t gui{
            [](const clap_plugin_t*, const char* api, bool floating) {
#ifdef __linux__
                if (std::getenv("KICK_FIXTURE_X11")) return !floating && embeds(api);
#endif
                (void)api; return floating;
            },
            [](const clap_plugin_t*, const char**, bool*) { return false; },
            [](const clap_plugin_t* p, const char* api, bool floating) {
                auto& s = get(p); s.main(); if (guiOwner) return false;
#ifdef __linux__
                if (!floating) {
                    const auto* fds = static_cast<const clap_host_posix_fd_support_t*>(s.host->get_extension(s.host, CLAP_EXT_POSIX_FD_SUPPORT));
                    if (!embeds(api) || !x11.open()) return false;
                    if (!fds->register_fd(s.host, x11.descriptor(), CLAP_POSIX_FD_READ)) { x11.close(); return false; }
                }
#else
                if (!floating) return false;
#endif
                (void)api;
                if (std::getenv("KICK_FIXTURE_GUI_TURN"))
                    static_cast<const clap_host_timer_support_t*>(s.host->get_extension(s.host, CLAP_EXT_TIMER_SUPPORT))->register_timer(s.host, 5, &s.turning);
                guiOwner = &s; return true;
            },
            [](const clap_plugin_t* p) {
                auto& s = get(p); s.main(); if (guiOwner != &s) ++threadErrors; guiOwner = nullptr; guiShown = false;
                if (s.turning != CLAP_INVALID_ID) static_cast<const clap_host_timer_support_t*>(s.host->get_extension(s.host, CLAP_EXT_TIMER_SUPPORT))->unregister_timer(s.host, s.turning);
                s.turning = CLAP_INVALID_ID;
#ifdef __linux__
                if (x11.connection) {
                    static_cast<const clap_host_posix_fd_support_t*>(s.host->get_extension(s.host, CLAP_EXT_POSIX_FD_SUPPORT))->unregister_fd(s.host, x11.descriptor());
                    x11.close();
                }
#endif
            },
            [](const clap_plugin_t*, double) { return false; },
#ifdef __linux__
            [](const clap_plugin_t*, uint32_t* w, uint32_t* h) { *w = x11.width; *h = x11.height; return x11.connection != nullptr; },
            [](const clap_plugin_t*) { return x11.connection != nullptr; },
            [](const clap_plugin_t*, clap_gui_resize_hints_t*) { return false; },
            [](const clap_plugin_t*, uint32_t* w, uint32_t*) { *w -= *w % 10; return true; }, // widths in tens
            [](const clap_plugin_t*, uint32_t w, uint32_t h) { if (!x11.connection) return false; x11.size(w, h); return true; },
            [](const clap_plugin_t*, const clap_window_t* w) { if (!x11.connection) return false; x11.embed(uint32_t(w->x11)); return true; },
#else
            [](const clap_plugin_t*, uint32_t*, uint32_t*) { return false; },
            [](const clap_plugin_t*) { return false; },
            [](const clap_plugin_t*, clap_gui_resize_hints_t*) { return false; },
            [](const clap_plugin_t*, uint32_t*, uint32_t*) { return false; },
            [](const clap_plugin_t*, uint32_t, uint32_t) { return false; },
            [](const clap_plugin_t*, const clap_window_t*) { return false; },
#endif
            [](const clap_plugin_t*, const clap_window_t*) { return false; },
            [](const clap_plugin_t* p, const char* title) { get(p).main(); guiTitle = title ? title : ""; },
            [](const clap_plugin_t* p) {
                auto& s = get(p); s.main(); if (guiOwner != &s) return false;
#ifdef __linux__
                if (x11.connection) x11.show(true);
#endif
                guiShown = true; return true;
            },
            [](const clap_plugin_t* p) {
                auto& s = get(p); s.main(); if (guiOwner != &s) return false;
#ifdef __linux__
                if (x11.connection) x11.show(false);
#endif
                guiShown = false; return true;
            }};
#ifdef _WIN32
        static const clap_plugin_gui_t embedded{
            [](const clap_plugin_t*, const char* api, bool floating) { return !floating && !std::strcmp(api, CLAP_WINDOW_API_WIN32); },
            gui.get_preferred_api,
            [](const clap_plugin_t* p, const char*, bool floating) {
                auto& s = get(p); s.main(); if (floating || guiOwner) return false;
                guiOwner = &s; guiScale = 1; guiWidth = 320; guiHeight = 200; return true;
            },
            [](const clap_plugin_t* p) { if (guiChild) DestroyWindow(guiChild); guiChild = nullptr; get(p).main(); guiOwner = nullptr; guiShown = false; },
            [](const clap_plugin_t*, double scale) {
                guiWidth = uint32_t(guiWidth * scale / guiScale + .5); guiHeight = uint32_t(guiHeight * scale / guiScale + .5); guiScale = scale; return true;
            },
            [](const clap_plugin_t*, uint32_t* w, uint32_t* h) { *w = guiWidth; *h = guiHeight; return true; },
            [](const clap_plugin_t*) { return true; },
            gui.get_resize_hints,
            [](const clap_plugin_t*, uint32_t* w, uint32_t* h) { *w = std::max(*w, 100u); *h = std::max(*h, 100u); return true; },
            [](const clap_plugin_t*, uint32_t w, uint32_t h) { guiWidth = w; guiHeight = h; return SetWindowPos(guiChild, nullptr, 0, 0, int(w), int(h), SWP_NOZORDER) != 0; },
            [](const clap_plugin_t*, const clap_window_t* parent) {
                guiChild = CreateWindowExW(0, L"STATIC", L"KICK", WS_CHILD | WS_VISIBLE, 0, 0, int(guiWidth), int(guiHeight), HWND(parent->win32), nullptr, nullptr, nullptr);
                return guiChild != nullptr;
            },
            gui.set_transient, gui.suggest_title, gui.show, gui.hide};
        if (!std::strcmp(id, CLAP_EXT_GUI) && get(plugin).kind == 1 && guiEmbeds()) return &embedded;
#elif defined(__linux__)
        static const clap_plugin_posix_fd_support_t descriptors{[](const clap_plugin_t* p, int, clap_posix_fd_flags_t) {
            auto& s = get(p); s.main(); if (guiOwner != &s || !x11.connection) return;
            if (const double at = x11.clicked(); at >= 0) s.gain = std::min(.9, at);
        }};
        if (!std::strcmp(id, CLAP_EXT_POSIX_FD_SUPPORT)) return get(plugin).kind == 1 ? &descriptors : nullptr;
#endif
        if (!std::strcmp(id, CLAP_EXT_GUI)) return get(plugin).kind == 1 ? &gui : nullptr;
        static const oscairn_plugin_item_choice_t itemChoice{
            [](const clap_plugin_t* p, const char* picker, const char* type, const oscairn_item_t* item, char* message, uint32_t message_capacity) -> bool {
                return get(p).setItem(picker, type, item, message, message_capacity);
            },
            [](const clap_plugin_t* p, const char* picker, char* id, char* sha256) -> bool {
                auto& s = get(p); s.main();
                if (!picker || !id || !sha256) return false;
                for (const auto& pk : s.pickers) {
                    if (!std::strcmp(pk.id, picker)) {
                        if (pk.chosenId.empty()) return false;
                        std::snprintf(id, 65, "%s", pk.chosenId.c_str());
                        std::snprintf(sha256, 65, "%s", pk.chosenSha256.c_str());
                        return true;
                    }
                }
                return false;
            }};
        if (!std::strcmp(id, OSCAIRN_EXT_ITEM_CHOICE)) return get(plugin).kind == 8 ? &itemChoice : nullptr;
        // Two feeds a host takes: "curve", which follows the parameters (the mode, then numbers that are not finite; mode 4
        // takes 400 ms), and "frames", which follows the state (how often it was read, and a count far past its room). The
        // rest it must leave out: a name and an id taken, a length of 0 and one too long, no name, and a count of feeds with no end.
        static const oscairn_plugin_widget_data_t widgetData{
            [](const clap_plugin_t* p) -> uint32_t { get(p).main(); return UINT32_MAX; },
            [](const clap_plugin_t* p, uint32_t index, oscairn_feed_info_t* info) -> bool {
                get(p).main();
                static const struct { clap_id id; const char* name; uint32_t length, follows; } all[]{
                    {40, "curve", 4, OSCAIRN_FEED_FOLLOWS_PARAMETERS}, {41, "frames", 8, OSCAIRN_FEED_FOLLOWS_STATE},
                    {42, "curve", 1, OSCAIRN_FEED_FOLLOWS_PARAMETERS}, {40, "taken", 1, OSCAIRN_FEED_FOLLOWS_PARAMETERS},
                    {43, "none", 0, OSCAIRN_FEED_FOLLOWS_PARAMETERS}, {44, "long", OSCAIRN_WIDGET_DATA_MAX_LENGTH + 1, OSCAIRN_FEED_FOLLOWS_PARAMETERS},
                    {45, "", 1, OSCAIRN_FEED_FOLLOWS_PARAMETERS}};
                if (index >= std::size(all)) return false;
                *info = {}; info->id = all[index].id; info->max_length = all[index].length; info->follows = all[index].follows;
                std::strcpy(info->name, all[index].name);
                return true;
            },
            [](const clap_plugin_t* p, clap_id feed, float* out, uint32_t capacity) -> uint32_t {
                auto& s = get(p); s.main();
                if (feed == 41) { for (uint32_t i = 0; i < capacity; ++i) out[i] = i ? -1.f : float(s.framesRead + 1); ++s.framesRead; return UINT32_MAX; }
                if (feed != 40 || capacity < 4) { ++threadErrors; return 0; }
                const double mode = s.mode;
                if (mode == 4) std::this_thread::sleep_for(std::chrono::milliseconds(400));
                out[0] = float(mode); out[1] = std::numeric_limits<float>::quiet_NaN(); out[2] = std::numeric_limits<float>::infinity();
                return 3;
            }};
        // oscairn.ui-channel: "level" and "notes" to the UI, "select" to the plugin; the rest a host must leave out (a name and
        // an id taken, a message too long, no name, no rate) and a count with no end. A write from the main thread is refused.
        static const oscairn_plugin_ui_channel_t uiChannel{
            [](const clap_plugin_t* p) -> uint32_t { get(p).main(); return UINT32_MAX; },
            [](const clap_plugin_t* p, uint32_t index, oscairn_ui_channel_info_t* info) -> bool {
                get(p).main();
                static const struct { clap_id id; const char* name; uint32_t direction, kind, type, size, rate; } all[]{
                    {50, "level", OSCAIRN_UI_CHANNEL_TO_UI, OSCAIRN_UI_CHANNEL_LATEST, OSCAIRN_UI_CHANNEL_FLOATS, 8, 30},
                    {51, "notes", OSCAIRN_UI_CHANNEL_TO_UI, OSCAIRN_UI_CHANNEL_QUEUE, OSCAIRN_UI_CHANNEL_BYTES, 4, 60},
                    {52, "select", OSCAIRN_UI_CHANNEL_TO_PLUGIN, OSCAIRN_UI_CHANNEL_QUEUE, OSCAIRN_UI_CHANNEL_FLOATS, 4, 10},
                    {53, "level", OSCAIRN_UI_CHANNEL_TO_UI, OSCAIRN_UI_CHANNEL_LATEST, OSCAIRN_UI_CHANNEL_FLOATS, 4, 30},
                    {50, "taken", OSCAIRN_UI_CHANNEL_TO_UI, OSCAIRN_UI_CHANNEL_LATEST, OSCAIRN_UI_CHANNEL_FLOATS, 4, 30},
                    {54, "huge", OSCAIRN_UI_CHANNEL_TO_UI, OSCAIRN_UI_CHANNEL_LATEST, OSCAIRN_UI_CHANNEL_BYTES, OSCAIRN_UI_CHANNEL_MAX_SIZE + 1, 30},
                    {55, "", OSCAIRN_UI_CHANNEL_TO_UI, OSCAIRN_UI_CHANNEL_LATEST, OSCAIRN_UI_CHANNEL_BYTES, 4, 30},
                    {56, "still", OSCAIRN_UI_CHANNEL_TO_UI, OSCAIRN_UI_CHANNEL_LATEST, OSCAIRN_UI_CHANNEL_BYTES, 4, 0}};
                if (index >= std::size(all)) return false;
                *info = {}; info->id = all[index].id; info->direction = all[index].direction; info->kind = all[index].kind;
                info->type = all[index].type; info->max_size = all[index].size; info->max_rate = all[index].rate;
                std::strcpy(info->name, all[index].name);
                return true;
            },
            [](const clap_plugin_t* p, clap_id channel, const void* data, uint32_t size) {
                auto& s = get(p); s.main();
                if (channel != 52 || size != 4) { ++threadErrors; return; }
                float v; std::memcpy(&v, data, 4); s.selected = v;
                if (s.uiHost && s.uiHost->write(s.host, 50, data, 4)) ++threadErrors; // not from process()
            }};
        static const oscairn_plugin_ui_channel_t uiChannelIncomplete{uiChannel.count, uiChannel.get, nullptr};
        if (!std::strcmp(id, OSCAIRN_EXT_UI_CHANNEL)) return get(plugin).kind != 8 ? nullptr : std::getenv("KICK_FIXTURE_UI_INCOMPLETE") ? &uiChannelIncomplete : &uiChannel;
        static const oscairn_plugin_widget_data_t widgetDataIncomplete{widgetData.feed_count, widgetData.feed, nullptr};
        if (!std::strcmp(id, OSCAIRN_EXT_WIDGET_DATA)) return get(plugin).kind != 8 ? nullptr : std::getenv("KICK_FIXTURE_FEEDS_INCOMPLETE") ? &widgetDataIncomplete : &widgetData;
        return nullptr;
    }
};
// Preset discovery: two presets inside the plugin for the MIDI fixture (and one for another
// plugin, which a host must not list for it), and *.kickpreset files in KICK_FIXTURE_PRESETS.
// With KICK_FIXTURE_PRESETS_HANG set, reading them hangs; KICK_FIXTURE_PRESETS_LOG names a file it notes each reading in.
const clap_preset_discovery_provider_descriptor_t presetProvider{CLAP_VERSION, "org.kick.test.presets", "Fixture presets", "Kick"};
const clap_preset_discovery_provider_t* createPresetProvider(const clap_preset_discovery_indexer_t* indexer)
{
    static clap_preset_discovery_provider_t provider{};
    provider.desc = &presetProvider;
    provider.provider_data = const_cast<clap_preset_discovery_indexer_t*>(indexer);
    provider.init = [](const clap_preset_discovery_provider_t* p) {
        auto* index = static_cast<const clap_preset_discovery_indexer_t*>(p->provider_data);
        const clap_preset_discovery_filetype_t type{"Fixture preset", nullptr, "kickpreset"};
        if (!index->declare_filetype(index, &type)) return false;
        const clap_preset_discovery_location_t factory{CLAP_PRESET_DISCOVERY_IS_FACTORY_CONTENT, "Factory", CLAP_PRESET_DISCOVERY_LOCATION_PLUGIN, nullptr};
        if (!index->declare_location(index, &factory)) return false;
        if (const char* folder = std::getenv("KICK_FIXTURE_PRESETS")) {
            const clap_preset_discovery_location_t user{CLAP_PRESET_DISCOVERY_IS_USER_CONTENT, "User", CLAP_PRESET_DISCOVERY_LOCATION_FILE, folder};
            if (!index->declare_location(index, &user)) return false;
        }
        // The asset library org.kick.test.factory 1.0 or later, when installed: its folder, found
        // through oscairn.assets' library_root on the indexer, as a fork finds its factory patches.
        const auto* assets = index->get_extension ? static_cast<const oscairn_host_assets_t*>(index->get_extension(index, OSCAIRN_EXT_ASSETS)) : nullptr;
        char root[4096];
        if (assets && assets->library_root && assets->library_root(index, "org.kick.test.factory", "1.0", root, sizeof root)) {
            const clap_preset_discovery_location_t library{CLAP_PRESET_DISCOVERY_IS_FACTORY_CONTENT, "Factory library", CLAP_PRESET_DISCOVERY_LOCATION_FILE, root};
            if (!index->declare_location(index, &library)) return false;
        }
        return true;
    };
    provider.destroy = [](const clap_preset_discovery_provider_t*) {};
    provider.get_metadata = [](const clap_preset_discovery_provider_t*, uint32_t kind, const char* location, const clap_preset_discovery_metadata_receiver_t* r) {
        const clap_universal_plugin_id_t midi{"clap", "org.kick.test.midi"}, synth{"clap", "org.kick.test.synth"};
        if (const char* log = std::getenv("KICK_FIXTURE_PRESETS_LOG")) std::ofstream(log, std::ios::app) << "asked " << getpid() << "\n"; // a line per reading, with the reader's process
        if (std::getenv("KICK_FIXTURE_PRESETS_HANG")) std::this_thread::sleep_for(std::chrono::seconds(20));
        if (kind == CLAP_PRESET_DISCOVERY_LOCATION_PLUGIN) {
            if (!r->begin_preset(r, "Quiet", "quiet")) return true;
            r->add_plugin_id(r, &midi);
            if (!r->begin_preset(r, "Bright", "bright")) return true;
            r->add_plugin_id(r, &midi);
            if (!r->begin_preset(r, "Synth only", "synth")) return true;
            r->add_plugin_id(r, &synth);
            return true;
        }
        if (!location) return false;
        const auto name = std::filesystem::path(location).stem().string();
        if (r->begin_preset(r, name.c_str(), nullptr)) r->add_plugin_id(r, &midi);
        return true;
    };
    provider.get_extension = [](const clap_preset_discovery_provider_t*, const char*) -> const void* { return nullptr; };
    return &provider;
}
const clap_preset_discovery_factory_t presetFactory{
    [](const clap_preset_discovery_factory_t*) -> uint32_t { return 1; },
    [](const clap_preset_discovery_factory_t*, uint32_t index) -> const clap_preset_discovery_provider_descriptor_t* { return index ? nullptr : &presetProvider; },
    [](const clap_preset_discovery_factory_t*, const clap_preset_discovery_indexer_t* indexer, const char* id) -> const clap_preset_discovery_provider_t* {
        return std::strcmp(id, presetProvider.id) ? nullptr : createPresetProvider(indexer);
    }};
const clap_plugin_factory_t factory{
    [](const clap_plugin_factory_t*) -> uint32_t { return 14; },
    [](const clap_plugin_factory_t*, uint32_t index) -> const clap_plugin_descriptor_t* { return index < 14 ? &descriptors[index] : nullptr; },
    [](const clap_plugin_factory_t*, const clap_host_t* host, const char* id) -> const clap_plugin_t* {
        for (int i = 0; i < 14; ++i) if (!std::strcmp(id, ids[i])) return &(new Plugin(host, i))->api;
        return nullptr;
    }};
}
extern "C" {
CLAP_EXPORT void fixture_block_process() { enteredProcess=false; releaseProcess=false; blockProcess=true; }
CLAP_EXPORT bool fixture_entered_process() { return enteredProcess.load(); }
CLAP_EXPORT void fixture_release_process() { releaseProcess=true; }
CLAP_EXPORT bool fixture_saving_state() { return savingState.load(); }
CLAP_EXPORT void fixture_release_state() { releaseState.store(true); }
CLAP_EXPORT int fixture_thread_errors() { return threadErrors.load(); }
CLAP_EXPORT double fixture_activated_rate() { return activatedRate.load(); }
CLAP_EXPORT int fixture_entry_users() { return entryUsers.load(); }
CLAP_EXPORT int fixture_process_calls() { return processCalls.load(); }
CLAP_EXPORT int fixture_callback_calls() { return callbackCalls.load(); }
// The effect's window: 0 none, 1 hidden, 2 shown; its title. Main thread.
CLAP_EXPORT int fixture_gui_state() { return guiOwner ? 1 + guiShown : 0; }
CLAP_EXPORT const char* fixture_gui_title() { return guiTitle.c_str(); }
// The effect asking its host, as a plugin's window does: 0 hide, 1 show, 2 closed and destroyed, 3 resize.
CLAP_EXPORT bool fixture_gui_request(int what) {
    if (!guiOwner) return false;
    const auto* host = guiOwner->host;
    const auto* gui = static_cast<const clap_host_gui_t*>(host->get_extension(host, CLAP_EXT_GUI));
    if (!gui) return false;
    switch (what) {
    case 0: return gui->request_hide(host);
    case 1: return gui->request_show(host);
    case 2: guiShown = false; gui->closed(host, true); return true;
    default:
        if (!gui->request_resize(host, 300, 200)) return false;
#ifdef _WIN32
        guiWidth = 300; guiHeight = 200; // the host resizes its window, the plugin its own
        SetWindowPos(guiChild, nullptr, 0, 0, 300, 200, SWP_NOZORDER);
#endif
        return true;
    }
}
CLAP_EXPORT const clap_plugin_entry_t clap_entry{
    CLAP_VERSION,
    [](const char*) {
#ifdef FIXTURE_crash
        std::fputs("fixture: crashing during scan\n", stderr);
        std::abort();
#elif defined(FIXTURE_hang)
        std::this_thread::sleep_for(std::chrono::seconds(20));
#elif defined(FIXTURE_hog)
        { auto* memory = new char[size_t(2) << 30]; memory[0] = 1; static volatile char* keep; keep = memory; } // 2 GiB while scanned
#endif
        ++entryUsers; return true;
    },
    [] { --entryUsers; },
    [](const char* id) -> const void* {
        if (!std::strcmp(id, CLAP_PLUGIN_FACTORY_ID)) return &factory;
        if (!std::strcmp(id, CLAP_PRESET_DISCOVERY_FACTORY_ID)) return &presetFactory;
        return nullptr;
    }};
}
