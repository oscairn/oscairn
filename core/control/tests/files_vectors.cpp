// SPDX-License-Identifier: AGPL-3.0-or-later
//
// RFC 0049 step 2: the file readers' recorded vectors. Each case is a document (a fixture the
// tests build, or one generated from it: every value replaced, removed, given twice or given an
// unknown neighbor, and hostile text: bad UTF-8, deep nesting, over every size limit) read by the
// C++ reader, and what it read, or its error, written out whole. The Rust port reads the same
// cases and must give the same bytes (core/control/rust/tests/files_vectors.rs), so the vectors
// stay as the C++'s behavior once its readers are deleted.
//
// Layout files (op "layout") are read against the parameter sets of layout-params.json, recorded from
// the UI's parameter lists; layouts-drawn.txt holds what the UI's old reader drew of each.
//
// oscairn-files-vectors-test <folder>: checks the vectors in <folder> are what the C++ gives now.
// --record <folder>: writes them.
#include "oscairn/assets.h"
#include "oscairn/item_types.h"
#include "oscairn/layout.h"
#include "oscairn/library.h"
#include "oscairn/package.h"
#include "oscairn/repository.h"
#include "oscairn/setlist.h"
#include "oscairn/signing.h"
#include "sheredom/json.h"
#include "sqlite/sqlite3.h"
#include "miniz/miniz.h"
#include "../src/FileHalves.h"
#include "../src/JsonInput.h"
#include <algorithm>
#include <chrono>
#include <cstdio>
#include <cstdint>
#include <cstdlib>
#include <filesystem>
#include <fstream>
#include <functional>
#include <map>
#include <memory>
#include <random>
#include <set>
#include <sstream>
#include <stdexcept>
#include <string>
#include <vector>
#ifdef _WIN32
#include "../../plugin-host/src/posix_win32.h" // flock
#include "../src/local_transport.h" // writePrivateFile
#include <process.h>
#else
#include <fcntl.h>
#include <sys/file.h>
#include <unistd.h>
#endif

using namespace oscairn;
namespace fs = std::filesystem;

namespace
{
    using V = const json_value_s*;

    // ---- the cases' documents

    std::string performanceDocument()
    {
        return R"({"format":"oscairn.performance","version":14,"info":{"id":"5f2b9c0d1e3a4b67","name":"Bass Split","description":"Left hand bass, right hand piano","tags":["split","Live"],"color":"#E5484D","revision":"3","parent":"2","hash":"","origin":null},)"
               R"("dependencies":{"items":[]},"tempo":120,"nodes":[{"id":1,"plugin":"org.oscairn.sampler","name":"Piano"}],"parts":[{"name":"Bass","zone":{"low":0,"high":59}}]})";
    }
    std::string soundDocument()
    {
        return R"({"format":"oscairn.sound","version":9,"info":{"id":"0123456789abcdef","name":"Warm Pad","description":"","tags":[],"color":"","revision":"","parent":"","hash":"","origin":{"library":"org.example.pads","item":"fedcba9876543210","hash":"00ff"}},"dependencies":{"items":[]},"nodes":[],"plugin":"org.oscairn.va","state":"AAEC"})";
    }
    std::string setlistDocument()
    {
        return R"({"format":"oscairn.setlist","version":2,"info":{"id":"7d0c5e2a9b13f4c8","name":"Hand","description":"","tags":[],"color":"","revision":"","parent":"","hash":"","origin":null},)" "\n"
               R"( "display": {"mode": "list", "columns": 4, "rows": 3},)" "\n"
               R"( "pages": [{"name": "Set", "slots": [{"id": "5f2b9c0d1e3a4b67", "name": "Bass Split", "color": "", "label": ""}, null, {"id": "", "name": "CP80", "color": "", "label": "Placeholder"}, {"id": "feedfacefeedface", "name": "Missing", "color": "#00aa00", "label": ""}]}]})" "\n";
    }
    std::string gridSetlist()
    {
        return R"({"format":"oscairn.setlist","version":2,"info":{"id":"aa00bb11cc22dd33","name":"Tour 2026","description":"Two sets","tags":["tour"],"color":"#123abc","revision":"7","parent":"6","hash":"","origin":{"library":"org.example.sets","item":"aa00bb11cc22dd33","hash":"beef"}},)"
               R"("display":{"mode":"grid","columns":2,"rows":2},"pages":[{"name":"First","slots":[{"id":"1111111111111111","name":"Open","color":"","label":"1"},{"id":"2222222222222222","name":"Ballad","color":"","label":""},{"id":"1111111111111111","name":"Open again","color":"","label":""}]},{"name":"Encore","slots":[]}]})";
    }
    std::string version1Setlist()
    {
        return R"({"format":"oscairn.setlist","version":1,"name":"Old","display":{"mode":"grid","columns":2,"rows":1},"entries":[{"id":"aaaaaaaaaaaaaaaa","name":"One","color":"#e5484d"},{"id":"bbbbbbbbbbbbbbbb","name":"Two","color":""},{"id":"cccccccccccccccc","name":"Three","color":""}]})";
    }
    std::vector<std::string> typeManifests()
    {
        return {
            R"({"format":"oscairn.type","version":1,"id":"org.example.pattern","name":"Pattern","plural":"Patterns","recognize":{"folder":".opattern","document":"pattern.json","format":"org.example.pattern","version":1},"storage":"managed","folder":"Items/org.example.pattern","identity":"id","fields":[{"id":"steps","name":"Steps","facet":true}]})",
            // core/control/types/org.oscairn.sample-types/sample.json
            R"({"format": "oscairn.type", "version": 1, "id": "org.oscairn.sample-types.sample", "name": "Sample", "plural": "Samples",)" "\n"
            R"( "recognize": {"extensions": [".osp"]}, "storage": "content", "folder": "Items/org.oscairn.sample-types.sample", "identity": "content", "handler": "sample", "fields": []})" "\n",
            R"({"format":"oscairn.type","version":1,"id":"org.example.recordings","name":"Recording","plural":"Recordings","recognize":{"extensions":[".wav",".flac"]},"storage":"in-place","folder":"Items/org.example.recordings","identity":"payload","extractor":"audio","fields":[{"id":"length","name":"Length"},{"id":"key","name":"Key","facet":false}]})",
        };
    }

    // ---- generated cases: one value of a document changed, by a JSON writer over sheredom's tree

    size_t count(V v)
    {
        size_t n = 1;
        if(v->type == json_type_object) for(auto* e = static_cast<const json_object_s*>(v->payload)->start; e; e = e->next) n += count(e->value);
        if(v->type == json_type_array) for(auto* e = static_cast<const json_array_s*>(v->payload)->start; e; e = e->next) n += count(e->value);
        return n;
    }
    // What becomes of the value numbered `target` (in document order): replaced by one of these, or
    // as a member removed, given twice (null first), or as an object given a member no format has.
    const char* const replacements[] = {"null", "\"x\"", "9", "-1", "[]", "{}", "true", "\"\\u0000\""};
    enum { removed = 100, twice, neighbor, longText };
    void emit(V v, std::string& out, size_t& index, size_t target, int change)
    {
        const size_t mine = index++;
        if(mine == target && change < removed) { out += replacements[change]; index += count(v) - 1; return; }
        if(mine == target && change == longText) { out += '"' + std::string(255, 'a') + "\xc3\xa9\""; index += count(v) - 1; return; }
        switch(v->type)
        {
        case json_type_string: { const auto* s = static_cast<const json_string_s*>(v->payload); out += detail::quote({s->string, s->string_size}); break; }
        case json_type_number: { const auto* n = static_cast<const json_number_s*>(v->payload); out.append(n->number, n->number_size); break; }
        case json_type_true: out += "true"; break;
        case json_type_false: out += "false"; break;
        case json_type_null: out += "null"; break;
        case json_type_array:
        {
            out += '[';
            bool first = true;
            for(auto* e = static_cast<const json_array_s*>(v->payload)->start; e; e = e->next) { if(!first) out += ','; first = false; emit(e->value, out, index, target, change); }
            out += ']';
            break;
        }
        case json_type_object:
        {
            out += '{';
            bool first = true;
            for(auto* e = static_cast<const json_object_s*>(v->payload)->start; e; e = e->next)
            {
                const auto name = detail::quote({e->name->string, e->name->string_size});
                if(index == target && change == removed) { index += count(e->value); continue; }
                if(!first) out += ',';
                first = false;
                if(index == target && change == twice) out += name + ":null,";
                out += name + ':';
                emit(e->value, out, index, target, change);
            }
            if(mine == target && change == neighbor) out += std::string(first ? "" : ",") + "\"zz\":1";
            out += '}';
            break;
        }
        }
    }
    // A seed's mutations: each (target, change) whose text is new, so the vectors can name them
    // instead of holding their text (the Rust test makes the same text from the seed).
    struct Mutation { size_t target; int change; std::string text; };
    const int changes[] = {0, 1, 2, 3, 4, 5, 6, 7, removed, twice, neighbor, longText};
    std::vector<Mutation> mutations(const std::string& seed)
    {
        const std::unique_ptr<json_value_s, decltype(&std::free)> doc{json_parse(seed.data(), seed.size()), &std::free};
        if(!doc) throw std::logic_error("a seed that is not JSON");
        std::vector<Mutation> out;
        std::set<std::string> seen{seed};
        const size_t n = count(doc.get());
        for(size_t target = 0; target < n; ++target)
            for(int change : changes)
            {
                std::string text;
                size_t index = 0;
                emit(doc.get(), text, index, target, change);
                if(seen.insert(text).second) out.push_back({target, change, std::move(text)});
            }
        return out;
    }
    // Hostile text around any document: cut short, bad UTF-8, nesting, a byte-order mark, not an object.
    std::vector<std::string> hostile(const std::string& seed)
    {
        std::vector<std::string> out = {"", " ", "[]", "null", "{", "{}", "\"oscairn\"", "\xef\xbb\xbf" + seed};
        for(size_t at = 1; at < 8; ++at) out.push_back(seed.substr(0, seed.size() * at / 8));
        const auto brace = seed.find('{', 1);
        out.push_back(seed.substr(0, brace) + std::string(40, '[') + std::string(40, ']') + "," + seed.substr(brace));
        out.push_back(seed.substr(0, brace) + std::string(7, '[') + std::string(7, ']') + "," + seed.substr(brace));
        if(const auto quote = seed.find("\":\"", seed.find("\"name\"")); quote != std::string::npos)
            for(const char* bytes : {"\xff", "\xc3", "\xed\xa0\x80", "\x01", "\\ud800", "\\udc00x", "\\ud83d\\ude00", "\xf0\x9f\x98\x80"})
                out.push_back(seed.substr(0, quote + 3) + bytes + seed.substr(quote + 3));
        return out;
    }

    // ---- what the C++ reads, written out whole

    std::string typeDump(const ItemType& t)
    {
        std::string fields, extensions;
        for(const auto& f : t.fields) fields += std::string(fields.empty() ? "" : ",") + "{\"id\":" + detail::quote(f.id) + ",\"name\":" + detail::quote(f.name) + ",\"facet\":" + (f.facet ? "true" : "false") + '}';
        for(const auto& x : t.extensions) extensions += std::string(extensions.empty() ? "" : ",") + detail::quote(x);
        return "{\"id\":" + detail::quote(t.id) + ",\"name\":" + detail::quote(t.name) + ",\"plural\":" + detail::quote(t.plural) + ",\"suffix\":" + detail::quote(t.suffix) +
               ",\"document\":" + detail::quote(t.document) + ",\"format\":" + detail::quote(t.format) + ",\"version\":" + std::to_string(t.version) + ",\"extensions\":[" + extensions +
               "],\"storage\":" + detail::quote(t.storage) + ",\"folder\":" + detail::quote(t.folder) + ",\"identity\":" + detail::quote(t.identity) + ",\"fields\":[" + fields +
               "],\"owner\":" + detail::quote(t.owner) + ",\"extractor\":" + detail::quote(t.extractor) + ",\"handler\":" + detail::quote(t.handler) + ",\"kind\":" + detail::quote(t.kind()) +
               ",\"indexed\":" + (t.indexed() ? "true" : "false") + ",\"inPlace\":" + (t.inPlace() ? "true" : "false") + '}';
    }
    std::string attempt(const std::function<std::string()>& f)
    {
        try { return f(); }
        catch(const std::exception& e) { return std::string("error: ") + e.what(); }
    }
    std::string join(const std::vector<std::string>& ids)
    {
        std::string out;
        for(const auto& id : ids) out += (out.empty() ? "" : ",") + id;
        return out;
    }

    // A case: its text whole, or the seed it is a mutation of (seed, target, change).
    struct Case { std::string op, format, in; size_t pad = 0; bool needId = true; std::string seed = {}; size_t target = 0; int change = -1; };

    fs::path scratch;
    fs::path folder; // the vectors'
    struct ScratchPrefix { std::string text; bool escaped; };
    std::vector<ScratchPrefix> scratchPrefixes;

    std::string slurp(const fs::path& f) { std::ifstream in(f, std::ios::binary); std::ostringstream s; s << in.rdbuf(); return s.str(); }
    void put(const fs::path& f, const std::string& text) { fs::create_directories(f.parent_path()); std::ofstream(f, std::ios::binary) << text; }
    // A file only this user may read, as a key must be.
    void privateFile(const fs::path& f, const std::string& text)
    {
#ifdef _WIN32
        if(local::writePrivateFile(f.wstring(), text) <= 0) throw std::logic_error("cannot write " + f.string());
#else
        const int fd = ::open(f.c_str(), O_WRONLY | O_CREAT | O_EXCL, 0600);
        if(fd < 0 || ::write(fd, text.data(), text.size()) != ssize_t(text.size())) throw std::logic_error("cannot write " + f.string());
        ::close(fd);
#endif
    }
    std::string hex(const std::string& s)
    {
        constexpr char digits[] = "0123456789abcdef";
        std::string out;
        for(unsigned char c : s) { out += digits[c >> 4]; out += digits[c & 15]; }
        return out;
    }
    // A scratch path as the machine writes it, as a JSON string escapes it (backslashes doubled), with forward
    // slashes, and with or without Windows' \\?\ prefix; longer forms first so a prefixed path wins over its
    // bare form. Windows resolves short temp names (RUNNER~1) in a canonical path, so both are given.
    std::vector<ScratchPrefix> pathPrefixes(const std::vector<std::string>& bases)
    {
        std::vector<ScratchPrefix> out;
        auto add = [&](std::string p, bool escaped) {
            if(p.empty()) return;
            if(std::any_of(out.begin(), out.end(), [&](const ScratchPrefix& x) { return x.text == p && x.escaped == escaped; })) return;
            out.push_back({std::move(p), escaped});
        };
        auto addBase = [&](const std::string& b) {
            std::vector<std::string> forms{b};
            if(b.rfind("\\\\?\\UNC\\", 0) == 0) forms.push_back("\\\\" + b.substr(8));
            else if(b.rfind("\\\\?\\", 0) == 0) forms.push_back(b.substr(4));
            else if(b.size() >= 3 && ((b[0] >= 'A' && b[0] <= 'Z') || (b[0] >= 'a' && b[0] <= 'z')) && b[1] == ':' && (b[2] == '\\' || b[2] == '/'))
                forms.push_back("\\\\?\\" + b);
            for(const auto& f : forms)
            {
                std::string escaped, slash = f;
                for(char c : f) { if(c == '\\') escaped += "\\\\"; else escaped += c; }
                for(char& c : slash) if(c == '\\') c = '/';
                add(f, false);
                if(escaped != f) add(escaped, true);
                add(slash, false);
            }
        };
        for(const auto& b : bases) addBase(b);
        std::sort(out.begin(), out.end(), [](const ScratchPrefix& a, const ScratchPrefix& b) { return a.text.size() > b.text.size(); });
        return out;
    }
    // After <dir>, a Windows path's separators become forward slashes: in a JSON string they are escaped as \\,
    // elsewhere as single backslashes. The path ends at its closing quote (JSON), newline, or | (folders list).
    void normalizePathSuffix(std::string& text, size_t at, bool escaped)
    {
        size_t end = at;
        if(escaped)
        {
            while(end < text.size() && text[end] != '\n' && text[end] != '"') ++end;
            std::string fixed;
            fixed.reserve(end - at);
            for(size_t i = at; i < end; ++i)
            {
                if(text[i] == '\\' && i + 1 < end && text[i + 1] == '\\') { fixed += '/'; ++i; }
                else fixed += text[i];
            }
            text.replace(at, end - at, fixed);
        }
        else
        {
            while(end < text.size() && text[end] != '\n' && text[end] != '|' && text[end] != '"') ++end;
            for(size_t i = at; i < end; ++i) if(text[i] == '\\') text[i] = '/';
        }
    }
    std::string placelessText(std::string text, const std::vector<ScratchPrefix>& prefixes, bool windows)
    {
        for(const auto& prefix : prefixes)
            for(size_t from = 0, at; (at = text.find(prefix.text, from)) != std::string::npos; from = at + 5)
            {
                text.replace(at, prefix.text.size(), "<dir>");
                if(windows) normalizePathSuffix(text, at + 5, prefix.escaped);
            }
        return text;
    }
    // The scratch folder's path is the machine's: written as <dir>, with forward slashes.
    std::string placeless(std::string text)
    {
#ifdef _WIN32
        return placelessText(std::move(text), scratchPrefixes, true);
#else
        return placelessText(std::move(text), scratchPrefixes, false);
#endif
    }
    // Windows paths in the vectors' output: raw, JSON-escaped, canonical (long) and \\?\-prefixed, run on every host.
    void checkPlaceless()
    {
        const std::string shortDir = R"(C:\Users\RUNNER~1\AppData\Local\Temp\oscairn-files-vectors-1)";
        const std::string longDir = R"(C:\Users\runneradmin\AppData\Local\Temp\oscairn-files-vectors-1)";
        const auto prefixes = pathPrefixes({shortDir, longDir});
        auto escaped = [](const std::string& s) { std::string o; for(char c : s) { if(c == '\\') o += "\\\\"; else o += c; } return o; };
        auto check = [&](const std::string& text, const std::string& want, bool windows) {
            const auto got = placelessText(text, prefixes, windows);
            if(got != want) throw std::logic_error("placeless got [" + got + "], wanted [" + want + "]");
        };
        check("error: no info block in " + shortDir + "\\File.oscairn\\performance.json\n", "error: no info block in <dir>/File.oscairn/performance.json\n", true);
        check("{\"path\":\"" + escaped(shortDir) + "\\\\Home\\\\Libraries\\\\org.example.new\\\\Performances\\\\Organ.oscairn\",\"name\":\"Organ newer\"}",
              "{\"path\":\"<dir>/Home/Libraries/org.example.new/Performances/Organ.oscairn\",\"name\":\"Organ newer\"}", true);
        check("{\"path\":\"" + escaped(longDir) + "\\\\Home\\\\Performances\\\\Bass.oscairn\"}", "{\"path\":\"<dir>/Home/Performances/Bass.oscairn\"}", true);
        check(R"(\\?\C:\Users\runneradmin\AppData\Local\Temp\oscairn-files-vectors-1\Home\Performances\Bass.oscairn)", "<dir>/Home/Performances/Bass.oscairn", true);
        check("folders: " + shortDir + "\\Home|" + longDir + "\\Other\n", "folders: <dir>/Home|<dir>/Other\n", true);
        const auto unix = pathPrefixes({"/tmp/oscairn-files-vectors-1"});
        const auto got = placelessText("/tmp/oscairn-files-vectors-1/Home\\name\n", unix, false);
        if(got != "<dir>/Home\\name\n") throw std::logic_error("placeless changed a Unix backslash: [" + got + "]");
    }

    // ---- the library: library.cpp's Library over a data folder a case builds, driven by steps

    V at(V v, size_t i)
    {
        size_t n = 0;
        if(v && v->type == json_type_array) for(auto* e = static_cast<const json_array_s*>(v->payload)->start; e; e = e->next) if(n++ == i) return e->value;
        return nullptr;
    }
    std::vector<V> elements(V v)
    {
        std::vector<V> out;
        if(v && v->type == json_type_array) for(auto* e = static_cast<const json_array_s*>(v->payload)->start; e; e = e->next) out.push_back(e->value);
        return out;
    }
    std::string text(V v)
    {
        if(!v || v->type != json_type_string) return {};
        const auto* s = static_cast<const json_string_s*>(v->payload);
        return {s->string, s->string_size};
    }
    int64_t integer(V v)
    {
        if(!v || v->type != json_type_number) return 0;
        const auto* n = static_cast<const json_number_s*>(v->payload);
        return std::stoll(std::string(n->number, n->number_size));
    }
    // ---- layout files: the parameter sets they are read against, and the documents

    std::map<std::string, std::vector<Control::ParamInfo>> layoutParams;
    void loadLayoutParams()
    {
        std::ifstream in(folder / "layout-params.json", std::ios::binary);
        const std::string body((std::istreambuf_iterator<char>(in)), std::istreambuf_iterator<char>());
        const std::unique_ptr<json_value_s, decltype(&std::free)> doc{json_parse(body.data(), body.size()), &std::free};
        if(!doc || doc->type != json_type_object) throw std::logic_error("layout-params.json is not a JSON object");
        for(auto* set = static_cast<const json_object_s*>(doc->payload)->start; set; set = set->next)
        {
            auto& ps = layoutParams[std::string(set->name->string, set->name->string_size)];
            for(V v : elements(set->value))
            {
                Control::ParamInfo p;
                p.id = uint32_t(integer(detail::member(v, "id")));
                p.name = text(detail::member(v, "name"));
                p.module = text(detail::member(v, "module"));
                const auto field = text(detail::member(v, "field"));
                p.field = fieldNamed(field);
                if(!field.empty() && !p.field) throw std::logic_error("layout-params.json: no field " + field);
                p.index = uint32_t(integer(detail::member(v, "index")));
                p.stepped = detail::member(v, "stepped")->type == json_type_true;
                p.view = uint32_t(integer(detail::member(v, "view")));
                ps.push_back(p);
            }
        }
    }
    // A file of the repository, its line ends as committed (a Windows checkout may give them carriage returns).

    // ---- repositories (RFC 0031): a folder or a web host built from a scenario, read by repository::open

