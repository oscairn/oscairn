// SPDX-License-Identifier: AGPL-3.0-or-later
#include "oscairn/library.h"
#include "oscairn/plugin_host.h" // ServiceThread
#include "sheredom/json.h"
#include "sqlite/sqlite3.h"
#include "JsonInput.h"
#include "dependencies.h"
#include "oscairn/assets.h"
#include "oscairn/item_types.h"
#include "oscairn/setlist.h"
#include "oscairn/package.h"
#include "oscairn/plugin_host.h"
#include <kick_clap/Discovery.h>
#include <algorithm>
#include <charconv>
#include <atomic>
#include <cctype>
#include <csignal>
#include <cerrno>
#include <condition_variable>
#include <cstdint>
#include <cstdio>
#include <chrono>
#include <cstdlib>
#include <deque>
#include <fstream>
#include <functional>
#include <map>
#include <memory>
#include <mutex>
#include <optional>
#include <random>
#include <set>
#include <sstream>
#include <stdexcept>
#include <thread>
#include <tuple>
#include <unordered_map>
#include <unordered_set>
#ifdef _WIN32
#include "../../plugin-host/src/posix_win32.h"
#else
#include <fcntl.h>
#include <unistd.h>
#endif

namespace oscairn
{
    namespace
    {
        namespace fs = std::filesystem;
        using V = const json_value_s*;
        using Doc = std::unique_ptr<json_value_s, decltype(&std::free)>;
        constexpr size_t maxFile = 4 * 1024 * 1024, maxTags = 32, maxTag = 64, maxRecent = 50;
        // shortcut: at most this many entries walked in the folders indexed in place at each rescan; watching the folders (not built) would end the walk.
        constexpr size_t maxInPlace = 100000;

        std::string slurp(const fs::path& file, size_t limit = maxFile)
        {
            std::ifstream in(file, std::ios::binary);
            if(!in) throw std::runtime_error("cannot read " + file.string());
            std::ostringstream out; out << in.rdbuf();
            auto text = out.str();
            if(text.size() > limit) throw std::runtime_error(file.string() + " is too large");
            return text;
        }

        // Package input is hostile: reject links and special files, and never read more than the
        // caller's existing limit, even if a file grows mid-read.
        std::string slurpRegular(const fs::path& file, size_t limit)
        {
            std::error_code ec;
            const auto status = fs::symlink_status(file, ec);
            if(ec || !fs::is_regular_file(status)) throw std::runtime_error("cannot read " + file.string());
            const auto size = fs::file_size(file, ec);
            if(ec || size > limit) throw std::runtime_error(file.string() + " is too large");
            std::ifstream in(file, std::ios::binary);
            if(!in) throw std::runtime_error("cannot read " + file.string());
            std::string text;
            text.reserve(static_cast<size_t>(size));
            char buffer[4096]; // stack storage; the format limit is checked before every append
            while(in)
            {
                in.read(buffer, sizeof buffer);
                const auto got = in.gcount();
                if(got <= 0) break;
                const auto count = static_cast<size_t>(got);
                if(count > limit - text.size()) throw std::runtime_error(file.string() + " is too large");
                text.append(buffer, count);
            }
            if(in.bad() || (!in.eof() && in.fail())) throw std::runtime_error("cannot read " + file.string());
            return text;
        }
        Doc parse(const std::string& text)
        {
            if(!detail::jsonPreflight(text, 32).empty()) return {nullptr, &std::free};
            return {json_parse(text.data(), text.size()), &std::free};
        }
        std::string str(V v)
        {
            if(!v || v->type != json_type_string) throw std::runtime_error("expected a string");
            const auto* s = static_cast<const json_string_s*>(v->payload);
            return {s->string, s->string_size};
        }

        // The package ID and path rules (core/package/rust/src/rules.rs).
        bool plainId(std::string_view id)
        {
            const auto alpha = [](unsigned char c) { return (c >= '0' && c <= '9') || (c >= 'A' && c <= 'Z') || (c >= 'a' && c <= 'z'); };
            return !id.empty() && id.size() <= 64 && alpha(static_cast<unsigned char>(id.front())) && id.back() != '.' &&
                   std::all_of(id.begin(), id.end(), [&](char c) { return alpha(static_cast<unsigned char>(c)) || c == '.' || c == '-' || c == '_'; });
        }
        bool safePath(std::string_view path)
        {
            if(path.empty() || path.size() > 1024 || path.back() == '/') return false;
            size_t start = 0;
            while(start < path.size())
            {
                auto end = path.find('/', start);
                if(end == std::string_view::npos) end = path.size();
                const auto part = path.substr(start, end - start);
                if(part.empty() || part.size() > 255 || part.front() == '.' ||
                   std::any_of(part.begin(), part.end(), [](char c) { return c == '\\' || c == ':' || static_cast<unsigned char>(c) < 32; })) return false;
                if(end == path.size()) break;
                start = end + 1;
            }
            return true;
        }
        std::optional<std::string_view> dottedPart(std::string_view id, std::string_view owner)
        {
            if(!id.starts_with(owner)) return std::nullopt;
            const auto rest = id.substr(owner.size());
            if(rest.size() < 2 || rest.front() != '.' || rest[1] == '.') return std::nullopt;
            return rest.substr(1);
        }
        struct HashLess
        {
            using is_transparent = void;
            bool operator()(std::string_view a, std::string_view b) const { return a < b; }
        };
        using TypeHashes = std::map<std::string, std::string, HashLess>;
        bool validHash(std::string_view hash)
        {
            return hash.size() == 64 && std::all_of(hash.begin(), hash.end(), [](char c) { return (c >= '0' && c <= '9') || (c >= 'a' && c <= 'f'); });
        }
        // Hash only each known type's canonical installed manifest. This is bounded by unique
        // types, excludes duplicate files and links, and matches an archive's original filename.
        TypeHashes typeManifestHashes(const fs::path& home, const std::vector<ItemType>& types)
        {
            TypeHashes out;
            for(const auto& t : types)
            {
                // A registered type's ID already passed the item type rules (up to 128 bytes), not the 64-byte package ID rule.
                if(t.owner.empty() || !plainId(t.owner)) continue;
                const auto file = home / "Types" / t.owner / (t.id + ".json");
                try
                {
                    const auto bytes = slurpRegular(file, 64 * 1024);
                    const auto parsed = readDeclaredType(bytes, t.owner);
                    if(parsed.id == t.id && parsed.owner == t.owner) out.emplace(assets::sha256(bytes), t.id);
                }
                catch(const std::exception&) {}
            }
            return out;
        }
        using TypeDeclarations = std::map<std::string, std::set<std::string>>;
        void recordTypeDeclarations(V doc, const std::string& id, const std::vector<ItemType>& types, const TypeHashes& hashes, TypeDeclarations& out)
        {
            if(!doc) return;
            const V files = detail::member(doc, "files");
            if(!files || files->type != json_type_object) return;
            for(auto* e = static_cast<const json_object_s*>(files->payload)->start; e; e = e->next)
            {
                if(e->value->type != json_type_string) continue;
                const auto* hash = static_cast<const json_string_s*>(e->value->payload);
                const std::string_view digest(hash->string, hash->string_size);
                const std::string_view path(e->name->string, e->name->string_size);
                if(!validHash(digest) || !safePath(path) || !path.starts_with("Types/") || !path.ends_with(".json")) continue;
                const auto rest = path.substr(6);
                const auto slash = rest.find('/');
                if(slash == std::string_view::npos || slash == 0 || slash + 1 >= rest.size() || rest.find('/', slash + 1) != std::string_view::npos) continue;
                const auto owner = rest.substr(0, slash);
                const auto found = hashes.find(digest);
                if(found == hashes.end() || !plainId(owner) || !dottedPart(id, owner)) continue;
                const auto type = std::find_if(types.begin(), types.end(), [&](const ItemType& t) { return t.id == found->second && std::string_view(t.owner) == owner; });
                if(type == types.end()) continue;
                out[id].insert(type->id);
            }
        }

