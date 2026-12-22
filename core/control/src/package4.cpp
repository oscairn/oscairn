// SPDX-License-Identifier: AGPL-3.0-or-later
// Package format 4 (RFC 0050) for the installer: the Rust reader (core/package/rust) checks the
// manifest, the listings and every blob and stages the parts, through one C call into the engine's
// Rust library (engine/rust/src/package.rs); here its answers are read, and a library part's items
// are checked as readPackage checks an archive's (the item types' own checks are not in the Rust
// reader yet, #541).
#include "oscairn/package.h"
#include "oscairn/item_types.h"
#include "oscairn/library.h"
#include "oscairn/setlist.h"
#include "JsonInput.h"
#include "sheredom/json.h"
#include "miniz/miniz.h"
#include <algorithm>
#include <cctype>
#include <cstdlib>
#include <fstream>
#include <functional>
#include <memory>
#include <set>
#include <stdexcept>

extern "C" char* rust_package_call(const char* request);
extern "C" void rust_package_free(char* answer);

namespace oscairn
{
    namespace
    {
        namespace fs = std::filesystem;
        using V = const json_value_s*;
        using Doc = std::unique_ptr<json_value_s, decltype(&std::free)>;
        [[noreturn]] void bad(const std::string& why) { throw std::runtime_error("not a usable Oscairn package: " + why); }
        std::string text(V v)
        {
            if(!v || v->type != json_type_string) return {};
            const auto* s = static_cast<const json_string_s*>(v->payload);
            return {s->string, s->string_size};
        }
        double number(V v) { return v && v->type == json_type_number ? std::strtod(std::string(static_cast<const json_number_s*>(v->payload)->number, static_cast<const json_number_s*>(v->payload)->number_size).c_str(), nullptr) : 0; }
        template<class F> void each(V list, F f) { if(list && list->type == json_type_array) for(auto* e = static_cast<const json_array_s*>(list->payload)->start; e; e = e->next) f(e->value); }
        Doc parse(const std::string& s) { return Doc{json_parse(s.data(), s.size()), &std::free}; }
        std::string quoted(const std::vector<std::string>& list) { std::string out; for(const auto& s : list) out += (out.empty() ? "" : ",") + detail::quote(s); return "[" + out + "]"; }
        std::string paths(const std::vector<fs::path>& list) { std::string out; for(const auto& p : list) out += (out.empty() ? "" : ",") + detail::quote(p.string()); return "[" + out + "]"; }

