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
#include <algorithm>
#include <cctype>
#include <cstdlib>
#include <fstream>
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
                if(notContainer && detail::member(doc.get(), "notContainer")) { *notContainer = true; return Doc{nullptr, &std::free}; }
                const auto why = text(error);
                throw std::runtime_error(why.rfind("not a usable", 0) == 0 ? why : "not a usable Oscairn package: " + why);
            }
            return doc;
        }
        std::string request(const char* op, const PackageSource& s, const std::string& device, const std::vector<std::string>& optional, const std::vector<std::string>& skip)
        {
            return "{\"op\":\"" + std::string(op) + "\",\"container\":" + detail::quote(s.container.string()) + ",\"stores\":" + paths(s.stores) + ",\"trees\":" + paths(s.trees) +
                   ",\"platform\":" + detail::quote(device) + ",\"optional\":" + quoted(optional) + ",\"skip\":" + quoted(skip);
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
    }

    std::optional<Package4> openPackage4(const fs::path& container)
    {
        bool notContainer = false;
        const auto doc = call("{\"op\":\"open\",\"container\":" + detail::quote(container.string()) + '}', &notContainer);
        if(notContainer) return std::nullopt;
        auto p = manifestOf(doc.get());
        size_t n = 0; // a part not here is marked by a root it never has: "-"
        each(detail::member(doc.get(), "here"), [&](V h) { if(n < p.parts.size() && h->type == json_type_false) p.parts[n].root = "-"; ++n; });
        return p;
    }

    std::vector<std::pair<std::string, uint64_t>> missingBlobs(const PackageSource& source, const std::string& device, const std::vector<std::string>& optional, const std::vector<std::string>& skip)
    {
        const auto doc = call(request("missing", source, device, optional, skip) + '}');
        std::vector<std::pair<std::string, uint64_t>> out;
        each(detail::member(doc.get(), "blobs"), [&](V b) { out.push_back({text(detail::member(b, "sha256")), uint64_t(number(detail::member(b, "size")))}); });
        return out;
    }

    Package4 readPackage4(const PackageSource& source, const fs::path& into, const std::string& device, const std::vector<std::string>& optional, const fs::path& keep, const std::vector<std::string>& skip)
    {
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
        // Every file in a folder of a type this device knows or the part declares, Types/ or Assets/ (an export's loose samples);
        // a handler's folder holds <id><extension> files only, kept in the listing's order.
        std::map<std::string, std::string> kept;
        std::set<std::string> folders{"Types", "Assets"};
        for(const auto& list : {itemTypes(), p.types})
            for(const auto& t : list) { folders.insert(t.folder); if(!t.handler.empty()) kept[t.folder] = t.extensions.at(0); }
        for(const auto& [path, sha] : part.files)
        {
            const auto top = path.substr(0, path.find('/'));
            if(!folders.count(top))
            {
                // Most often the folder of an item type a package it needs declares (samples, waveforms): name them, as version 3 does.
                std::string needs;
                for(const auto& d : p4.dependencies) needs += (needs.empty() ? "" : ", ") + d.id + " " + d.version + " or later";
                bad("a file in a folder of no item type this device knows: " + path + (needs.empty() ? "" : "; it needs the packages " + needs + ", which may declare it"));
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
            if(!type || type->kind() != item.kind || !type->indexed() || !plainId(item.id) || !ids.insert(item.id).second) bad("an item's kind or ID is wrong: " + item.path);
            if(item.path.substr(0, item.path.find('/')) != type->folder || item.path.find('/', item.path.find('/') + 1) != std::string::npos || !p.files.count(item.path + "/" + type->document))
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
                    at->builds.push_back({part.platform, part.listing + "/" + b.path, b.sha256, b.signatures, b.cpu, b.memory});
                }
            }
        }
        return out;
    }
}