        std::vector<std::string> strings(V v)
        {
            std::vector<std::string> out;
            if(!v || v->type != json_type_array) throw std::runtime_error("expected a list");
            for(auto* e = static_cast<const json_array_s*>(v->payload)->start; e; e = e->next) out.push_back(str(e->value));
            return out;
        }
        std::string list(const std::vector<std::string>& values)
        {
            std::string out = "[";
            for(const auto& v : values) { if(out.size() > 1) out += ','; out += detail::quote(v); }
            return out + ']';
        }
        int64_t stamp(const fs::path& file) { return int64_t(fs::last_write_time(file).time_since_epoch().count()); }
        std::string randomId() { std::random_device random; constexpr char hex[] = "0123456789abcdef"; std::string id; for(int i = 0; i < 16; ++i) id += hex[random() & 15]; return id; }
        std::string lower(std::string s) { for(auto& c : s) c = char(std::tolower(static_cast<unsigned char>(c))); return s; }
        // RFC 0052's fits field and filter field: 1 to 32 bytes of lowercase letters, digits and '-'.
        bool fitsField(const std::string& f) { return !f.empty() && f.size() <= 32 && std::all_of(f.begin(), f.end(), [](char c) { return (c >= 'a' && c <= 'z') || (c >= '0' && c <= '9') || c == '-'; }); }
        int64_t fitsValue(V v)
        {
            if(!v || v->type != json_type_number) throw std::runtime_error("invalid fits");
            const auto* n = static_cast<const json_number_s*>(v->payload);
            int64_t out = 0;
            const auto parsed = std::from_chars(n->number, n->number + n->number_size, out);
            if(parsed.ec != std::errc{} || parsed.ptr != n->number + n->number_size) throw std::runtime_error("invalid fits"); // a whole number, no fraction or exponent
            return out;
        }
        // An info block's "fits" (RFC 0052, models for some modes): an object of at most 32 fields, each a whole number or a list
        // of 1 to 64; canonical JSON, fields by name and each one's values sorted once ({"mode":[2,3]}), or empty when absent.
        std::string fitsOf(V info)
        {
            const V f = detail::member(info, "fits");
            if(!f) return {};
            if(f->type != json_type_object) throw std::runtime_error("invalid fits");
            std::map<std::string, std::set<int64_t>> fields;
            size_t count = 0;
            for(auto* m = static_cast<const json_object_s*>(f->payload)->start; m; m = m->next)
            {
                std::string key(m->name->string, m->name->string_size);
                if(++count > 32 || !fitsField(key) || fields.count(key)) throw std::runtime_error("invalid fits");
                auto& values = fields[key];
                if(m->value->type == json_type_array)
                {
                    size_t n = 0;
                    for(auto* e = static_cast<const json_array_s*>(m->value->payload)->start; e; e = e->next)
                        if(++n > 64) throw std::runtime_error("invalid fits");
                        else values.insert(fitsValue(e->value));
                    if(!n) throw std::runtime_error("invalid fits");
                }
                else values.insert(fitsValue(m->value));
            }
            if(fields.empty()) return "{}";
            std::string out;
            for(const auto& [k, values] : fields)
            {
                std::string list;
                for(const auto v : values) list += (list.empty() ? "" : ",") + std::to_string(v);
                out += (out.empty() ? "{" : ",") + detail::quote(k) + ":[" + list + ']';
            }
            return out + '}';
        }
        // Whether an item's canonical fits keep it for a filter value: without the field it fits every value.
        bool fitsKeep(const std::string& fits, const std::string& field, int64_t value)
        {
            if(fits.empty()) return true;
            const auto doc = parse(fits);
            const V values = detail::member(doc.get(), field.c_str());
            if(!values || values->type != json_type_array) return true;
            for(auto* e = static_cast<const json_array_s*>(values->payload)->start; e; e = e->next)
                try { if(fitsValue(e->value) == value) return true; } catch(const std::exception&) {}
            return false;
        }

        // An extractor's run (RFC 0023 step 4): a fresh process per file, ended at these.
        constexpr uint32_t extractTimeoutMs = 10000;
        constexpr size_t maxExtracted = 64 * 1024;
        constexpr uint64_t extractMemory = uint64_t(256) << 20;
        using Fields = std::vector<std::pair<std::string, std::string>>;
    }

    // What an extractor answered, checked as the untrusted text it is: one JSON object, its
    // identity a SHA-256 in lowercase hex (required for a payload identity), its fields text or
    // numbers of at most 256 bytes of UTF-8 with no control characters, each once. Fields its
    // type does not declare are dropped; anything else wrong refuses the whole answer.
    ExtractorAnswer readExtracted(const std::string& out, const ItemType& type)
    {
        auto refuse = [](const std::string& why) { throw std::runtime_error(why); };
        if(out.size() > maxExtracted) refuse("its answer is too large");
        if(const auto why = detail::jsonPreflight(out, 4); !why.empty()) refuse("its answer is not JSON: " + std::string(why));
        const auto doc = parse(out);
        V d = doc.get();
        if(!d || d->type != json_type_object) refuse("its answer is not a JSON object");
        ExtractorAnswer e;
        if(V id = detail::member(d, "identity"))
        {
            if(id->type != json_type_string) refuse("its identity is not text");
            e.identity = str(id);
            if(e.identity.size() != 64 || !std::all_of(e.identity.begin(), e.identity.end(), [](char c) { return (c >= '0' && c <= '9') || (c >= 'a' && c <= 'f'); })) refuse("its identity is not a SHA-256");
        }
        if(type.identity == "payload" && e.identity.empty()) refuse("it gave no identity");
        if(V fields = detail::member(d, "fields"))
        {
            if(fields->type != json_type_object) refuse("its fields are not an object");
            for(auto* m = static_cast<const json_object_s*>(fields->payload)->start; m; m = m->next)
            {
                const std::string key(m->name->string, m->name->string_size);
                if(std::none_of(type.fields.begin(), type.fields.end(), [&](const auto& f) { return f.id == key; })) continue;
                if(std::any_of(e.fields.begin(), e.fields.end(), [&](const auto& f) { return f.first == key; })) refuse("it gave the field " + key + " twice");
                std::string value;
                if(m->value->type == json_type_string) value = str(m->value);
                else if(m->value->type == json_type_number) value.assign(static_cast<const json_number_s*>(m->value->payload)->number, static_cast<const json_number_s*>(m->value->payload)->number_size);
                else refuse("its field " + key + " is neither text nor a number");
                // Escapes decoded, the value is checked again: no control characters, and so the preflight checks only its UTF-8.
                if(value.size() > 256 || std::any_of(value.begin(), value.end(), [](char c) { return static_cast<unsigned char>(c) < 32 || c == 127; }) ||
                   !detail::jsonPreflight(value, SIZE_MAX).empty())
                    refuse("its field " + key + " is too long or not plain UTF-8 text");
                e.fields.emplace_back(key, std::move(value));
            }
        }
        return e;
    }

    namespace
    {
        std::string fieldsJson(const Fields& fields)
        {
            std::string out;
            for(const auto& [k, v] : fields) out += std::string(out.empty() ? "" : ",") + detail::quote(k) + ':' + detail::quote(v);
            return '{' + out + '}';
        }
    }

    // Extractors at work (RFC 0023 step 4): one thread, off the control and audio threads, runs
    // each file's extractor in a process of its own, one at a time, and keeps what it answered
    // for the next rescan to take. A run that fails, hangs, grows too large or answers wrongly
    // costs that file its fields (and a payload identity: its path's stands in), nothing else.
    struct Library::Extraction
    {
        struct Job { std::string path; int64_t modified; ItemType type; };
        struct Done { int64_t modified; std::string id; Fields fields; };
        explicit Extraction(std::string program) : helper(std::move(program)), worker([this] { run(); }) {}
        ~Extraction()
        {
            { std::lock_guard lock(mutex); stop = true; } // stop also ends a run under way
            wake.notify_all();
            worker.join();
        }
        void add(Job job)
        {
            std::lock_guard lock(mutex);
            if(!pending.insert(job.path).second) return;
            jobs.push_back(std::move(job));
            wake.notify_one();
        }
        // The answer for path, when there is one for this version of the file.
        std::optional<Done> take(const std::string& path, int64_t modified)
        {
            std::lock_guard lock(mutex);
            const auto it = done.find(path);
            if(it == done.end()) return std::nullopt;
            auto d = std::move(it->second);
            done.erase(it);
            if(d.modified != modified) return std::nullopt;
            return d;
        }
        std::atomic<bool> fresh{false}; // answers the last rescan has not taken