        // One call into the reader: its answer, or its refusal thrown. notContainer: set when the
        // file is no format 4 container at all, and then nothing is thrown.
        Doc call(const std::string& request, bool* notContainer = nullptr)
        {
            char* raw = rust_package_call(request.c_str());
            if(!raw) bad("the package reader gave no answer");
            const std::string answer(raw);
            rust_package_free(raw);
            auto doc = parse(answer);
            if(!doc) bad("the package reader's answer is not JSON");
            if(const V error = detail::member(doc.get(), "error"))
            {
                if(const V n = detail::member(doc.get(), "notContainer"); notContainer && n && n->type == json_type_true) { *notContainer = true; return Doc{nullptr, &std::free}; }
                const auto why = text(error);
                throw std::runtime_error(why.rfind("not a usable", 0) == 0 ? why : "not a usable Oscairn package: " + why);
            }
            return doc;
        }
        std::string heldJson(const std::vector<HeldPart>& list)
        {
            std::string out;
            for(const auto& h : list)
                out += (out.empty() ? "" : ",") + std::string("{\"kind\":") + detail::quote(h.kind) + ",\"id\":" + detail::quote(h.id) +
                       ",\"version\":" + detail::quote(h.version) + ",\"platform\":" + detail::quote(h.platform) + ",\"listing\":" + detail::quote(h.listing) + '}';
            return "[" + out + "]";
        }
        std::string request(const char* op, const PackageSource& s, const std::string& device, const std::vector<std::string>& optional, const std::vector<HeldPart>& skip)
        {
            return "{\"op\":\"" + std::string(op) + "\",\"container\":" + detail::quote(s.container.string()) + ",\"stores\":" + paths(s.stores) + ",\"trees\":" + paths(s.trees) +
                   ",\"platform\":" + detail::quote(device) + ",\"optional\":" + quoted(optional) + ",\"skip\":" + heldJson(skip);
        }
        std::vector<signing::Signature> signaturesOf(V list)
        {
            std::vector<signing::Signature> out;
            each(list, [&](V s) { out.push_back({text(detail::member(s, "key")), text(detail::member(s, "signature"))}); });
            return out;
        }
        // The manifest, which the reader has checked by every rule: read as it is.
        Package4 manifestOf(V answer)
        {
            Package4 p;
            const auto doc = parse(text(detail::member(answer, "manifest")));
            const V d = doc.get();
            p.id = text(detail::member(d, "id")); p.name = text(detail::member(d, "name")); p.release = text(detail::member(d, "release"));
            p.license = text(detail::member(d, "license"));
            if(const V source = detail::member(d, "source")) { p.sourceUrl = text(detail::member(source, "url")); p.sourceRevision = text(detail::member(source, "revision")); }
            each(detail::member(detail::member(d, "dependencies"), "packages"), [&](V e) { p.dependencies.push_back({text(detail::member(e, "id")), text(detail::member(e, "version"))}); });
            if(const V mf = detail::member(d, "modelsFor"); mf && mf->type != json_type_null)
            {
                if(mf->type == json_type_string) p.modelsFor = Package::Dependency{text(mf), {}};
                else if(mf->type == json_type_object) p.modelsFor = Package::Dependency{text(detail::member(mf, "id")), text(detail::member(mf, "version"))};
            }
            each(detail::member(d, "plugins"), [&](V e) {
                Package4::Plugin plugin{text(detail::member(e, "format")), text(detail::member(e, "id")), text(detail::member(e, "version")), text(detail::member(e, "name")),
                                        text(detail::member(e, "opensStateFrom")), text(detail::member(e, "soundChanges")), {}};
                each(detail::member(e, "assets"), [&](V a) { plugin.assets.push_back({text(detail::member(a, "id")), text(detail::member(a, "version"))}); });
                p.plugins.push_back(std::move(plugin));
            });
            each(detail::member(d, "parts"), [&](V e) {
                Package4::Part part;
                part.kind = text(detail::member(e, "kind")); part.optional = text(detail::member(e, "role")) == "optional";
                part.listing = text(detail::member(detail::member(e, "listing"), "sha256")); part.listingSize = uint64_t(number(detail::member(detail::member(e, "listing"), "size")));
                part.installed = uint64_t(number(detail::member(e, "installed")));
                part.platform = text(detail::member(e, "platform")); part.id = text(detail::member(e, "id")); part.version = text(detail::member(e, "version"));
                part.name = text(detail::member(e, "name")); part.license = text(detail::member(e, "license"));
                if(const V source = detail::member(e, "source")) { part.sourceUrl = text(detail::member(source, "url")); part.sourceRevision = text(detail::member(source, "revision")); }
                part.signatures = signaturesOf(detail::member(e, "signatures"));
                each(detail::member(e, "builds"), [&](V b) {
                    const V estimate = detail::member(b, "estimate");
                    part.builds.push_back({text(detail::member(b, "format")), text(detail::member(b, "id")), text(detail::member(b, "version")), text(detail::member(b, "path")), text(detail::member(b, "sha256")),
                                           signaturesOf(detail::member(b, "signatures")), number(detail::member(estimate, "cpu")), uint64_t(number(detail::member(estimate, "memory")))});
                });
                each(detail::member(e, "items"), [&](V i) {
                    part.items.push_back({text(detail::member(i, "kind")), text(detail::member(i, "id")), text(detail::member(i, "name")), text(detail::member(i, "path")), signaturesOf(detail::member(i, "signatures"))});
                });
                p.parts.push_back(std::move(part));
            });
            p.manifestSha256 = text(detail::member(answer, "sha256"));
            if(const V s = detail::member(answer, "signature"); s && s->type == json_type_object) p.signature = {text(detail::member(s, "key")), text(detail::member(s, "signature"))};
            return p;
        }
        bool plainId(std::string_view id)
        {
            return !id.empty() && id.size() <= 64 && std::isalnum(static_cast<unsigned char>(id.front())) && id.back() != '.' &&
                   std::all_of(id.begin(), id.end(), [](char c) { return std::isalnum(static_cast<unsigned char>(c)) || c == '.' || c == '-' || c == '_'; });
        }
        bool reservedName(std::string_view component)
        {
            const auto dot = component.find('.');
            std::string stem(component.substr(0, dot));
            for(auto& c : stem) c = char(std::toupper(static_cast<unsigned char>(c)));
            if(stem == "CON" || stem == "PRN" || stem == "AUX" || stem == "NUL") return true;
            return stem.size() == 4 && (stem.rfind("COM", 0) == 0 || stem.rfind("LPT", 0) == 0) && stem[3] >= '1' && stem[3] <= '9';
        }
        constexpr size_t maxItemsPerPart = 65536;
        constexpr size_t maxDormantPathDepth = 8;
        constexpr size_t maxDormantItemFiles = 1024;
        constexpr uint64_t maxDormantFileBytes = 64ull << 20;
    }

