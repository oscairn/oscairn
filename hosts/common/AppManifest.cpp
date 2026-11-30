// SPDX-License-Identifier: AGPL-3.0-or-later
#include "AppManifest.h"
#include "Executable.h"
#include "oscairn/package.h"
#include <algorithm>
#include "Json.h"
#include <cstdio>
#include <filesystem>
#include <fstream>
#include <iterator>
#include <stdexcept>

namespace oscairn::standalone
{
    namespace
    {
        namespace fs = std::filesystem;
        bool named(const std::string& s)
        {
            return !s.empty() && std::count_if(s.begin(), s.end(), [](char c) { return (static_cast<unsigned char>(c) & 0xC0) != 0x80; }) <= 128 &&
                   s.find_first_not_of("abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789.-_") == std::string::npos;
        }
        bool blank(const std::string& s) { return s.find_first_not_of(" \t\r\n") == std::string::npos; }
    }

    AppManifest readAppManifest(const fs::path& folder)
    {
        const auto file = folder / "app.json";
        std::error_code ec;
        if(!fs::is_regular_file(file, ec)) throw std::runtime_error("no app.json in " + folder.string());
        if(fs::file_size(file, ec) > 256 * 1024) throw std::runtime_error("app.json is too large");
        std::ifstream in(file, std::ios::binary);
        json::Value doc;
        if(!json::parse(std::string(std::istreambuf_iterator<char>(in), {}), doc) || !doc.isObject()) throw std::runtime_error("app.json is not a JSON object");
        if(!doc["format"].isString() || doc["format"].toString() != "oscairn.app" || !doc["version"].isInt() || int(doc["version"]) != 1) throw std::runtime_error("app.json is not a version 1 app manifest");
        AppManifest m;
        m.folder = folder;
        const auto id = doc["id"].toString(), name = doc["name"].toString();
        if(!doc["id"].isString() || !named(id)) throw std::runtime_error("an app's id is 1 to 128 letters, digits, dots, hyphens and underscores");
        const auto nameLength = std::count_if(name.begin(), name.end(), [](char c) { return (static_cast<unsigned char>(c) & 0xC0) != 0x80; });
        if(!doc["name"].isString() || blank(name) || nameLength > 64) throw std::runtime_error("an app's name is 1 to 64 characters");
        m.id = id; m.name = name; m.version = doc["appVersion"].toString();
        if(doc["builds"].isObject())
            if(const auto path = doc["builds"][platform()].toString(); !path.empty())
            {
                // Within its folder only: no absolute paths, no way out.
                if(fs::path(path).is_absolute() || path.starts_with('~') || path.find("..") != std::string::npos) throw std::runtime_error("an app's build is a path within its folder");
                m.executable = folder / path;
            }
        for(const auto& o : doc["offers"].items())
        {
            if(!named(o["action"].toString())) throw std::runtime_error("an offer names its action");
            m.offers.push_back({o["action"].toString(), o["name"].toString()});
        }
        for(const auto& a : doc["asks"].items()) if(named(a.toString())) m.asks.push_back(a.toString());
        for(const auto& p : doc["permissions"].items()) m.permissions.push_back(p.toString()); // checked by the engine, which refuses a name it does not know
        const auto& memory = doc["memory"];
        if(memory["reserve"].isInt()) m.reserve = uint64_t(std::max(0, int(memory["reserve"])));
        if(memory["max"].isInt()) m.maximum = uint64_t(std::max(0, int(memory["max"])));
        return m;
    }

    std::vector<AppManifest> findApps(const fs::path& folder)
    {
        std::vector<AppManifest> out;
        std::error_code ec;
        for(fs::directory_iterator it(folder, ec), end; !ec && it != end; it.increment(ec))
        {
            const auto& child = it->path();
            if(!it->is_directory(ec) || !fs::is_regular_file(child / "app.json", ec)) continue;
            try { out.push_back(readAppManifest(child)); }
            catch(const std::exception& e) { std::fprintf(stderr, "oscairn: the app in %s: %s\n", child.c_str(), e.what()); }
        }
        std::sort(out.begin(), out.end(), [](const auto& a, const auto& b) { return a.id < b.id; });
        return out;
    }

    fs::path appsFolder()
    {
        const auto binary = executableFile().parent_path();
        std::error_code ec;
        return fs::is_directory(binary / "Apps", ec) ? binary / "Apps" : binary.parent_path() / "share" / "oscairn" / "apps";
    }
}