    private:
        void run()
        {
            for(;;)
            {
                Job job;
                {
                    std::unique_lock lock(mutex);
                    wake.wait(lock, [&] { return stop.load() || !jobs.empty(); });
                    if(stop) return;
                    job = std::move(jobs.front());
                    jobs.pop_front();
                }
                Done d{job.modified, {}, {}};
                const auto r = kick::clap::runIsolated({helper, "--extract", job.type.extractor, job.path}, extractTimeoutMs, maxExtracted, &stop, extractMemory, &residentBytes);
                std::string why;
                if(r.outcome == kick::clap::IsolatedRun::Exited)
                    try { auto e = readExtracted(r.output, job.type); d.fields = std::move(e.fields); if(job.type.identity == "payload") d.id = e.identity; }
                    catch(const std::exception& e) { why = e.what(); }
                else why = r.outcome == kick::clap::IsolatedRun::TimedOut ? "it ran too long" : r.outcome == kick::clap::IsolatedRun::Oversized ? "its answer is too large"
                         : r.outcome == kick::clap::IsolatedRun::OverMemory ? "it used too much memory" : r.outcome == kick::clap::IsolatedRun::Failed ? "it failed or crashed" : "it did not start";
                if(stop) return;
                if(!why.empty()) std::fprintf(stderr, "oscairn: no fields for %s: %s%s%s\n", job.path.c_str(), why.c_str(), r.stderrTail.empty() ? "" : ": ", r.stderrTail.c_str());
                if(d.id.empty())
                    try { d.id = job.type.identity == "content" ? assets::sha256File(job.path) : assets::sha256(job.path); }
                    catch(const std::exception&) { d.id = assets::sha256(job.path); }
                std::lock_guard lock(mutex);
                pending.erase(job.path);
                done[job.path] = std::move(d);
                fresh = true;
            }
        }
        const std::string helper; // oscairn-plugin-scan, which runs Oscairn's extractors
        std::mutex mutex; // jobs, pending and done: this thread's and the library's
        std::condition_variable wake;
        std::deque<Job> jobs;
        std::set<std::string> pending; // paths queued or under way
        std::map<std::string, Done> done;
        std::atomic<bool> stop{false};
        ServiceThread worker; // last: started once the rest is; off the audio path, its stack unlocked (RFC 0025)
    };

    // The index (RFC 0023 step 5): what was read of each file, by path, with the file's time, in
    // SQLite under library/. A cache: one that does not open, fails SQLite's check or is of
    // another version is deleted and built again from the files; a row the library could not have
    // written is not used, its file read again. Written in one transaction a rescan, only where
    // something changed. Without a database (one that cannot be made), the rows live in memory.
    struct Library::Index
    {
        using Rows = std::unordered_map<std::string, std::pair<int64_t, Control::LibraryItem>>;
        std::unordered_map<std::string, int64_t> modified; // each row's file time, by path

        explicit Index(fs::path f) : file(std::move(f))
        {
            std::error_code e;
            fs::create_directories(file.parent_path(), e);
            if(open()) return;
            close();
            for(const auto* end : {"", "-wal", "-shm", "-journal"}) fs::remove(file.string() + end, e);
            if(!open()) { close(); std::fprintf(stderr, "oscairn: the library's index %s cannot be kept; each start reads every file\n", file.string().c_str()); }
        }
        ~Index() { commit(); close(); }

        Rows load()
        {
            Rows rows;
            sqlite3_stmt* select = nullptr;
            if(!db || sqlite3_prepare_v2(db, "SELECT path,kind,modified,id,name,description,tags,color,revision,hash,origin_library,origin_item,origin_hash,fields,document_version,fits FROM items", -1, &select, nullptr) != SQLITE_OK) return rows;
            auto text = [&](int c) {
                const auto* t = reinterpret_cast<const char*>(sqlite3_column_text(select, c));
                if(!t || sqlite3_column_type(select, c) != SQLITE_TEXT) throw std::runtime_error("not text");
                return std::string(t, size_t(sqlite3_column_bytes(select, c)));
            };
            while(sqlite3_step(select) == SQLITE_ROW)
                try
                {
                    const auto path = text(0);
                    if(sqlite3_column_type(select, 2) != SQLITE_INTEGER) continue;
                    const int64_t time = sqlite3_column_int64(select, 2);
                    modified[path] = time; // known, so a rescan removes it when its file is gone
                    Control::LibraryItem item;
                    item.path = path; item.kind = text(1); item.id = text(3); item.name = text(4); item.description = text(5);
                    item.color = text(7); item.revision = text(8); item.hash = text(9); item.origin = {text(10), text(11), text(12)};
                    if(sqlite3_column_type(select, 14) != SQLITE_INTEGER) continue;
                    const auto documentVersion = sqlite3_column_int64(select, 14);
                    if(documentVersion < 0 || documentVersion > UINT32_MAX) continue;
                    item.version = uint32_t(documentVersion);
                    item.fits = text(15); // "?": a row from before fits were kept, read again
                    const auto tags = parse(text(6)), fields = parse(text(13));
                    item.tags = strings(tags.get());
                    if(!fields || fields->type != json_type_object) continue;
                    for(auto* m = static_cast<const json_object_s*>(fields->payload)->start; m; m = m->next) item.fields.emplace_back(std::string(m->name->string, m->name->string_size), str(m->value));
                    // What the library writes, and nothing else.
                    auto small = [](const std::string& s, size_t n) { return s.size() <= n; };
                    if(item.id.empty() || !small(item.id, 64) || !small(item.name, 1024) || !small(item.description, 4096) || !validColor(item.color) || !itemType(item.kind) ||
                       !small(item.revision, 128) || !small(item.hash, 128) || !small(item.origin.library, 128) || !small(item.origin.item, 128) || !small(item.origin.hash, 128) ||
                       item.tags.size() > maxTags || std::any_of(item.tags.begin(), item.tags.end(), [](const std::string& t) { return t.empty() || t.size() > maxTag; }) ||
                       item.fields.size() > 32 || std::any_of(item.fields.begin(), item.fields.end(), [](const auto& f) { return f.second.size() > 256; }) || !small(item.fits, 32 * (34 + 64 * 21)))
                        continue;
                    rows.emplace(path, std::pair{time, std::move(item)});
                }
                catch(const std::exception&) {} // not a row the library wrote: its file is read again
            sqlite3_finalize(select);
            return rows;
        }

        void put(const Control::LibraryItem& item, int64_t time)
        {
            modified[item.path] = time;
            if(!db) return;
            begin();
            const std::string values[] = {item.path, item.kind, item.id, item.name, item.description, list(item.tags), item.color, item.revision, item.hash,
                                          item.origin.library, item.origin.item, item.origin.hash, fieldsJson(item.fields)};
            int column = 1;
            for(const auto& v : values)
            {
                if(column == 3) sqlite3_bind_int64(insert, column++, time);
                sqlite3_bind_text(insert, column++, v.data(), int(v.size()), SQLITE_TRANSIENT);
            }
            sqlite3_bind_int64(insert, 15, item.version);
            sqlite3_bind_text(insert, 16, item.fits.data(), int(item.fits.size()), SQLITE_TRANSIENT);
            sqlite3_step(insert); // a cache: a row not written is read again from its file
            sqlite3_reset(insert);
        }

        // Forgets every row but those of paths, and writes what changed.
        void keep(const std::unordered_set<std::string>& paths)
        {
            for(auto it = modified.begin(); it != modified.end();)
            {
                if(paths.count(it->first)) { ++it; continue; }
                if(db)
                {
                    begin();
                    sqlite3_bind_text(remove, 1, it->first.data(), int(it->first.size()), SQLITE_TRANSIENT);
                    sqlite3_step(remove);
                    sqlite3_reset(remove);
                }
                it = modified.erase(it);
            }
            commit();
        }