    std::optional<Package4> openPackage4(const fs::path& container)
    {
        // Every package of this format holds blobs (each part's listing is one); an archive without blobs/ is version 3's.
        std::error_code e;
        if(fs::is_regular_file(container, e))
        {
            mz_zip_archive z{};
            if(!mz_zip_reader_init_file(&z, container.string().c_str(), 0)) return std::nullopt; // not a zip: the version 3 reader says why
            bool blobs = false;
            for(mz_uint i = 0; i < mz_zip_reader_get_num_files(&z) && !blobs; ++i)
            {
                char name[16] = "";
                mz_zip_reader_get_filename(&z, i, name, sizeof name);
                blobs = std::string_view(name).starts_with("blobs/");
            }
            mz_zip_reader_end(&z);
            if(!blobs) return std::nullopt;
        }
        else if(!fs::is_directory(container / "blobs", e)) return std::nullopt;
        bool notContainer = false;
        const auto doc = call("{\"op\":\"open\",\"container\":" + detail::quote(container.string()) + '}', &notContainer);
        if(notContainer) return std::nullopt;
        auto p = manifestOf(doc.get());
        size_t n = 0; // a part not here is marked by a root it never has: "-"
        each(detail::member(doc.get(), "here"), [&](V h) { if(n < p.parts.size() && h->type == json_type_false) p.parts[n].root = "-"; ++n; });
        return p;
    }

    std::vector<std::pair<std::string, uint64_t>> missingBlobs(const PackageSource& source, const std::string& device, const std::vector<std::string>& optional, const std::vector<HeldPart>& skip)
    {
        const auto doc = call(request("missing", source, device, optional, skip) + '}');
        std::vector<std::pair<std::string, uint64_t>> out;
        each(detail::member(doc.get(), "blobs"), [&](V b) { out.push_back({text(detail::member(b, "sha256")), uint64_t(number(detail::member(b, "size")))}); });
        return out;
    }

    Package4 readPackage4(const PackageSource& source, const fs::path& into, const std::string& device, const std::vector<std::string>& optional, const fs::path& keep, const std::vector<HeldPart>& skip)
    {
        if(into.has_parent_path()) fs::create_directories(into.parent_path());
        const auto doc = call(request("read", source, device, optional, skip) + ",\"into\":" + detail::quote(into.string()) + (keep.empty() ? std::string() : ",\"keep\":" + detail::quote(keep.string())) + '}');
        auto p = manifestOf(doc.get());
        size_t n = 0;
        each(detail::member(doc.get(), "parts"), [&](V e) {
            if(n >= p.parts.size()) bad("the reader's answer does not match the manifest");
            auto& part = p.parts[n++];
            if(e->type != json_type_object) return;
            part.root = text(detail::member(e, "root"));
            each(detail::member(e, "files"), [&](V f) {
                const auto* pair = f->type == json_type_array ? static_cast<const json_array_s*>(f->payload) : nullptr;
                if(pair && pair->length == 2) part.files.push_back({text(pair->start->value), text(pair->start->next->value)});
            });
        });
        return p;
    }

