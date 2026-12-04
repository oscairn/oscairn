// SPDX-License-Identifier: AGPL-3.0-or-later
//
// Issue 475, engine part: Performances prepared ahead in a list (the next and the previous slot).
// The open that matches an entry uses it (nothing is loaded at the cue); an entry the list no longer
// names is let go; under memory pressure the farthest is let go first; and warmth is reported only
// for what an open would really reuse (a folder saved over since it was read is not warm).
//   oscairn-warmth-test SYNTH.clap
#include "oscairn/session.h"
#include "oscairn/json_rpc.h"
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
    for(const auto& d : dirs) out += (out.size() > 1 ? "," : "") + std::string("\"") + d + '"';
    return out + ']';
}
int main(int argc, char** argv) {
    try {
        check(argc == 2, "synth fixture argument");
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
        // The open that matches the first entry uses it: nothing is playing and nothing is kept warm,
        // so a read at the cue would have to load a plugin, and none is loaded.
        const auto loaded = oscairn::pluginInstancesLoaded();
        s.loadPerformance(b);
        check(oscairn::pluginInstancesLoaded() == loaded, "the open used the entry prepared for it");
        // An open that was not prepared reads its plugins (fresh: nothing is taken over either).
        const auto before = oscairn::pluginInstancesLoaded();
        s.loadPerformance(a, true);
        check(oscairn::pluginInstancesLoaded() > before, "an open that was not prepared reads its plugins");
        // The open one is warm, the further entry is held, and the one the list did not name is not.
        check(flags(call(rpc, "performance.warmth", "{\"directories\":" + list({a, b, c}) + "}")) == std::vector<bool>({true, false, true}), "warmth follows what is held and what is open");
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
        std::cout << "ok: prepared entries are used by the open that matches them, let go when no longer a neighbor or under pressure, and warmth is reported only for what an open would reuse\n";
        return 0;
    } catch(const std::exception& e) { std::cerr << e.what() << '\n'; return 1; }
}