    private:
        bool open()
        {
            if(sqlite3_open_v2(reinterpret_cast<const char*>(file.u8string().c_str()), &db, SQLITE_OPEN_READWRITE | SQLITE_OPEN_CREATE | SQLITE_OPEN_NOMUTEX, nullptr) != SQLITE_OK) return false;
            sqlite3_busy_timeout(db, 2000); // another session's library on the same data folder (tests)
            auto single = [&](const char* sql) {
                std::string out;
                sqlite3_stmt* s = nullptr;
                if(sqlite3_prepare_v2(db, sql, -1, &s, nullptr) == SQLITE_OK && sqlite3_step(s) == SQLITE_ROW && sqlite3_column_text(s, 0))
                    out = reinterpret_cast<const char*>(sqlite3_column_text(s, 0));
                sqlite3_finalize(s);
                return out;
            };
            if(single("PRAGMA quick_check") != "ok") return false;
            const auto version = single("PRAGMA user_version");
            if(version == "0" && sqlite3_exec(db, "CREATE TABLE items(path TEXT PRIMARY KEY NOT NULL, kind TEXT NOT NULL, modified INTEGER NOT NULL, id TEXT NOT NULL, name TEXT NOT NULL,"
                                                  " description TEXT NOT NULL, tags TEXT NOT NULL, color TEXT NOT NULL, revision TEXT NOT NULL, hash TEXT NOT NULL, origin_library TEXT NOT NULL,"
                                                  " origin_item TEXT NOT NULL, origin_hash TEXT NOT NULL, fields TEXT NOT NULL, document_version INTEGER NOT NULL, fits TEXT NOT NULL) WITHOUT ROWID; PRAGMA user_version=3",
                                              nullptr, nullptr, nullptr) != SQLITE_OK)
                return false;
            if(version == "1" && sqlite3_exec(db, "ALTER TABLE items ADD COLUMN document_version INTEGER NOT NULL DEFAULT 0", nullptr, nullptr, nullptr) != SQLITE_OK) return false;
            // RFC 0052: each item's fits; "?" in a row from before, so its file is read again.
            if((version == "1" || version == "2") && sqlite3_exec(db, "ALTER TABLE items ADD COLUMN fits TEXT NOT NULL DEFAULT '?'; PRAGMA user_version=3", nullptr, nullptr, nullptr) != SQLITE_OK) return false;
            if(version != "0" && version != "1" && version != "2" && version != "3") return false;
            sqlite3_exec(db, "PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL", nullptr, nullptr, nullptr);
            return sqlite3_prepare_v2(db, "INSERT OR REPLACE INTO items VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16)", -1, &insert, nullptr) == SQLITE_OK &&
                   sqlite3_prepare_v2(db, "DELETE FROM items WHERE path=?1", -1, &remove, nullptr) == SQLITE_OK;
        }
        void close()
        {
            sqlite3_finalize(insert); sqlite3_finalize(remove); sqlite3_close(db);
            insert = remove = nullptr; db = nullptr;
        }
        void begin() { if(!writing) writing = sqlite3_exec(db, "BEGIN", nullptr, nullptr, nullptr) == SQLITE_OK; }
        void commit() { if(writing) sqlite3_exec(db, "COMMIT", nullptr, nullptr, nullptr); writing = false; }
        fs::path file;
        sqlite3* db = nullptr;
        sqlite3_stmt* insert = nullptr;
        sqlite3_stmt* remove = nullptr;
        bool writing = false;
    };

    Library::~Library() = default;

    void Library::collect()
    {
        if(extraction_ && extraction_->fresh.exchange(false)) rescan();
    }

    void writeAtomically(const std::filesystem::path& file, const std::string& text)
    {
        namespace fs = std::filesystem;
        fs::create_directories(file.parent_path());
        const auto temporary = file.parent_path() / ("." + file.filename().string() + ".tmp");
        // On disk before the move, so a crash after it leaves the new file, not an empty one.
        bool ok = false;
        if(const int fd = ::open(temporary.c_str(), O_WRONLY | O_CREAT | O_TRUNC | O_CLOEXEC, 0644); fd >= 0)
        {
            ok = true;
            for(size_t at = 0; ok && at < text.size();)
            {
                const auto n = ::write(fd, text.data() + at, text.size() - at);
                if(n > 0) at += size_t(n);
                else ok = n < 0 && errno == EINTR;
            }
            ok = ok && ::fsync(fd) == 0;
            ok = ::close(fd) == 0 && ok;
        }
        std::error_code error;
        if(ok) fs::rename(temporary, file, error);
        if(!ok || error) { std::error_code ignored; fs::remove(temporary, ignored); throw std::runtime_error("cannot write " + file.string()); }
        // The folder too, so the rename itself survives a power cut (RFC 0037). Windows has no folder to flush: NTFS journals the rename.
#ifndef _WIN32
        if(const int fd = ::open(file.parent_path().c_str(), O_RDONLY | O_DIRECTORY | O_CLOEXEC); fd >= 0) { ::fsync(fd); ::close(fd); }
#endif
    }

    fs::path dataHome()
    {
        if(const char* home = std::getenv("OSCAIRN_DATA_HOME"); home && *home) return home;
#ifdef _WIN32
        // The roaming application data folder (RFC 0041), as the plugin host's asset store finds it.
        if(const wchar_t* data = _wgetenv(L"APPDATA"); data && *data) return fs::path(data) / "Oscairn";
        throw std::runtime_error("cannot find the user's application data folder (APPDATA) for the library");
#endif
        const char* user = std::getenv("HOME");
        if(!user || !*user) throw std::runtime_error("cannot find the user's home folder for the library");
#ifdef __APPLE__
        return fs::path(user) / "Library/Application Support/Oscairn";
#else
        if(const char* xdg = std::getenv("XDG_DATA_HOME"); xdg && *xdg) return fs::path(xdg) / "oscairn";
        return fs::path(user) / ".local/share/oscairn";
#endif
    }

    fs::path stagingFolder(const char* kind)
    {
        std::random_device random;
        return dataHome() / ("." + std::string(kind) + "-" + std::to_string(::getpid()) + "-" + std::to_string(random()) + std::to_string(random()));
    }

    void removeStaleStaging(const fs::path& home)
    {
        std::error_code error;
        const auto dayAgo = fs::file_time_type::clock::now() - std::chrono::hours(24);
        // And the package downloads (RFC 0050) nothing has been added to for 7 days.
        if(const auto added = fs::last_write_time(home / ".download", error); !error && added < dayAgo - std::chrono::hours(6 * 24)) fs::remove_all(home / ".download", error);
        for(const auto& entry : fs::directory_iterator(home, error))
        {
            const auto name = entry.path().filename().string();
            const size_t prefix = name.starts_with(".install-") ? 9 : name.starts_with(".export-") ? 8 : name.starts_with(".move-") ? 6 : 0;
            if(!prefix) continue;
            std::error_code unread;
            if(!fs::is_directory(entry.symlink_status(unread)) || unread) continue; // a real folder, never a link's target
            // stagingFolder's: its process's ID. Any other form (an older build's): only once over a day old.
            const auto dash = name.find('-', prefix);
            const auto digits = name.substr(prefix, dash == std::string::npos ? 0 : dash - prefix);
            bool stale = false;
            if(!digits.empty() && digits.size() <= 9 && digits.find_first_not_of("0123456789") == std::string::npos)
            {
                const auto pid = pid_t(std::stol(digits));
                stale = pid != ::getpid() && ::kill(pid, 0) != 0 && errno == ESRCH;
            }
            else
            {
                const auto written = entry.last_write_time(unread);
                stale = !unread && written < dayAgo;
            }
            if(stale) fs::remove_all(entry.path(), unread);
        }
    }

    bool timeKnown()
    {
        if(const char* state = std::getenv("OSCAIRN_TIME"); state && *state) return std::string_view(state) == "known";
        // shortcut: the floor is this code's date (2026-11-01 UTC), not the image's build time and the
        // time last saved; the supervisor gives both once built (RFC 0035 step 6).
        return std::chrono::system_clock::now() >= std::chrono::system_clock::from_time_t(1793491200);
    }

    bool validColor(const std::string& c)
    {
        return c.empty() || (c.size() == 7 && c[0] == '#' && std::all_of(c.begin() + 1, c.end(), [](char x) { return std::isxdigit(static_cast<unsigned char>(x)) != 0; }));
    }

    std::string contentHash(std::string_view document, const fs::path& nodes)
    {
        std::string summary(document);
        summary += '\n';
        std::vector<fs::path> files;
        std::error_code error;
        if(fs::is_directory(nodes, error))
            for(const auto& e : fs::recursive_directory_iterator(nodes, error)) if(e.is_regular_file()) files.push_back(e.path());
        std::sort(files.begin(), files.end());
        for(const auto& f : files) summary += fs::relative(f, nodes).generic_string() + ' ' + assets::sha256File(f) + '\n';
        return assets::sha256(summary);
    }