    Package libraryPart(const Package4& p4, const Package4::Part& part)
    {
        Package p;
        p.id = part.id; p.name = part.name; p.kind = "library"; p.items = part.items;
        p.license = p4.license; p.sourceUrl = p4.sourceUrl; p.sourceRevision = p4.sourceRevision;
        p.signature = p4.signature; p.manifestSha256 = p4.manifestSha256;
        auto lower = [](std::string s) { for(auto& c : s) c = char(std::tolower(static_cast<unsigned char>(c))); return s; };
        // Item types it declares (RFC 0023 step 3), each Types/<package ID>/<file>.json, the first package to declare one keeping it.
        for(const auto& [path, sha] : part.files)
        {
            if(path.rfind("Types/", 0) != 0) continue;
            const auto owner = path.substr(6, path.find('/', 6) == std::string::npos ? std::string::npos : path.find('/', 6) - 6);
            if(std::count(path.begin(), path.end(), '/') != 2 || !plainId(owner) || !path.ends_with(".json") || fs::file_size(part.root / path) > 64 * 1024)
                bad("an item type that is not Types/<package ID>/<file>.json: " + path);
            std::ifstream in(part.root / path, std::ios::binary);
            const std::string bytes((std::istreambuf_iterator<char>(in)), std::istreambuf_iterator<char>());
            ItemType t;
            try { t = readDeclaredType(bytes, owner); } catch(const std::invalid_argument& x) { bad(x.what()); }
            if(std::any_of(p.types.begin(), p.types.end(), [&](const ItemType& d) { return d.id == t.id || lower(d.folder) == lower(t.folder); })) bad("two item types with one ID or folder: " + t.id);
            for(const auto& known : itemTypes())
                if((known.id == t.id && known.owner != owner) || (known.id != t.id && lower(known.folder) == lower(t.folder)))
                    bad("the item type " + t.id + " is another package's here, or takes another type's folder (" + known.id + ")");
            p.types.push_back(t);
        }
        auto typeOf = [&](const std::string& kind) -> std::optional<ItemType> {
            for(const auto& t : p.types) if(t.kind() == kind) return t;
            return itemType(kind);
        };
        if(p.items.size() > maxItemsPerPart) bad("a library part lists more than 65,536 items");
        // Every file in a folder of a type this device knows or the part declares, Types/ or Assets/ (an export's loose samples);
        // a handler's folder holds <id><extension> files only, kept in the listing's order.
        // RFC 0052: items of a type not installed yet (dormant) are accepted in their declared item
        // folders under strict path, depth, file-count and per-file size limits.
        std::map<std::string, std::string> kept;
        std::set<std::string> folders{"Types", "Assets"};
        for(const auto& list : {itemTypes(), p.types})
            for(const auto& t : list) { folders.insert(t.folder); if(!t.handler.empty()) kept[t.folder] = t.extensions.at(0); }
        std::map<std::string, std::string> dormantKindFolder, dormantFolderKind; // 1-to-1 mapping for unknown kinds
        std::set<std::string> dormantPaths; // <TypeFolder>/<ItemName> or Items/<TypeId>/<ItemName> prefixes of declared dormant items
        for(const auto& item : p.items)
        {
            if(typeOf(item.kind)) continue;
            std::string folderKey, leaf;
            if(item.path.rfind("Items/", 0) == 0)
            {
                const auto rest = item.path.substr(6);
                const auto slash = rest.find('/');
                if(slash == std::string::npos || slash == 0 || slash + 1 >= rest.size() || rest.find('/', slash + 1) != std::string::npos)
                    bad("an item's path is wrong: " + item.path);
                const auto kindDir = rest.substr(0, slash);
                leaf = rest.substr(slash + 1);
                if(kindDir != item.kind || reservedName(leaf))
                    bad("an item's path is wrong: " + item.path);
                folderKey = "Items/" + kindDir;
            }
            else
            {
                const auto slash = item.path.find('/');
                if(slash == std::string::npos || slash == 0 || slash + 1 >= item.path.size() || item.path.find('/', slash + 1) != std::string::npos)
                    bad("an item's path is wrong: " + item.path);
                const auto top = item.path.substr(0, slash);
                leaf = item.path.substr(slash + 1);
                if(top == "Items" || reservedName(top) || reservedName(leaf))
                    bad("an item's folder is reserved or belongs to another type: " + item.path);
                folderKey = top;
            }
            if(folders.count(folderKey))
                bad("an item's folder is reserved or belongs to another type: " + item.path);
            const auto folderLower = lower(folderKey);
            if(dormantKindFolder.count(item.kind) && dormantKindFolder[item.kind] != folderLower)
                bad("items of one unknown type in two folders: " + item.path);
            if(dormantFolderKind.count(folderLower) && dormantFolderKind[folderLower] != item.kind)
                bad("two unknown item types in one folder: " + item.path);
            dormantKindFolder[item.kind] = folderLower;
            dormantFolderKind[folderLower] = item.kind;
            dormantPaths.insert(item.path);
        }
        auto inKnownFolder = [&](const std::string& path) {
            const auto s1 = path.find('/');
            if(s1 == std::string::npos) return false;
            const auto top = path.substr(0, s1);
            if(folders.count(top)) return true;
            if(top == "Items")
            {
                const auto s2 = path.find('/', s1 + 1);
                if(s2 != std::string::npos && folders.count(path.substr(0, s2))) return true;
            }
            return false;
        };
        std::map<std::string, size_t> dormantFileCounts;
        for(const auto& [path, sha] : part.files)
        {
            const auto top = path.substr(0, path.find('/'));
            if(!inKnownFolder(path))
            {
                std::string itemPrefix;
                if(path.rfind("Items/", 0) == 0)
                {
                    const auto s2 = path.find('/', 6);
                    const auto s3 = s2 == std::string::npos ? std::string::npos : path.find('/', s2 + 1);
                    if(s3 != std::string::npos) itemPrefix = path.substr(0, s3);
                }
                else
                {
                    const auto s1 = path.find('/');
                    const auto s2 = s1 == std::string::npos ? std::string::npos : path.find('/', s1 + 1);
                    if(s2 != std::string::npos) itemPrefix = path.substr(0, s2);
                }
                if(itemPrefix.empty() || !dormantPaths.count(itemPrefix))
                {
                    // Most often the folder of an item type a package it needs declares (samples, waveforms): name them, as version 3 does.
                    std::string needs;
                    for(const auto& d : p4.dependencies) needs += (needs.empty() ? "" : ", ") + d.id + " " + d.version + " or later";
                    bad("a file in a folder of no item type this device knows: " + path + (needs.empty() ? "" : "; it needs the packages " + needs + ", which may declare it"));
                }
                // Check dormant item path depth, reserved component names, per-item file count and file size.
                size_t depth = 1;
                for(size_t at = 0; at < path.size(); )
                {
                    const auto next = path.find('/', at);
                    const auto comp = std::string_view(path).substr(at, next == std::string::npos ? path.size() - at : next - at);
                    if(reservedName(comp)) bad("a dormant item file has a reserved name: " + path);
                    if(next == std::string::npos) break;
                    ++depth;
                    at = next + 1;
                }
                if(depth > maxDormantPathDepth) bad("a dormant item file exceeds the path depth limit: " + path);
                if(++dormantFileCounts[itemPrefix] > maxDormantItemFiles) bad("a dormant item holds too many files: " + itemPrefix);
                std::error_code sizeErr;
                const auto bytes = fs::file_size(part.root / path, sizeErr);
                if(sizeErr || bytes > maxDormantFileBytes) bad("a dormant item file exceeds the size limit: " + path);
            }
            if(const auto k = kept.find(top); k != kept.end())
            {
                const auto file = path.size() > top.size() ? path.substr(top.size() + 1) : std::string();
                if(file.size() != 64 + k->second.size() || !file.ends_with(k->second) || file.find_first_not_of("0123456789abcdef") != 64) bad("a file in " + top + "/ that is not <id>" + k->second + ": " + path);
                p.contents.push_back(path);
            }
            p.files[path] = sha;
        }
        std::set<std::string> ids;
        for(const auto& item : p.items)
        {
            const auto type = typeOf(item.kind);
            if(!plainId(item.id) || !ids.insert(item.id).second) bad("an item's kind or ID is wrong: " + item.path);
            if(!type)
            {
                // Dormant item: its folder must contain a valid Oscairn JSON document whose info.id matches item.id.
                const auto doc = dormantDocument(part.root / item.path, item.id);
                if(!doc) bad("a dormant item has no valid document matching its ID: " + item.path);
                if(item.signatures.empty()) continue;
                std::string hash;
                try { hash = contentHash(*doc); } catch(const std::runtime_error&) { bad("a signed item without its info: " + item.path); }
                for(const auto& s : item.signatures) if(!signing::verify(s, signing::itemMessage(hash))) bad("an item's signature does not verify: " + item.path);
                continue;
            }
            if(type->kind() != item.kind || !type->indexed()) bad("an item's kind or ID is wrong: " + item.path);
            const std::string prefix = type->folder + "/";
            const bool pathOk = item.path.rfind(prefix, 0) == 0 && item.path.size() > prefix.size() &&
                                item.path.find('/', prefix.size()) == std::string::npos;
            if(!pathOk || !p.files.count(item.path + "/" + type->document))
                bad("an item is not in its part: " + item.path);
            if(item.signatures.empty()) continue;
            std::string hash;
            try { hash = contentHash(part.root / item.path / type->document); } catch(const std::runtime_error&) { bad("a signed item without its info: " + item.path); }
            for(const auto& s : item.signatures) if(!signing::verify(s, signing::itemMessage(hash))) bad("an item's signature does not verify: " + item.path);
        }
        // A setlist's slots name Performances the part holds; a placeholder names none (docs/setlist-format.md).
        for(const auto& item : p.items)
        {
            if(item.kind != "setlist") continue;
            const auto file = part.root / item.path / "setlist.json";
            std::error_code e;
            if(fs::file_size(file, e) > (1u << 20)) bad("a setlist larger than 1 MiB: " + item.path);
            std::ifstream in(file, std::ios::binary);
            const std::string bytes((std::istreambuf_iterator<char>(in)), std::istreambuf_iterator<char>());
            Control::Setlist setlist;
            try { setlist = readSetlist(bytes); } catch(const std::runtime_error& x) { bad("the setlist " + item.path + " cannot be read: " + x.what()); }
            for(const auto& id : setlistPerformances(setlist))
                if(std::none_of(p.items.begin(), p.items.end(), [&](const Package::Item& i) { return i.kind == "performance" && i.id == id; }))
                    bad("the setlist " + item.name + " names a Performance its part does not hold: " + id);
        }
        return p;
    }
}

