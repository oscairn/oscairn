// SPDX-License-Identifier: AGPL-3.0-or-later
//
// Issue 475, engine part: Performances prepared ahead in a list (the next and the previous slot).
// The open that matches an entry uses it (nothing is loaded at the cue); an entry the list no longer
// names is let go; under memory pressure the farthest is let go first; and warmth is reported only
// for what an open would really reuse (a folder saved over since it was read is not warm).
//   oscairn-warmth-test SYNTH.clap KICK-FIXTURE.clap
#include "oscairn/session.h"
#include "oscairn/json_rpc.h"
#include "oscairn/package.h"
#include <fstream>
#include "AllocationGuard.h"
#include "../../plugin-host/src/StateFiles.h"
#include <filesystem>
#include <iostream>
#include <stdexcept>
#include <string>
#include <vector>
namespace fs = std::filesystem;
static void check(bool ok, const std::string& why) { if(!ok) throw std::runtime_error(why); }
// The result block of a call (the envelope's "result":{...}), or an error is thrown.
static std::string call(oscairn::JsonRpc& rpc, const std::string& method, const std::string& params) {
    const auto r = rpc.dispatch("{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"" + method + "\",\"params\":" + params + '}');
    if(!r) throw std::runtime_error(method + ": no response");
    if(r->find("\"error\"") != std::string::npos) throw std::runtime_error(method + ": " + *r);
    const auto at = r->find("\"result\":");
    if(at == std::string::npos) throw std::runtime_error(method + ": no result in " + *r);
    auto out = r->substr(at + 9);
    if(!out.empty() && out.back() == '}') out.pop_back(); // the envelope's closing brace
    return out;
}
static std::vector<bool> flags(const std::string& json) {
    std::vector<bool> out;bool in=false;
    for(const auto ch : json) { if(ch == '[') { in = true; continue; } if(ch == ']') break; if(in && (ch == 't' || ch == 'f')) out.push_back(ch == 't'); }
    return out;
}
static std::string list(const std::vector<std::string>& dirs) {
    std::string out = "[";
    for(const auto& d : dirs) { // a Windows path's backslashes are escaped in a JSON string
        std::string escaped;
        for(const char ch : d) { if(ch == '\\' || ch == '"') escaped += '\\'; escaped += ch; }
        out += (out.size() > 1 ? "," : "") + std::string("\"") + escaped + '"';
    }
    return out + ']';
}
// With memory classes (RFC 0025), the fixture's memory effect (1 MiB and its gain times 16 MiB,
// declared): the further entries are held only beside what is committed and the entries held so
// far, the list's own included; an open lets go of the rest; a slot named twice is held once.
static void memoryClasses(const char* fixture, const fs::path& root) {
    constexpr uint64_t MiB = 1ull << 20;
    auto save = [&](const std::string& name, int count, double gain) {
        oscairn::Session s(48000, 127);
        for(int i = 0; i < count; ++i) { const auto n = s.add(name + std::to_string(i), fixture, "org.kick.test.memory"); s.setParameter(n, 7, gain); }
        s.commit();
        s.savePerformance((root / name).string());
        return (root / name).string();
    };
    // A one at .5 (9 MiB); B, C, D two at .9 (30.8 MiB each).
    const auto a = save("a", 1, .5), b = save("b", 2, .9), c = save("c", 2, .9), d = save("d", 2, .9);
    const auto home = root / "home";
    fs::create_directories(home);
    ::setenv("OSCAIRN_DATA_HOME", home.c_str(), 1);
    const uint64_t half = MiB + uint64_t(.5 * (16 * MiB)), most = MiB + uint64_t(.9 * (16 * MiB));
    const auto build = "org.kick.test.memory@1 " + oscairn::bundleDigest(fixture) + "#";
    std::ofstream(home / "measurements.json") << "{\"version\":6,\"plugins\":{"
        "\"" << build << half << "\":{\"cpu\":0.001,\"rest\":0.001,\"voice\":0,\"voices\":0,\"memory\":" << half << "},"
        "\"" << build << most << "\":{\"cpu\":0.001,\"rest\":0.001,\"voice\":0,\"voices\":0,\"memory\":" << most << "}}}";
    oscairn::Session s(48000, 127);
    // A 110 MiB device: 20 for the system, a floor of 40, a margin of 5. Beside A open (9) and B
    // prepared next (30.8, committed), 45.2 MiB are left: room for C (30.8), not for C and D.
    s.setBudget({.9, 0, 110 * MiB, 20 * MiB, 40 * MiB, 5 * MiB});
    s.loadPerformance(a);
    const auto held = s.preparePerformances({b, c, d});
    check(held == std::vector<bool>({true, true, false}), std::string("C held beside B, D not beside both: ") + (held[2] ? "D held" : "C not held"));
    auto m = s.memoryState();
    check(m.reserved + m.margin + m.committed + m.opportunistic <= m.device,
          "what is held fits the device: committed " + std::to_string(m.committed >> 20) + " MiB, opportunistic " + std::to_string(m.opportunistic >> 20) + " MiB");
    check(s.performanceWarmth({b, c, d}) == std::vector<bool>({true, true, false}), "warmth follows what is held");
    // A further entry read from a folder saved over since is not warm, and the next list reads it again.
    const auto when = fs::last_write_time(fs::path(c) / "performance.json");
    fs::last_write_time(fs::path(c) / "performance.json", when + std::chrono::seconds(5));
    check(s.performanceWarmth({b, c}) == std::vector<bool>({true, false}), "a further entry saved over is not warm");
    check(s.preparePerformances({b, c}) == std::vector<bool>({true, true}) && s.performanceWarmth({b, c}) == std::vector<bool>({true, true}), "the list reads it again");
    // A slot named twice (the same Performance next and previous) is held once and stops nothing after it.
    check(s.preparePerformances({b, b, c}) == std::vector<bool>({true, true, true}), "a slot named twice is held, and the one after it");
    m = s.memoryState();
    check(m.reserved + m.margin + m.committed + m.opportunistic <= m.device, "a slot named twice is held once: opportunistic " + std::to_string(m.opportunistic >> 20) + " MiB");
    // An open lets go of what was prepared for the open that was: C is not a neighbor of B's slot unless a list says so.
    s.loadPerformance(b);
    check(s.performanceWarmth({b, c, d}) == std::vector<bool>({true, false, false}), "an open lets go of the further entries");
    check(s.memoryState().opportunistic == 0, "nothing is held after the open: " + std::to_string(s.memoryState().opportunistic >> 20) + " MiB");
    // The room shrinks (budget.set): the further entry goes, the committed next entry stays.
    s.setBudget({.9, 0, 100 * MiB, 20 * MiB, 40 * MiB, 5 * MiB});
    check(s.preparePerformances({c, d}) == std::vector<bool>({true, false}), "C next, no room for D");
    s.setBudget({.9, 0, 130 * MiB, 20 * MiB, 40 * MiB, 5 * MiB});
    check(s.preparePerformances({c, d}) == std::vector<bool>({true, true}), "C next and D held");
    s.setBudget({.9, 0, 100 * MiB, 20 * MiB, 40 * MiB, 5 * MiB});
    check(s.performanceWarmth({c, d}) == std::vector<bool>({true, false}) && s.memoryState().opportunistic == 0, "D goes when the room shrinks, C committed stays");
}