    namespace
    {
        // The opening brace of `,"info":{`, with any JSON whitespace between its parts: a package's documents may be indented.
        size_t infoBrace(const std::string& text)
        {
            constexpr auto space = " \t\r\n";
            for(auto key = text.find("\"info\""); key != std::string::npos; key = text.find("\"info\"", key + 1))
            {
                const auto before = key ? text.find_last_not_of(space, key - 1) : std::string::npos;
                const auto colon = text.find_first_not_of(space, key + 6);
                if(before == std::string::npos || text[before] != ',' || colon == std::string::npos || text[colon] != ':') continue;
                const auto brace = text.find_first_not_of(space, colon + 1);
                if(brace != std::string::npos && text[brace] == '{') return brace;
            }
            return std::string::npos;
        }

        // The top-level info object, by its key, from its opening brace to just past its matching
        // one, outside strings.
        std::pair<size_t, size_t> infoSpan(const std::string& text, const fs::path& file)
        {
            const auto from = infoBrace(text);
            if(from == std::string::npos) throw std::runtime_error("no info block in " + file.string());
            size_t at = from, depth = 0;
            bool quoted = false, escaped = false;
            for(; at < text.size(); ++at)
            {
                const char ch = text[at];
                if(quoted) { if(escaped) escaped = false; else if(ch == '\\') escaped = true; else if(ch == '"') quoted = false; continue; }
                if(ch == '"') quoted = true;
                else if(ch == '{') ++depth;
                else if(ch == '}' && --depth == 0) break;
            }
            if(at >= text.size()) throw std::runtime_error("an unfinished info block in " + file.string());
            return {from, at + 1};
        }
    }

    std::string contentHash(const fs::path& file)
    {
        return contentHashOf(slurp(file), file);
    }

    std::string contentHashOf(const std::string& text, const fs::path& file)
    {
        const auto [from, to] = infoSpan(text, file);
        return contentHash(text.substr(0, from) + text.substr(to), file.parent_path() / "nodes");
    }

    std::string managedContentHash(const fs::path& file)
    {
        const auto text = slurp(file);
        const auto [from, to] = infoSpan(text, file);
        std::string summary = text.substr(0, from) + text.substr(to);
        summary += '\n';
        std::vector<fs::path> files;
        std::error_code error;
        if(fs::is_directory(file.parent_path(), error))
            for(const auto& e : fs::recursive_directory_iterator(file.parent_path(), error))
                if(e.is_regular_file() && e.path() != file) files.push_back(e.path());
        std::sort(files.begin(), files.end());
        for(const auto& f : files) summary += f.lexically_relative(file.parent_path()).generic_string() + ' ' + assets::sha256File(f) + '\n';
        return assets::sha256(summary);
    }

    std::string infoJson(const Control::PerformanceInfo& info)
    {
        const auto& o = info.origin;
        return "{\"id\":" + detail::quote(info.id) + ",\"name\":" + detail::quote(info.name) + ",\"description\":" + detail::quote(info.description) + ",\"tags\":" + list(info.tags) +
               ",\"color\":" + detail::quote(info.color) + ",\"revision\":" + detail::quote(info.revision) + ",\"parent\":" + detail::quote(info.parent) + ",\"hash\":" + detail::quote(info.hash) +
               ",\"origin\":" + (o.library.empty() ? std::string("null") : "{\"library\":" + detail::quote(o.library) + ",\"item\":" + detail::quote(o.item) + ",\"hash\":" + detail::quote(o.hash) + '}') +
               (info.fits.empty() ? std::string() : ",\"fits\":" + info.fits) + '}';
    }

    void writeInfo(const fs::path& file, const Control::PerformanceInfo& info)
    {
        auto text = slurp(file);
        const auto [from, to] = infoSpan(text, file);
        writeAtomically(file, text.substr(0, from) + infoJson(info) + text.substr(to));
    }

    Control::PerformanceInfo readInfo(const fs::path& file, const std::string& format) { return readInfo(std::string_view(slurp(file)), format); }

    Control::PerformanceInfo readInfo(std::string_view document, const std::string& format, bool needId)
    {
        if(document.size() > maxFile) throw std::runtime_error("the document is too large");
        const auto doc = parse(std::string(document));
        V d = doc.get();
        if(!d || str(detail::member(d, "format")) != format) throw std::runtime_error("not a " + format);
        // The document version its type reads (RFC 0023), when it names one.
        const auto types = itemTypes();
        const auto type = std::find_if(types.begin(), types.end(), [&](const ItemType& t) { return t.format == format; });
        if(type == types.end()) throw std::runtime_error("no item type reads " + format);
        const V version = detail::member(d, "version");
        if(!version || version->type != json_type_number) throw std::runtime_error("unsupported version");
        const auto number = std::string(static_cast<const json_number_s*>(version->payload)->number, static_cast<const json_number_s*>(version->payload)->number_size);
        if(type->version && number != std::to_string(type->version)) throw std::runtime_error("unsupported version");
        uint32_t documentVersion = 0;
        const auto parsed = std::from_chars(number.data(), number.data() + number.size(), documentVersion);
        if(parsed.ec != std::errc{} || parsed.ptr != number.data() + number.size()) throw std::runtime_error("unsupported version");
        const V info = detail::member(d, "info");
        if(!info || info->type != json_type_object) throw std::runtime_error("no info block");
        Control::PerformanceInfo out;
        out.version = documentVersion;
        out.id = str(detail::member(info, "id")); out.name = str(detail::member(info, "name"));
        out.description = str(detail::member(info, "description")); out.tags = strings(detail::member(info, "tags"));
        out.color = str(detail::member(info, "color"));
        out.revision = str(detail::member(info, "revision")); out.parent = str(detail::member(info, "parent")); out.hash = str(detail::member(info, "hash"));
        if(const V o = detail::member(info, "origin"); !o || o->type != json_type_null)
            out.origin = {str(detail::member(o, "library")), str(detail::member(o, "item")), str(detail::member(o, "hash"))};
        if((needId && out.id.empty()) || out.id.size() > 64 || !validColor(out.color) || out.name.size() > 256 || out.description.size() > 4096 || out.tags.size() > maxTags ||
           std::any_of(out.tags.begin(), out.tags.end(), [](const std::string& t) { return t.empty() || t.size() > maxTag; }))
            throw std::runtime_error("invalid info");
        out.fits = fitsOf(info);
        if(format=="oscairn.performance" || format=="oscairn.sound") detail::checkDocumentDependencies(d);
        return out;
    }

    Control::PerformanceInfo readDormantInfo(const fs::path& file)
    {
        const auto document = slurp(file, maxFile);
        if(document.size() > maxFile) throw std::runtime_error("the document is too large");
        const auto doc = parse(document);
        V d = doc.get();
        if(!d || d->type != json_type_object) throw std::runtime_error("not a JSON object");
        const auto format = str(detail::member(d, "format"));
        if(format.empty() || format.size() > 128) throw std::runtime_error("missing format");
        const V version = detail::member(d, "version");
        if(!version || version->type != json_type_number) throw std::runtime_error("unsupported version");
        const auto number = std::string(static_cast<const json_number_s*>(version->payload)->number, static_cast<const json_number_s*>(version->payload)->number_size);
        uint32_t documentVersion = 0;
        const auto parsed = std::from_chars(number.data(), number.data() + number.size(), documentVersion);
        if(parsed.ec != std::errc{} || parsed.ptr != number.data() + number.size() || documentVersion == 0) throw std::runtime_error("unsupported version");
        const V info = detail::member(d, "info");
        if(!info || info->type != json_type_object) throw std::runtime_error("no info block");
        Control::PerformanceInfo out;
        out.version = documentVersion;
        out.id = str(detail::member(info, "id")); out.name = str(detail::member(info, "name"));
        out.description = str(detail::member(info, "description")); out.tags = strings(detail::member(info, "tags"));
        out.color = str(detail::member(info, "color"));
        out.revision = str(detail::member(info, "revision")); out.parent = str(detail::member(info, "parent")); out.hash = str(detail::member(info, "hash"));
        if(const V o = detail::member(info, "origin"); !o || o->type != json_type_null)
            out.origin = {str(detail::member(o, "library")), str(detail::member(o, "item")), str(detail::member(o, "hash"))};
        if(out.id.empty() || out.id.size() > 64 || !validColor(out.color) || out.name.size() > 256 || out.description.size() > 4096 || out.tags.size() > maxTags ||
           std::any_of(out.tags.begin(), out.tags.end(), [](const std::string& t) { return t.empty() || t.size() > maxTag; }))
            throw std::runtime_error("invalid info");
        out.fits = fitsOf(info);
        return out;
    }