    // Keys from fixed seeds: the root's, the index's, and one no repository uses.
    signing::Key seedKey(const std::string& name, const std::string& seed)
    {
        const auto file = scratch / (name + ".key");
        fs::remove(file);
        privateFile(file, "oscairn-key-1\n" + seed + "\n");
        return signing::loadKey(file);
    }
    const std::string rootSeed = "4ccd089b28ff96da9db6c346ec114e0f5b8a319f35aba624da8cf6ed4fb8a6fb", indexSeed = "c5aa8df43f9f837bedb7442f31dcb7b166d38535076f094b85ce3a2e0b4458f7",
                      otherSeed = "f5e5767cf153319517630f226876b86c8160cc583bc013744c6bf255f5cc0ee5";
    // A known platform that is not this build's, so a scenario reads the same on every runner.
    std::string otherPlatform() { return platform() == "linux-arm64" ? "linux-x86_64" : "linux-arm64"; }
    // sheredom's json_write_minified of a value, the bytes a scenario's file holds.
    std::string minified(V v)
    {
        void* json = json_write_minified(v, nullptr);
        if(!json) throw std::logic_error("cannot write a value");
        std::string out = static_cast<const char*>(json);
        std::free(json);
        return out;
    }
    void replaceAll(std::string& text, const std::string& from, const std::string& to)
    {
        for(size_t at = 0; (at = text.find(from, at)) != std::string::npos; at += to.size()) text.replace(at, from.size(), to);
    }
    // A gzip file of stored deflate blocks: no compression, so both sides make the same bytes.
    std::string storedGzip(const std::string& data)
    {
        std::string out("\x1f\x8b\x08\x00\x00\x00\x00\x00\x00\xff", 10);
        size_t at = 0;
        do
        {
            const size_t n = std::min<size_t>(data.size() - at, 65535);
            const bool last = at + n == data.size();
            out += char(last ? 1 : 0);
            out += char(n & 255); out += char(n >> 8); out += char(~n & 255); out += char((~n >> 8) & 255);
            out.append(data, at, n);
            at += n;
        } while(at < data.size());
        auto word = [&](uint32_t w) { for(int i = 0; i < 4; ++i) out += char((w >> (8 * i)) & 255); };
        word(uint32_t(mz_crc32(MZ_CRC32_INIT, reinterpret_cast<const uint8_t*>(data.data()), data.size())));
        word(uint32_t(data.size()));
        return out;
    }
    // A scenario's files by their repository paths, its placeholders filled: "$ROOTKEY", "$INDEXKEY", "$OTHERKEY",
    // "$DELEGATION" (the root key's signature of the index key), "$PLATFORM" (this build's), and each file's hash and
    // size ("$INDEX_SHA", "$INDEX_SIZE", "$REV_SHA", "$REV_SIZE", "$DELTA_SHA", "$DELTA_SIZE", "$BLOB_SHA", "$BLOB_SIZE").
    struct Built { std::map<std::string, std::string> files; std::string kept, keptRevocations, blobSha; std::vector<std::pair<std::string, std::string>> vars; std::vector<std::string> trusted, revoked, expected; bool cache = false; };
    Built buildRepository(V scenario)
    {
        const auto root = seedKey("root", rootSeed), index = seedKey("index", indexSeed), other = seedKey("other", otherSeed);
        std::vector<std::pair<std::string, std::string>> vars{{"$ROOTKEY", root.publicKey}, {"$INDEXKEY", index.publicKey}, {"$OTHERKEY", other.publicKey},
                                                              {"$DELEGATION", signing::sign(root, signing::indexMessage(index.publicKey + "\n"))}, {"$PLATFORM", platform()},
                                                              {"$OTHERPLATFORM", otherPlatform()}};
        auto fill = [&](std::string text) {
            for(const auto& [k, v] : vars)
            {
                if(k.find("_SIZE") != std::string::npos) replaceAll(text, "\"" + k + "\"", v);
                replaceAll(text, k, v);
            }
            return text;
        };
        auto file = [&](const char* key) -> std::optional<std::string> { V v = detail::member(scenario, key); if(!v) return {}; return fill(minified(v)); };
        Built b;
        auto named = [&](const std::string& prefix, const std::string& bytes) { vars.push_back({"$" + prefix + "_SHA", assets::sha256(bytes)}); vars.push_back({"$" + prefix + "_SIZE", std::to_string(bytes.size())}); };
        if(V v = detail::member(scenario, "blob")) // the blob's bytes: the text itself
        {
            const auto t = text(v);
            named("BLOB", t);
            b.blobSha = assets::sha256(t);
            vars.insert(vars.begin(), {"$BLOB_SHA_2", b.blobSha.substr(0, 2)});
            b.files[repository::blobPath(b.blobSha)] = t;
        }
        if(auto t = file("index")) { const auto gz = storedGzip(*t); named("INDEX", gz); b.files["index/" + assets::sha256(gz) + ".json.gz"] = gz; }
        if(auto t = file("delta")) { const auto gz = storedGzip(*t); named("DELTA", gz); b.files["index/" + assets::sha256(gz) + ".delta.gz"] = gz; }
        if(auto t = file("revocations")) { named("REV", *t); b.files["revocations/" + assets::sha256(*t) + ".json"] = *t; }
        // "rootSize", "sigSize", "keptSize": that file padded to so many bytes, spaces before its closing bracket (the limits' edges).
        auto padded = [&](std::string t, const char* key) {
            if(V n = detail::member(scenario, key); n && !t.empty() && t.size() < size_t(integer(n))) t.insert(t.size() - 1, size_t(integer(n)) - t.size(), ' ');
            return t;
        };
        if(auto t = file("root"))
        {
            *t = padded(*t, "rootSize");
            b.files["repository.json"] = *t;
            vars.push_back({"$ROOTSIG", signing::sign(index, signing::indexMessage(*t))});
            vars.push_back({"$ROOTBYROOT", signing::sign(root, signing::indexMessage(*t))});
            b.files["repository.sig"] = "[{\"key\":\"" + index.publicKey + "\",\"signature\":\"" + signing::sign(index, signing::indexMessage(*t)) + "\"}]";
        }
        if(auto t = file("sig")) b.files["repository.sig"] = *t;
        if(b.files.count("repository.sig")) b.files["repository.sig"] = padded(b.files["repository.sig"], "sigSize");
        if(auto t = file("kept")) b.kept = padded(*t, "keptSize");
        if(auto t = file("keptRevocations")) b.keptRevocations = *t;
        for(const char* list : {"trusted", "revoked", "expected"})
            for(V k : elements(detail::member(scenario, list)))
                (std::string(list) == "trusted" ? b.trusted : std::string(list) == "revoked" ? b.revoked : b.expected).push_back(fill(text(k)));
        b.cache = detail::member(scenario, "cache") && detail::member(scenario, "cache")->type == json_type_true;
        b.vars = vars;
        return b;
    }
    std::string indexDump(const repository::Index& x)
    {
        auto list = [](const std::vector<std::string>& v) { std::string o; for(const auto& e : v) o += (o.empty() ? "" : ",") + detail::quote(e); return "[" + o + "]"; };
        auto revoked = [](const std::vector<repository::Revoked>& v) { std::string o; for(const auto& r : v) o += " " + detail::quote(r.key) + detail::quote(r.id) + detail::quote(r.version) + detail::quote(r.sha256) + detail::quote(r.reason) + detail::quote(r.date); return o; };
        std::string o = detail::quote(x.repository) + " " + detail::quote(x.name) + " " + x.rootKey + " " + x.indexKey + " " + detail::quote(x.blobBase) + " " + std::to_string(x.serial) + " " + std::to_string(x.format) +
                        "\nmirrors " + list(x.mirrors) + "\nkeys" + revoked(x.revoked.keys) + "\nversions" + revoked(x.revoked.versions) + "\nbuilds" + revoked(x.revoked.builds) + "\nrevocations " + assets::sha256(x.revocationsJson);
        for(const auto& p : x.packages)
        {
            o += "\npackage " + detail::quote(p.id) + detail::quote(p.name) + detail::quote(p.summary) + detail::quote(p.license) + detail::quote(p.publisherId) + detail::quote(p.publisherName) + detail::quote(p.publisherKey) + list(p.tags);
            for(const auto& v : p.versions)
            {
                std::string types, deps;
                for(const auto& [t, n] : v.types) types += detail::quote(t) + "=" + std::to_string(n) + ",";
                for(const auto& [i, n] : v.dependencies) deps += detail::quote(i) + "@" + detail::quote(n) + ",";
                o += "\n version " + detail::quote(v.version) + detail::quote(v.channel) + detail::quote(v.yanked) + detail::quote(v.needs) + " " + v.manifestSha256 + " " + v.piecesSha256 + " " + std::to_string(v.piecesSize) + " " +
                     (v.code ? "code" : "data") + " " + list(v.platforms) + " " + std::to_string(v.size) + " " + std::to_string(v.installed) + " " + types + " " + deps + " " + list(v.exports) + " " + std::to_string(v.manifestSize) + " " +
                     std::to_string(v.signatureSize) + " " + v.signatureSha256;
                for(const auto& t : v.parts)
                {
                    o += "\n  part " + detail::quote(t.kind) + detail::quote(t.role) + detail::quote(t.id) + detail::quote(t.version) + " " + std::to_string(t.items) + " " + std::to_string(t.size) + " " + std::to_string(t.installed);
                    for(const auto& i : t.typed) o += "\n    typed " + detail::quote(i.type) + detail::quote(i.id) + detail::quote(i.sha256);
                }
            }
        }
        replaceAll(o, platform(), "$PLATFORM");
        replaceAll(o, otherPlatform(), "$OTHERPLATFORM");
        return o;
    }
    // The files under a folder, by relative path with forward slashes, each with its SHA-256.
    std::string listing(const fs::path& folder)
    {
        std::vector<std::string> out;
        std::error_code e;
        if(fs::exists(folder, e))
            for(const auto& f : fs::recursive_directory_iterator(folder))
                if(f.is_regular_file())
                {
                    // The cached index names this build's platform: hash it with the placeholders, so every runner records the same.
                    std::ifstream in(f.path(), std::ios::binary);
                    std::string bytes((std::istreambuf_iterator<char>(in)), std::istreambuf_iterator<char>());
                    replaceAll(bytes, platform(), "$PLATFORM");
                    replaceAll(bytes, otherPlatform(), "$OTHERPLATFORM");
                    out.push_back(fs::relative(f.path(), folder).generic_string() + " " + assets::sha256(bytes));
                }
        std::sort(out.begin(), out.end());
        std::string o;
        for(const auto& l : out) o += "\n" + l;
        return o;
    }
    // A web host for a scenario: each URL its answers in turn (the last again), from the built files ("@<path>") or as
    // written, sent in pieces of 7 bytes; one it has no answer for cannot be reached. The requests are logged.
    std::string webLog;
    std::map<std::string, std::vector<std::pair<int, std::string>>> webAnswers;
    std::map<std::string, size_t> webAsked;
    // OSCAIRN_TIME, the clock's state the web source asks (empty: unset).
    void setTime(const std::string& state)
    {
#ifdef _WIN32
        _putenv_s("OSCAIRN_TIME", state.c_str());
#else
        if(state.empty()) unsetenv("OSCAIRN_TIME"); else setenv("OSCAIRN_TIME", state.c_str(), 1);
#endif
    }
    // The index file is named by the hash of its bytes, which hold this build's platform: log it as "$INDEX_SHA", so every runner records the same.
    std::string indexNamed(std::string log, const Built& b)
    {
        for(const auto& [k, v] : b.vars) if(k == "$INDEX_SHA") replaceAll(log, v, k);
        return log;
    }
    void serve(V scenario, const Built& b)
    {
        webLog.clear(); webAnswers.clear(); webAsked.clear();
        const auto fill = [&](std::string t) { for(const auto& [k, v] : b.vars) replaceAll(t, k, v); return t; };
        const V web = detail::member(scenario, "web");
        if(web && web->type == json_type_object) for(auto* m = static_cast<const json_object_s*>(web->payload)->start; m; m = m->next)
        {
            const std::string url(m->name->string, m->name->string_size);
            for(V a : elements(m->value))
            {
                auto body = fill(text(at(a, 1)));
                if(body.rfind("@", 0) == 0) { const auto f = b.files.find(body.substr(1)); body = f == b.files.end() ? "" : f->second; }
                webAnswers[fill(url)].push_back({int(integer(at(a, 0))), body});
            }
        }
        repository::setTransport([](const std::string& url, uint64_t from, const std::function<bool(int, const char*, size_t)>& sink) {
            webLog += "\nGET " + url + (from ? " from " + std::to_string(from) : "");
            const auto found = webAnswers.find(url);
            if(found == webAnswers.end() || found->second.empty()) throw std::runtime_error("cannot reach " + url);
            const auto& [status, body] = found->second[std::min(webAsked[url]++, found->second.size() - 1)];
            const size_t start = status == 206 ? std::min<size_t>(from, body.size()) : 0;
            for(size_t at = start; at < body.size(); at += 7)
                if(!sink(status, body.data() + at, std::min<size_t>(7, body.size() - at))) break;
            return status;
        });
    }
    std::string repositoryRun(const std::string& in, bool onWeb)
    {
        webLog.clear();
        if(!detail::jsonPreflight(in, 64).empty()) return "not a scenario";
        const std::unique_ptr<json_value_s, decltype(&std::free)> doc{json_parse(in.data(), in.size()), &std::free};
        if(!doc || doc->type != json_type_object) return "not a scenario";
        V scenario = doc.get();
        const auto folder = scratch / "Repo", cache = scratch / "Cache";
        fs::remove_all(folder); fs::remove_all(cache);
        fs::create_directories(folder);
        Built b;
        try { b = buildRepository(scenario); }
        catch(const std::exception& e) { return std::string("not built: ") + e.what(); }
        for(const auto& [path, bytes] : b.files) put(folder / path, bytes);
        const auto rootKey = seedKey("root", rootSeed).publicKey;
        if(!b.kept.empty()) put(cache / rootKey / "org.example.repo.index.json", b.kept);
        if(!b.keptRevocations.empty()) put(cache / rootKey / "org.example.repo.revocations.json", b.keptRevocations);
        std::string key, name, out;
        if(onWeb) serve(scenario, b);
        setTime(text(detail::member(scenario, "time")).empty() ? "known" : text(detail::member(scenario, "time")));
        out = attempt([&] {
            auto source = onWeb ? repository::web(text(detail::member(scenario, "base"))) : repository::folder(folder);
            const auto index = repository::open(*source, b.trusted, b.revoked, key, name, b.cache ? cache : fs::path(), b.expected);
            std::string o = indexDump(index);
            if(V f = detail::member(scenario, "fetch"))
            {
                const auto to = scratch / "fetched";
                if(V have = detail::member(scenario, "have")) put(to, text(have)); else fs::remove(to);
                o += "\nfetch: " + attempt([&] { source->fetch(text(at(f, 0)) == "$BLOB_SHA" ? b.blobSha : text(at(f, 0)), uint64_t(integer(at(f, 1))), to); return std::string("ok"); });
                std::error_code e;
                o += " " + (fs::exists(to, e) ? assets::sha256File(to) : std::string("none"));
            }
            return o;
        });
        if(onWeb) repository::setTransport(nullptr);
        setTime("");
        return placeless("rootKey " + key + "\nname " + detail::quote(name) + "\n" + out + "\ncache:" + listing(cache) + indexNamed(webLog, b));
    }
    std::string revocationsDump(const repository::Revocations& r)
    {
        std::string o;
        for(const auto* list : {&r.keys, &r.versions, &r.builds})
        {
            o += "[";
            for(const auto& e : *list) o += detail::quote(e.key) + detail::quote(e.id) + detail::quote(e.version) + detail::quote(e.sha256) + detail::quote(e.reason) + detail::quote(e.date) + ";";
            o += "]";
        }
        return o;
    }
    std::string repositorySeed()
    {
        return R"({"root":{"format":"oscairn.repository","version":1,"repository":"org.example.repo","name":"Example","serial":7,"rootKey":"$ROOTKEY",)"
               R"("indexKey":{"key":"$INDEXKEY","signature":"$DELEGATION"},"blobBase":"https://blobs.example/","mirrors":["https://mirror.example/x"],)"
               R"("index":{"path":"index/$INDEX_SHA.json.gz","sha256":"$INDEX_SHA","size":"$INDEX_SIZE"},)"
               R"("revocations":{"path":"revocations/$REV_SHA.json","sha256":"$REV_SHA","size":"$REV_SIZE"},)"
               R"("deltas":[{"from":6,"path":"index/$DELTA_SHA.delta.gz","sha256":"$DELTA_SHA","size":"$DELTA_SIZE"}]},)"
               R"("index":{"format":"oscairn.repository-index","version":1,"repository":"org.example.repo","serial":7,"packages":[)"
               R"({"id":"org.example.synth","name":"Synth","summary":"A synth","license":"MIT","tags":["synth","va"],"publisher":{"id":"org.example","name":"Example","key":"0123456789abcdef"},)"
               R"("versions":[{"version":"1.2.0","channel":"stable","yanked":null,"requires":{"oscairn":"0.9","packages":[{"id":"org.example.lib","version":"1.0"}]},)"
               R"("manifest":{"sha256":"1111111111111111111111111111111111111111111111111111111111111111"},"pieces":{"sha256":"2222222222222222222222222222222222222222222222222222222222222222","size":300},)"
               R"("types":{"clap":1,"oscairn.sound":12},"platforms":{"$PLATFORM":{"size":1000,"installed":3000},"$OTHERPLATFORM":{"size":5,"installed":6}},"common":{"size":20,"installed":40},"noExport":["$OTHERPLATFORM"]},)"
               R"({"version":"1.1.0","manifest":{"sha256":"3333333333333333333333333333333333333333333333333333333333333333"},"pieces":{"sha256":"4444444444444444444444444444444444444444444444444444444444444444","size":10},"types":{"oscairn.sound":3},"noExport":true}]}]},)"
               R"("revocations":{"format":"oscairn.repository-revocations","version":1,"keys":[{"key":"$OTHERKEY","reason":"lost","date":"2026-01-02"}],)"
               R"("versions":[{"id":"org.example.synth","version":"1.0.0","reason":"broken","date":"2026-02-03"}],"builds":[{"sha256":"5555555555555555555555555555555555555555555555555555555555555555","reason":"bad","date":"2026-03-04"}]},)"
               R"("delta":{"format":"oscairn.repository-delta","version":1,"repository":"org.example.repo","from":6,"serial":7,"packages":[{"id":"org.example.new","name":"New\ttab","publisher":{"id":"p","name":"P","key":"fedcba9876543210"},"versions":[]}],"removed":["org.example.gone"]},)"
               R"("kept":{"format":"oscairn.repository-index","version":1,"repository":"org.example.repo","serial":6,"packages":[{"id":"org.example.gone","name":"Gone","publisher":{"id":"p","name":"P","key":"fedcba9876543210"},"versions":[]},)"
               R"({"id":"org.example.synth","name":"Old","publisher":{"id":"p","name":"P","key":"fedcba9876543210"},"versions":[]}]},)"
               R"("trusted":["$ROOTKEY"],"revoked":[],"expected":[],"cache":true})";
    }
    // Index version 2 (RFC 0050): a release by its manifest and signature, with its parts.
    std::string repositorySeed2()
    {
        auto s = repositorySeed();
        replaceAll(s, R"("version":1,"repository":"org.example.repo","serial":7,"packages":[)", R"("version":2,"repository":"org.example.repo","serial":7,"packages":[)");
        replaceAll(s, R"("manifest":{"sha256":"1111111111111111111111111111111111111111111111111111111111111111"},"pieces":{"sha256":"2222222222222222222222222222222222222222222222222222222222222222","size":300},)",
                   R"("manifest":{"sha256":"1111111111111111111111111111111111111111111111111111111111111111","size":900},"signature":{"sha256":"6666666666666666666666666666666666666666666666666666666666666666","size":200},)"
                   R"("parts":[{"kind":"plugin","role":"main","id":"org.example.synth","version":"1.2.0","size":10,"installed":20},{"kind":"library","role":"sounds","id":"org.example.sounds","version":"2","items":40,"size":30,"installed":50,"typed":[{"type":"org.example.model","id":"same-id","sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}]}],)");
        replaceAll(s, R"("manifest":{"sha256":"3333333333333333333333333333333333333333333333333333333333333333"},"pieces":{"sha256":"4444444444444444444444444444444444444444444444444444444444444444","size":10},)",
                   R"("manifest":{"sha256":"3333333333333333333333333333333333333333333333333333333333333333","size":1},"signature":{"sha256":"7777777777777777777777777777777777777777777777777777777777777777","size":1},)");
        replaceAll(s, R"("cache":true})", R"("cache":false})");
        return s;
    }
    std::string repoFile(const std::string& rel)
    {
        std::string text = slurp(folder / "../../../.." / rel);
        text.erase(std::remove(text.begin(), text.end(), '\r'), text.end());
        return text;
    }
    // layout_check.cpp's layout of every element, against its FM-like parameters (the set "check").
    std::string checkLayout()
    {
        return R"({"format":"oscairn.layout","version":1,"screen":{"mode":"full","min":{"width":960,"height":560},"grid":{"columns":12,"rows":8}},)"
               R"("logo":"ui/fm.png","palette":{"accent":"#d2e026"},)"
               R"("pages":[{"id":"patch","title":"Patch","elements":[)"
               R"({"element":"view","label":"Algorithm","name":"fm"},)"
               R"({"element":"knob","label":"Output","parameter":{"module":"Master","field":"","index":0},)"
               R"("visible":{"parameter":{"module":"Master","field":"","index":0},"value":1}},)"
               R"({"element":"label","label":"Output is sent to the main port","text":"Output is sent to the main port"},)"
               R"({"element":"image","label":"logo","source":"ui/fm.png"})"
               R"(]},{"id":"operators","title":"Operators","elements":[)"
               R"({"element":"table","id":"ops","label":"Operators","rows":8,"place":{"x":0,"y":0,"w":6,"h":8},)"
               R"("columns":[{"label":"Level","parameter":{"module":"OP{i}","field":"operatorLevel","index":"{i}"}},)"
               R"({"label":"Ratio","parameter":{"module":"OP{i}","field":"ratio","index":"{i}"}}]},)"
               R"({"element":"detail","id":"op-detail","label":"Selected operator","from":"ops","place":{"x":6,"y":0,"w":6,"h":8},)"
               R"("visible":{"table":"ops","rows":[1,2,3,4,5,6]},"elements":[)"
               R"({"element":"slider","label":"Level","parameter":{"module":"OP{i}","field":"operatorLevel","index":"{i}"}},)"
               R"({"element":"drawbar","label":"Level","parameter":{"module":"OP{i}","field":"operatorLevel","index":"{i}"}},)"
               R"({"element":"switch","label":"Attack","parameter":{"module":"OP{i}","field":"attack","index":"{i}"}}]})"
               R"(]}]})";
    }
    // The elements added since (#531): headings at their cells, a stepper, ranges by field and by id, a button with its
    // icon, rules by a value and by a table's row, a detail with a range, views, on a grid of its own (the set "widgets").
    std::string widgetsLayout()
    {
        return R"({"format":"oscairn.layout","version":1,"screen":{"mode":"compact","min":{"width":300.5,"height":150},"grid":{"columns":6,"rows":4}},"name":"W","pages":[)"
               R"({"id":"a","title":"Widgets","elements":[)"
               R"({"element":"label","text":"Top","place":{"x":0,"y":0,"w":6,"h":1}},)"
               R"({"element":"label","label":"Keys"},)"
               R"({"element":"stepper","label":"Transpose","parameter":{"module":"Part","field":"","index":0},"place":{"x":0,"y":1,"w":2,"h":1}},)"
               R"({"element":"range","label":"Keys","parameter":{"module":"Part/Keys","field":"keyLow","index":1},"high":{"module":"Part/Keys","field":"keyHigh","index":1},"place":{"x":2,"y":1,"w":4,"h":1}},)"
               R"({"element":"range","parameter":{"module":"Part/Keys","field":"velocityLow","index":"1"},"high":{"id":5}},)"
               R"({"element":"button","label":"","icon":"power","parameter":{"id":6},"visible":{"parameter":{"id":7},"value":0.5}},)"
               R"({"element":"button","parameter":{"module":"Part","index":1}},)"
               R"({"element":"table","id":"ops","label":"Operators","rows":3,"columns":[{"label":"Level","parameter":{"module":"OP{i}","field":"operatorLevel","index":"{i}"}},{"parameter":{"module":"OP{i}","field":"attack","index":"{i}"}}]},)"
               R"({"element":"knob","parameter":{"id":8},"visible":{"table":"ops","rows":[1,3]}},)"
               R"({"element":"detail","from":"ops","elements":[{"element":"slider","label":"Level","parameter":{"module":"OP{i}","field":"operatorLevel","index":"{i}"}},)"
               R"({"element":"range","label":"Zone","parameter":{"module":"Z{i}","field":"keyLow","index":"{i}"},"high":{"module":"Z{i}","field":"keyHigh","index":"{i}"},"visible":{"table":"ops","rows":[2]}},)"
               R"({"element":"label","text":"x"}]},)"
               R"({"element":"view","name":"envelope","label":"Env"},)"
               R"({"element":"view","name":"keymap"},)"
               R"({"element":"view","name":"waveform"},)"
               R"({"element":"image","source":"x.png"})"
               R"(]},{"title":"Two","elements":[{"element":"list","parameter":{"id":9}}]}]})";
    }
    // Hostile layouts: what the generic hostile texts do not reach (limits, number forms, a key twice, nesting).
    std::vector<std::pair<std::string, std::string>> layoutCases()
    {
        const std::string head = R"({"format":"oscairn.layout","version":1,"screen":{"mode":"full","min":{"width":1,"height":1}},"pages":[{"elements":[)";
        const std::string tail = "]}]}";
        const auto knob = [](const std::string& ref) { return R"({"element":"knob","parameter":)" + ref + "}"; };
        const std::string ops = R"({"element":"table","id":"t","rows":8,"columns":[{"parameter":{"module":"OP{i}","field":"operatorLevel","index":"{i}"}}]})";
        std::vector<std::pair<std::string, std::string>> out;
        const auto add = [&](const std::string& set, const std::string& elements) { out.push_back({set, head + elements + tail}); };
        for(const char* index : {R"("")", R"(" 0")", R"("+0")", R"("-0")", R"("0 ")", R"("00")", R"("0x0")", "0.0", "-0", "0e0", R"("99999999999999999999")", R"("-1")", R"("\u0000")"})
            add("check", knob(std::string(R"({"module":"Master","field":"","index":)") + index + "}"));
        for(const char* id : {"0", "1", "1.0", "1e0", "-1", "4294967295", "4294967296", "1.5", "1e300", "-0"})
            add("check", knob(std::string(R"({"id":)") + id + "}"));
        add("check", knob(R"({"module":"OP{i}","field":"operatorLevel","index":"{i}"})"));
        add("check", knob(R"({"module":"Master","field":"level9","index":0})"));
        add("check", knob(R"({"module":"Master","field":"Attack","index":0})"));
        add("check", knob(R"({"module":"Master","field":null,"index":0})"));
        add("check", knob(R"({"module":"Master","index":true})"));
        add("check", knob(R"({"field":"","index":0})"));
        add("check", knob(R"({"module":")" + std::string(256, 'm') + R"(","field":"","index":0})"));
        add("check", knob(R"({"module":")" + std::string(257, 'm') + R"(","field":"","index":0})"));
        add("check", knob(R"({"module":"Master","field":"","index":0,"module":"OP1"})"));
        add("check", R"({"element":"knob","element":"slider","parameter":{"module":"Master","field":"","index":0}})");
        add("check", R"({"element":"knob","label":"A","label":"B","parameter":{"module":"Master","field":"","index":0}})");
        // Tables: rows in every number form, more rows than parameters, a column without {i}, none at all, ids twice.
        for(const char* rows : {"1", "8", "9", "0", "-1", "2.0", "1e1", "2.5", "1e300", "100000", R"("8")"})
            add("check", std::string(R"({"element":"table","id":"t","rows":)") + rows + R"(,"columns":[{"parameter":{"module":"OP{i}","field":"operatorLevel","index":"{i}"}}]})");
        add("check", R"({"element":"table","id":"t","rows":100000,"columns":[{"parameter":{"module":"Master","field":"","index":"{i}"}}]})");
        add("check", R"({"element":"table","id":"t","rows":100000,"columns":[]})");
        add("check", R"({"element":"table","rows":3,"columns":[{"label":"L","parameter":{"module":"OP{i}","field":"ratio","index":"{i}"}}]})");
        add("check", ops + "," + ops);
        add("check", R"({"element":"table","id":"t","columns":[]})");
        add("check", R"({"element":"table","id":"t","rows":"8","columns":[]})");
        add("check", R"({"element":"table","id":"t","rows":8,"columns":[1]})");
        add("check", R"({"element":"table","id":"t","rows":8,"columns":[{"label":"L","width":1,"parameter":{"id":1}}]})");
        // A detail before its table, after it, on a table of 64 rows and of 65, and a detail inside a detail.
        const std::string detail = R"({"element":"detail","from":"t","elements":[{"element":"knob","parameter":{"module":"OP{i}","field":"ratio","index":"{i}"}}]})";
        add("check", detail + "," + ops);
        add("check", ops + "," + detail);
        add("check", R"({"element":"detail","from":"t","elements":{}},)" + ops);
        add("check", R"({"element":"detail","from":1,"elements":[]},)" + ops);
        add("check", R"({"element":"detail","elements":[]},)" + ops);
        for(const char* rows : {"64", "65"})
            add("check", std::string(R"({"element":"table","id":"t","rows":)") + rows + R"(,"columns":[]},{"element":"detail","from":"t","elements":[{"element":"knob","parameter":{"id":1}}]})");
        add("check", ops + R"(,{"element":"detail","from":"t","elements":[)" + detail + "]}");
        add("check", ops + R"(,{"element":"detail","from":"t","elements":[{"element":"detail","from":"t","elements":[{"element":"knob","parameter":{"module":"OP{i}","field":"zz","index":"{i}"}}]}]})");
        add("check", ops + R"(,{"element":"detail","from":"t","elements":[{"element":"knob","visible":{"parameter":{"module":"OP{i}","field":"ratio","index":"{i}"},"value":1},"parameter":{"id":1}}]})");
        // Visibility rules: rows in every number form, a table on no page, both forms, neither.
        for(const char* rows : {"[1]", "[8]", "[9]", "[0]", "[1.0]", R"(["1"])", "[]", "1", "[-0]", "[1e0]"})
            add("check", ops + R"(,{"element":"label","visible":{"table":"t","rows":)" + rows + "}}");
        add("check", ops + R"(,{"element":"label","visible":{"table":"t","rows":[1],"parameter":{"id":1},"value":1}})");
        add("check", R"({"element":"label","visible":{}})");
        add("check", R"({"element":"label","visible":{"parameter":{"id":1}}})");
        add("check", R"({"element":"label","visible":{"parameter":{"id":1},"value":"1"}})");
        add("check", R"({"element":"label","visible":[]})");
        // Places: every number form, at the edges of the grid and past them.
        for(const char* place : {R"({"x":0,"y":0,"w":12,"h":8})", R"({"x":0,"y":0,"w":13,"h":1})", R"({"x":11.0,"y":7,"w":1,"h":1})", R"({"x":-0,"y":0,"w":1,"h":1})",
                                 R"({"x":0.5,"y":0,"w":1,"h":1})", R"({"x":0,"y":0,"w":1})", R"({"x":0,"y":0,"w":1,"h":1,"d":1})", R"([])", R"({"x":"0","y":0,"w":1,"h":1})",
                                 R"({"x":1e300,"y":0,"w":1,"h":1})", R"({"x":-1,"y":0,"w":1,"h":1})"})
            add("check", std::string(R"({"element":"label","text":"L","place":)") + place + "}");
        // Elements: kinds, icons, views, images, ranges and buttons on the wrong parameters.
        for(const char* e : {R"({"element":"stepper","parameter":{"id":1}})", R"({"element":"button","icon":"edit","parameter":{"id":1}})", R"({"element":"button","icon":5,"parameter":{"id":1}})",
                             R"({"element":"view","name":"waveform"})", R"({"element":"view","name":5})", R"({"element":"view"})", R"({"element":"image","source":""})", R"({"element":"image","source":1})",
                             R"({"element":"image"})", R"({"element":"range","parameter":{"id":2},"high":{"id":2}})", R"({"element":"range","parameter":{"id":2},"high":{"id":3}})",
                             R"({"element":"range","high":{"id":3}})", R"({"element":"range","parameter":{"id":2},"high":5})", R"({"element":"Knob","parameter":{"id":1}})", R"({"element":""})",
                             R"({})", R"(1)", R"(null)", R"({"element":"label","text":5,"label":["x"]})"})
            add("check", e);
        // The document around: screens, grids, sizes, pages.
        const std::string screen = R"({"format":"oscairn.layout","version":1,"screen":)";
        const std::string pages = R"(,"pages":[{"elements":[]}]})";
        for(const char* sc : {R"({"mode":"full","min":{"width":1,"height":1},"grid":{"columns":64,"rows":1}})", R"({"mode":"full","min":{"width":1,"height":1},"grid":{"columns":65,"rows":1}})",
                              R"({"mode":"full","min":{"width":1,"height":1},"grid":{"columns":0,"rows":1}})", R"({"mode":"full","min":{"width":1,"height":1},"grid":{"columns":2.0,"rows":1}})",
                              R"({"mode":"full","min":{"width":1,"height":1},"grid":{"columns":2}})", R"({"mode":"full","min":{"width":1,"height":1},"grid":[]})", R"({"mode":"full","min":{"width":0.5,"height":1}})",
                              R"({"mode":"full","min":{"width":1e400,"height":1}})", R"({"mode":"full","min":{"width":"1","height":1}})", R"({"mode":"full","min":{"width":1}})", R"({"mode":"full","min":[]})",
                              R"({"mode":"full"})", R"({"mode":"wide","min":{"width":1,"height":1}})", R"({"mode":1,"min":{"width":1,"height":1}})", R"({"min":{"width":1,"height":1}})", R"([])",
                              R"({"mode":"full","min":{"width":1,"height":1,"depth":1}})", R"({"mode":"compact","min":{"width":1.25,"height":3e2}})"})
            out.push_back({"check", screen + sc + pages});
        for(const char* d : {R"({"format":"oscairn.layout","version":1,"screen":{"mode":"full","min":{"width":1,"height":1}},"pages":[]})", R"({"format":"oscairn.layout","version":1,"screen":{"mode":"full","min":{"width":1,"height":1}}})",
                             R"({"format":"oscairn.layout","version":1,"screen":{"mode":"full","min":{"width":1,"height":1}},"pages":[1]})", R"({"format":"oscairn.layout","version":1,"screen":{"mode":"full","min":{"width":1,"height":1}},"pages":[{}]})",
                             R"({"format":"oscairn.layout","version":1,"screen":{"mode":"full","min":{"width":1,"height":1}},"pages":[{"elements":[],"x":1}]})",
                             R"({"format":"oscairn.layout","version":1.0,"screen":{"mode":"full","min":{"width":1,"height":1}},"pages":[{"elements":[]}]})",
                             R"({"format":"oscairn.layout","version":2,"screen":{"mode":"full","min":{"width":1,"height":1}},"pages":[{"elements":[]}]})",
                             R"({"format":"oscairn.layouts","version":1,"screen":{"mode":"full","min":{"width":1,"height":1}},"pages":[{"elements":[]}]})",
                             R"({"version":1,"screen":{"mode":"full","min":{"width":1,"height":1}},"pages":[{"elements":[]}]})",
                             R"({"format":"oscairn.layout","format":"x","version":1,"screen":{"mode":"full","min":{"width":1,"height":1}},"pages":[{"elements":[]}]})",
                             R"({"format":"oscairn.layout","version":1,"screen":{"mode":"full","min":{"width":1,"height":1}},"pages":[{"title":5,"elements":[{"element":"knob","parameter":{"id":1}}]}]})"})
            out.push_back({"check", d});
        // Nesting at the preflight's limit of 40 and one past it.
        for(size_t depth : {34, 35})
        {
            std::string deep = head;
            for(size_t i = 0; i < depth; ++i) deep += "[";
            for(size_t i = 0; i < depth; ++i) deep += "]";
            out.push_back({"check", deep + tail});
        }
        return out;
    }
    // Format version 2 (RFC 0051 step 3, #623): three levels of nested pages with their own placements, against the
    // set "check" (Master and OP1..OP8).
    std::string nestedLayout()
    {
        const auto leaf = [](const std::string& id, const std::string& module, const std::string& field, int index) {
            return R"({"id":")" + id + R"(","title":")" + id + R"(","elements":[{"element":"knob","label":"K","parameter":{"module":")" + module
                   + R"(","field":")" + field + R"(","index":)" + std::to_string(index) + "}}]}";
        };
        return R"({"format":"oscairn.layout","version":2,"screen":{"mode":"full","min":{"width":1,"height":1}},)"
               R"("tabs":{"levels":[{"placement":"left"},{"placement":"bottom"},{"placement":"right"}]},"pages":[)"
               + leaf("main", "Master", "", 0) + R"(,{"id":"ops","title":"Operators","pages":[)" + leaf("one", "OP1", "operatorLevel", 1)
               + R"(,{"id":"more","title":"More","pages":[)" + leaf("two", "OP2", "operatorLevel", 2) + "," + leaf("three", "OP3", "operatorLevel", 3) + "]}]}]}";
    }
    // Each rule of version 2 broken, and its edges.
    std::vector<std::string> nestedCases()
    {
        const std::string v2 = R"({"format":"oscairn.layout","version":2,"screen":{"mode":"full","min":{"width":1,"height":1}},)";
        const std::string v1 = R"({"format":"oscairn.layout","version":1,"screen":{"mode":"full","min":{"width":1,"height":1}},)";
        const std::string leaf = R"({"id":"x","elements":[{"element":"knob","parameter":{"id":1}}]})";
        std::string many = "[";
        for(int i = 0; i < 17; ++i) many += (i ? "," : "") + leaf;
        many += "]";
        std::string sixteen = "[" + leaf;
        for(int i = 1; i < 16; ++i) sixteen += "," + leaf;
        sixteen += "]";
        const std::string three = R"([{"id":"a","pages":[{"id":"b","pages":[)" + leaf + "]}]}]";
        std::vector<std::string> out;
        for(const std::string& tabs : {std::string(R"({"levels":[{"placement":"middle"}]})"), std::string(R"({"levels":[{"placement":"Left"}]})"),
                                       std::string(R"({"levels":[{},{},{},{}]})"), std::string(R"({"levels":[{},{},{}]})"), std::string(R"({"levels":[{"look":1}]})"),
                                       std::string(R"({"style":1})"), std::string("5"), std::string("null"), std::string("[]"), std::string(R"({"levels":5})"),
                                       std::string(R"({"levels":null})"), std::string(R"({"levels":[3]})"), std::string(R"({"levels":[{"placement":5}]})"),
                                       std::string(R"({"levels":[{"placement":null}]})"), std::string(R"({"levels":[]})"), std::string("{}"),
                                       std::string(R"({"levels":[{"placement":"host"},{"placement":"top"},{"placement":"right"}]})")})
            out.push_back(v2 + R"("tabs":)" + tabs + R"(,"pages":)" + three + "}");
        out.push_back(v2 + R"("tabs":{"levels":[{},{}]},"pages":[)" + leaf + "]}");
        for(const std::string& pages : {R"([{"id":"a","elements":[],"pages":[)" + leaf + "]}]", R"([{"id":"a","pages":[{"id":"b","pages":[{"id":"c","pages":[)" + leaf + "]}]}]}]",
                                        R"([{"id":"a","pages":)" + many + "}]", many, R"([{"id":"a","pages":)" + sixteen + "}]", sixteen, std::string(R"([{"id":"a","pages":[]}])"),
                                        std::string(R"([{"id":"a","pages":null}])"), std::string(R"([{"id":"a","pages":[5]}])"), std::string(R"([{"id":"a","pages":{}}])"),
                                        std::string(R"([{"id":"a","pages":[{"id":"b","pages":[]}]}])"), std::string(R"([{"id":"a","pages":[{"id":"b"}]}])"),
                                        std::string(R"([{"id":"a","pages":[{"id":"b","elements":[{"element":"knob","parameter":{"id":999}}]}]}])")})
            out.push_back(v2 + R"("pages":)" + pages + "}");
        out.push_back(v1 + R"("tabs":{},"pages":[)" + leaf + "]}");
        out.push_back(v1 + R"("pages":[{"id":"a","pages":[)" + leaf + "]}]}");
        out.push_back(v1 + R"("pages":[{"id":"a","elements":[],"pages":[)" + leaf + "]}]}");
        return out;
    }
    // The widget element (format version 2, RFC 0051 step 5, #625), against the set "check": one on the page with every
    // field, one in a detail binding its row's parameters, each with its fallback.
    std::string widgetLayout()
    {
        return R"({"format":"oscairn.layout","version":2,"screen":{"mode":"full","min":{"width":1,"height":1}},"pages":[{"id":"w","elements":[)"
               R"({"element":"widget","label":"Env","source":"widgets/env.slint","component":"Env","api":1,)"
               R"("parameters":[{"module":"OP1","field":"attack","index":1},{"id":2}],"data":["curve"],)"
               R"("fallback":{"element":"knob","parameter":{"id":4},"place":{"x":0,"y":0,"w":2,"h":2}},"place":{"x":0,"y":0,"w":6,"h":4},"visible":{"parameter":{"id":1},"value":0}},)"
               R"({"element":"table","id":"ops","rows":2,"columns":[{"parameter":{"module":"OP{i}","field":"operatorLevel","index":"{i}"}}]},)"
               R"({"element":"detail","from":"ops","elements":[{"element":"widget","source":"widgets/a/op.slint","component":"Op_1","api":2,)"
               R"("parameters":[{"module":"OP{i}","field":"operatorLevel","index":"{i}"}],"fallback":{"element":"view","name":"envelope"},"place":{"x":6,"y":0,"w":6,"h":4}}]})"
               R"(]}]})";
    }
    // Each rule of the widget element broken, and its edges; the schema's test (layout_docs.py) reads these same cases.
    std::vector<std::string> widgetCases()
    {
        const auto file = [](const std::string& version, const std::string& widget) {
            return R"({"format":"oscairn.layout","version":)" + version + R"(,"screen":{"mode":"full","min":{"width":1,"height":1}},"pages":[{"id":"w","elements":[)" + widget + "]}]}";
        };
        const std::string fallback = R"("fallback":{"element":"knob","parameter":{"id":1}})";
        const auto widget = [&](const std::string& fields) { return R"({"element":"widget",)" + fields + "}"; };
        const std::string base = R"("source":"widgets/w.slint","component":"W","api":1,"place":{"x":0,"y":0,"w":1,"h":1},)" + fallback;
        std::string many = R"("parameters":[)";
        for(int i = 0; i < 129; ++i) many += (i ? "," : "") + std::string(R"({"id":1})");
        many += "]";
        std::string most = R"("parameters":[)";
        for(int i = 0; i < 128; ++i) most += (i ? "," : "") + std::string(R"({"id":1})");
        most += "]";
        std::vector<std::string> out;
        out.push_back(file("2", widget(base)));
        out.push_back(file("1", widget(base)));
        for(const std::string& source : {std::string("widgets/w.slint"), std::string("widgets/a/b/w.slint"), std::string("w.slint"), std::string("widgets/w.txt"),
                                         std::string("widgets/../w.slint"), std::string("widgets/./w.slint"), std::string("widgets//w.slint"), std::string("/widgets/w.slint"),
                                         std::string("Widgets/w.slint"), std::string("widgets/.slint"), std::string("widgets"), std::string("widgets/con.slint"),
                                         std::string("widgets/a\\\\b.slint"), std::string("widgets/w.slint."), std::string("")})
            out.push_back(file("2", widget(R"("source":")" + source + R"(","component":"W","api":1,"place":{"x":0,"y":0,"w":1,"h":1},)" + fallback)));
        out.push_back(file("2", widget(R"("source":5,"component":"W","api":1,"place":{"x":0,"y":0,"w":1,"h":1},)" + fallback)));
        out.push_back(file("2", widget(R"("component":"W","api":1,"place":{"x":0,"y":0,"w":1,"h":1},)" + fallback)));
        for(const std::string& component : {std::string("W-2_x"), std::string(""), std::string("W x"), std::string("W.x"), std::string("Wé")})
            out.push_back(file("2", widget(R"("source":"widgets/w.slint","component":")" + component + R"(","api":1,"place":{"x":0,"y":0,"w":1,"h":1},)" + fallback)));
        out.push_back(file("2", widget(R"("source":"widgets/w.slint","api":1,"place":{"x":0,"y":0,"w":1,"h":1},)" + fallback)));
        for(const std::string& api : {std::string("0"), std::string("-1"), std::string("1.5"), std::string("4294967295"), std::string("4294967296"), std::string("\"1\""), std::string("null")})
            out.push_back(file("2", widget(R"("source":"widgets/w.slint","component":"W","api":)" + api + R"(,"place":{"x":0,"y":0,"w":1,"h":1},)" + fallback)));
        out.push_back(file("2", widget(R"("source":"widgets/w.slint","component":"W","place":{"x":0,"y":0,"w":1,"h":1},)" + fallback)));
        out.push_back(file("2", widget(R"("source":"widgets/w.slint","component":"W","api":1,)" + fallback)));
        out.push_back(file("2", widget(R"("source":"widgets/w.slint","component":"W","api":1,"place":{"x":0,"y":0,"w":13,"h":1},)" + fallback)));
        for(const std::string& params : {most, many, std::string(R"("parameters":[])"), std::string(R"("parameters":{})"), std::string(R"("parameters":[{"id":999}])"),
                                         std::string(R"("parameters":[5])"), std::string(R"("parameters":[{"module":"OP{i}","field":"operatorLevel","index":"{i}"}])")})
            out.push_back(file("2", widget(base + "," + params)));
        for(const std::string& data : {std::string(R"("data":[])"), std::string(R"("data":["a","b"])"), std::string(R"("data":[5])"), std::string(R"("data":"a")")})
            out.push_back(file("2", widget(base + "," + data)));
        out.push_back(file("2", widget(base + R"(,"look":1)")));
        // A key twice: refused, so no reader takes another widget than the check did (#722).
        out.push_back(file("2", widget(R"("source":"widgets/evil.slint",)" + base)));
        out.push_back(file("2", widget(base + R"(,"component":"Other")")));
        const std::string head = R"("source":"widgets/w.slint","component":"W","api":1,"place":{"x":0,"y":0,"w":1,"h":1})";
        out.push_back(file("2", widget(head)));
        for(const std::string& f : {std::string(R"({"element":"label","text":"No widgets here"})"), std::string(R"({"element":"view","name":"fm"})"),
                                    std::string(R"({"element":"range","parameter":{"id":2},"high":{"id":3}})"), std::string(R"({"element":"stepper","parameter":{"id":1}})"),
                                    std::string(R"({"element":"image","source":"x.png"})"), std::string(R"({"element":"table","id":"t","rows":1,"columns":[]})"),
                                    std::string(R"({"element":"widget"})"), std::string(R"({"element":"knob","parameter":{"id":999}})"), std::string(R"({"element":"knob"})"),
                                    std::string(R"({"element":"knob","parameter":{"id":1},"place":{"x":20,"y":0,"w":1,"h":1}})"),
                                    std::string(R"({"element":"knob","parameter":{"id":1},"look":1})"), std::string(R"({"parameter":{"id":1}})"),
                                    std::string(R"({"element":5})"), std::string("5"), std::string("null"), std::string("[]")})
            out.push_back(file("2", widget(head + R"(,"fallback":)" + f)));
        return out;
    }
    // The selection element and a widget sharing it (RFC 0051, #716), against the set "check": a selection of the
    // operators with its place, a widget, a detail and a rule naming it.
    std::string selectionLayout()
    {
        return R"({"format":"oscairn.layout","version":2,"screen":{"mode":"full","min":{"width":1,"height":1}},"pages":[{"id":"s","elements":[)"
               R"({"element":"selection","id":"op","count":2,"label":"Operator","place":{"x":0,"y":0,"w":6,"h":1}},)"
               R"({"element":"widget","source":"widgets/ops.slint","component":"Ops","api":1,"selection":"op",)"
               R"("parameters":[{"module":"OP1","field":"operatorLevel","index":1},{"module":"OP2","field":"operatorLevel","index":2}],)"
               R"("fallback":{"element":"knob","parameter":{"id":2}},"place":{"x":0,"y":1,"w":6,"h":4}},)"
               R"({"element":"detail","from":"op","elements":[{"element":"knob","parameter":{"module":"OP{i}","field":"attack","index":"{i}"}}]},)"
               R"({"element":"knob","parameter":{"id":1},"visible":{"table":"op","rows":[2]}})"
               R"(]}]})";
    }
    // Each rule of the selection broken, and its edges.
    std::vector<std::string> selectionCases()
    {
        const auto file = [](const std::string& version, const std::string& elements) {
            return R"({"format":"oscairn.layout","version":)" + version + R"(,"screen":{"mode":"full","min":{"width":1,"height":1}},"pages":[{"id":"s","elements":[)" + elements + "]}]}";
        };
        const std::string widget = R"({"element":"widget","source":"widgets/w.slint","component":"W","api":1,"place":{"x":0,"y":0,"w":1,"h":1},"fallback":{"element":"knob","parameter":{"id":1}})";
        std::vector<std::string> out;
        for(const std::string& count : {std::string("1"), std::string("64"), std::string("0"), std::string("65"), std::string("-1"), std::string("1.5"), std::string("\"2\""), std::string("null")})
            out.push_back(file("2", R"({"element":"selection","id":"op","count":)" + count + "}"));
        out.push_back(file("1", R"({"element":"selection","id":"op","count":2})"));
        out.push_back(file("2", R"({"element":"selection","count":2})"));
        out.push_back(file("2", R"({"element":"selection","id":5,"count":2})"));
        out.push_back(file("2", R"({"element":"selection","id":"op"})"));
        out.push_back(file("2", R"({"element":"selection","id":"op","count":2,"rows":2})"));
        out.push_back(file("2", R"({"element":"selection","id":"op","count":2},{"element":"table","id":"op","rows":2,"columns":[]})"));
        out.push_back(file("2", R"({"element":"selection","id":"op","count":2},{"element":"selection","id":"op","count":3})"));
        out.push_back(file("2", R"({"element":"selection","id":"op","count":2},{"element":"detail","from":"op","elements":[{"element":"selection","id":"in","count":2}]})"));
        out.push_back(file("2", R"({"element":"selection","id":"op","count":2},{"element":"knob","parameter":{"id":1},"visible":{"table":"op","rows":[3]}})"));
        out.push_back(file("2", R"({"element":"selection","id":"op","count":2},{"element":"detail","from":"op","elements":[{"element":"knob","parameter":{"module":"OP{i}","field":"attack","index":"{i}"}}]})"));
        out.push_back(file("2", R"({"element":"selection","id":"op","count":3},{"element":"detail","from":"op","elements":[{"element":"knob","parameter":{"module":"OP{i}","field":"attack","index":"{i}"}}]})"));
        for(const std::string& name : {std::string(R"("op")"), std::string(R"("t")"), std::string(R"("none")"), std::string("5"), std::string(R"("")")})
            out.push_back(file("2", R"({"element":"selection","id":"op","count":2},{"element":"table","id":"t","rows":1,"columns":[{"parameter":{"id":2}}]},)" + widget + R"(,"selection":)" + name + "}"));
        out.push_back(file("2", widget + R"(,"selection":"op"},{"element":"selection","id":"op","count":2})"));
        return out;
    }
    // The item-picker element (RFC 0052), against the real part10 parameter set: two pickers of one
    // type, one filtered by its stepped mode parameter (id 1; id 6 is continuous).
    std::string itemPickerLayout()
    {
        return R"({"format":"oscairn.layout","version":1,"screen":{"mode":"full","min":{"width":1,"height":1}},"pages":[{"id":"p","elements":[)"
               R"({"element":"item-picker","id":"reverb","type":"org.oscairn.effects.reverb-model","label":"Model","none":"Oscairn","maxVersion":1},)"
               R"({"element":"item-picker","id":"reverb-2","type":"org.oscairn.effects.reverb-model","maxVersion":0,"filter":{"field":"mode","param":1},"place":{"x":0,"y":0,"w":3,"h":1}}]}]})";
    }
    // Valid boundaries, then each picker rule broken: ids/types/names/version/filter and strict fields.
    std::vector<std::string> itemPickerCases()
    {
        const auto file = [](const std::string& elements) {
            return R"({"format":"oscairn.layout","version":1,"screen":{"mode":"full","min":{"width":1,"height":1}},"pages":[{"id":"p","elements":[)" + elements + "]}]}";
        };
        const auto picker = [](const std::string& fields) { return R"({"element":"item-picker",)" + fields + "}"; };
        const std::string base = R"("id":"reverb","type":"org.example.model")";
        std::vector<std::string> out;
        out.push_back(file(picker(base)));
        const std::string boundary = picker(R"("id":")" + std::string(32, 'a') + R"(","type":"org.)" + std::string(124, 'a') +
                                           R"(","none":")" + std::string(32, 'n') + R"(","maxVersion":4294967295,"filter":{"field":")" + std::string(32, 'f') + R"(","param":1})");
        out.push_back(file(boundary));
        out.push_back(file(picker(base) + "," + picker(base)));
        out.push_back(file(picker(R"("type":"org.example.model")")));
        out.push_back(file(picker(R"("id":"reverb")")));
        for(const std::string& id : std::vector<std::string>{std::string(), "Reverb", "a_b", std::string(33, 'a'), "bad\\n"})
            out.push_back(file(picker(R"("id":")" + id + R"(","type":"org.example.model")")));
        for(const std::string& type : std::vector<std::string>{std::string(), "org", "Org.example.model", "org..model", "oscairn.performance", "../org.example.model", "org." + std::string(125, 'a')})
            out.push_back(file(picker(R"("id":"reverb","type":")" + type + R"(")")));
        for(const std::string& none : std::vector<std::string>{std::string(), std::string(33, 'n'), "5", "true"})
            out.push_back(file(picker(R"("id":"reverb","type":"org.example.model","none":)" + (none == "5" || none == "true" ? none : "\"" + none + "\""))));
        for(const char* max : {"-1", "1.5", "\"1\"", "4294967296", "1e999"})
            out.push_back(file(picker(std::string(R"("id":"reverb","type":"org.example.model","maxVersion":)") + max)));
        for(const std::string& filter : {std::string(R"("filter":5)"), std::string(R"("filter":{})"),
                                         std::string(R"("filter":{"field":"","param":1})"), std::string(R"("filter":{"field":"Mode","param":1})"),
                                         R"("filter":{"field":")" + std::string(33, 'f') + R"(","param":1})",
                                         std::string(R"("filter":{"field":"mode"})"), std::string(R"("filter":{"field":"mode","param":-1})"),
                                         std::string(R"("filter":{"field":"mode","param":1.5})"), std::string(R"("filter":{"field":"mode","param":999})"),
                                         std::string(R"("filter":{"field":"mode","param":6})"), std::string(R"("filter":{"field":"mode","param":1,"extra":0})")})
            out.push_back(file(picker(R"("id":"reverb","type":"org.example.model",)" + filter)));
        out.push_back(file(picker(base + R"(,"parameter":{"id":1})")));
        out.push_back(file(picker(base + R"(,"fallback":{"element":"label"})")));
        out.push_back(file(picker(base + R"(,"look":1)")));
        return out;
    }

    int64_t stampOf(const fs::path& f)
    {
        std::error_code e;
        const auto t = fs::last_write_time(f, e);
        return e ? 0 : int64_t(t.time_since_epoch().count());
    }
    // Seconds since 1970, or before now when negative.
    void setTime(const fs::path& f, int64_t seconds)
    {
        const auto now = std::chrono::duration_cast<std::chrono::seconds>(std::chrono::system_clock::now().time_since_epoch()).count();
        const std::chrono::sys_seconds at{std::chrono::seconds{seconds < 0 ? now + seconds : seconds}};
#ifdef _MSC_VER
        fs::last_write_time(f, std::chrono::clock_cast<std::chrono::file_clock>(at)); // MSVC's file_clock has no from_sys
#else
        fs::last_write_time(f, std::chrono::file_clock::from_sys(at));
#endif
    }
    long ownPid()
    {
#ifdef _WIN32
        return long(_getpid());
#else
        return long(::getpid());
#endif
    }
    // A planted index row's value as SQL: text quoted, numbers and null as written, {"stamp":file} that file's time, {"sql":expression} as written.
    std::string sqlValue(V v, const fs::path& home)
    {
        if(v->type == json_type_string)
        {
            // <home>/a/b: that file in the data folder, by the platform's separators.
            auto value = text(v);
            if(value.starts_with("<home>/")) value = (home / value.substr(7)).make_preferred().string();
            std::string out = "'";
            for(const char c : value) out += c == '\'' ? std::string("''") : std::string(1, c);
            return out + "'";
        }
        if(v->type == json_type_number) return std::to_string(integer(v));
        if(V s = detail::member(v, "stamp")) return std::to_string(stampOf(home / text(s)));
        if(V s = detail::member(v, "sql")) return text(s);
        return "NULL";
    }
    std::string itemDump(const Control::LibraryItem& i, const std::string& in)
    {
        auto masked = [&](const std::string& id) { return id == assets::sha256(i.path) ? std::string("<path hash>") : id.size() == 16 && in.find(id) == std::string::npos ? std::string("<random>") : id; };
        std::string fields;
        for(const auto& [k, v] : i.fields) fields += std::string(fields.empty() ? "" : ",") + detail::quote(k) + ':' + detail::quote(v);
        std::string tags;
        for(const auto& t : i.tags) tags += std::string(tags.empty() ? "" : ",") + detail::quote(t);
        return "{\"id\":" + detail::quote(masked(i.id)) + ",\"kind\":" + detail::quote(i.kind) + ",\"name\":" + detail::quote(i.name) + ",\"description\":" + detail::quote(i.description) +
               ",\"path\":" + detail::quote(i.path) + ",\"tags\":[" + tags + "],\"favorite\":" + (i.favorite ? "true" : "false") + ",\"recent\":" + std::to_string(i.recent) +
               ",\"color\":" + detail::quote(i.color) + ",\"revision\":" + detail::quote(masked(i.revision)) + ",\"hash\":" + detail::quote(i.hash) + ",\"library\":" + detail::quote(i.library) +
               ",\"origin\":[" + detail::quote(i.origin.library) + ',' + detail::quote(i.origin.item) + ',' + detail::quote(i.origin.hash) + "],\"readOnly\":" + (i.readOnly ? "true" : "false") +
               ",\"inPlace\":" + (i.inPlace ? "true" : "false") + ",\"fields\":{" + fields + "}}";
    }
    // The index as written: every row by path, each value as SQL gives it; a time that is its file's (or a file's in its folder) as "file".
    std::string indexDump(const fs::path& home, const std::string& in)
    {
        const auto file = home / "library" / "index.sqlite";
        if(!fs::exists(file)) return "none";
        sqlite3* db = nullptr;
        std::string out;
        sqlite3_stmt* s = nullptr;
        if(sqlite3_open_v2(file.string().c_str(), &db, SQLITE_OPEN_READONLY, nullptr) == SQLITE_OK &&
           sqlite3_prepare_v2(db, "SELECT path,kind,modified,id,name,description,tags,color,revision,hash,origin_library,origin_item,origin_hash,fields FROM items ORDER BY path", -1, &s, nullptr) == SQLITE_OK)
            while(sqlite3_step(s) == SQLITE_ROW)
            {
                const std::string path(reinterpret_cast<const char*>(sqlite3_column_text(s, 0)), size_t(sqlite3_column_bytes(s, 0)));
                std::string row;
                for(int c = 0; c < 14; ++c)
                {
                    row += c ? "," : "";
                    const int type = sqlite3_column_type(s, c);
                    if(type == SQLITE_INTEGER)
                    {
                        const auto n = sqlite3_column_int64(s, c);
                        bool file = c == 2 && n == stampOf(path);
                        std::error_code e;
                        if(c == 2) for(const auto& f : fs::directory_iterator(path, e)) file = file || n == stampOf(f.path());
                        row += file ? std::string("\"file\"") : std::to_string(n);
                    }
                    else if(type == SQLITE_TEXT)
                    {
                        const std::string value(reinterpret_cast<const char*>(sqlite3_column_text(s, c)), size_t(sqlite3_column_bytes(s, c)));
                        // An ID or revision made here at random (a converted setlist's).
                        const bool made = (c == 3 || c == 8) && value.size() == 16 && in.find(value) == std::string::npos;
                        row += detail::quote(made ? "<random>" : c == 3 && value == assets::sha256(path) ? "<path hash>" : value);
                    }
                    else row += type == SQLITE_NULL ? "null" : "\"(blob)\"";
                }
                out += "\n[" + row + "]";
            }
        else out = "unreadable";
        sqlite3_finalize(s);
        sqlite3_close(db);
        return out;
    }
    void forgetDeclaredTypes()
    {
        for(const auto& t : itemTypes()) if(!t.owner.empty()) removeItemType(t.id);
    }
    std::string libraryRun(const std::string& in)
    {
        const std::unique_ptr<json_value_s, decltype(&std::free)> doc{json_parse(in.data(), in.size()), &std::free};
        if(!doc) throw std::logic_error("a library case that is not JSON");
        const V d = doc.get();
        const fs::path home = scratch / "Home";
        fs::remove_all(home);
        fs::create_directories(home);
        forgetDeclaredTypes();
        auto place = [&](V v) {
            auto rel = text(v);
            for(size_t p; (p = rel.find("<pid>")) != std::string::npos;) rel.replace(p, 5, std::to_string(ownPid()));
            return home / rel;
        };
        auto write = [&](V f) {
            const auto file = place(at(f, 0));
            if(text(at(f, 0)).ends_with("/")) { fs::create_directories(file); return; }
            put(file, text(at(f, 1)) + std::string(size_t(integer(at(f, 2))), ' '));
        };
        for(V f : elements(detail::member(d, "files"))) write(f);
        for(V m : elements(detail::member(d, "many")))
        {
            const auto folder = place(at(m, 0));
            fs::create_directories(folder);
            for(int64_t i = 0; i < integer(at(m, 1)); ++i) std::ofstream(folder / ("f" + std::to_string(i) + text(at(m, 2))));
        }
        for(V t : elements(detail::member(d, "times"))) setTime(place(at(t, 0)), integer(at(t, 1)));
        if(V sql = detail::member(d, "indexSql"))
        {
            fs::create_directories(home / "library");
            std::string all = text(sql);
            for(V row : elements(detail::member(d, "index")))
            {
                std::string values;
                for(V v : elements(row)) values += (values.empty() ? "" : ",") + sqlValue(v, home);
                all += ";INSERT INTO items VALUES(" + values + ")";
            }
            sqlite3* db = nullptr;
            sqlite3_open((home / "library" / "index.sqlite").string().c_str(), &db);
            if(sqlite3_exec(db, all.c_str(), nullptr, nullptr, nullptr) != SQLITE_OK) throw std::logic_error("a planted index that SQLite refuses: " + std::string(sqlite3_errmsg(db)));
            sqlite3_close(db);
        }
        std::unique_ptr<Library> library;
        std::string out;
        for(V step : elements(detail::member(d, "steps")))
        {
            const std::string name = step->type == json_type_string ? text(step) : std::string(static_cast<const json_object_s*>(step->payload)->start->name->string, static_cast<const json_object_s*>(step->payload)->start->name->string_size);
            const V arg = step->type == json_type_object ? static_cast<const json_object_s*>(step->payload)->start->value : nullptr;
            out += name + ": " + attempt([&]() -> std::string {
                if(name == "open") { library = std::make_unique<Library>(home); return std::to_string(library->items().size()); }
                if(name == "close") { library.reset(); return "closed"; }
                if(name == "write") { write(arg); return "written"; }
                if(name == "time") { setTime(place(at(arg, 0)), integer(at(arg, 1))); return "set"; }
                if(name == "remove") { fs::remove_all(place(arg)); return "removed"; }
                if(name == "user") { std::error_code e; return fs::exists(home / "library" / "user.json", e) ? slurp(home / "library" / "user.json") : "none"; }
                if(name == "index") return indexDump(home, in);
                if(name == "listing")
                {
                    std::set<std::string> names;
                    std::error_code e;
                    for(const auto& f : fs::directory_iterator(place(arg), e))
                    {
                        auto n = f.path().filename().string();
                        if(const auto p = n.find("-" + std::to_string(ownPid()) + "-"); p != std::string::npos) n.replace(p + 1, std::to_string(ownPid()).size(), "<pid>");
                        names.insert(n);
                    }
                    std::string o;
                    for(const auto& n : names) o += (o.empty() ? "" : ",") + n;
                    return o;
                }
                if(name == "types")
                {
                    std::set<std::string> kinds; // sorted: a package's types are known in the order its folder lists them
                    for(const auto& t : itemTypes()) kinds.insert(t.kind() + (t.owner.empty() ? "" : "@" + t.owner));
                    std::string o;
                    for(const auto& k : kinds) o += (o.empty() ? "" : ",") + k;
                    return o;
                }
                if(!library) throw std::logic_error("no library open for " + name);
                if(name == "rescan") return std::to_string(library->rescan());
                if(name == "items")
                {
                    auto items = library->items();
                    std::sort(items.begin(), items.end(), [](const auto& a, const auto& b) { return a.path < b.path; });
                    std::string o;
                    for(const auto& i : items) o += "\n" + itemDump(i, in);
                    return o;
                }
                if(name == "query")
                {
                    Control::LibraryQuery q;
                    q.text = text(detail::member(arg, "text"));
                    for(V t : elements(detail::member(arg, "tags"))) q.tags.push_back(text(t));
                    for(V t : elements(detail::member(arg, "types"))) q.types.push_back(text(t));
                    q.favorites = detail::member(arg, "favorites") != nullptr;
                    q.recent = detail::member(arg, "recent") != nullptr;
                    if(V l = detail::member(arg, "limit")) q.limit = uint32_t(integer(l));
                    q.kind = text(detail::member(arg, "kind"));
                    q.source = text(detail::member(arg, "source"));
                    q.id = text(detail::member(arg, "id"));
                    const auto r = library->query(q);
                    std::string o = "total " + std::to_string(r.total);
                    for(const auto& i : r.items) o += "\n" + itemDump(i, in);
                    o += "\ntags:";
                    for(const auto& [t, n] : r.tags) o += " " + t + "=" + std::to_string(n);
                    o += "\ncolors:";
                    for(const auto& [t, c] : r.tagColors) o += " " + t + "=" + c;
                    o += "\nhidden:";
                    for(const auto& t : r.hiddenTags) o += " " + t;
                    return o;
                }
                if(name == "installed")
                {
                    std::string o;
                    for(const auto& l : library->installed()) o += "\n" + l.id + " " + l.name + " " + std::to_string(l.items);
                    return o;
                }
                if(name == "favorite") { library->setFavorite(text(at(arg, 0)), at(arg, 1)->type == json_type_true); return "ok"; }
                if(name == "tag") { library->setTag(text(at(arg, 0)), at(arg, 1)->type == json_type_true, text(at(arg, 2))); return "ok"; }
                if(name == "used") { library->used(text(arg)); return "ok"; }
                if(name == "newFolder") return library->newFolder(text(at(arg, 0)), text(at(arg, 1))).string();
                if(name == "installType") { const auto manifest = text(at(arg, 1)); library->installType(readDeclaredType(manifest, text(at(arg, 0))), manifest); return "ok"; }
                if(name == "forgetOrphans") { library->forgetOrphans(); return "ok"; }
                if(name == "addFolder") { library->addFolder(place(arg).string()); return "ok"; }
                if(name == "removeFolder")
                {
                    std::error_code e;
                    const auto canonical = fs::canonical(place(arg), e);
                    library->removeFolder((e ? place(arg) : canonical).string());
                    return "ok";
                }
                if(name == "folders")
                {
                    std::string o;
                    for(const auto& f : library->folders()) o += (o.empty() ? "" : "|") + f;
                    return o;
                }
                throw std::logic_error("no library step " + name);
            }) + "\n";
        }
        library.reset();
        forgetDeclaredTypes();
        return placeless(out);
    }

    // ---- the file halves of packages.cpp, preinstall.cpp and versions.cpp (FileHalves.h), over a data folder a case builds

    // The case's data folder, OSCAIRN_DATA_HOME while it runs, made new; the variable as it was after.
    struct Home
    {
        fs::path path;
        std::string before;
        bool had = false;
        Home() : path(scratch / "Data")
        {
            if(const char* v = std::getenv("OSCAIRN_DATA_HOME")) { had = true; before = v; }
            fs::remove_all(path);
            fs::create_directories(path);
            set(path.string());
        }
        ~Home() { set(had ? before : std::string()); }
        static void set(const std::string& v)
        {
#ifdef _WIN32
            _putenv_s("OSCAIRN_DATA_HOME", v.c_str());
#else
            if(v.empty()) unsetenv("OSCAIRN_DATA_HOME"); else setenv("OSCAIRN_DATA_HOME", v.c_str(), 1);
#endif
        }
    };
    // Every folder and file under a folder, by relative path with forward slashes, a file with its bytes (a large one by its size).
    std::string tree(const fs::path& folder)
    {
        std::vector<std::string> out;
        std::error_code e;
        if(fs::is_directory(folder, e))
            for(const auto& f : fs::recursive_directory_iterator(folder))
            {
                const auto rel = fs::relative(f.path(), folder).generic_string();
                if(f.is_directory()) out.push_back(rel + "/");
                else if(f.file_size() > 4096) out.push_back(rel + " (" + std::to_string(f.file_size()) + " bytes)");
                else out.push_back(rel + " = " + slurp(f.path()));
            }
        std::sort(out.begin(), out.end());
        std::string o;
        for(const auto& l : out) o += "\n" + l;
        return o;
    }
    std::string repositoryDump(const Control::Repository& r)
    {
        return detail::quote(r.address) + detail::quote(r.name) + detail::quote(r.key) + detail::quote(r.origin) + (r.enabled ? "on" : "off");
    }
    std::string knownDump(const files::Known& k)
    {
        std::string o = "seen:";
        for(const auto& [key, ids] : k.seen) for(const auto& [id, n] : ids) o += " " + detail::quote(key) + "/" + detail::quote(id) + "=" + std::to_string(n);
        o += "\nunkeyed:";
        for(const auto& [id, n] : k.unkeyed) o += " " + detail::quote(id) + "=" + std::to_string(n);
        o += "\nadded:";
        for(const auto& r : k.added) o += " " + repositoryDump(r);
        o += "\nenabled:";
        for(const auto& [a, on] : k.enabled) o += " " + detail::quote(a) + "=" + (on ? "1" : "0");
        return o;
    }
    std::vector<Control::Repository> repositoriesOf(V list)
    {
        std::vector<Control::Repository> out;
        for(V r : elements(list)) out.push_back({text(at(r, 0)), text(at(r, 1)), text(at(r, 2)), text(at(r, 3)), at(r, 4) == nullptr || at(r, 4)->type != json_type_false});
        return out;
    }
    std::vector<std::string> stringsOf(V list)
    {
        std::vector<std::string> out;
        for(V s : elements(list)) out.push_back(text(s));
        return out;
    }
    // op "known": repositories.json as the case gives it, read, written again, listed and seen.
    std::string knownRun(const std::string& in)
    {
        const Home home;
        put(home.path / "repositories.json", in);
        std::string o = attempt([&] { return knownDump(files::readKnown()); });
        o += "\nwritten: " + attempt([&] { files::writeKnown(files::readKnown()); return slurp(home.path / "repositories.json"); });
        put(home.path / "repositories.json", in);
        o += "listed: " + attempt([&] {
            std::string l;
            for(const auto& r : files::listed({files::official, {"/Volumes/Packages", "Oscairn", files::official.key, "device", true}}, true)) l += "\n" + repositoryDump(r);
            return l;
        });
        put(home.path / "Repositories" / "old.json", "{}");
        o += "\nsee: " + attempt([&] { files::see(std::string(64, 'a'), "org.example", 7, {std::string(64, 'b')}); return std::string("ok"); });
        o += "\nafter: " + attempt([&] { return slurp(home.path / "repositories.json"); }) + tree(home.path / "Repositories");
        return placeless(o);
    }
    // op "repositories": a data folder (files) and steps over packages.cpp's file half.
    std::string repositoriesRun(const std::string& in)
    {
        const std::unique_ptr<json_value_s, decltype(&std::free)> doc{json_parse(in.data(), in.size()), &std::free};
        if(!doc) throw std::logic_error("a repositories case that is not JSON");
        const Home home;
        for(V f : elements(detail::member(doc.get(), "files"))) put(home.path / text(at(f, 0)), text(at(f, 1)) + std::string(size_t(integer(at(f, 2))), ' '));
        std::string out;
        for(V step : elements(detail::member(doc.get(), "steps")))
        {
            const std::string name = step->type == json_type_string ? text(step) : std::string(static_cast<const json_object_s*>(step->payload)->start->name->string, static_cast<const json_object_s*>(step->payload)->start->name->string_size);
            const V arg = step->type == json_type_object ? static_cast<const json_object_s*>(step->payload)->start->value : nullptr;
            out += name + ": " + attempt([&]() -> std::string {
                if(name == "known") return knownDump(files::readKnown());
                if(name == "file") { std::error_code e; return fs::exists(home.path / "repositories.json", e) ? slurp(home.path / "repositories.json") : "none"; }
                if(name == "tree") return tree(home.path);
                if(name == "write")
                {
                    files::Known k;
                    for(V s : elements(detail::member(arg, "seen"))) k.seen[text(at(s, 0))][text(at(s, 1))] = uint64_t(integer(at(s, 2)));
                    for(V s : elements(detail::member(arg, "unkeyed"))) k.unkeyed[text(at(s, 0))] = uint64_t(integer(at(s, 1)));
                    k.added = repositoriesOf(detail::member(arg, "added"));
                    for(V s : elements(detail::member(arg, "enabled"))) k.enabled[text(at(s, 0))] = at(s, 1)->type == json_type_true;
                    files::writeKnown(k);
                    return "written";
                }
                if(name == "see") { files::see(text(at(arg, 0)), text(at(arg, 1)), uint64_t(integer(at(arg, 2))), stringsOf(at(arg, 3))); return "ok"; }
                if(name == "listed")
                {
                    std::string l;
                    auto shipped = repositoriesOf(at(arg, 0));
                    shipped.insert(shipped.begin(), files::official);
                    for(const auto& r : files::listed(shipped, at(arg, 1)->type == json_type_true)) l += "\n" + repositoryDump(r);
                    return l;
                }
                if(name == "checked")
                {
                    const auto given = text(at(arg, 0));
                    const auto check = [&](const std::string& address) { return files::checked({address, text(at(arg, 1)), text(at(arg, 2)), "x", false}, text(at(arg, 3))); };
                    auto address = given;
#ifdef _WIN32
                    // /a is no full path on Windows (refused); a full path as long is read in its place, and dumped as given.
                    if(given.starts_with("/"))
                    {
                        bool refused = false;
                        try { check(given); } catch(const std::invalid_argument&) { refused = true; }
                        if(!refused) throw std::logic_error("a folder without its drive was taken: " + given.substr(0, 100));
                        address = "C:/" + given.substr(given.size() > 3 ? 3 : 1); // a short one whole, with the control character it may be refused for
                    }
#endif
                    auto r = check(address);
                    if(r.address == address) r.address = given;
                    return repositoryDump(r);
                }
                if(name == "address") return files::addressOf(text(arg)) + (files::web(text(arg)) ? " web" : "");
                if(name == "knownAs")
                {
                    const auto known = repositoriesOf(at(arg, 0));
                    const auto* r = files::knownAs(known, text(at(arg, 1)), text(at(arg, 2)));
                    return r ? repositoryDump(*r) : "none";
                }
                if(name == "recorded") return join(files::recordedKeys(repositoriesOf(at(arg, 0)), repositoriesOf(at(arg, 1)), text(at(arg, 2)), text(at(arg, 3))));
                if(name == "keep")
                {
                    repository::Index index;
                    index.rootKey = text(at(arg, 0)); index.repository = text(at(arg, 1)); index.revocationsJson = text(at(arg, 2));
                    files::keepRevocations(index);
                    return "kept";
                }
                if(name == "kept")
                {
                    std::vector<std::string> dumps; // in name order: a folder lists its files in any order
                    for(const auto& r : files::keptRevocations(text(arg))) dumps.push_back(revocationsDump(r));
                    std::sort(dumps.begin(), dumps.end());
                    std::string l;
                    for(const auto& d : dumps) l += "\n" + d;
                    return l;
                }
                if(name == "keepMirrors") { files::keepMirrors(repositoriesOf(at(arg, 0)).at(0), stringsOf(at(arg, 1))); return "kept"; }
                if(name == "keptMirrors") return join(files::keptMirrors(repositoriesOf(arg).at(0)));
                if(name == "withdrawal")
                {
                    files::Lists lists;
                    for(V r : elements(detail::member(arg, "own"))) lists.own.push_back(repository::revocations(text(r)));
                    for(V r : elements(detail::member(arg, "official"))) lists.official.push_back(repository::revocations(text(r)));
                    lists.ownName = text(detail::member(arg, "ownName")); lists.officialName = text(detail::member(arg, "officialName"));
                    const auto id = text(detail::member(arg, "id")), version = text(detail::member(arg, "version"));
                    const auto w = files::withdrawal(lists, id, version, stringsOf(detail::member(arg, "signers")), stringsOf(detail::member(arg, "builds")));
                    return detail::quote(w.repository) + detail::quote(w.reason) + detail::quote(w.date) + (w.reason.empty() ? "" : " " + files::withdrawnSaying(id, version, w));
                }
                throw std::logic_error("no repositories step " + name);
            }) + "\n";
        }
        return placeless(out);
    }
    // op "preinstalled": preinstalled.json as the case gives it, read, then a new package and a known one remembered.
    std::string preinstalledRun(const std::string& in)
    {
        const Home home;
        put(home.path / "preinstalled.json", in);
        auto dump = [] {
            const auto r = files::readRecord();
            std::string o = "releases:";
            for(const auto& x : r.releases) o += " " + detail::quote(x);
            o += "\npackages:";
            for(const auto& p : r.packages) o += " " + detail::quote(p.id) + detail::quote(p.version) + detail::quote(p.state);
            return o;
        };
        std::string o = attempt(dump);
        o += "\nnew: " + attempt([&] { files::rememberPreinstalled({"org.example.new", "New", "2.0", "x", "e"}, "2026.12"); return slurp(home.path / "preinstalled.json"); });
        o += "again: " + attempt([&] { files::rememberPreinstalled({"org.example.piano", "", "9", "", ""}, "2027.01"); return slurp(home.path / "preinstalled.json"); });
        return placeless(o);
    }
    std::string journalDump(const files::Journal& j)
    {
        std::string o = detail::quote(j.move) + detail::quote(j.date) + detail::quote(j.state) + detail::quote(j.plugin.format) + detail::quote(j.plugin.id) + detail::quote(j.plugin.version) + detail::quote(j.to) + "\nitems:";
        for(const auto& i : j.items) o += " " + detail::quote(i.id) + detail::quote(i.kind) + detail::quote(i.revision) + detail::quote(i.path);
        o += "\nundoing:";
        for(const auto& u : j.undoing) o += " " + detail::quote(u);
        return o;
    }
    // op "journal": Moves/m1/move.json as the case gives it, read and written again.
    std::string journalRun(const std::string& in)
    {
        const Home home;
        put(home.path / "Moves" / "m1" / "move.json", in);
        return placeless(attempt([&] {
            const auto j = files::readJournal("m1");
            files::writeJournal(j);
            return journalDump(j) + "\n" + slurp(home.path / "Moves" / "m1" / "move.json");
        }));
    }
    // op "moves": a data folder (files, folders ending in '/') and steps over the moves' journals, the lock and insideData.
    std::string movesRun(const std::string& in)
    {
        const std::unique_ptr<json_value_s, decltype(&std::free)> doc{json_parse(in.data(), in.size()), &std::free};
        if(!doc) throw std::logic_error("a moves case that is not JSON");
        const Home home;
        for(V f : elements(detail::member(doc.get(), "files")))
        {
            if(text(at(f, 0)).ends_with("/")) fs::create_directories(home.path / text(at(f, 0)));
            else put(home.path / text(at(f, 0)), text(at(f, 1)) + std::string(size_t(integer(at(f, 2))), ' '));
        }
        std::string out;
        for(V step : elements(detail::member(doc.get(), "steps")))
        {
            const std::string name = step->type == json_type_string ? text(step) : std::string(static_cast<const json_object_s*>(step->payload)->start->name->string, static_cast<const json_object_s*>(step->payload)->start->name->string_size);
            const V arg = step->type == json_type_object ? static_cast<const json_object_s*>(step->payload)->start->value : nullptr;
            out += name + ": " + attempt([&]() -> std::string {
                if(name == "tree") return tree(home.path);
                if(name == "read") return journalDump(files::readJournal(text(arg)));
                if(name == "swap" || name == "undo")
                {
                    auto j = files::readJournal(text(arg));
                    const auto done = name == "swap" ? files::settleSwap(j) : files::settleUndo(j);
                    std::string l;
                    for(const auto& id : done) l += (l.empty() ? "" : ",") + id;
                    return "[" + l + "] " + journalDump(j);
                }
                if(name == "removeDir") { files::removeMoveDir(home.path / text(arg)); return "removed"; }
                if(name == "inside")
                {
                    auto p = text(arg);
                    replaceAll(p, "<home>", home.path.string());
                    return files::insideData(p);
                }
                if(name == "mode") { fs::permissions(home.path / text(at(arg, 0)), fs::perms(integer(at(arg, 1)))); return "set"; }
                if(name == "lock")
                {
                    // Held, then not while another open file holds .moves.lock (exclusively, or shared with {"lock":"shared"}), then held again.
                    std::string l;
                    { const files::MovesLock lock; l += lock.held() ? "held" : "free"; }
                    const int fd = ::open((home.path / ".moves.lock").c_str(), O_RDWR | O_CREAT, 0600);
                    if(fd < 0 || ::flock(fd, (text(arg) == "shared" ? LOCK_SH : LOCK_EX) | LOCK_NB) != 0) throw std::logic_error("cannot hold the lock");
                    {
                        const files::MovesLock lock;
                        l += lock.held() ? " held" : " free";
                        try { lock.require(); } catch(const std::exception& e) { l += std::string(" ") + e.what(); }
                    }
                    ::flock(fd, LOCK_UN);
                    ::close(fd);
                    { const files::MovesLock lock; l += lock.held() ? " held" : " free"; }
                    return l;
                }
                throw std::logic_error("no moves step " + name);
            }) + "\n";
        }
        // A rename's filesystem_error, as libc++ (macOS) and libstdc++ word it, written one way so every runner records the
        // same: its paths left out (libc++ cuts a long what() short, so the second path's bracket can be missing).
        replaceAll(out, "filesystem error: in rename: ", "rename: ");
        replaceAll(out, "filesystem error: cannot rename: ", "rename: ");
        for(size_t at = 0; (at = out.find("rename: ", at)) != std::string::npos; ++at)
            if(const auto paths = out.find(" [", at), line = out.find('\n', at); paths < line) out.erase(paths, line - paths);
#ifdef _WIN32
        // MSVC's: "rename: " already, the paths after ": ", and Windows' own text for a folder that is not there.
        for(size_t at = 0; (at = out.find("rename: ", at)) != std::string::npos; ++at)
            if(const auto paths = out.find(": \"", at), line = out.find('\n', at); paths < line) out.erase(paths, line - paths);
        replaceAll(out, "rename: " + std::error_code(ERROR_PATH_NOT_FOUND, std::system_category()).message() + "\n", "rename: No such file or directory\n");
        // Windows' listed difference: a folder's mode does not keep what it holds from being found, so those paths are inside.
        if(out == "mode: set\ninside: Locked/A\ninside: Locked/A/missing\ninside: Locked\nmode: set\ninside: Locked/A\n")
            out = "mode: set\ninside: \ninside: \ninside: Locked\nmode: set\ninside: Locked/A\n";
#endif
        return placeless(out);
    }
    // op "claim": a plugin store with builds of two versions signed by seed keys, and `to`'s plugin.json as the case gives
    // it; the claim read for a move from the old version, and the builds each version has here.
    std::string claimRun(const std::string& format, const std::string& in)
    {
        const Home home;
        const auto publisher = seedKey("publisher", rootSeed), other = seedKey("other", otherSeed);
        auto build = [&](const std::string& version, const std::string& forPlatform, const std::string& bundle, const signing::Key* by, const std::string& signedVersion) {
            const auto file = home.path / "Plugins" / "clap" / pluginFolderName("org.example.synth", version) / forPlatform / bundle;
            put(file, "the build of " + version + " " + bundle);
            if(by) signing::writeSignatures(file.string() + ".sig", {{by->publicKey, signing::sign(*by, signing::buildMessage("clap", "org.example.synth", signedVersion, forPlatform, bundleDigest(file)))}});
        };
        // The stores: both versions signed by the publisher here ("store"), the old one by another key ("other"), the
        // old one only for another platform ("elsewhere"), the new one's signature over another version ("misigned"),
        // no old build ("alone"), the new build not a bundle ("notBundle").
        const auto here = platform();
        build("1.1", here, format == "notBundle" ? "Synth.vst3" : "Synth.clap", &publisher, format == "misigned" ? "1.2" : "1.1");
        if(format == "elsewhere") build("1.0", otherPlatform(), "Synth.clap", &publisher, "1.0");
        else if(format != "alone") build("1.0", here, "Synth.clap", format == "other" ? &other : &publisher, "1.0");
        // "beta": versions that are not dotted numbers, signed and claimed as the others are.
        if(format == "beta") { build("1.1-beta", here, "Synth.clap", &publisher, "1.1-beta"); build("1.0-beta", here, "Synth.clap", &publisher, "1.0-beta"); }
        fs::create_directories(home.path / "Plugins" / "clap" / pluginFolderName("org.example.synth", "1.1") / "not-a-platform");
        auto claim = in;
        replaceAll(claim, "$KEY", publisher.publicKey);
        put(home.path / "Plugins" / "clap" / pluginFolderName("org.example.synth", "1.1") / "plugin.json", claim);
        if(format == "beta") put(home.path / "Plugins" / "clap" / pluginFolderName("org.example.synth", "1.1-beta") / "plugin.json", claim);
        std::string o;
        for(const auto& [from, to] : std::vector<std::pair<std::string, std::string>>{{"1.0", "1.1"}, {"1.0.0", "1.1"}, {"0.9", "1.1"}, {"1.0", "1.1-beta"}, {"1.0-beta", "1.1"}})
        {
            o += from + " to " + to + ": " + attempt([&] {
                const auto c = files::claimFor({"clap", "org.example.synth", from}, to, {publisher.publicKey, other.publicKey});
                return c ? detail::quote(c->opensStateFrom) + detail::quote(c->soundChanges) + (c->key == publisher.publicKey ? "publisher" : detail::quote(c->key)) : std::string("none");
            }) + "\n";
        }
        o += "untrusted: " + attempt([&] { return files::claimFor({"clap", "org.example.synth", "1.0"}, "1.1", {other.publicKey}) ? std::string("claim") : std::string("none"); }) + "\n";
        for(const auto& version : {"1.0", "1.1"})
            for(const auto& [p, b] : files::storedBuilds("clap", "org.example.synth", version))
                o += std::string(version) + " " + p + " " + b.filename().string() + " " + bundleDigest(b) + "\n";
        replaceAll(o, here, "$PLATFORM");
        replaceAll(o, otherPlatform(), "$OTHERPLATFORM");
        return placeless(o);
    }

    std::string run(const Case& c)
    {
        const std::string in = c.in + std::string(c.pad, ' ');
        if(c.op == "type")
            return attempt([&] {
                const auto t = readItemType(in);
                const auto dot = t.id.rfind('.');
                const auto owner = t.id.substr(0, dot);
                auto added = t;
                if(added.owner.empty()) added.owner = "test"; // so it can be removed again
                const auto add = attempt([&] { addItemType(added); removeItemType(added.id); return std::string("added"); });
                return typeDump(t) + "\nadd: " + add + "\ndeclared by " + owner + ": " + attempt([&] { return typeDump(readDeclaredType(in, owner)); });
            });
        if(c.op == "repository") return repositoryRun(in, false);
        if(c.op == "web") return repositoryRun(in, true);
        if(c.op == "revocations") return attempt([&] { return revocationsDump(repository::revocations(in)); });
        if(c.op == "pieces")
            return attempt([&] {
                std::string o;
                for(const auto& p : repository::pieces(in)) o += detail::quote(p.sha256) + detail::quote(p.type) + detail::quote(p.path) + detail::quote(p.platform) + " " + std::to_string(p.size) + " " + std::to_string(p.installed) + "\n";
                return o;
            });
        if(c.op == "gunzip") return attempt([&] { return repository::gunzip(in, std::stoull(c.format)); });
        if(c.op == "older")
        {
            const auto space = in.find(' ');
            return std::string(repository::older(in.substr(0, space), in.substr(space + 1)) ? "1" : "0") + (repository::older(in.substr(space + 1), in.substr(0, space)) ? "1" : "0");
        }
        if(c.op == "layout") return layoutError(in, "layout.json", layoutParams.at(c.format));
        if(c.op == "info") return attempt([&] { return infoJson(readInfo(std::string_view(in), c.format, c.needId)); });
        if(c.op == "setlist")
            return attempt([&] { const auto s = readSetlist(in); return setlistJson(s) + "\n" + join(setlistPerformances(s)); });
        if(c.op == "setlist1")
            return attempt([&] { const auto s = setlistFromVersion1(in); return setlistJson(s) + "\n" + join(setlistPerformances(s)); });
        if(c.op == "setlistWrite")
        {
            const auto folder = scratch / "Write.osetlist";
            fs::remove_all(folder);
            fs::create_directories(folder / "nodes" / "a");
            put(folder / "nodes" / "a" / "b.bin", "one");
            put(folder / "nodes" / "a-b.bin", "two");
            return placeless(attempt([&] { const auto info = writeSetlist(folder, readSetlist(in)); return infoJson(info) + "\n" + slurp(folder / "setlist.json"); }));
        }
        if(c.op == "file")
        {
            // A document file: its info read, its content hash, and the file after its info is written over.
            const auto folder = scratch / "File.oscairn";
            fs::remove_all(folder);
            put(folder / "performance.json", in);
            put(folder / "nodes" / "a" / "b.bin", "one");
            put(folder / "nodes" / "a-b.bin", "two");
            put(folder / "nodes" / "c.txt", "three");
            const auto file = folder / "performance.json";
            Control::PerformanceInfo info;
            info.id = "0000000000000001"; info.name = "Written \"over\"\n"; info.tags = {"a", "b"}; info.hash = "h";
            std::string out = attempt([&] { return infoJson(readInfo(file, c.format)); }) + "\n" + attempt([&] { return contentHash(file); }) + "\n";
            out += attempt([&] { writeInfo(file, info); return slurp(file); });
            return placeless(out);
        }
        if(c.op == "sign")
        {
            // A key from its seed (format), its ID, the signed messages, a signature over the text and checks of it.
            const auto keyFile = scratch / "sign.key";
            fs::remove(keyFile);
            privateFile(keyFile, "oscairn-key-1\n" + c.format + "\n");
            const auto key = signing::loadKey(keyFile);
            const auto s = signing::Signature{key.publicKey, signing::sign(key, in)};
            auto flipped = [&](size_t at) { auto t = s; t.signature[at] = t.signature[at] == '0' ? '1' : '0'; return t; };
            std::string out = key.publicKey + "\n" + signing::keyId(key.publicKey) + "\n" + s.signature + "\n" + hex(signing::buildMessage(in, "id", "1.0", "linux-x86_64", "digest")) + "\n" +
                              hex(signing::archiveMessage(in)) + "\n" + hex(signing::itemMessage(in)) + "\n" + hex(signing::indexMessage(in)) + "\n";
            for(const auto& [t, message] : std::vector<std::pair<signing::Signature, std::string>>{{s, in}, {s, in + "x"}, {flipped(0), in}, {flipped(63), in}, {flipped(64), in}, {flipped(127), in},
                                                                                                 {{s.key, s.signature + "00"}, in}, {{s.key.substr(2), s.signature}, in}})
                out += signing::verify(t, message) ? '1' : '0';
            return out;
        }
        if(c.op == "verify")
        {
            // "<key> <signature> <message>": a signature made elsewhere, checked.
            const auto a = in.find(' '), b = in.find(' ', a + 1);
            return signing::verify({in.substr(0, a), in.substr(a + 1, b - a - 1)}, in.substr(b + 1)) ? "1" : "0";
        }
        if(c.op == "sigfile")
        {
            // A .sig file read, and the list written again.
            const auto file = scratch / "Synth.clap.sig", again = scratch / "again.sig";
            fs::remove(file);
            fs::remove(again);
            put(file, in);
            return placeless(attempt([&] {
                const auto list = signing::readSignatures(file);
                signing::writeSignatures(again, list);
                return slurp(again);
            }));
        }
        if(c.op == "keyfile")
        {
            // A key file, made readable only by the user: its public key, or why it is refused.
            const auto file = scratch / "Keys" / "author.key";
            fs::remove_all(file.parent_path());
            fs::create_directories(file.parent_path());
            privateFile(file, in);
            return placeless(attempt([&] { return signing::loadKey(file).publicKey; }));
        }
        if(c.op == "library") return libraryRun(in);
        if(c.op == "known") return knownRun(in);
        if(c.op == "repositories") return repositoriesRun(in);
        if(c.op == "preinstalled") return preinstalledRun(in);
        if(c.op == "journal") return journalRun(in);
        if(c.op == "moves") return movesRun(in);
        if(c.op == "claim") return claimRun(c.format, in);
        if(c.op == "extracted")
            return attempt([&] {
                const auto e = readExtracted(in, readItemType(typeManifests()[size_t(std::stoul(c.format))]));
                std::string fields;
                for(const auto& [k, v] : e.fields) fields += std::string(fields.empty() ? "" : ",") + detail::quote(k) + ':' + detail::quote(v);
                return e.identity + "\n{" + fields + "}";
            });
        throw std::logic_error("no op " + c.op);
    }

    // ---- the library's cases: data folders and the steps over them

    std::string q(const std::string& s) { return detail::quote(s); }
    std::string performance(const std::string& id, const std::string& name, const std::string& tags = "[]", const std::string& color = "")
    {
        return R"({"format":"oscairn.performance","version":14,"info":{"id":)" + q(id) + R"(,"name":)" + q(name) + R"(,"description":)" + q("About " + name) + R"(,"tags":)" + tags +
               R"(,"color":)" + q(color) + R"(,"revision":"1","parent":"","hash":"","origin":null},"dependencies":{"items":[]},"nodes":[],"tempo":120})";
    }
    std::string file(const std::string& rel, const std::string& text, size_t pad = 0) { return "[" + q(rel) + "," + q(text) + (pad ? "," + std::to_string(pad) : "") + "]"; }
    std::string list(const std::vector<std::string>& v)
    {
        std::string out;
        for(const auto& e : v) out += (out.empty() ? "" : ",") + e;
        return "[" + out + "]";
    }
    std::string padded(std::string base, size_t n, char c) { base.resize(n, c); return base; }

    std::vector<std::string> libraryCases()
    {
        std::vector<std::string> out;
        const std::string p1 = "1111111111111111", p2 = "2222222222222222", p3 = "3333333333333333", p4 = "4444444444444444";
        const std::string library = R"({"format":"oscairn.library","id":"org.example.lib","name":"Lib A"})";
        // What is listed: the user's own items and two installed libraries', duplicates, damage and hidden folders.
        const std::vector<std::string> listing = {
            file("Performances/Bass.oscairn/performance.json", performance(p1, "Bass Split", R"(["split","Live"])")),
            file("Performances/Lead.oscairn/performance.json", performance(p2, "lead", R"(["Live","solo"])", "#E5484D")),
            file("Performances/.Saving.oscairn/performance.json", performance(p3, "Hidden")),
            file("Performances/Empty.oscairn/", ""),
            file("Performances/Bad.oscairn/performance.json", "{not json"),
            file("Performances/Sound.oscairn/performance.json", R"({"format":"oscairn.sound","version":9,"info":{}})"),
            file("Performances/loose.json", performance(p3, "Loose")),
            file("Sounds/Pad.osound/sound.json", soundDocument()),
            file("Setlists/Gig.osetlist/setlist.json", setlistDocument()),
            file("Setlists/old.json", version1Setlist()),
            file("Setlists/broken.json", "{}"),
            file("Libraries/org.example.lib/library.json", library),
            file("Libraries/org.example.lib/Performances/Same.oscairn/performance.json", performance(p1, "Bass from a library")),
            file("Libraries/org.example.lib/Performances/Organ.oscairn/performance.json", performance(p4, "Organ older")),
            file("Libraries/org.example.new/library.json", R"({"id":"org.example.new","name":"Lib B"})"),
            file("Libraries/org.example.new/Performances/Organ.oscairn/performance.json", performance(p4, "Organ newer", R"(["keys"])")),
            file("Libraries/org.example.new/Sounds/Pad.osound/sound.json", soundDocument()),
            file("Libraries/wrong/library.json", R"({"id":"other","name":"W"})"),
            file("Libraries/broken/library.json", "x"),
            file("Libraries/noname/library.json", R"({"id":"noname"})"),
            file("Libraries/.hidden/library.json", R"({"id":".hidden","name":"H"})"),
            file("Libraries/loose", "x"),
        };
        const std::string times = R"([["Libraries/org.example.lib",1800000000],["Libraries/org.example.new",1800000100]])";
        out.push_back(R"({"files":)" + list(listing) + R"(,"times":)" + times + R"(,"steps":["open","items","installed",{"query":{}},{"query":{"text":"LIVE"}},{"query":{"text":"about org"}},)"
                      R"({"query":{"tags":["Live","split"]}},{"query":{"kind":"sound"}},{"query":{"types":["oscairn.performance","setlist"]}},{"query":{"types":["nothing"]}},{"query":{"source":"mine"}},)"
                      R"({"query":{"source":"org.example.new"}},{"query":{"id":")" + p4 + R"("}},{"query":{"limit":1}},{"query":{"limit":0}},{"query":{"text":"zzz"}},"index",{"listing":"Setlists"},)"
                      R"({"write":["Performances/Lead.oscairn/performance.json",)" + q(performance(p2, "Lead renamed")) + R"(]},{"remove":"Performances/Bass.oscairn"},"rescan","items","index","close",)"
                      R"("open","items","types"]})");
        // The user's own: favorites, recents and tags, kept and read again.
        {
            std::string used;
            for(int i = 0; i < 52; ++i) used += R"({"used":"u)" + std::to_string(i) + R"("},)";
            out.push_back(R"({"files":)" + list({listing[0], listing[1], listing[7]}) +
                          R"(,"steps":["open",{"favorite":["nope",true]},{"favorite":[")" + p1 + R"(",true]},{"favorite":[")" + p2 + R"(",true]},{"favorite":[")" + p1 + R"(",false]},)"
                          R"({"tag":["",true,""]},{"tag":[")" + std::string(65, 't') + R"(",true,""]},{"tag":[")" + std::string(64, 't') + R"(",true,""]},{"tag":["a\u0000b",false,""]},)"
                          R"({"tag":["Live",false,"red"]},{"tag":["Live",false,"#00ff00"]},{"tag":["split",true,"#ABCDEF"]},{"tag":["split",true,""]},{"tag":["solo",false,"#123456"]},)" +
                          used + R"({"used":")" + p2 + R"("},{"used":"u51"},"user",{"query":{"favorites":true}},{"query":{"recent":true}},{"query":{"recent":true,"text":"lead"}},{"query":{}},)"
                          R"("close","open","user",{"query":{}}]})");
        }
        // The user file as found: each damaged in turn, then rewritten from what was read.
        const std::string small = R"({"favorites":["a"],"recent":[],"hiddenTags":[]})";
        for(const auto& [user, pad] : std::vector<std::pair<std::string, size_t>>{
                {R"({"favorites":["a"],"recent":["b"],"hiddenTags":["h"],"tagColors":{"x":"#zzzzzz","b":"#00ff00","b":"#0000ff","c":"","d":"#ABCDEF"},"folders":["/nowhere"]})", 0},
                {R"({"favorites":["a"],"recent":["b"],"hiddenTags":["h"],"tagColors":{}})", 0},
                {R"({"favorites":["a"],"recent":["b"],"hiddenTags":["h"],"tagColors":{"a":1}})", 0},
                {R"({"favorites":["a"],"recent":["b"],"hiddenTags":["h"],"tagColors":[],"folders":"x"})", 0},
                {R"({"favorites":[1],"recent":[],"hiddenTags":[]})", 0},
                {R"({"recent":[],"hiddenTags":[]})", 0},
                {R"({"favorites":["a"],"favorites":["b"],"recent":[],"hiddenTags":[]})", 0},
                {"not json", 0},
                {small, 4 * 1024 * 1024 - small.size()},
                {small, 4 * 1024 * 1024 - small.size() + 1}})
            out.push_back(R"({"files":)" + list({file("library/user.json", user, pad)}) + R"(,"steps":["open",{"query":{}},"folders",{"used":"z"},"user"]})");
        // The index as found: rows the library could have written are taken (each name shows which was), the rest read from their files.
        {
            std::vector<std::string> files, rows;
            auto row = [&](int i, const std::vector<std::string>& change) {
                const std::string folder = "Performances/R" + std::to_string(i) + ".oscairn", id = padded("r" + std::to_string(i) + "x", 16, '0'); // unique: "r4x0..." and "r40x..."
                files.push_back(file(folder + "/performance.json", performance(id, "File " + std::to_string(i))));
                std::vector<std::string> v = {q("<home>/" + folder), q("performance"), R"({"stamp":")" + folder + R"(/performance.json"})", q(id), q("Row " + std::to_string(i)), q(""), q("[]"), q(""), q(""), q(""), q(""), q(""), q(""), q("{}")};
                for(size_t c = 0; c + 1 < change.size(); c += 2) v[size_t(std::stoul(change[c]))] = change[c + 1];
                rows.push_back(list(v));
            };
            int i = 0;
            row(i++, {});
            for(const auto& [column, values] : std::vector<std::pair<int, std::vector<std::string>>>{
                    {3, {q(""), q(padded("r", 64, 'x')), q(padded("r", 65, 'x'))}},
                    {4, {q(std::string(1024, 'n')), q(std::string(1025, 'n')), "5", "null"}},
                    {5, {q(std::string(4096, 'd')), q(std::string(4097, 'd'))}},
                    {7, {q("#00FF00"), q("red"), q("#00FF0")}},
                    {1, {q("unknown"), q("sound"), q("oscairn.performance")}},
                    {8, {q(std::string(128, 'v')), q(std::string(129, 'v'))}},
                    {9, {q(std::string(128, 'h')), q(std::string(129, 'h'))}},
                    {10, {q(std::string(128, 'l')), q(std::string(129, 'l'))}},
                    {11, {q(std::string(128, 'i')), q(std::string(129, 'i'))}},
                    {12, {q(std::string(128, 'o')), q(std::string(129, 'o'))}},
                    {6, {q(R"(["t","t2"])"), q("not json"), q("[1]"), q(R"([""])"), q("[\"" + std::string(64, 't') + "\"]"), q("[\"" + std::string(65, 't') + "\"]"), q("{}"), q(std::string(40, '[') + std::string(40, ']'))}},
                    {13, {q(R"({"a":"1","a":"2"})"), q("[]"), q(R"({"a":1})"), q(R"({"a":")" + std::string(256, 'v') + R"("})"), q(R"({"a":")" + std::string(257, 'v') + R"("})"), q("not json")}},
                    {2, {"1", q("x"), "null"}}})
                for(const auto& v : values) row(i++, {std::to_string(column), v});
            for(size_t n : {31, 32, 33})
            {
                std::string tags, fields;
                for(size_t k = 0; k < n; ++k) { tags += std::string(k ? "," : "") + "\"t\""; fields += std::string(k ? "," : "") + "\"f" + std::to_string(k) + "\":\"v\""; }
                row(i++, {"6", q("[" + tags + "]")});
                row(i++, {"13", q("{" + fields + "}")});
            }
            // Rows of no file here: a path gone, one not UTF-8, and the same path twice is refused by its key.
            rows.push_back(list({q("<home>/Performances/Gone.oscairn"), q("performance"), "1", q("gone000000000000"), q("Gone"), q(""), q("[]"), q(""), q(""), q(""), q(""), q(""), q(""), q("{}")}));
            rows.push_back(list({R"x({"sql":"CAST(X'2fff' AS TEXT)"})x", q("performance"), "1", q("bytes00000000000"), q("Bytes"), q(""), q("[]"), q(""), q(""), q(""), q(""), q(""), q(""), q("{}")}));
            const std::string schema = "CREATE TABLE items(path TEXT PRIMARY KEY, kind, modified, id, name, description, tags, color, revision, hash, origin_library, origin_item, origin_hash, fields) WITHOUT ROWID; PRAGMA user_version=1";
            out.push_back(R"({"files":)" + list(files) + R"(,"indexSql":)" + q(schema) + R"(,"index":)" + list(rows) + R"(,"steps":["open","items","index"]})");
            // Listed: rows whose name is a blob or text that is not UTF-8, which the library never writes. The C++ takes their
            // bytes as the name; the Rust refuses the rows and reads their files again.
            out.push_back(R"({"files":)" + list({files[0], files[1]}) + R"(,"indexSql":)" + q(schema) + R"(,"index":[[")" + "<home>/Performances/R0.oscairn" +
                          R"x(","performance",{"stamp":"Performances/R0.oscairn/performance.json"},"r0x0000000000000",{"sql":"CAST(X'4eff' AS TEXT)"},"","[]","","","","","","","{}"],)x"
                          R"x([")x" + "<home>/Performances/R1.oscairn" +
                          R"x(","performance",{"stamp":"Performances/R1.oscairn/performance.json"},")x" + padded("r1x", 16, '0') + R"x(",{"sql":"X'4e'"},"","[]","","","","","","","{}"]],"steps":["open","items"]})x");
        }
        // An index that is not one: rebuilt from the files.
        for(const std::string& sql : {std::string("CREATE TABLE t(x); PRAGMA user_version=2"), std::string("CREATE TABLE t(x); PRAGMA user_version=1"), std::string("CREATE TABLE items(x)"),
                                      std::string("CREATE TABLE items(path TEXT PRIMARY KEY, kind) WITHOUT ROWID; PRAGMA user_version=1")})
            out.push_back(R"({"files":)" + list({listing[0]}) + R"(,"indexSql":)" + q(sql) + R"(,"steps":["open","items","index"]})");
        for(const auto& text : {std::string("not a database at all"), std::string("SQLite format 3") + std::string(1, '\0') + std::string(200, 'x')})
            out.push_back(R"({"files":)" + list({listing[0], file("library/index.sqlite", text)}) + R"(,"steps":["open","items","index"]})");
        out.push_back(R"({"files":)" + list({listing[0], file("library", "a file where the folder goes")}) + R"(,"steps":["open","items","rescan"]})");
        // New folders' names.
        out.push_back(R"({"files":)" + list({file("Performances/My Perf.oscairn/", ""), file("Performances/My Perf 2.oscairn/", ""), file("Sounds/Pad.osound/x", "")}) +
                      R"(,"steps":["open",{"newFolder":["My Perf","performance"]},{"newFolder":["a/b:c.d","oscairn.performance"]},{"newFolder":["été","performance"]},)"
                      R"({"newFolder":["   ","setlist"]},{"newFolder":["",""]},{"newFolder":["trailing  ","sound"]},{"newFolder":["Pad","sound"]},{"newFolder":["x","sample"]},{"newFolder":["x","nothing"]},)"
                      R"({"newFolder":["-_ Az09\t","performance"]}]})");
        // Declared types: installed, refused, orphaned (read-only with items, forgotten without), at and over their size limit.
        {
            const auto pattern = typeManifests()[0], recordings = typeManifests()[2];
            const std::string item = R"({"format":"org.example.pattern","version":1,"info":{"id":"pattern000000001","name":"Steps","description":"","tags":[],"color":"","revision":"","parent":"","hash":"","origin":null}})";
            auto bad = pattern;
            bad.replace(bad.find("\"Patterns\""), 10, "\"Performances\"");
            for(size_t pad : {size_t(0), 64 * 1024 - pattern.size(), 64 * 1024 - pattern.size() + 1})
                out.push_back(R"({"files":)" + list({file("Types/org.example/pattern.json", pattern, pad), file("Types/org.example/recordings.json", recordings), file("Types/org.other/pattern.json", pattern),
                                                     file("Types/org.example/.hidden.json", pattern), file("Types/org.example/notes.txt", pattern), file("Types/loose.json", pattern),
                                                     file("Types/org.example/clash.json", bad), file("Patterns/Steps.opattern/pattern.json", item)}) +
                              R"(,"steps":["types","open","types","items",{"listing":"Types/org.example"},{"newFolder":["P","pattern"]},{"remove":"Patterns/Steps.opattern"},"rescan","forgetOrphans","types",)"
                              R"({"listing":"Types"},{"installType":["org.example",)" + q(recordings) + R"(]},{"installType":["org.other",)" + q(recordings) + R"(]},"types",{"listing":"Types/org.example"},"close","open","types"]})");
        }
        // A declared type kept by a handler: held while its store has anything but hidden files.
        {
            const std::string waves = R"({"format":"oscairn.type","version":1,"id":"org.example.waves","name":"Wave","plural":"Waves","recognize":{"extensions":[".owf"]},"storage":"content","folder":"Items/org.example.waves","identity":"content","handler":"waveform","fields":[]})";
            for(const auto& store : std::vector<std::string>{"", file("assets/waveforms/.lock", ""), file("assets/waveforms/abc.owf", "w"), file("assets/samples/abc.osp", "s")})
                out.push_back(R"({"files":[)" + file("Types/org.example/waves.json", waves) + (store.empty() ? "" : "," + store) + R"(],"steps":["open","types",{"listing":"Types"}]})");
        }
        // Files indexed in place, and the walk's limit at and past it.
        {
            const std::string installed = file("Libraries/org.example/library.json", R"({"id":"org.example","name":"Example"})");
            auto content = typeManifests()[2];
            content.replace(content.find("\"payload\""), 9, "\"content\"");
            content.replace(content.find(",\"extractor\":\"audio\""), 20, "");
            content.replace(content.find("\"folder\":\"Items/org.example.recordings\""), 39, "\"folder\":\"Items/org.example.takes\"");
            content.replace(content.find("org.example.recordings"), 22, "org.example.takes");
            content.replace(content.find("[\".wav\",\".flac\"]"), 16, "[\".aif\"]");
            out.push_back(R"({"files":)" + list({installed, file("Types/org.example/recordings.json", typeManifests()[2]), file("Types/org.example/takes.json", content), file("Rec/a.wav", "a"),
                                                 file("Rec/b.FLAC", "b"), file("Rec/c.mp3", "c"), file("Rec/.h.wav", "h"), file("Rec/.hid/d.wav", "d"), file("Rec/sub/e.wav", "e"), file("Rec/sub/deeper/f.Wav", "f"),
                                                 file("Rec/g.wav.txt", "g"), file("Rec/noext", "n"), file("Rec/t.aif", "one take"), file("Rec/sub/u.aif", "another"), file("Other/x.wav", "x")}) +
                          R"(,"steps":["open","types",{"addFolder":"Rec"},"items",{"addFolder":"Rec"},{"addFolder":"Nope"},{"addFolder":"Rec/a.wav"},{"addFolder":"Other"},"folders","index",)"
                          R"({"write":["Rec/sub/e.wav","changed"]},"rescan",{"removeFolder":"Elsewhere"},{"removeFolder":"Rec"},"items","index","user","close","open","folders","items"]})");
            for(int n : {100000, 100001})
                out.push_back(R"({"files":)" + list({installed, file("Types/org.example/recordings.json", typeManifests()[2])}) + R"(,"many":[["Many",)" + std::to_string(n) +
                              R"(,".wav"]],"steps":["open",{"addFolder":"Many"},"rescan"]})");
        }
        // Staging folders left behind: a gone process's, this one's, another form's by age, and things that are not folders.
        out.push_back(R"({"files":)" + list({file(".install-999999999-a/x", ""), file(".install-<pid>-b/x", ""), file(".export-999999999-c/", ""), file(".move-999999999-d/", ""),
                                             file(".export-old/x", ""), file(".move-new/", ""), file(".install-1234567890-e/", ""), file(".install-999999999/", ""), file(".install-999999999-file", ""),
                                             file(".installs-999999999-f/", ""), file(".install--g/", "")}) +
                      R"(,"times":[[".export-old",-90000],[".install-1234567890-e",-90000],[".install-999999999",-3600]],"steps":[{"listing":""},"open",{"listing":""}]})");
        // An installed library's manifest at and past its size limit.
        for(size_t extra : {0, 1})
        {
            const std::string m = R"({"id":"org.example.big","name":"Big"})";
            out.push_back(R"({"files":)" + list({file("Libraries/org.example.big/library.json", m, 64 * 1024 * 1024 - m.size() + extra),
                                                 file("Libraries/org.example.big/Performances/A.oscairn/performance.json", performance(p1, "In a big library"))}) +
                          R"(,"steps":["open","installed","items"]})");
        }
        return out;
    }

    // What an extractor answers, for a type that declares fields (0) and one whose identity is the payload's (2).
    std::vector<std::pair<std::string, std::string>> extractedCases()
    {
        const std::string sha(64, 'a');
        std::vector<std::pair<std::string, std::string>> out;
        for(const char* type : {"0", "2"})
            for(const auto& answer : std::vector<std::string>{
                    R"({"identity":")" + sha + R"(","fields":{"length":"3:20","key":"C","steps":"16","other":"x"}})", R"({"fields":{"steps":16,"length":1e3}})", "{}", "[]", "", "null", "{",
                    R"({"identity":")" + padded(sha, 63, 'a') + R"("})", R"({"identity":")" + padded(sha, 65, 'a') + R"("})", R"({"identity":")" + std::string(64, 'A') + R"("})",
                    R"({"identity":")" + std::string(63, 'a') + R"(g"})", R"({"identity":7})", R"({"identity":"","fields":{}})", R"({"identity":")" + sha + R"(","identity":7})",
                    R"({"identity":")" + sha + R"(","fields":[]})", R"({"identity":")" + sha + R"(","fields":{"key":true}})", R"({"identity":")" + sha + R"(","fields":{"steps":null}})",
                    R"({"identity":")" + sha + R"(","fields":{"key":"a","key":"b"}})", R"({"identity":")" + sha + R"(","fields":{"other":1,"other":2}})",
                    R"({"identity":")" + sha + R"(","fields":{"key":")" + std::string(256, 'k') + R"("}})", R"({"identity":")" + sha + R"(","fields":{"key":")" + std::string(257, 'k') + R"("}})",
                    R"({"identity":")" + sha + R"(","fields":{"key":")" + std::string(254, 'k') + "\xc3\xa9" + R"("}})", R"({"identity":")" + sha + R"(","fields":{"key":")" + std::string(255, 'k') + "\xc3\xa9" + R"("}})",
                    R"({"identity":")" + sha + R"(","fields":{"key":"a\u0001"}})", R"({"identity":")" + sha + R"(","fields":{"key":"a\u007f"}})", R"({"identity":")" + sha + R"(","fields":{"key":"a\ud800"}})",
                    R"({"identity":")" + sha + R"(","fields":{"key":"😀"}})", R"({"identity":")" + sha + R"(","fields":{"key":"é"}})", R"({"identity":")" + sha + R"(","fields":{"key":"a\n"}})",
                    R"({"identity":")" + sha + R"(","fields":{"length":[[]]}})", R"({"identity":")" + sha + R"(","fields":{"length":[[[]]]}})", R"({"identity":")" + sha + R"(","x":[[[[]]]]})",
                    "{\"identity\":\"" + sha + "\",\"fields\":{\"key\":\"\xff\"}}"})
                out.emplace_back(type, answer);
        return out;
    }

    // ---- the file halves' cases

    const std::string keyA(64, 'a'), keyB(64, 'b'), keyC(64, 'c');
    std::string knownSeed()
    {
        return R"({"format":"oscairn.repositories","version":2,"seen":{")" + keyA + R"(":{"org.example":5,"org.other":9},"org.legacy":3},)"
               R"("added":[{"address":"https://repo.example/r","name":"o SCAIRN","key":")" + keyC + R"("},{"address":"/Volumes/Mine","name":"Mine","key":")" + keyB + R"("}],)"
               R"("enabled":{"https://packages.oscairn.org":false,"/Volumes/Mine":true}})";
    }
    // A thousand repositories named alike, every other one at the same address (#685): read up to the limit, each
    // address once, the names told apart within the time every case has (line()).
    std::string manyKnown()
    {
        std::string added;
        for(int i = 0; i < 1000; ++i) added += std::string(i ? "," : "") + R"({"address":")" + (i % 2 ? "/r" + std::to_string(i) : std::string("/same")) + R"(","name":"Oscairn","key":")" + keyA + R"("})";
        return R"({"format":"oscairn.repositories","version":2,"seen":{},"added":[)" + added + R"(],"enabled":{}})";
    }
    std::string preinstalledSeed()
    {
        return R"({"format":"oscairn.preinstalled","version":1,"releases":["2026.11"],"packages":[{"id":"org.example.piano","version":"1.2","release":"2026.11"},{"id":"org.example.organ","version":"3","release":"2026.11"}]})";
    }
    std::string journalSeed()
    {
        return R"({"plugin":{"format":"clap","id":"org.example.synth","version":"1.0"},"to":"1.1","date":"2026-12-14T10:00:00Z","state":"done",)"
               R"("items":[{"id":"5f2b9c0d1e3a4b67","kind":"performance","revision":"abc","path":"Library/Performances/Bass.oscairn"}],"undoing":["5f2b9c0d1e3a4b67"]})";
    }
    std::string claimSeed() { return R"({"format":"oscairn.plugin","plugin":{"id":"org.example.synth","version":"1.1"},"opensStateFrom":"1.0","soundChanges":"Brighter filter","claimKey":"$KEY"})"; }
    std::string revocationList(const std::string& keys, const std::string& versions, const std::string& builds)
    {
        return R"({"format":"oscairn.repository-revocations","version":1,"keys":[)" + keys + R"(],"versions":[)" + versions + R"(],"builds":[)" + builds + "]}";
    }
    std::string repo(const std::string& address, const std::string& name, const std::string& key, const std::string& origin = "user", bool on = true)
    {
        return "[" + q(address) + "," + q(name) + "," + q(key) + "," + q(origin) + (on ? "" : ",false") + "]";
    }
    std::vector<std::string> repositoriesCases()
    {
        std::vector<std::string> out;
        const auto journalFile = [](const std::string& text) { return file("repositories.json", text); };
        // Serials: taken, refused when older, per root key and repository ID; a version 1 file's given to each trusted key.
        out.push_back(R"({"steps":[{"see":[")" + keyA + R"(","org.example",5,[]]},"file",{"see":[")" + keyA + R"(","org.example",4,[]]},{"see":[")" + keyA + R"(","org.example",5,[]]},)"
                      R"({"see":[")" + keyB + R"(","org.example",1,[]]},{"see":[")" + keyA + R"(","org.other",0,[]]},{"see":[")" + keyA + R"(","org.example",9223372036854775807,[]]},"known","file"]})");
        out.push_back(R"({"files":[)" + journalFile(R"({"seen":{"org.example":9,"org.x":2,")" + keyA + R"(":{"org.x":7}}})") +
                      R"(,["Repositories/old.json","{}"],["Repositories/)" + keyA + R"(/org.example.revocations.json","{}"]],)"
                      R"("steps":["known",{"see":[")" + keyA + R"(","org.example",8,[")" + keyA + R"(",")" + keyB + R"("]]},"file","tree",{"see":[")" + keyA + R"(","org.example",10,[")" + keyA + R"(",")" + keyB + R"("]]},"file","tree"]})");
        // Written whole, every kind of text quoted; then read back.
        out.push_back(R"({"steps":[{"write":{"seen":[[")" + keyA + R"(","a\"b",1],[")" + keyA + R"(","a",9223372036854775807],["z","\u0001",0]],"unkeyed":[["old",4]],)"
                      R"("added":[)" + repo("https://x.example", "Name \"quoted\"\n", keyB) + "," + repo("/folder", "", keyC) + R"(],"enabled":[["https://x.example",false],["/folder",true]]}},"file","known"]})");
        // repositories.json too large, damaged, too deep, a key that is not one, an address missing.
        out.push_back(R"({"files":[)" + journalFile(knownSeed()) + R"(],"steps":["known"]})");
        // {"seen":{"a":{"b":1}}} is 22 bytes: the file at 1 MiB, then one byte over.
        out.push_back(R"({"files":[["repositories.json","{\"seen\":{\"a\":{\"b\":1}}}",1048554]],"steps":["known"]})");
        out.push_back(R"({"files":[["repositories.json","{\"seen\":{\"a\":{\"b\":1}}}",1048555]],"steps":["known"]})");
        out.push_back(R"({"files":[["repositories.json/x","{}"]],"steps":["known",{"see":[")" + keyA + R"(","r",1,[]]}]})");
        out.push_back(R"({"files":[["repositories.json","{\"added\":[{\"address\":\"a\",\"key\":\")" + std::string(64, 'A') + R"(\"},{\"key\":\")" + keyA + R"(\"},{\"address\":\"b\",\"key\":\")" + keyA + R"(\"}]}"]],"steps":["known"]})");
        out.push_back(R"({"files":[["repositories.json","{\"seen\":{\"k\":{\"a\":1.5,\"b\":-1,\"c\":1e3,\"d\":99999999999999999999,\"e\":\"7\",\"f\":-0}}}"]],"steps":["known"]})");
        // Addresses, keys and names as they come in.
        std::string checks;
        for(const auto& [address, name, key] : std::vector<std::tuple<std::string, std::string, std::string>>{
                {"https://repo.example/r/", "", keyA}, {"https://repo.example/r", "Repo", keyA}, {"https://", "", keyA}, {"https:///", "x", keyA}, {"http://a//", "x", keyA},
                {"/abs/folder", "Mine", keyA}, {"relative/folder", "x", keyA}, {"", "x", keyA}, {"/" + std::string(4095, 'a'), "x", keyA}, {"/" + std::string(4096, 'a'), "x", keyA},
                {"/a\x01", "x", keyA}, {"/a\x7f", "x", keyA}, {"/a", "x", std::string(64, 'A')}, {"/a", "x", keyA.substr(1)}, {"/a", std::string(256, 'n'), keyA}, {"/a", std::string(257, 'n'), keyA},
                {"ftp://a", "x", keyA}})
            checks += std::string(checks.empty() ? "" : ",") + R"({"checked":[)" + q(address) + "," + q(name) + "," + q(key) + R"(,"user"]})";
        out.push_back(R"({"steps":[)" + checks + R"(,{"checked":["/a","",")" + keyB + R"(","device"]},{"address":"https://a///"},{"address":"/folder/"},{"address":"http://"},{"address":"HTTPS://a/"}]})");
        // Which repository a source is, and the keys it may have.
        const std::string known = "[" + repo("https://repo.example/r", "Web", keyA) + "," + repo("/Volumes/Copy", "Copy", keyB) + "," + repo("/Volumes/Other", "Other", keyB) + "]";
        const std::string ships = "[" + repo("https://packages.oscairn.org", "Oscairn", keyC, "official") + "," + repo("https://device.example", "Device", keyA, "device") + "]";
        out.push_back(R"({"steps":[{"knownAs":[)" + known + R"(,"https://repo.example/r/",""]},{"knownAs":[)" + known + R"(,"/Drive/Copy",")" + keyB + R"("]},{"knownAs":[)" + known + R"(,"https://else.example",")" + keyA + R"("]},)"
                      R"({"knownAs":[)" + known + R"(,"/Drive/None",""]},{"knownAs":[)" + known + R"(,"/Drive/None",")" + keyC + R"("]},)"
                      R"({"recorded":[)" + known + "," + ships + R"(,"https://repo.example/r//","/Snapshot"]},{"recorded":[)" + known + "," + ships + R"(,"/Snapshot","/Snapshot"]},)"
                      R"({"recorded":[)" + known + "," + ships + R"(,"/Snapshot/","/Snapshot"]},{"recorded":[)" + known + "," + ships + R"(,"","" ]},{"recorded":[)" + known + "," + ships + R"(,"/Drive","/Snapshot"]}]})");
        // Revocation lists kept and read back: plain repository IDs only, damaged and oversized files left out, keys checked.
        const auto list1 = revocationList(R"({"key":")" + keyB + R"(","reason":"leaked","date":"2026-01-02"})", "", ""),
                   list2 = revocationList("", R"({"id":"org.example.piano","version":"1.0","reason":"broken","date":"2026-02-03"})", R"({"sha256":")" + keyC + R"(","reason":"malware","date":"2026-03-04"})");
        out.push_back(R"({"files":[["Repositories/)" + keyA + R"(/damaged.revocations.json","{}"],["Repositories/)" + keyA + R"(/other.json",)" + q(list1) + R"(],["Repositories/)" + keyA + R"(/dir.revocations.json/x","{}"],)"
                      R"(["Repositories/)" + keyA + R"(/big.revocations.json",)" + q(list1) + "," + std::to_string((4u << 20) - list1.size() + 1) + R"(],["Repositories/)" + keyA + R"(/edge.revocations.json",)" + q(list2) + "," + std::to_string((4u << 20) - list2.size()) + R"(]],)"
                      R"("steps":[{"keep":[")" + keyA + R"(","org.example",)" + q(list1) + R"(]},{"keep":[")" + keyA + R"(","org.second",)" + q(list2) + R"(]},{"keep":[")" + keyA + R"(","../escape","x"]},)"
                      R"({"keep":[")" + keyA + R"(",".hidden","x"]},{"keep":[")" + keyA + R"(","","x"]},{"keep":[")" + keyA + R"(",")" + std::string(65, 'r') + R"(","x"]},{"keep":[")" + keyA + R"(",")" + std::string(64, 'r') + R"(","not a list"]},)"
                      R"({"kept":")" + keyA + R"("},{"kept":")" + keyB + R"("},{"kept":"../)" + keyA.substr(3) + R"("},{"kept":")" + std::string(64, 'A') + R"("},"tree"]})");
        // Mirrors kept by a repository's address: web addresses only, the first eight; damaged, not a list or too large (1 MiB) is none.
        {
            const std::string r = "[" + repo("https://repo.example/r", "Web", keyA) + "]", other = "[" + repo("https://else.example", "Else", keyA) + "]";
            const auto file = "Repositories/" + keyA + "/" + assets::sha256("https://repo.example/r") + ".mirrors.json";
            std::string ten;
            for(int i = 0; i < 10; ++i) ten += std::string(i ? "," : "") + R"("https://m)" + std::to_string(i) + R"(.example")";
            out.push_back(R"({"steps":[{"keptMirrors":)" + r + R"(},{"keepMirrors":[)" + r + R"(,["https://a.example/x","/folder","","ftp://b","http://c.example"]]},{"keptMirrors":)" + r + R"(},{"keptMirrors":)" + other +
                          R"(},{"keepMirrors":[)" + r + ",[" + ten + R"(]]},{"keptMirrors":)" + r + R"(},"tree",{"keepMirrors":[)" + r + R"(,[]]},{"keptMirrors":)" + r + "}]}");
            for(const std::string bytes : {std::string("[" + ten + "]"), std::string(R"(["/folder",7,"https://a.example",null])"), std::string("{}"), std::string("not json"), std::string("[[[[[[]]]]]]"), std::string()})
                out.push_back(R"({"files":[[")" + file + R"(",)" + q(bytes) + R"(]],"steps":[{"keptMirrors":)" + r + "}]}");
            for(const size_t size : {size_t(1) << 20, (size_t(1) << 20) + 1})
                out.push_back(R"({"files":[[")" + file + R"(",)" + q("[" + ten + "]") + "," + std::to_string(size - ten.size() - 2) + R"(]],"steps":[{"keptMirrors":)" + r + "}]}");
        }
        // Withdrawals: the repository's own list for versions, keys and builds; the official one's for keys and builds only.
        const std::string w = R"("own":[)" + q(list1) + "," + q(list2) + R"(],"official":[)" + q(list2) + "," + q(revocationList(R"({"key":")" + keyA + R"(","reason":"official says","date":"2026-04-05"})", "", "")) + R"(],"ownName":"Mine","officialName":"Oscairn")";
        std::string withdrawals;
        for(const auto& [id, version, signers, builds] : std::vector<std::tuple<std::string, std::string, std::string, std::string>>{
                {"org.example.piano", "1.0", "", ""}, {"org.example.piano", "1.1", "", ""}, {"org.example.organ", "1.0", q(signing::keyId(keyB)), ""}, {"x", "1", q(signing::keyId(keyA)), ""},
                {"x", "1", "", q(keyC)}, {"x", "1", q(keyB), ""}, {"x", "1", R"("")", ""}, {"", "", "", ""}})
            withdrawals += std::string(withdrawals.empty() ? "" : ",") + R"({"withdrawal":{)" + w + R"(,"id":)" + q(id) + R"(,"version":)" + q(version) + R"(,"signers":[)" + signers + R"(],"builds":[)" + builds + "]}}";
        withdrawals += R"(,{"withdrawal":{"own":[],"official":[)" + q(list2) + R"(],"ownName":"","officialName":"Oscairn","id":"org.example.piano","version":"1.0","signers":[],"builds":[]}})";
        out.push_back(R"({"steps":[)" + withdrawals + "]}");
        // The list as everything shows it: on or off, names told apart by key or address, again when the new name reads like another's.
        out.push_back(R"({"files":[)" + journalFile(R"({"added":[{"address":"https://a.example","name":"oscairn","key":")" + keyA + R"("},{"address":"https://b.example","name":"Oscairn (key )" + signing::keyId(keyA) +
                                                    R"x()","key":")x" + keyB + R"("},{"address":"https://c.example","name":"O s c a i r n","key":")" + keyA + R"("},{"address":"https://d.example","name":"\u000bOSCAIRN\t","key":")" + keyA +
                                                    R"("},{"address":"/e","name":"Plain","key":")" + keyC + R"("}],"enabled":{"https://packages.oscairn.org":true,"/e":false,"https://nowhere":false}})") +
                      R"(],"steps":[{"listed":[[],false]},{"listed":[[)" + repo("https://device.example", "Oscairn", files::official.key, "device") + "," + repo("/d", "plain", keyC, "device") + R"(],true]}]})");
        return out;
    }
    // A name told apart that then reads like an earlier one's is told apart again: [2] becomes "X (key F)", the name [0] has.
    std::string listedAgain()
    {
        return R"({"files":[["repositories.json",)" + q(R"({"added":[{"address":"/a","name":"X (key )" + signing::keyId(keyB) + R"x()","key":")x" + keyA + R"("},{"address":"/c","name":"X","key":")" + keyC +
                                                         R"("},{"address":"/b","name":"X","key":")" + keyB + R"("}]})") + R"(]],"steps":[{"listed":[[],false]}]})";
    }
    std::vector<std::string> movesCases()
    {
        std::vector<std::string> out;
        const std::string item = R"({"plugin":{"format":"clap","id":"org.example.synth","version":"1.0"},"to":"1.1","date":"2026-12-14T10:00:00Z","state":")";
        auto entry = [](const std::string& id, const std::string& path) { return R"({"id":")" + id + R"(","kind":"performance","revision":"r)" + id + R"(","path":")" + path + R"("})"; };
        auto journal = [&](const std::string& state, const std::string& items, const std::string& undoing) { return item + state + R"(","items":[)" + items + R"(],"undoing":[)" + undoing + "]}"; };
        const std::string five = entry("A", "Library/A") + "," + entry("B", "Library/B") + "," + entry("C", "Library/C") + "," + entry("D", "Library/D") + "," + entry("E", "Library/E");
        // A swap cut short: forward (A), not started (B), back (C), nothing (D), both there (E).
        out.push_back(R"({"files":[)" + file("Moves/m1/move.json", journal("swapping", five, "")) + R"(,["Moves/m1/A/old","a old"],["Moves/m1/A.new/new","a new"],["Library/B/old","b"],["Moves/m1/B.new/new","b new"],)"
                      R"(["Moves/m1/C/old","c old"],["Library/E/x","e"],["Moves/m1/E/old","e old"],["Moves/m1/E.new/new","e new"]],"steps":["tree",{"swap":"m1"},"tree",{"swap":"m1"},"tree"]})");
        // Nothing swapped: the move goes, unless something else is in its folder.
        out.push_back(R"({"files":[)" + file("Moves/m1/move.json", journal("preparing", entry("A", "Library/A"), "")) + R"(,["Library/A/x","a"],["Moves/m1/A.new/x","a new"],)" + file("Moves/m2/move.json", journal("preparing", entry("A", "Library/A"), "")) +
                      R"(,["Moves/m2/A.new/x","a new"],["Moves/m2/keep.txt","mine"]],"steps":[{"swap":"m1"},{"swap":"m2"},"tree"]})");
        // An undo cut short: put back (A), not started (B), forward (C), the moved folder back (D), not in the move, nothing (F).
        const std::string six = five + "," + entry("F", "Library/F");
        out.push_back(R"({"files":[)" + file("Moves/m1/move.json", journal("done", six, R"("A","B","C","D","Z","F")")) + R"(,["Library/A/x","a back"],["Moves/m1/.A.undone/x","a moved"],["Library/B/x","b moved"],["Moves/m1/B/x","b kept"],)"
                      R"(["Moves/m1/C/x","c kept"],["Moves/m1/.C.undone/x","c moved"],["Moves/m1/.D.undone/x","d moved"],["Library/E/x","e"]],"steps":[{"undo":"m1"},"tree",{"undo":"m1"}]})");
        out.push_back(R"({"files":[)" + file("Moves/m1/move.json", journal("done", entry("A", "Library/A"), R"("A")")) + R"(,["Library/A/x","a back"]],"steps":[{"undo":"m1"},"tree"]})");
        // Journals refused: by their move's name, their state, their items' paths.
        out.push_back(R"({"files":[)" + file("Moves/m1/move.json", journal("done", entry("A", "Library/A"), "")) + R"(,["Moves/m1/x","y"]],"steps":[{"read":""},{"read":"a/b"},{"read":".m1"},{"read":"m9"},{"read":"m1/"},{"read":"m1"}]})");
        for(const auto& path : {"a/./b", "a/../b", "/abs", "a//b", "./a", "a/", "..", ".", "a\\..\\b", "a/.b", "a/..b", "", "a/.", "a/.."})
            out.push_back(R"({"files":[)" + file("Moves/m1/move.json", journal("done", entry("A", path), "")) + R"(],"steps":[{"read":"m1"}]})");
        for(const auto& id : {"", "a/b", ".a", "a.", "a\\b"})
            out.push_back(R"({"files":[)" + file("Moves/m1/move.json", journal("done", entry(id, "Library/A"), "")) + R"(],"steps":[{"read":"m1"}]})");
        for(const auto& state : {"preparing", "swapping", "done", "Done", "", "undoing"})
            out.push_back(R"({"files":[)" + file("Moves/m1/move.json", journal(state, "", "")) + R"(],"steps":[{"read":"m1"}]})");
        out.push_back(R"({"files":[)" + file("Moves/m1/move.json", R"({"state":"done","items":{}})") + R"(],"steps":[{"read":"m1"}]})");
        out.push_back(R"({"files":[)" + file("Moves/m1/move.json", R"({"state":"done","items":[1,"x",null],"undoing":[1,"A"],"plugin":"clap"})") + R"(],"steps":[{"read":"m1"}]})");
        out.push_back(R"({"files":[)" + file("Moves/m1/move.json", R"({"state":"done","items":[]})") + R"(,["Moves/m2/move.json/x","dir"]],"steps":[{"read":"m1"},{"read":"m2"}]})");
        // A journal at 4 MiB and over, and nested too deep for the reader.
        const std::string small = journal("done", "", "");
        out.push_back(R"({"files":[)" + file("Moves/m1/move.json", small, (4u << 20) - small.size()) + "," + file("Moves/m2/move.json", small, (4u << 20) - small.size() + 1) + R"(],"steps":[{"read":"m1"},{"read":"m2"}]})");
        out.push_back(R"({"files":[)" + file("Moves/m1/move.json", R"({"state":"done","items":[],"x":)" + std::string(31, '[') + std::string(31, ']') + "}") + "," +
                      file("Moves/m2/move.json", R"({"state":"done","items":[],"x":)" + std::string(32, '[') + std::string(32, ']') + "}") + R"(],"steps":[{"read":"m1"},{"read":"m2"}]})");
        // A move's folder emptied of what a move makes.
        out.push_back(R"({"files":[["Moves/m1/move.json","j"],["Moves/m1/.move.json.tmp","t"],["Moves/m1/A.new/x","n"],["Moves/m1/.new","four"],["Moves/m1/B.new","file"],["Moves/m2/move.json","j"],["Moves/m2/x.new","n"],["Moves/m3/","" ]],)"
                      R"("steps":[{"removeDir":"Moves/m1"},{"removeDir":"Moves/m2"},{"removeDir":"Moves/m3"},{"removeDir":"Moves/none"},"tree"]})");
        // Where a folder is inside the data folder.
        out.push_back(R"({"files":[["Library/A/x","a"]],"steps":[{"inside":"<home>/Library/A"},{"inside":"<home>/Library/../Library/A"},{"inside":"<home>"},{"inside":"<home>/"},{"inside":"<home>/missing/x/../y"},)"
                      R"({"inside":"<home>/../outside"},{"inside":"/elsewhere/x"},{"inside":"<home>/./Library/"},{"inside":"no-such-relative-thing"},{"inside":"<home>/Library/A/."},{"inside":"<home>/missing/.."},{"inside":"<home>/Library/A/../../.."}]})");
        // The lock, held and not: another holder's exclusive lock and its shared one both keep it.
        out.push_back(R"({"steps":["lock","tree"]})");
        out.push_back(R"({"steps":[{"lock":"shared"}]})");
        // A folder that cannot be searched: where a folder under it is cannot be said.
        out.push_back(R"({"files":[["Locked/A/x","a"]],"steps":[{"mode":["Locked",0]},{"inside":"<home>/Locked/A"},{"inside":"<home>/Locked/A/missing"},{"inside":"<home>/Locked"},{"mode":["Locked",493]},{"inside":"<home>/Locked/A"}]})");
        // A swap whose copy cannot be put in place (its item's folder is gone): the rename's error.
        out.push_back(R"({"files":[)" + file("Moves/m1/move.json", journal("swapping", entry("A", "Gone/Sub/A"), "")) + R"(,["Moves/m1/A.new/x","a new"]],"steps":[{"swap":"m1"},"tree"]})");
        return out;
    }

    std::vector<Case> cases()
    {
        std::vector<Case> out;
        auto all = [&](const std::string& op, const std::string& format, const std::string& name, const std::string& seed) {
            out.push_back({"seed", name, seed});
            out.push_back({op, format, seed});
            for(auto& m : mutations(seed)) out.push_back({op, format, std::move(m.text), 0, true, name, m.target, m.change});
            for(auto& h : hostile(seed)) out.push_back({op, format, std::move(h)});
        };
        for(size_t i = 0; i < typeManifests().size(); ++i) all("type", "", "type" + std::to_string(i), typeManifests()[i]);
        out.push_back({"type", "", typeManifests()[0], 64 * 1024 - typeManifests()[0].size()});
        out.push_back({"type", "", typeManifests()[0], 64 * 1024 - typeManifests()[0].size() + 1});
        all("info", "oscairn.performance", "performance", performanceDocument());
        all("info", "oscairn.sound", "sound", soundDocument());
        out.push_back({"info", "oscairn.setlist", setlistDocument(), 0, false});
        out.push_back({"info", "oscairn.setlist", setlistDocument()});
        out.push_back({"info", "oscairn.sound", performanceDocument()});
        out.push_back({"info", "org.example.pattern", performanceDocument()});
        out.push_back({"info", "oscairn.performance", performanceDocument(), 4 * 1024 * 1024 - performanceDocument().size()});
        out.push_back({"info", "oscairn.performance", performanceDocument(), 4 * 1024 * 1024 - performanceDocument().size() + 1});
        all("setlist", "", "setlist", setlistDocument());
        all("setlist", "", "grid", gridSetlist());
        out.push_back({"setlist", "", setlistDocument(), 1024 * 1024 - setlistDocument().size()});
        out.push_back({"setlist", "", setlistDocument(), 1024 * 1024 - setlistDocument().size() + 1});
        all("setlist1", "", "version1", version1Setlist());
        for(const auto& seed : {setlistDocument(), gridSetlist()}) out.push_back({"setlistWrite", "", seed});
        // A document file: its info block found by its key, outside strings, to its matching brace.
        out.push_back({"file", "oscairn.performance", performanceDocument()});
        for(auto& h : hostile(performanceDocument())) out.push_back({"file", "oscairn.performance", std::move(h)});
        for(const char* doc : {R"({"format":"oscairn.performance","version":14,"tempo":1,"info":{"id":"0000000000000002","name":"}{\"\\","description":"","tags":[],"color":"","revision":"","parent":"","hash":"","origin":null},"x":"{"})",
                               R"({"format":"oscairn.performance","version":14,"x":",\"info\":{","info":{"id":"0000000000000002","name":"n","description":"","tags":[],"color":"","revision":"","parent":"","hash":"","origin":null}})",
                               R"({"info":{"id":"0000000000000002"},"format":"oscairn.performance","version":14})",
                               R"({"format":"oscairn.performance","version":14,"info":{"id":"0000000000000002","name":"{{{"})",
                               R"({"format":"oscairn.performance","version":14,"info" : {"id":"0000000000000002"}})"})
            out.push_back({"file", "oscairn.performance", doc});
        out.push_back({"file", "oscairn.performance", performanceDocument(), 4 * 1024 * 1024 - performanceDocument().size() + 1});
        // An info block and a type's fields at their limits, then one over.
        for(size_t n : {31, 32, 33})
        {
            std::string fields;
            for(size_t i = 0; i < n; ++i) fields += std::string(i ? "," : "") + "{\"id\":\"f" + std::to_string(i) + "\",\"name\":\"F\"}";
            auto m = typeManifests()[0];
            m.replace(m.find("[{\"id\":\"steps\""), m.size() - m.find("[{\"id\":\"steps\"") - 1, "[" + fields + "]");
            out.push_back({"type", "", m});
            std::string tags;
            for(size_t i = 0; i < n; ++i) tags += std::string(i ? "," : "") + "\"t\"";
            auto d = performanceDocument();
            d.replace(d.find("[\"split\",\"Live\"]"), 16, "[" + tags + "]");
            out.push_back({"info", "oscairn.performance", d});
        }
        for(const auto& [key, sizes] : std::vector<std::pair<std::string, std::vector<size_t>>>{{"id", {64, 65}}, {"name", {256, 257}}, {"description", {4096, 4097}}, {"tags", {64, 65}}})
            for(size_t n : sizes)
            {
                auto d = performanceDocument();
                const auto at = d.find("\"" + key + "\":") + key.size() + 3;
                const std::string text = key == "tags" ? "[\"" + std::string(n, 't') + "\"]" : "\"" + std::string(n, 'x') + "\"";
                const auto end = key == "tags" ? d.find(']', at) + 1 : d.find('"', at + 1) + 1;
                d.replace(at, end - at, text);
                out.push_back({"info", "oscairn.performance", d});
            }
        // Signing: keys from seeds over messages (RFC 8032's first test among them), signatures made elsewhere, .sig files and key files.
        for(const char* seed : {"9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60", "0000000000000000000000000000000000000000000000000000000000000000",
                                "ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff", "4ccd089b28ff96da9db6c346ec114e0f5b8a319f35aba624da8cf6ed4fb8a6fb"})
            for(const auto& message : std::vector<std::string>{std::string(), std::string("r"), std::string(1, '\0') + "x", performanceDocument(), std::string(70000, 'm')})
                out.push_back({"sign", seed, message});
        {
            const std::string key = "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a";
            const std::string good = "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e065224901555fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b";
            const std::string highS = "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e065224901554c8c7872aa064e049dbb3013fbf29380d25bf5f0595bbe24655141438e7a101b";
            const std::string identity = "0100000000000000000000000000000000000000000000000000000000000000";
            for(const auto& v : std::vector<std::string>{key + " " + good + " ", key + " " + highS + " ", key + " " + good + " x", identity + " " + identity + std::string(64, '0') + " ",
                                 identity + " " + identity + std::string(64, '0') + " anything", key + " " + std::string(128, '0') + " ", std::string(64, 'f') + " " + good + " "})
                out.push_back({"verify", "", v});
            // Small-order R and non-canonical encodings: the identity as y = p + 1 and with its x sign bit set, as the key and as R.
            const std::string identityHigh = "ee" + std::string(60, 'f') + "7f", identitySign = "01" + std::string(60, '0') + "80";
            for(const auto& v : std::vector<std::string>{key + " " + identity + std::string(64, '0') + " ", identityHigh + " " + identity + std::string(64, '0') + " ", identity + " " + identityHigh + std::string(64, '0') + " ",
                                 identitySign + " " + identity + std::string(64, '0') + " ", identity + " " + identitySign + std::string(64, '0') + " "})
                out.push_back({"verify", "", v});
            const std::string one = "{\"key\":\"" + key + "\",\"signature\":\"" + good + "\"}";
            std::string many;
            for(int i = 0; i < 64; ++i) many += (i ? "," : "") + one;
            for(const auto& f : std::vector<std::string>{"[" + one + "]", "[" + one + "," + one + "]\n", std::string("[]"), std::string("null"), std::string("{}"), "[" + many + "]", "[" + many + "," + one + "]",
                                 "[" + many + ",1]", "[{\"key\":\"" + key + "\"}]", "[{\"key\":\"" + key + "\",\"signature\":\"" + std::string(128, 'z') + "\"}]",
                                 "[{\"key\":\"" + key + "\",\"signature\":\"" + good + "0\"}]", "[{\"key\":\"" + key.substr(1) + "\",\"signature\":\"" + good + "\"}]",
                                 "[{\"signature\":\"" + good + "\",\"key\":\"" + key + "\",\"extra\":1}]", "[{\"key\":\"x\",\"key\":\"" + key + "\",\"signature\":\"" + good + "\"}]",
                                 "[[[[[]]]]]", "[" + one, std::string("\xff"), std::string(), std::string(" ")})
                out.push_back({"sigfile", "", f});
            out.push_back({"sigfile", "", "[" + one + "]", 64 * 1024 - one.size() - 2});
            out.push_back({"sigfile", "", "[" + one + "]", 64 * 1024 - one.size() - 1});
            const std::string seed = "9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60";
            for(const auto& k : std::vector<std::string>{"oscairn-key-1\n" + seed + "\n", "oscairn-key-1\n" + seed, "oscairn-key-1\n" + seed + "trailing", "oscairn-key-1\r\n" + seed + "\n", "oscairn-key-2\n" + seed + "\n",
                                 "oscairn-key-1\n" + seed.substr(1) + "\n", "oscairn-key-1\n9D61" + seed.substr(4) + "\n", std::string(), "oscairn-key-1\n" + seed + "\n" + std::string(300, '#'),
                                 std::string(250, ' ') + "oscairn-key-1\n" + seed + "\n"})
                out.push_back({"keyfile", "", k});
        }
        // At the limits: 1000 slots and 100 pages, then one more of each; names at 256 bytes, then 257.
        {
            auto pages = [](size_t n, size_t slots) {
                std::string p;
                for(size_t i = 0; i < n; ++i)
                {
                    std::string s;
                    for(size_t j = 0; j < slots; ++j) s += std::string(j ? "," : "") + "null";
                    p += std::string(i ? "," : "") + "{\"name\":\"P\",\"slots\":[" + s + "]}";
                }
                return R"({"format":"oscairn.setlist","version":2,"info":{"id":"","name":"","description":"","tags":[],"color":"","revision":"","parent":"","hash":"","origin":null},"display":{"mode":"scroll","columns":8,"rows":1},"pages":[)" + p + "]}";
            };
            out.push_back({"setlist", "", pages(100, 10)});
            out.push_back({"setlist", "", pages(101, 0)});
            out.push_back({"setlist", "", pages(10, 101)});
            out.push_back({"setlist", "", pages(1, 1000)});
            const auto doc = setlistDocument();
            for(const auto& name : {std::string(254, 'n') + "\xc3\xa9", std::string(255, 'n') + "\xc3\xa9", std::string(256, 'n'), std::string(257, 'n')})
            {
                auto d = doc;
                d.replace(d.find("\"Set\""), 5, detail::quote(name));
                out.push_back({"setlist", "", d});
                auto e = doc;
                e.replace(e.find("\"CP80\""), 6, detail::quote(name));
                out.push_back({"setlist", "", e});
            }
        }
        // Repositories (RFC 0031): the root, its signatures, revocation list, index, delta and kept index, over a folder and the web.
        {
            const std::string list = R"({"format":"oscairn.repository-revocations","version":1,"keys":[{"key":"0000000000000000000000000000000000000000000000000000000000000001","reason":"lost","date":"2026-01-02"}],)"
                                     R"("versions":[{"id":"a.b","version":"1.0","reason":"broken","date":"2026-02-03"}],"builds":[{"sha256":"5555555555555555555555555555555555555555555555555555555555555555","reason":"bad","date":"2026-03-04"}]})";
            all("revocations", "", "revocations", list);
            const std::string pieceList = R"({"format":"oscairn.repository-pieces","version":1,"pieces":[{"sha256":"1111111111111111111111111111111111111111111111111111111111111111","type":"file","path":"manifest.json","size":10,"installed":10},)"
                                          R"({"sha256":"2222222222222222222222222222222222222222222222222222222222222222","type":"zip","path":"Plugins/x.clap","platform":"linux-arm64","size":5,"installed":90}]})";
            all("pieces", "", "pieces", pieceList);
            for(const char* path : {"a/../b", "/a", "a\\b", "a:b", ".hidden", "a//b", "Plugins/x.clap"})
            {
                auto p = pieceList;
                replaceAll(p, "manifest.json", path);
                out.push_back({"pieces", "", p});
            }
            for(const char* pair : {"1.2 1.10", "1.0 1.0.0", "1.0-beta 1.0-rc", "1.a 1.1", "007 7", "1..2 1.0.2", " 1", "2 10", "1.0+x 1.0+y", "a b", "", "18446744073709551616 18446744073709551615", "1-0 1.0"})
                out.push_back({"older", "", pair});
            // Gzip: stored and compressed, every header flag, cut short, damaged, too large.
            const std::string data = performanceDocument() + performanceDocument();
            std::string deflated;
            {
                size_t n = 0;
                void* packed = tdefl_compress_mem_to_heap(data.data(), data.size(), &n, TDEFL_DEFAULT_MAX_PROBES);
                deflated.assign(static_cast<const char*>(packed), n);
                mz_free(packed);
            }
            const auto stored = storedGzip(data);
            auto trailer = stored.substr(stored.size() - 8);
            const std::string header("\x1f\x8b\x08\x00\x00\x00\x00\x00\x00\xff", 10);
            const auto real = header + deflated + trailer;
            std::vector<std::pair<std::string, std::string>> gz{{"1000000", stored}, {"1000000", real}, {"1000000", storedGzip("")}, {std::to_string(data.size()), real}, {std::to_string(data.size() - 1), real},
                                                               {"1000000", real.substr(0, real.size() - 1)}, {"1000000", real.substr(0, 17)}, {"1000000", real + "trailing"}, {"1000000", std::string("\x1f\x8b\x09") + real.substr(3)}};
            auto flagged = [&](char flag, const std::string& extra) { auto g = header; g[3] = flag; return g + extra + deflated + trailer; };
            gz.push_back({"1000000", flagged(4, std::string("\x03\x00" "abc", 5))});
            gz.push_back({"1000000", flagged(4, std::string("\xff\xff", 2))});
            gz.push_back({"1000000", flagged(8, std::string("name\0", 5))});
            gz.push_back({"1000000", flagged(16, std::string("comment\0", 8))});
            gz.push_back({"1000000", flagged(2, "hc")});
            gz.push_back({"1000000", flagged(30, std::string("\x01\x00" "x" "n\0" "c\0" "hc", 10))});
            for(size_t at : {size_t(20), real.size() - 12, real.size() - 6})
            {
                auto damaged = real;
                damaged[at] = char(damaged[at] ^ 0x55);
                gz.push_back({"1000000", damaged});
            }
            for(auto& [most, g] : gz) out.push_back({"gunzip", most, std::move(g)});
            all("repository", "", "repository", repositorySeed());
            out.push_back({"repository", "", repositorySeed2()});
            auto typedBad = repositorySeed2();
            replaceAll(typedBad, R"("sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")", R"("sha256":"x")");
            out.push_back({"repository", "", typedBad});
            // One change each from the seed, by a text replaced.
            const std::vector<std::pair<std::string, std::string>> changes{
                {R"("cache":true)", R"("cache":false)"},
                {R"("serial":6,"packages":[{"id":"org.example.gone")", R"("serial":7,"packages":[{"id":"org.example.gone")"},
                {R"("serial":6,"packages":[{"id":"org.example.gone")", R"("serial":8,"packages":[{"id":"org.example.gone")"},
                {R"("repository":"org.example.repo","serial":6,"packages")", R"("repository":"org.example.other","serial":6,"packages")"},
                {R"("kept":{)", R"("kept":"not json","x":{)"},
                {R"("from":6,"path")", R"("from":5,"path")"},
                {R"("from":6,"serial":7)", R"("from":6,"serial":8)"},
                {R"("trusted":["$ROOTKEY"])", R"("trusted":[])"},
                {R"("revoked":[])", R"("revoked":["$INDEXKEY"])"},
                {R"("revoked":[])", R"("revoked":["$ROOTKEY"])"},
                {R"("expected":[])", R"("expected":["$OTHERKEY","$INDEXKEY"])"},
                {R"("expected":[])", R"("expected":["$ROOTKEY"])"},
                {R"("keys":[{"key":"$OTHERKEY")", R"("keys":[{"key":"$INDEXKEY")"},
                {R"("cache":true)", R"("cache":true,"sig":[])"},
                {R"("cache":true)", R"("cache":true,"sig":[{"key":"$ROOTKEY","signature":"$ROOTBYROOT"}])"},
                {R"("cache":true)", R"("cache":true,"sig":[{"key":"$INDEXKEY","signature":"$ROOTSIG"},{"key":"$ROOTKEY","signature":"$ROOTBYROOT"}])"},
                {R"("cache":true)", R"("cache":true,"sig":[{"key":"$INDEXKEY","signature":"$ROOTSIG"},{"key":"$OTHERKEY","signature":"$ROOTSIG"}])"},
                {R"("cache":true)", R"("cache":true,"sig":{"key":"$INDEXKEY"})"},
                {R"("cache":true)", R"("cache":true,"sig":"[[[[[]]]]]")"},
                {R"("signature":"$DELEGATION")", R"("signature":"$ROOTSIG")"},
                {R"("repository":"org.example.repo","name":"Example")", R"("repository":"../x","name":"Example")"},
                {R"("version":1,"repository":"org.example.repo","serial":7,"packages":[)", R"("version":3,"repository":"org.example.repo","serial":7,"packages":[)"},
                {R"("noExport":true)", R"("noExport":false)"},
                {R"("common":{"size":20,"installed":40})", R"("common":null)"},
                {R"("common":{"size":20,"installed":40})", R"("common":{"size":18446744073709551615,"installed":40})"},
                {R"("clap":1)", R"("clap":0,"lv2":2)"},
                // Each limit at its edge and one over: the revocation list's size (4 MiB).
                {R"("size":"$REV_SIZE")", R"("size":4194304)"},
                {R"("size":"$REV_SIZE")", R"("size":4194305)"},
            };
            for(const auto& [from, to] : changes)
            {
                auto sc = repositorySeed();
                if(sc.find(from) == std::string::npos) throw std::logic_error("no " + from + " in the repository seed");
                replaceAll(sc, from, to);
                out.push_back({"repository", "", sc});
            }
            // A version's pieces list at its limit (64 MiB) and one over, read from the whole index (no kept index).
            for(const char* size : {"67108864", "67108865"})
            {
                auto sc = repositorySeed();
                replaceAll(sc, R"("size":300})", std::string(R"("size":)") + size + "}");
                replaceAll(sc, R"("cache":true})", R"("cache":false})");
                out.push_back({"repository", "", sc});
            }
            // The kept revocation list: the same one (the folder's may then be gone), and another.
            {
                const auto seed = repositorySeed();
                const auto revStart = seed.find(R"("revocations":{"format")") + 15, revEnd = seed.find(R"(,"delta":)");
                const auto listText = seed.substr(revStart, revEnd - revStart);
                out.push_back({"repository", "", seed.substr(0, seed.size() - 1) + R"(,"keptRevocations":)" + listText + "}"});
                out.push_back({"repository", "", seed.substr(0, seed.size() - 1) + R"(,"keptRevocations":{"x":1}})"});
                // A kept list revoking the index key refuses the newer root whose own list leaves it out; one revoking another key does not.
                for(const char* key : {"$INDEXKEY", "$OTHERKEY"})
                    out.push_back({"repository", "", seed.substr(0, seed.size() - 1) + R"(,"keptRevocations":)" + revocationList(std::string(R"({"key":")") + key + R"(","reason":"stolen","date":"2026-01-02"})", "", "") + "}"});
            }
            // The root (1 MiB), its signatures (64 KiB) and the kept index (256 MiB) at their limits and one byte over.
            for(const auto& [key, most] : std::vector<std::pair<std::string, uint64_t>>{{"rootSize", 1u << 20}, {"sigSize", 64u << 10}, {"keptSize", 256ull << 20}})
                for(const uint64_t n : {most, most + 1})
                {
                    auto sc = repositorySeed();
                    replaceAll(sc, R"("cache":true})", R"("cache":true,")" + key + "\":" + std::to_string(n) + "}");
                    out.push_back({"repository", "", sc});
                }
            // The web: the root and index from the base, the index from a mirror when the base lacks it, a server error
            // asked again, a file too large, the base unreachable, the clock not known; blobs resumed, from mirrors in turn.
            const auto web = [&](const std::string& answers, const std::string& extra = "") {
                auto sc = repositorySeed();
                replaceAll(sc, R"("cache":true})", R"("cache":false,"base":"https://repo.example/r","blob":"the blob's bytes, twenty-nine")" + extra + R"(,"web":{)" + answers + "}}");
                out.push_back({"web", "", sc});
            };
            const std::string base = R"("https://repo.example/r/repository.json":[[200,"@repository.json"]],"https://repo.example/r/repository.sig":[[200,"@repository.sig"]],)";
            const std::string served = base + R"("https://repo.example/r/index/$INDEX_SHA.json.gz":[[200,"@index/$INDEX_SHA.json.gz"]],"https://repo.example/r/revocations/$REV_SHA.json":[[200,"@revocations/$REV_SHA.json"]])";
            web(served);
            web(base + R"("https://repo.example/r/index/$INDEX_SHA.json.gz":[[404,"no"]],"https://mirror.example/x/index/$INDEX_SHA.json.gz":[[200,"@index/$INDEX_SHA.json.gz"]],)"
                       R"("https://repo.example/r/revocations/$REV_SHA.json":[[503,""],[200,"@revocations/$REV_SHA.json"]])");
            web(R"("https://repo.example/r/repository.json":[[200,"@repository.json"]],"https://repo.example/r/repository.sig":[[200,")" + std::string(70000, 's') + R"("]])");
            web(R"("https://repo.example/r/repository.json":[[301,"moved"]])");
            web("");
            const std::string blob = served + R"(,"https://mirror.example/x/blobs/$BLOB_SHA_2/$BLOB_SHA":[[200,"not the blob's bytes at all!!"]],"https://blobs.example/$BLOB_SHA_2/$BLOB_SHA":[[404,""]],)"
                                              R"("https://repo.example/r/blobs/$BLOB_SHA_2/$BLOB_SHA")";
            web(blob + R"(:[[200,"@blobs/$BLOB_SHA_2/$BLOB_SHA"]])", R"(,"fetch":["$BLOB_SHA",29])");
            web(blob + R"(:[[206,"@blobs/$BLOB_SHA_2/$BLOB_SHA"]])", R"(,"fetch":["$BLOB_SHA",29],"have":"the blob's")");
            web(blob + R"(:[[200,"@blobs/$BLOB_SHA_2/$BLOB_SHA"]])", R"(,"fetch":["$BLOB_SHA",29],"have":"the blob's")");
            web(blob + R"(:[[200,"the blob's"]])", R"(,"fetch":["$BLOB_SHA",29])");
            web(blob + R"(:[[200,"@blobs/$BLOB_SHA_2/$BLOB_SHA"]])", R"(,"fetch":["$BLOB_SHA",29],"have":"too long a file, longer than the blob is")");
            web(blob + R"(:[[200,"@blobs/$BLOB_SHA_2/$BLOB_SHA"]])", R"(,"fetch":["$BLOB_SHA",29],"have":"the blob's bytes, twenty-nine")");
            // A folder's blob: whole, the wrong size, not there, an unsafe name.
            for(const char* f : {R"(["$BLOB_SHA",29])", R"(["$BLOB_SHA",28])", R"(["1111111111111111111111111111111111111111111111111111111111111111",29])", R"(["../x",1])"})
            {
                auto sc = repositorySeed();
                replaceAll(sc, R"("cache":true})", std::string(R"("cache":false,"blob":"the blob's bytes, twenty-nine","fetch":)") + f + "}");
                out.push_back({"repository", "", sc});
            }
            {
                auto sc = repositorySeed();
                replaceAll(sc, R"("cache":true})", R"("cache":false,"base":"https://repo.example/r","time":"unknown","web":{}})");
                out.push_back({"web", "", sc});
            }
        }
        // Layout files: every fixture in the repository whole and cut, and two seeds covering every element, changed value by value.
        all("layout", "check", "layout-check", checkLayout());
        all("layout", "widgets", "layout-widgets", widgetsLayout());
        all("layout", "gain", "layout-gain", repoFile("sdk/rust/examples/gain/Layouts/gain.json"));
        // part-layout.json is ui/layouts/part.json as it was when layouts-drawn.txt was recorded (its reader is gone); layout_check reads today's.
        for(const auto& [set, file] : std::vector<std::pair<std::string, std::string>>{{"fm", "ui/tests/fixtures/fm-layout.json"}, {"fm", "ui/tests/fixtures/fm-layout-compact.json"},
                                                                                       {"organ", "ui/tests/fixtures/organ-layout.json"}, {"organ", "ui/tests/fixtures/organ-layout-compact.json"},
                                                                                       {"part10", "core/control/tests/vectors/part-layout.json"}, {"part12", "core/control/tests/vectors/part-layout.json"}})
        {
            const auto text = repoFile(file);
            if(text.empty()) throw std::logic_error("cannot read " + file);
            out.push_back({"layout", set, text});
            for(auto& h : hostile(text)) out.push_back({"layout", set, std::move(h)});
        }
        for(auto& [set, text] : layoutCases()) out.push_back({"layout", set, std::move(text)});
        // Format version 2 (#623), after the cases above (layouts-drawn.txt has the old UI reader's drawing of those).
        all("layout", "check", "layout-nested", nestedLayout());
        for(auto& text : nestedCases()) out.push_back({"layout", "check", std::move(text)});
        // The widget element (#625), after them.
        all("layout", "check", "layout-widget", widgetLayout());
        for(auto& text : widgetCases()) out.push_back({"layout", "check", std::move(text)});
        // The selection (#716), after them.
        all("layout", "check", "layout-selection", selectionLayout());
        for(auto& text : selectionCases()) out.push_back({"layout", "check", std::move(text)});
        // The item picker (RFC 0052), after the other layout elements.
        out.push_back({"layout", "part10", itemPickerLayout()});
        for(auto& text : itemPickerCases()) out.push_back({"layout", "part10", std::move(text)});
        for(auto& l : libraryCases()) out.push_back({"library", "", std::move(l)});
        // The file halves of packages.cpp, preinstall.cpp and versions.cpp.
        all("known", "", "known", knownSeed());
        out.push_back({"known", "", manyKnown()});
        for(auto& r : repositoriesCases()) out.push_back({"repositories", "", std::move(r)});
        out.push_back({"repositories", "", listedAgain()});
        all("preinstalled", "", "preinstalled", preinstalledSeed());
        out.push_back({"preinstalled", "", preinstalledSeed(), 1024 * 1024 - preinstalledSeed().size()});
        out.push_back({"preinstalled", "", preinstalledSeed(), 1024 * 1024 - preinstalledSeed().size() + 1});
        all("journal", "", "journal", journalSeed());
        for(auto& m : movesCases()) out.push_back({"moves", "", std::move(m)});
        all("claim", "store", "claim", claimSeed());
        for(const char* store : {"other", "elsewhere", "misigned", "alone", "notBundle", "beta"}) out.push_back({"claim", store, claimSeed()});
        out.push_back({"claim", "store", claimSeed(), 4 * 1024 * 1024 - claimSeed().size()});
        out.push_back({"claim", "store", claimSeed(), 4 * 1024 * 1024 - claimSeed().size() + 1});
        for(auto& [type, answer] : extractedCases()) out.push_back({"extracted", type, std::move(answer)});
        // An answer at its size limit, then over it.
        const std::string answer = "{\"identity\":\"" + std::string(64, 'a') + "\"}";
        for(const char* type : {"0", "2"})
            for(size_t extra : {0, 1}) out.push_back({"extracted", type, answer, 64 * 1024 - answer.size() + extra});
        return out;
    }

    // ---- the vectors file: one case a line, as JSON; text that is not UTF-8 in hex

    std::string field(const char* name, const std::string& text)
    {
        // UTF-8, as the vectors' JSON must be (a control character inside quotes goes to hex too).
        if(detail::jsonPreflight(text, SIZE_MAX).empty()) return ",\"" + std::string(name) + "\":" + detail::quote(text);
        return ",\"" + std::string(name) + "Hex\":\"" + hex(text) + '"';
    }
    std::string line(const Case& c)
    {
        if(c.op == "seed") return "{\"seed\":" + detail::quote(c.format) + field("in", c.in) + "}\n";
        std::string out = "{\"op\":" + detail::quote(c.op);
        if(!c.format.empty()) out += ",\"format\":" + detail::quote(c.format);
        if(!c.needId) out += ",\"needId\":false";
        if(c.seed.empty()) out += field("in", c.in);
        else out += ",\"seed\":" + detail::quote(c.seed) + ",\"target\":" + std::to_string(c.target) + ",\"change\":" + std::to_string(c.change);
        if(c.pad) out += ",\"pad\":" + std::to_string(c.pad);
        // repositories.json within a bound, however hostile (#685): a known case writes one small file and reads it, so
        // its time is the readers'. Others, which set up many files, are not timed.
        const auto start = std::chrono::steady_clock::now();
        const auto got = run(c);
        if(c.op == "known" && std::chrono::steady_clock::now() - start > std::chrono::seconds(10)) throw std::logic_error("a known case took longer than 10 s: " + c.in.substr(0, 200));
        return out + field("out", got) + "}\n";
    }
}

int main(int argc, char** argv)
{
    const bool record = argc == 3 && std::string(argv[1]) == "--record";
    if(argc != 2 && !record) { std::fprintf(stderr, "usage: %s [--record] <vectors folder>\n", argv[0]); return 2; }
    const fs::path file = fs::path(argv[argc - 1]) / "files.txt";
    folder = fs::path(argv[argc - 1]);
    try { loadLayoutParams(); checkPlaceless(); }
    catch(const std::exception& e) { std::fprintf(stderr, "FAIL: %s\n", e.what()); return 1; }
    scratch = fs::temp_directory_path() / ("oscairn-files-vectors-" + std::to_string(std::random_device{}()));
    fs::create_directories(scratch);
    {
        std::vector<std::string> bases{scratch.string()};
        std::error_code e;
        const auto real = fs::canonical(scratch, e).string();
        if(!e && real != bases.front()) bases.push_back(real);
        scratchPrefixes = pathPrefixes(bases);
    }
    std::string all;
    try { for(const auto& c : cases()) all += line(c); }
    catch(const std::exception& e) { std::fprintf(stderr, "FAIL: %s\n", e.what()); fs::remove_all(scratch); return 1; }
    fs::remove_all(scratch);
    if(record) { std::ofstream(file, std::ios::binary) << all; std::printf("recorded %s\n", file.string().c_str()); return 0; }
    const auto kept = slurp(file);
    if(kept == all) { std::printf("files vectors: the C++ gives what is recorded\n"); return 0; }
    std::istringstream a(kept), b(all);
    std::string x, y;
    for(size_t n = 1;; ++n)
    {
        const bool more = bool(std::getline(a, x)), now = bool(std::getline(b, y));
        if(!more && !now) break;
        if(!more || !now || x != y) { std::fprintf(stderr, "FAIL: line %zu differs from %s\nrecorded: %s\nC++ now:  %s\n", n, file.string().c_str(), more ? x.c_str() : "(none)", now ? y.c_str() : "(none)"); return 1; }
    }
    return 1;
}