int main(int argc, char** argv) {
    try {
        check(argc == 3, "synth and kick fixture arguments");
        ::setenv("OSCAIRN_LOAD_GUARD", "off", 1);
        oscairn::Session s(48000, 127);
        oscairn::state_files::TemporaryDirectory temp;
        const auto base = temp.path;
        const auto a = (base / "a").string();
        const auto b = (base / "b").string();
        const auto c = (base / "c").string();
        const auto n = s.add("synth", argv[1]);
        s.connectNotes(oscairn::graphInput, n);
        s.connectAudio(n, oscairn::graphOutput);
        s.commit();
        s.clearHistory();
        s.savePerformance(a);
        s.savePerformance(b);
        s.savePerformance(c);
        oscairn::JsonRpc rpc(s);
        // The list prepares both, nearest first, while nothing is open and nothing is kept warm.
        check(call(rpc, "performance.prepare", "{\"directories\":" + list({b, c}) + "}") == "{\"prepared\":true,\"held\":[true,true]}", "both slots prepared");
        // The open that matches the further entry (the previous slot) uses it: nothing is playing and
        // nothing is kept warm, so a read at the cue would have to load a plugin, and none is loaded.
        const auto loaded = oscairn::pluginInstancesLoaded();
        s.loadPerformance(c);
        check(oscairn::pluginInstancesLoaded() == loaded, "the open used the further entry prepared for it");
        // An open that was not prepared reads its plugins (fresh: nothing is taken over either).
        const auto before = oscairn::pluginInstancesLoaded();
        s.loadPerformance(a, true);
        check(oscairn::pluginInstancesLoaded() > before, "an open that was not prepared reads its plugins");
        // The open one is warm; the further entry was prepared for the open that was and went with it.
        check(flags(call(rpc, "performance.warmth", "{\"directories\":" + list({a, b, c}) + "}")) == std::vector<bool>({true, false, false}), "an open lets go of the further entries");
        // A new list is the neighbor set: what it does not name is no longer a neighbor and goes.
        check(call(rpc, "performance.prepare", "{\"directories\":" + list({a}) + "}") == "{\"prepared\":true,\"held\":[true]}", "the new list holds the one it names");
        check(flags(call(rpc, "performance.warmth", "{\"directories\":" + list({a, b, c}) + "}")) == std::vector<bool>({true, false, false}), "an entry the list no longer names is let go");
        // A prepared entry is warm; one read from a folder saved over since is not, and an open of it
        // reads it again (savePerformance cannot write over a folder, so the stamp is moved).
        s.loadPerformance(b);
        check(call(rpc, "performance.prepare", "{\"directories\":" + list({a}) + "}") == "{\"prepared\":true,\"held\":[true]}", "the folder is prepared");
        check(flags(call(rpc, "performance.warmth", "{\"directories\":" + list({a}) + "}")) == std::vector<bool>({true}), "a prepared entry is warm");
        fs::last_write_time(fs::path(a) / "performance.json", fs::file_time_type::clock::now() + std::chrono::seconds(5));
        check(flags(call(rpc, "performance.warmth", "{\"directories\":" + list({a}) + "}")) == std::vector<bool>({false}), "a folder saved over since it was prepared is not warm");
        s.releaseResidents();
        s.loadPerformance(a);
        check(s.engineTiming(false).open.loaded > 0 || s.engineTiming(false).open.reused > 0, "an open of the saved-over folder reads it again");
        // Memory pressure lets the farthest go first, then the next entry.
        s.releaseResidents();
        check(call(rpc, "performance.prepare", "{\"directories\":" + list({b, c}) + "}") == "{\"prepared\":true,\"held\":[true,true]}", "both slots prepared again");
        check(flags(call(rpc, "performance.warmth", "{\"directories\":" + list({b, c}) + "}")) == std::vector<bool>({true, true}), "both warm before the pressure");
        check(s.memoryPressure(), "memory pressure");
        check(flags(call(rpc, "performance.warmth", "{\"directories\":" + list({b, c}) + "}")) == std::vector<bool>({true, false}), "the farthest is let go first under pressure");
        check(s.memoryPressure(), "memory pressure again");
        check(flags(call(rpc, "performance.warmth", "{\"directories\":" + list({b, c}) + "}")) == std::vector<bool>({false, false}), "then the next entry is let go");
        // An app names no folder outside the library in a list either (RFC 0022), as with `directory`.
        oscairn::JsonRpc app(s);
        app.restrict(~0u);
        const auto refused = app.dispatch(R"({"jsonrpc":"2.0","id":1,"method":"performance.prepare","params":{"directories":["/tmp"]}})");
        check(refused && refused->find("takes no file path") != std::string::npos, "an app's list naming a folder outside the library is refused: " + refused.value_or(""));
        memoryClasses(argv[2], base / "classes");
        std::cout << "ok: prepared entries are used by the open that matches them, let go when no longer a neighbor or under pressure, and warmth is reported only for what an open would reuse\n";
        return 0;
    } catch(const std::exception& e) { std::cerr << e.what() << '\n'; return 1; }
}