    std::optional<fs::path> dormantDocument(const fs::path& folder, const std::string& expectedId)
    {
        std::error_code e;
        if(!fs::is_directory(folder, e)) return std::nullopt;
        std::vector<fs::path> candidates;
        for(const auto& entry : fs::directory_iterator(folder, e))
        {
            if(entry.is_symlink(e) || !entry.is_regular_file(e)) continue;
            const auto name = entry.path().filename().string();
            if(name.empty() || name.front() == '.' || entry.path().extension() != ".json") continue;
            candidates.push_back(entry.path());
        }
        std::sort(candidates.begin(), candidates.end());
        for(const auto& file : candidates)
        {
            try
            {
                const auto info = readDormantInfo(file);
                if(expectedId.empty() || info.id == expectedId) return file;
            }
            catch(const std::exception&) {}
        }
        return std::nullopt;
    }

    Library::Library(fs::path home)
    {
        if(home.empty()) home = dataHome();
        home_ = home; libraries_ = home / "Libraries"; cache_ = home / "library";
        removeStaleStaging(home);
        std::error_code error;
        readUser();
        fs::remove(cache_ / "index.json", error); // the index before step 5's
        // The item types packages installed here (RFC 0023 step 3), Types/<package ID>/<type ID>.json.
        // Package folders are never followed through a link, the Types folder included.
        std::error_code typesError;
        const bool typesReal = fs::is_directory(fs::symlink_status(home / "Types", typesError)) && !typesError;
        if(typesReal) for(const auto& owner : fs::directory_iterator(home / "Types", error))
        {
            std::error_code ownerError;
            if(ownerError || !fs::is_directory(fs::symlink_status(owner.path(), ownerError)) || ownerError) continue;
            for(const auto& file : fs::directory_iterator(owner.path(), error))
                try
                {
                    if(file.path().extension() != ".json" || file.path().filename().string().starts_with(".")) continue;
                    const auto type = readDeclaredType(slurpRegular(file.path(), 64 * 1024), owner.path().filename().string());
                    if(!itemType(type.id)) addItemType(type);
                }
                catch(const std::exception& e) { std::fprintf(stderr, "oscairn: the item type %s is not known: %s\n", file.path().string().c_str(), e.what()); }
        }
        // The Setlist app's own files from before setlists were library items (version 1), each
        // made a library setlist once, the file removed (docs/setlist-format.md).
        std::vector<fs::path> old;
        for(const auto& entry : fs::directory_iterator(home / "Setlists", error))
            if(entry.is_regular_file() && entry.path().extension() == ".json" && !entry.path().filename().string().starts_with(".")) old.push_back(entry.path());
        for(const auto& file : old)
            try
            {
                auto s = setlistFromVersion1(slurp(file, 1024 * 1024));
                s.info.id = randomId(); s.info.revision = randomId();
                writeSetlist(newFolder(s.info.name, "setlist"), s);
                fs::remove(file);
            }
            catch(const std::exception& e) { std::fprintf(stderr, "oscairn: the setlist %s was not converted: %s\n", file.string().c_str(), e.what()); }
        rescan(); forgetOrphans();
    }