namespace oscairn
{
    StagedParts stageParts(const Package4& p, const fs::path& into, bool thisPlatformOnly)
    {
        // App parts stay where the reader staged them: installParts moves this device's into the app store.
        StagedParts out;
        fs::path licenses;
        for(const auto& part : p.parts) if(part.kind == "licenses" && !part.root.empty()) licenses = part.root;
        // A required library never needs an optional one (RFC 0050, "Part roles"): no Performance in one names a Sound only an optional part holds.
        std::set<std::string> required, optionalOnly;
        for(const auto& part : p.parts) if(part.kind == "library" && !part.optional) for(const auto& i : part.items) required.insert(i.id);
        for(const auto& part : p.parts) if(part.kind == "library" && part.optional) for(const auto& i : part.items) if(!required.count(i.id)) optionalOnly.insert(i.id);
        for(size_t n = 0; n < p.parts.size(); ++n)
        {
            const auto& part = p.parts[n];
            if(part.root.empty()) continue;
            if(part.kind == "library")
            {
                auto library = libraryPart(p, part);
                if(!part.optional)
                    for(const auto& i : part.items)
                    {
                        if(i.kind != "performance") continue;
                        std::ifstream in(part.root / i.path / "performance.json", std::ios::binary);
                        const std::string doc((std::istreambuf_iterator<char>(in)), std::istreambuf_iterator<char>());
                        for(const auto& id : optionalOnly)
                            if(doc.find("\"sound\":" + detail::quote(id)) != std::string::npos) bad("the required library " + part.id + " has " + i.name + ", which needs " + id + " from an optional part");
                    }
                out.libraries.push_back({n, std::move(library), part.root});
            }
            else if(part.kind == "assets")
            {
                StagedParts::Unit u{n, {}, into / (".assets-" + part.listing)};
                fs::create_directories(u.into);
                fs::rename(part.root, u.into / "Assets");
                if(fs::is_directory(u.into / "Assets" / "Licenses")) fs::rename(u.into / "Assets" / "Licenses", u.into / "Licenses");
                else if(!licenses.empty()) fs::copy(licenses, u.into / "Licenses", fs::copy_options::recursive);
                auto& a = u.package;
                a.kind = "asset"; a.id = part.id; a.name = part.name; a.assetVersion = part.version; a.license = part.license.empty() ? p.license : part.license;
                a.sourceUrl = p.sourceUrl; a.sourceRevision = p.sourceRevision; a.signature = p.signature; a.manifestSha256 = p.manifestSha256;
                for(const auto& [path, sha] : part.files)
                    if(path.rfind("Licenses/", 0) != 0) a.assets.push_back({path, sha, uint64_t(fs::file_size(u.into / "Assets" / path))});
                out.assets.push_back(std::move(u));
            }
            else if(part.kind == "build" && (!thisPlatformOnly || part.platform == platform()))
            {
                if(!out.plugins)
                {
                    out.plugins = StagedParts::Unit{n, {}, into / ".builds"};
                    auto& q = out.plugins->package;
                    q.kind = "plugin"; q.id = p.id; q.name = p.name; q.license = p.license; q.sourceUrl = p.sourceUrl; q.sourceRevision = p.sourceRevision;
                    q.signature = p.signature; q.manifestSha256 = p.manifestSha256;
                    fs::create_directories(out.plugins->into);
                    if(!licenses.empty()) fs::copy(licenses, out.plugins->into / "Licenses", fs::copy_options::recursive);
                }
                fs::rename(part.root, out.plugins->into / part.listing);
                for(const auto& b : part.builds)
                {
                    auto& list = out.plugins->package.plugins;
                    auto at = std::find_if(list.begin(), list.end(), [&](const auto& q) { return q.format == b.format && q.id == b.id && q.version == b.version; });
                    if(at == list.end())
                    {
                        const auto m = std::find_if(p.plugins.begin(), p.plugins.end(), [&](const auto& q) { return q.format == b.format && q.id == b.id && q.version == b.version; });
                        if(m == p.plugins.end()) bad("a build of a plugin it does not list: " + b.id);
                        list.push_back({m->format, m->id, m->version, m->name, {}, {}, m->opensStateFrom, m->soundChanges});
                        at = list.end() - 1;
                    }
                    at->builds.push_back({part.platform, part.listing + "/" + b.path, b.sha256, b.signatures, b.cpu, b.memory, part.license, part.sourceUrl, part.sourceRevision});
                }
            }
        }
        return out;
    }
}