    uint32_t Library::rescan()
    {
        // What was read before, by path, with the time its file had: the index's rows at the
        // first rescan (step 5), the items listed since at the next.
        std::unordered_map<std::string, std::pair<int64_t, Control::LibraryItem>> cached;
        if(!index_) { index_ = std::make_unique<Index>(cache_ / "index.sqlite"); cached = index_->load(); }
        else
            for(auto& item : allItems_)
                if(const auto m = index_->modified.find(item.path); m != index_->modified.end()) { auto path = item.path; cached.emplace(std::move(path), std::pair{m->second, std::move(item)}); }
        items_.clear();
        allItems_.clear();
        std::unordered_set<std::string> ids, seen; // IDs listed, paths found
        std::error_code error;
        // An item found: what was read before when its file has the same time, else read now and
        // kept in the index.
        auto found = [&](const std::string& path, int64_t modified, const std::string& kind, const std::string& library, const std::function<std::optional<Control::LibraryItem>()>& read) -> Control::LibraryItem* {
            seen.insert(path);
            std::optional<Control::LibraryItem> item;
            bool fresh = false;
            if(const auto c = cached.find(path); c != cached.end() && c->second.first == modified && c->second.second.kind == kind)
            {
                item = std::move(c->second.second);
                if(const auto t = itemType(kind); t && t->indexed())
                    try
                    {
                        item->readOnly = false; // reset in case a dormant item's declaring package arrived
                        const auto manifest = fs::path(item->path) / t->document;
                        const bool migrated = item->version == 0 || item->fits == "?";
                        if(migrated)
                        {
                            const auto info = readInfo(manifest, t->format);
                            item->version = info.version; item->fits = info.fits;
                        }
                        // A manifest timestamp does not cover auxiliary files in the item folder.
                        const auto hash = managedContentHash(manifest);
                        if(item->hash != hash) { item->hash = hash; fresh = true; }
                        if(migrated) fresh = true; // fill the fields a v1 row did not have, keeping its other metadata
                    }
                    catch(const std::exception&) { item.reset(); }
            }
            else { item = read(); fresh = true; }
            if(!item) return nullptr; // unreadable: it stays on disk
            item->library = library;
            const bool first = ids.insert(item->id).second;
            if(fresh) index_->put(*item, modified);
            allItems_.push_back(std::move(*item)); // the complete index, including duplicate IDs
            if(!first) return nullptr; // library.query keeps the first copy by ID
            items_.push_back(allItems_.back());
            return &items_.back();
        };
        // The user's own folders, then each installed library's, its items locked: one per type
        // the library indexes (RFC 0023).
        const auto all_types = itemTypes();
        std::vector<ItemType> types;
        for(const auto& t : all_types) if(t.indexed()) types.push_back(t);
        std::vector<std::tuple<fs::path, ItemType, std::string>> folders;
        for(const auto& t : types) folders.push_back({home_ / t.folder, t, ""});
        installed_.clear();
        installed_type_declarations_.clear();
        const auto type_hashes = typeManifestHashes(home_, all_types);
        // The installed libraries, the newest first: an item whose ID two installed libraries
        // hold (a Performance's, shared by a newer conversion of a library) is listed once, its
        // first copy before the folders in the scan, so this order's first is the newest
        // installed, and it wins. A user's own item was listed above and keeps its place.
        struct DormantEntry { std::string kind, id, name, path; };
        std::vector<std::tuple<fs::path, std::string, std::string, std::vector<DormantEntry>>> installedListed; // folder, its ID, its name, dormant items
        if(fs::is_directory(libraries_, error))
            for(const auto& entry : fs::directory_iterator(libraries_, error))
            {
                std::error_code entryError;
                if(!fs::is_directory(entry.symlink_status(entryError)) || entryError || entry.path().filename().string().starts_with(".")) continue;
                try
                {
                    const auto doc = parse(slurpRegular(entry.path() / "library.json", maxManifestBytes));
                    const auto id = str(detail::member(doc.get(), "id")), name = str(detail::member(doc.get(), "name"));
                    if(id != entry.path().filename().string()) continue; // not where it was installed
                    std::vector<DormantEntry> dormant;
                    if(const V list = detail::member(doc.get(), "items"); list && list->type == json_type_array)
                        for(auto* e = static_cast<const json_array_s*>(list->payload)->start; e; e = e->next)
                        {
                            const auto kind = str(detail::member(e->value, "kind"));
                            const auto itemId = str(detail::member(e->value, "id"));
                            const auto itemName = str(detail::member(e->value, "name"));
                            const auto rel = str(detail::member(e->value, "path"));
                            if(!kind.empty() && !itemId.empty() && !rel.empty() && !itemType(kind))
                                dormant.push_back({kind, itemId, itemName, rel});
                        }
                    recordTypeDeclarations(doc.get(), id, all_types, type_hashes, installed_type_declarations_);
                    installedListed.emplace_back(entry.path(), id, name, std::move(dormant));
                }
                catch(const std::exception&) {} // a damaged library: install it again
            }
        std::sort(installedListed.begin(), installedListed.end(), [](const auto& a, const auto& b) {
            std::error_code ea, eb;
            return fs::last_write_time(std::get<0>(a), ea) > fs::last_write_time(std::get<0>(b), eb); });
        for(const auto& [folder, id, name, dormant] : installedListed)
        {
            installed_.push_back({id, name, 0});
            for(const auto& t : types) folders.push_back({folder / t.folder, t, id});
        }
        for(const auto& [folder, type, library] : folders)
        if(fs::is_directory(folder, error))
            for(const auto& entry : fs::directory_iterator(folder, error))
            {
                const auto manifest = entry.path() / type.document;
                // Hidden folders are a save in progress or one left by a crash.
                if(!entry.is_directory() || entry.path().filename().string().starts_with(".") || !fs::is_regular_file(manifest, error)) continue;
                const auto path = entry.path().string();
                auto* item = found(path, stamp(manifest), type.kind(), library, [&]() -> std::optional<Control::LibraryItem> {
                    try
                    {
                        const auto info = readInfo(manifest, type.format);
                        Control::LibraryItem item;
                        item.kind = type.kind(); item.id = info.id; item.name = info.name; item.description = info.description; item.tags = info.tags; item.color = info.color; item.revision = info.revision; item.path = path;
                        item.version = info.version; item.fits = info.fits;
                        item.hash = managedContentHash(manifest);
                        item.origin = info.origin;
                        return item;
                    }
                    catch(const std::exception&) { return std::nullopt; } // not one the library can show; it stays on disk
                });
                if(!item) continue;
                for(auto& l : installed_) if(l.id == library) ++l.items;
            }
        // RFC 0052: dormant items in installed libraries whose type is not installed yet.
        // Listed read-only so the user sees what the package brought; activate with no reinstall when the type arrives.
        for(const auto& [folder, library, libName, dormant] : installedListed)
        {
            (void)libName;
            for(const auto& d : dormant)
            {
                // Items/<kind>/<name> (#775): one folder, never one that climbs out.
                const auto prefix = "Items/" + d.kind + "/";
                if(d.kind.front() == '.' || d.kind.find_first_of("/\\") != std::string::npos || !d.path.starts_with(prefix)) continue;
                const auto leaf = d.path.substr(prefix.size());
                if(leaf.empty() || leaf.front() == '.' || leaf.find_first_of("/\\") != std::string::npos) continue;
                const auto itemFolder = folder / d.path;
                const auto manifest = dormantDocument(itemFolder, d.id);
                if(!manifest) continue;
                const auto path = itemFolder.string();
                auto* item = found(path, stamp(*manifest), d.kind, library, [&]() -> std::optional<Control::LibraryItem> {
                    try
                    {
                        const auto info = readDormantInfo(*manifest);
                        Control::LibraryItem item;
                        item.kind = d.kind; item.id = info.id; item.name = info.name.empty() ? d.name : info.name;
                        item.description = info.description; item.tags = info.tags; item.color = info.color;
                        item.revision = info.revision; item.path = path; item.version = info.version; item.fits = info.fits;
                        item.hash = managedContentHash(*manifest); item.origin = info.origin; item.readOnly = true;
                        return item;
                    }
                    catch(const std::exception&) { return std::nullopt; }
                });
                if(!item) continue;
                item->readOnly = true;
                for(auto& l : installed_) if(l.id == library) ++l.items;
            }
        }
        // RFC 0023 step 3 & RFC 0052: a type whose package is not installed here, or a dormant item
        // whose type is not known yet, is listed read-only.
        const auto all = itemTypes();
        auto orphan = [&](const ItemType& t) { return !t.owner.empty() && !installedOwns(t); };
        for(auto& item : allItems_)
        {
            const auto t = std::find_if(all.begin(), all.end(), [&](const ItemType& x) { return x.kind() == item.kind; });
            if(t == all.end() || orphan(*t)) item.readOnly = true;
        }
        for(auto& item : items_)
        {
            const auto t = std::find_if(all.begin(), all.end(), [&](const ItemType& x) { return x.kind() == item.kind; });
            if(t == all.end() || orphan(*t)) item.readOnly = true;
        }
        // Items in place: files of the in-place types in the folders the user chose, by name and
        // identity, never moved or changed. A payload identity is the extractor's (step 4); with
        // none, or none that answers, the path's.
        size_t walked = 0;
        const auto helper = placementPolicy().scan;
        for(const auto& type : all)
        {
            if(!type.inPlace()) continue;
            for(const auto& root : folders_)
            {
                std::error_code walk;
                for(auto it = fs::recursive_directory_iterator(root, fs::directory_options::skip_permission_denied, walk); !walk && it != fs::recursive_directory_iterator(); it.increment(walk))
                {
                    if(++walked > maxInPlace) break;
                    const auto name = it->path().filename().string();
                    if(name.starts_with(".")) { if(it->is_directory(walk)) it.disable_recursion_pending(); continue; }
                    if(it->is_symlink(walk) || !it->is_regular_file(walk)) continue;
                    if(std::find(type.extensions.begin(), type.extensions.end(), lower(it->path().extension().string())) == type.extensions.end()) continue;
                    const auto path = it->path().string();
                    const auto modified = stamp(it->path());
                    auto* item = found(path, modified, type.kind(), "", [&]() -> std::optional<Control::LibraryItem> {
                        Control::LibraryItem item;
                        item.kind = type.kind(); item.name = it->path().stem().string(); item.path = path;
                        if(!type.extractor.empty() && !helper.empty())
                        {
                            // Its extractor reads it off this thread (step 4); it is listed once that answers.
                            if(!extraction_) extraction_ = std::make_unique<Extraction>(helper);
                            auto done = extraction_->take(path, modified);
                            if(!done) { extraction_->add({path, modified, type}); return std::nullopt; }
                            item.id = done->id; item.fields = std::move(done->fields);
                        }
                        else try { item.id = type.identity == "content" ? assets::sha256File(it->path()) : assets::sha256(path); } catch(const std::exception&) { return std::nullopt; }
                        return item;
                    });
                    if(item) item->inPlace = item->readOnly = true;
                }
            }
        }
        // Rows of files gone, or no longer listed, leave the index.
        index_->keep(seen);
        // Favorites and recents of items that went stay in the user file, for when they return.
        publish();
        return uint32_t(items_.size());
    }

    void Library::publishTo(const std::shared_ptr<ItemListing>& listing)
    {
        listing_ = listing;
        publish();
    }

    void Library::publish() const
    {
        if(const auto listing = listing_.lock())
        {
            auto all = std::make_shared<const std::vector<Control::LibraryItem>>(allItems_);
            std::lock_guard held(listing->lock);
            listing->listed = std::move(all);
        }
    }

    std::shared_ptr<const std::vector<Control::LibraryItem>> listedItems(const std::shared_ptr<ItemListing>& listing)
    {
        { std::lock_guard held(listing->lock); if(listing->listed) return listing->listed; }
        auto library = std::make_unique<Library>(); // not under the lock: its rescan publishes
        library->publishTo(listing);
        std::lock_guard held(listing->lock);
        if(!listing->opened) listing->opened = std::move(library);
        return listing->listed;
    }

    Control::LibraryResult Library::query(const Control::LibraryQuery& q) const
    {
        Control::LibraryResult result;
        const auto text = lower(q.text);
        std::vector<std::string> kinds; // the types asked for, by kind (RFC 0023)
        for(const auto& t : q.types) kinds.push_back(itemType(t) ? itemType(t)->kind() : t);
        const std::unordered_set<std::string> favorites(favorites_.begin(), favorites_.end());
        std::unordered_map<std::string, uint32_t> recent;
        for(size_t i = 0; i < recent_.size(); ++i) recent.emplace(recent_[i], uint32_t(i) + 1);
        const auto source = q.source == "mine" ? std::string() : q.source;
        // Matches by reference, with what they are sorted by; only those returned are copied (step 5).
        struct Match { const Control::LibraryItem* item; uint32_t recent; std::string key; };
        std::vector<Match> found;
        std::string hay;
        for(const auto& item : items_)
        {
            const auto r = recent.find(item.id);
            const uint32_t rank = r == recent.end() ? 0 : r->second;
            // Every chosen tag (AND), the text in its name, tags or description, and the toggles.
            if(!std::all_of(q.tags.begin(), q.tags.end(), [&](const std::string& t) { return std::find(item.tags.begin(), item.tags.end(), t) != item.tags.end(); })) continue;
            if(q.favorites && !favorites.count(item.id)) continue;
            if(!q.kind.empty() && item.kind != q.kind) continue;
            if(!kinds.empty() && std::find(kinds.begin(), kinds.end(), item.kind) == kinds.end()) continue;
            if(!q.id.empty() && item.id != q.id) continue;
            if(!q.source.empty() && item.library != source) continue;
            if(q.recent && !rank) continue;
            if(q.maxVersion && item.version > q.maxVersion) continue;
            if(q.fits && !fitsKeep(item.fits, q.fits->first, q.fits->second)) continue;
            if(!text.empty())
            {
                hay = lower(item.name + ' ' + item.description);
                for(const auto& t : item.tags) hay += ' ' + lower(t);
                if(hay.find(text) == std::string::npos) continue;
            }
            found.push_back({&item, rank, {}});
        }
        std::map<std::string, uint32_t> counts;
        for(const auto& m : found) for(const auto& t : m.item->tags) if(std::find(hiddenTags_.begin(), hiddenTags_.end(), t) == hiddenTags_.end()) ++counts[t];
        result.tags.assign(counts.begin(), counts.end());
        result.tagColors.assign(tagColors_.begin(), tagColors_.end());
        result.hiddenTags = hiddenTags_;
        result.total = uint32_t(found.size());
        // Recent first when asked for, else by name.
        if(!q.recent) for(auto& m : found) m.key = lower(m.item->name);
        const auto end = found.begin() + std::min<size_t>(q.limit, found.size());
        std::partial_sort(found.begin(), end, found.end(), [&](const Match& a, const Match& b) { return q.recent ? a.recent < b.recent : a.key < b.key; });
        for(auto m = found.begin(); m != end; ++m)
        {
            auto& item = result.items.emplace_back(*m->item);
            item.favorite = favorites.count(item.id) > 0;
            item.recent = m->recent;
        }
        return result;
    }

    bool itemFits(const std::string& fits, const std::string& field, int64_t value) { return fitsKeep(fits, field, value); }

    std::vector<Control::InstalledLibrary> Library::installed() const { return installed_; }

    bool Library::installedOwns(const ItemType& t) const
    {
        if(t.owner.empty()) return false;
        return std::any_of(installed_.begin(), installed_.end(), [&](const auto& l) {
            if(l.id == t.owner) return true;
            const auto part = dottedPart(l.id, t.owner);
            if(!part) return false;
            // import-release.py's required init part is <package>.init, even with minimal library.json.
            if(*part == "init") return true;
            const auto declarations = installed_type_declarations_.find(l.id);
            return declarations != installed_type_declarations_.end() && declarations->second.count(t.id) != 0;
        });
    }

    const Control::LibraryItem* Library::find(const std::string& id) const
    {
        const auto it = std::find_if(items_.begin(), items_.end(), [&](const auto& i) { return i.id == id; });
        return it == items_.end() ? nullptr : &*it;
    }

    void Library::setFavorite(const std::string& id, bool favorite)
    {
        if(!find(id)) throw std::invalid_argument("no such library item");
        std::erase(favorites_, id);
        if(favorite) favorites_.push_back(id);
        writeUser();
    }

    void Library::setTag(const std::string& tag, bool hidden, const std::string& color)
    {
        if(tag.empty() || tag.size() > maxTag || tag.find('\0') != std::string::npos) throw std::invalid_argument("invalid tag");
        if(!validColor(color)) throw std::invalid_argument("a tag's color is #rrggbb, or empty for none");
        std::erase(hiddenTags_, tag);
        if(hidden) hiddenTags_.push_back(tag);
        if(color.empty()) tagColors_.erase(tag); else tagColors_[tag] = color;
        writeUser();
    }

    void Library::used(const std::string& id)
    {
        std::erase(recent_, id);
        recent_.insert(recent_.begin(), id);
        if(recent_.size() > maxRecent) recent_.resize(maxRecent);
        writeUser();
    }

    fs::path Library::newFolder(const std::string& name, const std::string& kind) const
    {
        std::string safe;
        for(const char c : name) safe += (std::isalnum(static_cast<unsigned char>(c)) || c == ' ' || c == '-' || c == '_') ? c : '_';
        // The document keeps the full name; the folder's is cut (all ASCII now) so a path stays within Windows' MAX_PATH.
        safe.resize(std::min<size_t>(safe.size(), 64));
        while(!safe.empty() && safe.back() == ' ') safe.pop_back();
        const auto type = itemType(kind);
        if(!type || !type->indexed()) throw std::invalid_argument("no item type " + kind + " keeps folders in the library");
        if(safe.empty()) safe = type->name;
        const auto root = home_ / type->folder;
        const auto& extension = type->suffix;
        auto folder = root / (safe + extension);
        // A dangling link counts as taken: an install's cleanup would remove it.
        for(int n = 2; fs::exists(fs::symlink_status(folder)); ++n) folder = root / (safe + " " + std::to_string(n) + extension);
        return folder;
    }

    void Library::readUser()
    {
        try
        {
            const auto doc = parse(slurp(cache_ / "user.json"));
            favorites_ = strings(detail::member(doc.get(), "favorites"));
            recent_ = strings(detail::member(doc.get(), "recent"));
            hiddenTags_ = strings(detail::member(doc.get(), "hiddenTags"));
            tagColors_.clear();
            if(V colors = detail::member(doc.get(), "tagColors"); colors && colors->type == json_type_object)
                for(auto* e = static_cast<const json_object_s*>(colors->payload)->start; e; e = e->next)
                {
                    const std::string tag(e->name->string, e->name->string_size), color = str(e->value);
                    if(validColor(color) && !color.empty()) tagColors_[tag] = color;
                }
            folders_.clear();
            if(V folders = detail::member(doc.get(), "folders")) folders_ = strings(folders); // absent in files written before step 3
        }
        catch(const std::exception&) { favorites_.clear(); recent_.clear(); hiddenTags_.clear(); tagColors_.clear(); folders_.clear(); } // none yet
    }

    void Library::writeUser() const
    {
        std::string colors;
        for(const auto& [tag, color] : tagColors_) colors += std::string(colors.empty() ? "" : ",") + detail::quote(tag) + ":" + detail::quote(color);
        writeAtomically(cache_ / "user.json", "{\"favorites\":" + list(favorites_) + ",\"recent\":" + list(recent_) + ",\"hiddenTags\":" + list(hiddenTags_) +
                                              ",\"tagColors\":{" + colors + "},\"folders\":" + list(folders_) + "}\n");
    }

    void Library::installType(const ItemType& type, const std::string& manifest)
    {
        writeAtomically(home_ / "Types" / type.owner / (type.id + ".json"), manifest);
        removeItemType(type.id); // a new version of it from the same package
        addItemType(type);
    }

    void Library::forgetOrphans()
    {
        // Not at every rescan: an install rescans after placing its types and before its items.
        // A handler's items are in its store, not the index: the asset store's samples/ or
        // waveforms/ (oscairn/samples.h), held while anything but its lock is there.
        auto stored = [&](const ItemType& t) {
            std::error_code e;
            if(!t.handler.empty())
                for(const auto& f : fs::directory_iterator(home_ / "assets" / (t.handler + "s"), e)) if(!f.path().filename().string().starts_with(".")) return true;
            return false;
        };
        for(const auto& t : itemTypes())
            if(!t.owner.empty() && !installedOwns(t) &&
               std::none_of(allItems_.begin(), allItems_.end(), [&](const auto& i) { return i.kind == t.kind(); }) && !stored(t))
            {
                std::error_code ignored;
                fs::remove(home_ / "Types" / t.owner / (t.id + ".json"), ignored);
                fs::remove(home_ / "Types" / t.owner, ignored); // when empty
                removeItemType(t.id);
            }
    }

    void Library::addFolder(const std::string& folder)
    {
        std::error_code error;
        const auto path = fs::canonical(folder, error);
        if(error || !fs::is_directory(path, error)) throw std::invalid_argument("not a folder: " + folder);
        if(std::find(folders_.begin(), folders_.end(), path.string()) != folders_.end()) return;
        folders_.push_back(path.string());
        writeUser();
        rescan();
    }

    void Library::removeFolder(const std::string& folder)
    {
        if(!std::erase(folders_, folder)) throw std::invalid_argument("not a folder the library indexes: " + folder);
        writeUser();
        rescan();
    }
}