namespace oscairn
{
    namespace { std::string seedOf(const signing::Key& key) { static const char hex[] = "0123456789abcdef"; std::string seed; for(size_t i = 0; i < 32; ++i) { seed += hex[key.secret[i] >> 4]; seed += hex[key.secret[i] & 15]; } return seed; } }
    void signPackage4(const fs::path& archive, const signing::Key& key)
    {
        call("{\"op\":\"sign\",\"container\":" + detail::quote(archive.string()) + ",\"seed\":\"" + seedOf(key) + "\"}");
    }
    void writePackage4(const fs::path& out, const std::string& manifest, const std::vector<fs::path>& folders, const signing::Key* key)
    {
        const std::string seed = key ? seedOf(*key) : std::string();
        call("{\"op\":\"write\",\"out\":" + detail::quote(out.string()) + ",\"manifest\":" + detail::quote(manifest) + ",\"folders\":" + paths(folders) + (seed.empty() ? std::string() : ",\"seed\":\"" + seed + "\"") + '}');
    }
}

namespace oscairn
{
    Package packageView(const fs::path& archive, const fs::path& into, const std::string& device, const Package4& opened)
    {
        // Without `into`, staged all the same where nothing else is, for the files, types and contents a reader looks at, then removed.
        struct Scratch { fs::path p; ~Scratch() { std::error_code e; if(!p.empty()) fs::remove_all(p, e); } } scratch;
        if(into.empty())
        {
            scratch.p = fs::temp_directory_path() / ("oscairn-view-" + std::to_string(std::hash<std::string>{}(archive.string())) + "-" + std::to_string(std::rand()));
            auto p = packageView(archive, scratch.p / "tree", device, opened);
            return p;
        }
        auto p4 = opened;
        const fs::path parts = fs::path(into.string() + ".parts");
        {
            if(fs::exists(into)) throw std::runtime_error(into.string() + " already exists");
            std::vector<std::string> optional;
            for(const auto& q : p4.parts) if(q.optional && q.root != "-") optional.push_back(q.id);
            p4 = readPackage4({archive, {}, {}}, parts, device, optional);
            fs::create_directories(into);
        }
        Package p;
        p.id = p4.id; p.name = p4.name; p.license = p4.license; p.sourceUrl = p4.sourceUrl; p.sourceRevision = p4.sourceRevision;
        p.packageDependencies = p4.dependencies; p.signature = p4.signature; p.manifestSha256 = p4.manifestSha256;
        const bool own = std::any_of(p4.parts.begin(), p4.parts.end(), [&](const auto& q) { return q.kind == "library" && q.id == p4.id; });
        size_t libraries = 0, assets = 0, builds = 0;
        try
        {
            for(const auto& q : p4.parts)
            {
                const bool here = !q.root.empty() && q.root != "-";
                auto move = [&](const fs::path& to) { fs::create_directories(to.parent_path()); fs::rename(q.root, to); };
                if(q.kind == "library" && (!own || q.id == p4.id))
                {
                    ++libraries;
                    p.items.insert(p.items.end(), q.items.begin(), q.items.end());
                    if(!here || into.empty()) continue;
                    const auto lib = libraryPart(p4, q);
                    p.types.insert(p.types.end(), lib.types.begin(), lib.types.end());
                    p.contents.insert(p.contents.end(), lib.contents.begin(), lib.contents.end());
                    p.files.insert(lib.files.begin(), lib.files.end());
                    for(const auto& entry : fs::directory_iterator(q.root)) fs::rename(entry.path(), into / entry.path().filename());
                }
                else if(q.kind == "assets")
                {
                    ++assets;
                    p.assetVersion = q.version;
                    for(const auto& [path, sha] : q.files)
                        if(path.rfind("Licenses/", 0) != 0) { p.assets.push_back({path, sha, here ? uint64_t(fs::file_size(q.root / path)) : 0}); p.files["Assets/" + path] = sha; }
                    if(here && !into.empty()) move(into / "Assets");
                }
                else if(q.kind == "licenses" && here && !into.empty())
                {
                    for(const auto& [path, sha] : q.files) p.files["Licenses/" + path] = sha;
                    move(into / "Licenses");
                }
                else if(q.kind == "build")
                {
                    ++builds;
                    for(const auto& b : q.builds)
                    {
                        auto at = std::find_if(p.plugins.begin(), p.plugins.end(), [&](const auto& x) { return x.format == b.format && x.id == b.id && x.version == b.version; });
                        if(at == p.plugins.end())
                        {
                            const auto m = std::find_if(p4.plugins.begin(), p4.plugins.end(), [&](const auto& x) { return x.format == b.format && x.id == b.id && x.version == b.version; });
                            p.plugins.push_back({b.format, b.id, b.version, m == p4.plugins.end() ? b.id : m->name, {}, {}, m == p4.plugins.end() ? std::string() : m->opensStateFrom, m == p4.plugins.end() ? std::string() : m->soundChanges});
                            if(m != p4.plugins.end()) for(const auto& d : m->assets) if(std::none_of(p.assetDependencies.begin(), p.assetDependencies.end(), [&](const auto& x) { return x.id == d.id; })) p.assetDependencies.push_back(d);
                            at = p.plugins.end() - 1;
                        }
                        const auto path = "Plugins/" + b.format + "/" + pluginFolderName(b.id, b.version) + "/" + q.platform + "/" + b.path;
                        if(q.root == "-" || (!into.empty() && !here)) { at->absent.push_back(q.platform); continue; }
                        at->builds.push_back({q.platform, path, b.sha256, b.signatures, b.cpu, b.memory, q.license, q.sourceUrl, q.sourceRevision});
                        if(!into.empty())
                        {
                            for(const auto& [file, sha] : q.files) p.files["Plugins/" + b.format + "/" + pluginFolderName(b.id, b.version) + "/" + q.platform + "/" + file] = sha;
                            fs::create_directories((into / path).parent_path());
                            fs::copy(q.root / b.path, into / path, fs::copy_options::recursive); // a bundle holding several plugins is listed for each
                            if(std::error_code le; fs::symlink_status(q.root / "Layouts", le).type() == fs::file_type::directory)
                                fs::copy(q.root / "Layouts", (into / path).parent_path() / "Layouts", fs::copy_options::recursive | fs::copy_options::overwrite_existing);
                        }
                    }
                }
            }
            // What the whole package is, as version 3 said: an exported item's kind, a plugin or an asset package, or a library.
            p.kind = libraries ? (own && !p.items.empty() && p.items[0].id == p.id ? p.items[0].kind : "library") : builds ? "plugin" : assets == 1 ? "asset" : "library";
            if(p.kind != "asset") { p.assets.clear(); p.assetVersion.clear(); }
            if(p.kind != "plugin") p.assetDependencies.clear();
        }
        catch(...) { std::error_code e; if(!into.empty()) { fs::remove_all(into, e); fs::remove_all(parts, e); } throw; }
        std::error_code e;
        if(!parts.empty()) fs::remove_all(parts, e);
        return p;
    }
}
