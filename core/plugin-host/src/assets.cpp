// SPDX-License-Identifier: AGPL-3.0-or-later
#include "oscairn/assets.h"
#include <algorithm>
#include <array>
#include <cstdlib>
#include <cstring>
#include <fstream>
#include <random>
#include <sstream>
#include <stdexcept>
#include <cerrno>
#ifdef _WIN32
#include "posix_win32.h"
#else
#include <fcntl.h>
#include <sys/file.h>
#include <sys/stat.h>
#include <unistd.h>
#endif
#ifdef __APPLE__
#include <CommonCrypto/CommonDigest.h>
#endif

namespace oscairn::assets
{
    namespace fs = std::filesystem;
    namespace
    {
#ifdef __APPLE__
        // The system's SHA-256: on an M-series Mac 1.1 GB/s in any build, where the portable one
        // below hashes 54 MB/s unoptimized. Checked by the same test vectors.
        class Sha256
        {
            CC_SHA256_CTX context;
        public:
            Sha256() { CC_SHA256_Init(&context); }
            void add(const void* data, size_t n)
            {
                for(auto* p = static_cast<const uint8_t*>(data); n;) { const auto take = std::min<size_t>(n, 1u << 30); CC_SHA256_Update(&context, p, CC_LONG(take)); p += take; n -= take; }
            }
            std::string hex()
            {
                std::array<uint8_t, CC_SHA256_DIGEST_LENGTH> digest; CC_SHA256_Final(digest.data(), &context);
                std::string out; constexpr char digits[] = "0123456789abcdef";
                for(const auto byte : digest) { out += digits[byte >> 4]; out += digits[byte & 15]; }
                return out;
            }
        };
#else
        // SHA-256 (FIPS 180-4), checked against the standard test vectors in core/plugin-host tests.
        class Sha256
        {
            std::array<uint32_t, 8> h{0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19};
            std::array<uint8_t, 64> block{};
            size_t used = 0;
            uint64_t bits = 0;
            static uint32_t rotate(uint32_t x, int n) { return x >> n | x << (32 - n); }
            void compress()
            {
                static constexpr uint32_t k[64]{
                    0x428a2f98,0x71374491,0xb5c0fbcf,0xe9b5dba5,0x3956c25b,0x59f111f1,0x923f82a4,0xab1c5ed5,0xd807aa98,0x12835b01,0x243185be,0x550c7dc3,0x72be5d74,0x80deb1fe,0x9bdc06a7,0xc19bf174,
                    0xe49b69c1,0xefbe4786,0x0fc19dc6,0x240ca1cc,0x2de92c6f,0x4a7484aa,0x5cb0a9dc,0x76f988da,0x983e5152,0xa831c66d,0xb00327c8,0xbf597fc7,0xc6e00bf3,0xd5a79147,0x06ca6351,0x14292967,
                    0x27b70a85,0x2e1b2138,0x4d2c6dfc,0x53380d13,0x650a7354,0x766a0abb,0x81c2c92e,0x92722c85,0xa2bfe8a1,0xa81a664b,0xc24b8b70,0xc76c51a3,0xd192e819,0xd6990624,0xf40e3585,0x106aa070,
                    0x19a4c116,0x1e376c08,0x2748774c,0x34b0bcb5,0x391c0cb3,0x4ed8aa4a,0x5b9cca4f,0x682e6ff3,0x748f82ee,0x78a5636f,0x84c87814,0x8cc70208,0x90befffa,0xa4506ceb,0xbef9a3f7,0xc67178f2};
                uint32_t w[64];
                for(int i = 0; i < 16; ++i) w[i] = uint32_t(block[4 * i]) << 24 | uint32_t(block[4 * i + 1]) << 16 | uint32_t(block[4 * i + 2]) << 8 | block[4 * i + 3];
                for(int i = 16; i < 64; ++i)
                {
                    const auto s0 = rotate(w[i - 15], 7) ^ rotate(w[i - 15], 18) ^ (w[i - 15] >> 3), s1 = rotate(w[i - 2], 17) ^ rotate(w[i - 2], 19) ^ (w[i - 2] >> 10);
                    w[i] = w[i - 16] + s0 + w[i - 7] + s1;
                }
                auto [a, b, c, d, e, f, g, x] = h;
                for(int i = 0; i < 64; ++i)
                {
                    const auto t1 = x + (rotate(e, 6) ^ rotate(e, 11) ^ rotate(e, 25)) + ((e & f) ^ (~e & g)) + k[i] + w[i];
                    const auto t2 = (rotate(a, 2) ^ rotate(a, 13) ^ rotate(a, 22)) + ((a & b) ^ (a & c) ^ (b & c));
                    x = g; g = f; f = e; e = d + t1; d = c; c = b; b = a; a = t1 + t2;
                }
                h[0] += a; h[1] += b; h[2] += c; h[3] += d; h[4] += e; h[5] += f; h[6] += g; h[7] += x;
            }
        public:
            void add(const void* data, size_t n)
            {
                auto* p = static_cast<const uint8_t*>(data); bits += uint64_t(n) * 8;
                while(n) { const auto take = std::min(n, 64 - used); std::memcpy(block.data() + used, p, take); used += take; p += take; n -= take; if(used == 64) { compress(); used = 0; } }
            }
            std::string hex()
            {
                const auto length = bits; const uint8_t one = 0x80, zero = 0;
                add(&one, 1); while(used != 56) add(&zero, 1);
                for(int i = 7; i >= 0; --i) { const uint8_t byte = uint8_t(length >> (8 * i)); add(&byte, 1); }
                std::string out; constexpr char digits[] = "0123456789abcdef";
                for(auto word : h) for(int i = 28; i >= 0; i -= 4) out += digits[(word >> i) & 15];
                return out;
            }
        };
#endif
        [[noreturn]] void fail(const std::string& why) { throw std::runtime_error(why); }
        bool plain(const std::string& s) { return s.find_first_of("\t\n\r") == std::string::npos && s.find('\0') == std::string::npos; }
        // A library-relative path: forward slashes, no empty, "." or ".." parts, not absolute.
        void checkRelative(const std::string& path)
        {
            if(path.empty() || path.size() > 1024 || !plain(path) || path.front() == '/' || path.find('\\') != std::string::npos) fail("invalid asset path: " + path);
            for(size_t at = 0; at <= path.size();)
            {
                const auto end = std::min(path.find('/', at), path.size()); const auto part = path.substr(at, end - at);
                if(part.empty() || part == "." || part == "..") fail("invalid asset path: " + path);
                at = end + 1;
            }
        }
        // RFC 0052's model-reference grammar, shared with performance.cpp's validItemType/validItemHash.
        bool validModelReference(const std::string& type,const std::string& id,const std::string& hash){
            if(type.size()>128 || type.find('.')==std::string::npos || id.empty() || id.size()>64 || hash.size()!=64)return false;
            for(size_t at=0;;){
                const auto end=type.find('.',at);
                const auto word=type.substr(at,end==std::string::npos?std::string::npos:end-at);
                if(word.empty() || !std::all_of(word.begin(),word.end(),[](char c){return (c>='a'&&c<='z') || (c>='0'&&c<='9') || c=='-';}))return false;
                if(end==std::string::npos)break;
                at=end+1;
            }
            return std::all_of(hash.begin(),hash.end(),[](char c){return (c>='0'&&c<='9') || (c>='a'&&c<='f');});
        }
        int64_t modified(const fs::path& file) { return int64_t(fs::last_write_time(file).time_since_epoch().count()); }
        fs::path defaultRoot()
        {
            if(const char* home = std::getenv("OSCAIRN_DATA_HOME"); home && *home) return fs::path(home) / "assets";
#ifdef _WIN32
            // The roaming application data folder (RFC 0041), as Windows names it for this user.
            if(const wchar_t* data = _wgetenv(L"APPDATA"); data && *data) return fs::path(data) / "Oscairn" / "assets";
            fail("cannot find the user's application data folder (APPDATA) for sound assets");
#endif
            const char* user = std::getenv("HOME");
            if(!user || !*user) fail("cannot find the user's home directory for sound assets");
#ifdef __APPLE__
            return fs::path(user) / "Library/Application Support/Oscairn/assets";
#else
            if(const char* xdg = std::getenv("XDG_DATA_HOME"); xdg && *xdg) return fs::path(xdg) / "oscairn/assets";
            return fs::path(user) / ".local/share/oscairn/assets";
#endif
        }
        void writeAtomically(const fs::path& file, const std::string& text)
        {
            fs::create_directories(file.parent_path());
            const auto temporary = file.parent_path() / ("." + file.filename().string() + ".tmp");
            { std::ofstream out(temporary, std::ios::binary | std::ios::trunc); out << text; out.close(); if(!out) fail("cannot write " + temporary.string()); }
            fs::rename(temporary, file);
        }
        // Engines in several processes may share one store: registry changes re-read the file
        // under this exclusive lock so one process never drops another's registration.
        struct RegistryLock
        {
            int fd;
            explicit RegistryLock(const fs::path& root)
            {
                fs::create_directories(root);
                fd = ::open((root / ".lock").c_str(), O_RDWR | O_CREAT | O_CLOEXEC, 0600);
                if(fd < 0) fail("cannot lock the sound asset registry in " + root.string());
                while(::flock(fd, LOCK_EX) < 0) if(errno != EINTR) { ::close(fd); fail("cannot lock the sound asset registry"); }
            }
            ~RegistryLock() { ::close(fd); }
        };
        std::string randomId()
        {
            std::random_device device; std::string id; constexpr char digits[] = "0123456789abcdef";
            for(int i = 0; i < 16; ++i) id += digits[device() & 15];
            return id;
        }
    }

    std::string sha256(std::string_view bytes) { Sha256 s; s.add(bytes.data(), bytes.size()); return s.hex(); }
    std::string sha256File(const fs::path& file)
    {
        std::ifstream in(file, std::ios::binary); if(!in) fail("cannot read " + file.string());
        Sha256 s; std::vector<char> buffer(1 << 20);
        while(in) { in.read(buffer.data(), std::streamsize(buffer.size())); s.add(buffer.data(), size_t(in.gcount())); }
        if(in.bad()) fail("cannot read " + file.string());
        return s.hex();
    }

    Store::Store(fs::path root) : root_(std::move(root)) {}
    // The default location is found on first use, so hosts without a home directory still start.
    const fs::path& Store::root() const { if(root_.empty()) root_ = defaultRoot(); return root_; }

    // libraries.tsv: one line per library, "id<TAB>fingerprint<TAB>path<TAB>name".
    void Store::load() const
    {
        if(loaded_) return;
        loaded_ = true; libraries_.clear();
        std::ifstream in(root() / "libraries.tsv"); std::string line;
        while(std::getline(in, line))
        {
            std::istringstream fields(line); Library l;
            if(std::getline(fields, l.id, '\t') && std::getline(fields, l.fingerprint, '\t') && std::getline(fields, l.path, '\t') && std::getline(fields, l.name)) libraries_[l.id] = l;
        }
    }
    void Store::save() const
    {
        std::string text;
        for(const auto& [id, l] : libraries_) text += l.id + '\t' + l.fingerprint + '\t' + l.path + '\t' + l.name + '\n';
        writeAtomically(root() / "libraries.tsv", text);
    }
    // index/<id>.tsv: "size<TAB>modified<TAB>sha256<TAB>relative path" per file.
    Store::Index& Store::index(const std::string& id) const
    {
        if(auto found = indexes_.find(id); found != indexes_.end()) return found->second;
        auto& result = indexes_[id];
        std::ifstream in(root() / "index" / (id + ".tsv")); std::string line;
        while(std::getline(in, line))
        {
            std::istringstream fields(line); Entry e; std::string path; char tab;
            if(fields >> e.size >> e.modified && fields.get(tab) && std::getline(fields, e.sha256, '\t') && std::getline(fields, path)) result[path] = e;
        }
        return result;
    }
    void Store::saveIndex(const std::string& id) const
    {
        std::string text;
        for(const auto& [path, e] : index(id)) text += std::to_string(e.size) + '\t' + std::to_string(e.modified) + '\t' + e.sha256 + '\t' + path + '\n';
        writeAtomically(root() / "index" / (id + ".tsv"), text);
    }
    // The file's hash, from the index while its size and modification time are unchanged.
    std::string Store::hashOf(const std::string& id, const fs::path& base, const std::string& relative) const
    {
        const auto file = base / relative; auto& entries = index(id);
        const auto size = fs::file_size(file); const auto time = modified(file);
        if(auto found = entries.find(relative); found != entries.end() && found->second.size == size && found->second.modified == time) return found->second.sha256;
        entries[relative] = {size, time, sha256File(file)}; saveIndex(id);
        return entries[relative].sha256;
    }
    Library& Store::user() const
    {
        RegistryLock registry(root()); loaded_ = false; load();
        auto& l = libraries_["user"];
        if(l.id.empty()) { l = {"user", "User library", (root() / "user").string(), "", 0}; fs::create_directories(root() / "user"); save(); }
        return l;
    }

    bool older(const std::string& a, const std::string& b)
    {
        auto parts = [](const std::string& v) {
            std::vector<std::string> out; std::string part;
            for(const char c : v + ".") if(c == '.' || c == '-' || c == '+') { out.push_back(part); part.clear(); } else part += c;
            return out;
        };
        const auto x = parts(a), y = parts(b);
        for(size_t i = 0; i < std::max(x.size(), y.size()); ++i)
        {
            const auto p = i < x.size() ? x[i] : "0", q = i < y.size() ? y[i] : "0";
            const bool pn = !p.empty() && std::all_of(p.begin(), p.end(), ::isdigit), qn = !q.empty() && std::all_of(q.begin(), q.end(), ::isdigit);
            if(pn && qn)
            {
                const auto pv = p.find_first_not_of('0') == std::string::npos ? std::string("0") : p.substr(p.find_first_not_of('0'));
                const auto qv = q.find_first_not_of('0') == std::string::npos ? std::string("0") : q.substr(q.find_first_not_of('0'));
                if(pv.size() != qv.size()) return pv.size() < qv.size();
                if(pv != qv) return pv < qv;
            }
            else if(pn != qn) return pn; // a number before a word, as the index builder orders them
            else if(p != q) return p < q;
        }
        return false;
    }

    // AssetLibraries/<id>/<version>/: one version folder per library; others are partial or going.
    std::string Store::libraryVersion(const std::string& id) const
    {
        std::error_code e;
        for(const auto& entry : fs::directory_iterator(root().parent_path() / "AssetLibraries" / id, e))
            if(entry.is_directory(e) && entry.path().filename().string().front() != '.') return entry.path().filename().string();
        return {};
    }
    std::string Store::libraryRoot(const std::string& id, const std::string& minVersion) const
    {
        if(id.empty() || id.find('/') != std::string::npos || id.front() == '.') return {}; // a plain ID, never a path
        const auto version = libraryVersion(id);
        if(version.empty() || (!minVersion.empty() && older(version, minVersion))) return {};
        return (root().parent_path() / "AssetLibraries" / id / version).string();
    }
    void Store::stageLibrary(const std::vector<LibraryFile>& files, const fs::path& tree) const
    {
        const auto store = root() / "store";
        std::error_code e;
        for(const auto& f : files)
        {
            checkRelative(f.path);
            const auto kept = store / f.sha256;
            if(!fs::exists(kept))
            {
                fs::create_directories(store);
                const auto incoming = store / ("." + f.sha256 + "." + randomId() + ".partial"); // its own: another thread's Store may place the same file
                fs::rename(f.from, incoming, e);
                if(e) { e.clear(); fs::copy_file(f.from, incoming, fs::copy_options::overwrite_existing); }
                fs::permissions(incoming, fs::perms::owner_read | fs::perms::group_read | fs::perms::others_read);
                fs::rename(incoming, kept);
            }
            const auto to = tree / f.path;
            fs::create_directories(to.parent_path());
            fs::create_hard_link(kept, to, e);
            if(e) { e.clear(); fs::copy_file(kept, to); fs::permissions(to, fs::perms::owner_read | fs::perms::group_read | fs::perms::others_read); } // another file system: a copy
        }
        fs::create_directories(tree);
    }
    void Store::installLibrary(const std::string& id, const std::string& version, const std::string& name, const std::vector<LibraryFile>& files, const Terms& given, const fs::path& staged)
    {
        const auto folder = root().parent_path() / "AssetLibraries" / id;
        const auto partial = folder / ("." + version + ".partial");
        std::error_code e;
        fs::remove_all(partial, e);
        if(staged.empty()) stageLibrary(files, partial);
        else { fs::create_directories(folder); fs::rename(staged, partial); } // made by stageLibrary off this thread, on this file system
        // The new tree into place, then the old one out: a reader sees one whole version or the other.
        std::vector<fs::path> old;
        for(const auto& entry : fs::directory_iterator(folder))
            if(entry.is_directory() && entry.path().filename().string().front() != '.') old.push_back(entry.path());
        for(auto& o : old) { const auto going = folder / ("." + o.filename().string() + ".going"); fs::remove_all(going, e); fs::rename(o, going); o = going; }
        fs::rename(partial, folder / version);
        for(const auto& o : old) fs::remove_all(o, e);
        // Each file's hash is known (the store keeps it by its SHA-256): registering takes it from
        // the index rather than reading every file again, which on the control thread (a package
        // job's install) kept every client waiting.
        {
            std::lock_guard lock(mutex_); auto& entries = index(id);
            for(const auto& f : files) { const auto at = folder / version / f.path; entries[fs::path(f.path).generic_string()] = {fs::file_size(at), modified(at), f.sha256}; }
        }
        registerFolder(folder / version, id);
        if(!name.empty()) { std::lock_guard lock(mutex_); RegistryLock registry(root()); loaded_ = false; load(); libraries_[id].name = name; save(); }
        // Its terms ("license<TAB>dependency") and license texts.
        auto terms = given;
        if(terms.dependency && fs::exists(folder / ".terms", e) && !libraryTerms(id).dependency) terms.dependency = false;
        if(!plain(terms.license)) fail("license contains tabs or line breaks");
        writeAtomically(folder / ".terms", terms.license + '\t' + (terms.dependency ? "1" : "0") + '\n');
        fs::remove_all(folder / ".licenses", e);
        if(!terms.licenses.empty() && fs::is_directory(terms.licenses, e)) fs::copy(terms.licenses, folder / ".licenses", fs::copy_options::recursive);
    }
    Store::Terms Store::libraryTerms(const std::string& id) const
    {
        Terms t; std::string line, field;
        std::ifstream in(root().parent_path() / "AssetLibraries" / id / ".terms");
        // The dependency flag is the last field: older installs wrote a redistribute field before it, now ignored.
        if(std::getline(in, line)) { std::istringstream fields(line); std::getline(fields, t.license, '\t'); while(std::getline(fields, field, '\t')) t.dependency = field == "1"; }
        if(fs::exists(root().parent_path() / "AssetLibraries" / id / ".licenses")) t.licenses = root().parent_path() / "AssetLibraries" / id / ".licenses";
        return t;
    }
    std::vector<std::string> Store::installedLibraries() const
    {
        std::vector<std::string> out; std::error_code e;
        for(const auto& entry : fs::directory_iterator(root().parent_path() / "AssetLibraries", e))
            if(entry.is_directory(e) && entry.path().filename().string().front() != '.' && !libraryVersion(entry.path().filename().string()).empty()) out.push_back(entry.path().filename().string());
        std::sort(out.begin(), out.end());
        return out;
    }
    std::vector<std::string> Store::hashes(const std::string& id) const
    {
        std::lock_guard lock(mutex_); std::vector<std::string> out;
        for(const auto& [path, entry] : index(id)) out.push_back(entry.sha256);
        return out;
    }
    void Store::removeLibrary(const std::string& id)
    {
        if(id.empty() || id.find('/') != std::string::npos || id.front() == '.' || libraryVersion(id).empty()) fail("no asset library " + id + " is installed");
        std::lock_guard lock(mutex_); RegistryLock registry(root()); loaded_ = false; load();
        const auto libraries = root().parent_path() / "AssetLibraries", going = libraries / ("." + id + ".removing");
        std::error_code e;
        // Out of sight first, so a removal cut short leaves no half tree registered.
        fs::remove_all(going, e); fs::rename(libraries / id, going);
        libraries_.erase(id); indexes_.erase(id); fs::remove(root() / "index" / (id + ".tsv"), e); save();
        fs::remove_all(going, e);
    }
    std::pair<size_t, uint64_t> Store::sweep(bool remove)
    {
        std::lock_guard lock(mutex_); RegistryLock registry(root());
        size_t count = 0; uint64_t bytes = 0; std::error_code e;
        for(const auto& entry : fs::directory_iterator(root() / "store", e))
        {
#ifdef _WIN32
            // A plain file (no link of any kind) with no other name: lstat's S_ISREG and st_nlink, through the file's handle.
            const HANDLE file = CreateFileW(entry.path().c_str(), FILE_READ_ATTRIBUTES, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, nullptr,
                OPEN_EXISTING, FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS, nullptr);
            if(file == INVALID_HANDLE_VALUE) continue;
            BY_HANDLE_FILE_INFORMATION about{};
            const bool read = GetFileInformationByHandle(file, &about);
            CloseHandle(file);
            if(!read) continue;
            const bool partial = entry.path().filename().string().front() == '.';
            const bool plain = !(about.dwFileAttributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT));
            if(!partial && (!plain || about.nNumberOfLinks > 1)) continue;
            ++count; bytes += uint64_t(about.nFileSizeHigh) << 32 | about.nFileSizeLow;
#else
            struct stat info{};
            if(::lstat(entry.path().c_str(), &info) != 0) continue;
            const bool partial = entry.path().filename().string().front() == '.';
            if(!partial && (!S_ISREG(info.st_mode) || info.st_nlink > 1)) continue;
            ++count; bytes += uint64_t(info.st_size);
#endif
            if(remove) fs::remove_all(entry.path(), e);
        }
        return {count, bytes};
    }
    // roots.tsv: "folder<TAB>library<TAB>sha256<TAB>path" per reference, or the folder alone for
    // one without any; the folder with '%', tab and line breaks escaped as %25, %09, %0A, %0D.
    namespace
    {
        std::string escape(const std::string& s)
        {
            std::string out;
            for(const char c : s) out += c == '%' ? "%25" : c == '\t' ? "%09" : c == '\n' ? "%0A" : c == '\r' ? "%0D" : std::string(1, c);
            return out;
        }
        std::string unescape(const std::string& s)
        {
            std::string out;
            for(size_t i = 0; i < s.size(); ++i)
                if(s[i] == '%' && i + 2 < s.size()) { out += char(std::strtol(s.substr(i + 1, 2).c_str(), nullptr, 16)); i += 2; }
                else out += s[i];
            return out;
        }
    }
    std::map<fs::path, std::vector<Ref>> Store::roots() const
    {
        std::map<fs::path, std::vector<Ref>> out;
        std::ifstream in(root() / "roots.tsv"); std::string line;
        while(std::getline(in, line))
        {
            std::istringstream fields(line); std::string folder; Ref ref;
            if(!std::getline(fields, folder, '\t') || folder.empty()) continue;
            auto& refs = out[unescape(folder)];
            if(std::getline(fields, ref.library, '\t') && std::getline(fields, ref.sha256, '\t') && std::getline(fields, ref.path)) refs.push_back(ref);
        }
        return out;
    }
    void Store::addRoot(const fs::path& folder, const std::vector<Ref>& references)
    {
        std::lock_guard lock(mutex_); RegistryLock registry(root());
        auto all = roots(); std::error_code e;
        const auto at = fs::absolute(folder).lexically_normal();
        all[at] = references;
        std::string text;
        for(const auto& [f, refs] : all)
        {
            if(f != at && !fs::exists(f, e) && fs::exists(f.parent_path(), e)) continue; // deleted, not away
            if(refs.empty()) text += escape(f.string()) + '\n';
            for(const auto& r : refs) if(plain(r.library) && plain(r.sha256) && plain(r.path)) text += escape(f.string()) + '\t' + r.library + '\t' + r.sha256 + '\t' + r.path + '\n';
        }
        writeAtomically(root() / "roots.tsv", text);
    }

    std::string Store::registerFolder(const fs::path& folder, const std::string& given)
    {
        std::lock_guard lock(mutex_); RegistryLock registry(root()); loaded_ = false; load();
        std::error_code ec; const auto path = fs::canonical(folder, ec);
        if(ec || !fs::is_directory(path)) fail("folder not found: " + folder.string());
        if(!plain(path.string())) fail("folder path contains tabs or line breaks: " + path.string());
        std::string id = given;
        if(id.empty()) for(const auto& [existing, l] : libraries_) if(l.path == path.string()) id = existing;
        if(id.empty()) id = randomId();
        // Hash every regular file now so later loads only check sizes and times. Links are skipped.
        auto& entries = index(id); Index fresh; size_t files = 0;
        for(auto it = fs::recursive_directory_iterator(path, fs::directory_options::skip_permission_denied); it != fs::recursive_directory_iterator(); ++it)
        {
            if(it->is_symlink()) { if(it->is_directory()) it.disable_recursion_pending(); continue; }
            if(!it->is_regular_file()) continue;
            if(++files > 200000) fail("folder has more than 200,000 files: " + path.string());
            const auto relative = fs::relative(it->path(), path).generic_string();
            if(!plain(relative)) continue;
            const auto size = it->file_size(); const auto time = modified(it->path());
            const auto old = entries.find(relative);
            fresh[relative] = old != entries.end() && old->second.size == size && old->second.modified == time ? old->second : Entry{size, time, sha256File(it->path())};
        }
        entries = std::move(fresh); saveIndex(id);
        std::vector<std::string> hashes; for(const auto& [p, e] : entries) hashes.push_back(e.sha256);
        std::sort(hashes.begin(), hashes.end()); std::string all; for(const auto& h : hashes) all += h;
        libraries_[id] = {id, path.filename().string(), path.string(), sha256(all), entries.size()};
        save();
        return id;
    }

    Ref Store::import(const fs::path& file)
    {
        std::lock_guard lock(mutex_);
        std::error_code ec;
        if(!fs::is_regular_file(file, ec)) fail("file not found: " + file.string());
        const auto name = file.filename().string(); if(!plain(name) || name.size() > 255) fail("unsupported file name: " + name);
        auto& library = user();
        // Room for the copy, with 256 MiB left over, before it is read.
        const auto size = fs::file_size(file, ec); const auto room = fs::space(library.path, ec).available;
        if(ec || size > room || room - size < (uint64_t(256) << 20)) fail("not enough room for " + name);
        const auto hash = sha256File(file);
        const auto relative = hash.substr(0, 16) + "/" + name;
        const auto target = fs::path(library.path) / relative;
        if(!fs::exists(target)) { fs::create_directories(target.parent_path()); fs::copy_file(file, target); }
        if(hashOf("user", library.path, relative) != hash) fail("imported copy does not match: " + name);
        library.files = index("user").size();
        return {"user", relative, hash};
    }

    Ref Store::create(const std::string& file)
    {
        const fs::path path(file); std::error_code ec;
        if(!fs::is_regular_file(path, ec)) fail("file not found: " + file);
        std::string library, relative;
        if(locate(path.parent_path(), library, relative))
            try
            {
                Ref ref{library, (relative.empty() ? std::string() : relative + "/") + path.filename().string(), ""};
                resolve(ref); // its hash, and that it is inside the library (a link may lead out)
                return ref;
            }
            catch(const std::exception&) {}
        // A plugin's file is hashed and copied on the control thread: its size bounds how long that takes.
        if(fs::file_size(path, ec) > maxCreatedBytes) fail("file too large for the user library (over 512 MiB): " + file);
        return import(path);
    }

    Ref Store::createOpened(int file, const std::string& name)
    {
        std::lock_guard lock(mutex_);
        if(name.empty() || !plain(name) || name.size() > 255 || name.find('/') != std::string::npos) fail("unsupported file name: " + name);
#ifdef _WIN32
        const auto length = [file] { return int64_t(_filelengthi64(file)); }; // a regular file, its writers shut out: the caller's open
#else
        const auto length = [file] { struct stat at{}; return ::fstat(file, &at) == 0 && S_ISREG(at.st_mode) ? int64_t(at.st_size) : int64_t(-1); };
#endif
        const auto size = length();
        if(size < 0) fail("not a regular file: " + name);
        if(uint64_t(size) > maxCreatedBytes) fail("file too large for the user library (over 512 MiB): " + name);
        auto& library = user(); std::error_code ec;
        const auto room = fs::space(library.path, ec).available;
        if(ec || uint64_t(size) > room || room - uint64_t(size) < (uint64_t(256) << 20)) fail("not enough room for " + name);
        // One pass through the descriptor, hashed as it is copied, never past the size it had: a file that changes while it
        // is read is refused.
        fs::create_directories(root() / "store");
        const auto partial = root() / "store" / ("." + randomId() + ".partial"); // swept if left
        struct Gone { fs::path p; ~Gone() { std::error_code e; if(!p.empty()) fs::remove(p, e); } } gone{partial};
        Sha256 hash; std::vector<char> buffer(1 << 20);
        {
            std::ofstream out(partial, std::ios::binary); if(!out) fail("cannot write " + partial.string());
            for(uint64_t at = 0; at < uint64_t(size);)
            {
                const auto n = ::pread(file, buffer.data(), size_t(std::min<uint64_t>(uint64_t(size) - at, buffer.size())), int64_t(at));
                if(n < 0 && errno == EINTR) continue;
                if(n <= 0 || length() != size) fail("the file changed while it was read: " + name);
                hash.add(buffer.data(), size_t(n)); out.write(buffer.data(), n); at += uint64_t(n);
            }
            if(::pread(file, buffer.data(), 1, size) != 0) fail("the file changed while it was read: " + name);
            if(!out.flush()) fail("cannot write " + partial.string());
        }
        const auto sha = hash.hex();
        const auto relative = sha.substr(0, 16) + "/" + name;
        const auto target = fs::path(library.path) / relative;
        if(!fs::exists(target)) { fs::create_directories(target.parent_path()); fs::rename(partial, target); gone.p.clear(); }
        if(hashOf("user", library.path, relative) != sha) fail("imported copy does not match: " + name);
        library.files = index("user").size();
        return {"user", relative, sha};
    }

    std::vector<Library> Store::libraries() const
    {
        std::lock_guard lock(mutex_); loaded_ = false; load();
        std::vector<Library> result;
        for(const auto& [id, l] : libraries_) { auto copy = l; copy.files = index(id).size(); result.push_back(copy); }
        return result;
    }

    bool Store::locate(const fs::path& directory, std::string& library, std::string& relative) const
    {
        std::lock_guard lock(mutex_); loaded_ = false; load();
        std::error_code ec; const auto path = fs::canonical(directory, ec); if(ec) return false;
        for(const auto& [id, l] : libraries_)
        {
            const auto base = fs::weakly_canonical(l.path, ec); // the path may pass through a link, as macOS's /var does
            const auto [end, at] = std::mismatch(base.begin(), base.end(), path.begin(), path.end());
            if(ec || end != base.end()) continue;
            library = id; relative = fs::relative(path, base).generic_string(); if(relative == ".") relative.clear();
            return true;
        }
        return false;
    }

    SamplePacks& Store::samples() const
    {
        std::lock_guard lock(mutex_);
        if(!samples_) samples_ = std::make_unique<SamplePacks>(root() / "samples");
        return *samples_;
    }
    Waveforms& Store::waveforms() const
    {
        std::lock_guard lock(mutex_);
        if(!waveforms_) waveforms_ = std::make_unique<Waveforms>(root() / "waveforms");
        return *waveforms_;
    }
    Store::SampleLocation Store::resolveSample(const std::string& id)
    {
        const auto at = samples().find(id);
        if(!at) fail("sample " + id + " is not installed");
        return {at->pack.string(), at->offset, at->length, at->preload};
    }

    fs::path Store::resolve(Ref& ref) const
    {
        if(std::string handler, id; contentRef(ref.path, handler, id))
        {
            // The digest of such a reference is its item's id (RFC 0009), not a file's hash.
            if(!ref.sha256.empty() && ref.sha256 != id) fail(ref.path + ": its digest is not its id");
            ref.sha256 = id;
            if(handler == "sample")
            {
                if(const auto at = samples().find(id)) return at->pack;
                fail("sample " + id + " is not installed");
            }
            const auto file = waveforms().path(id);
            for(const auto& sample : waveforms().samples(id))
                if(!samples().find(sample)) fail("waveform " + id + " names sample " + sample + ", which is not installed");
            return file;
        }

        // RFC 0052's resolve rule: a model reference resolves to its document only at steps 1 and 2.
        // Step 3 is a reported change for the plugin's chooser, never a silent resolve to another hash.
        const auto colon=ref.path.find(':');
        if(ref.library.empty() && colon!=std::string::npos){
            const auto type=ref.path.substr(0,colon),id=ref.path.substr(colon+1);
            if(validModelReference(type,id,ref.sha256)){
                if(items){
                    std::vector<oscairn_item_t> listed(OSCAIRN_ITEMS_MAX);
                    const auto count=std::min<uint32_t>(items(type.c_str(),0,listed.data(),static_cast<uint32_t>(listed.size())),OSCAIRN_ITEMS_MAX);
                    for(int step=1;step<=2;++step)for(uint32_t n=0;n<count;++n){
                        const auto& item=listed[n];
                        const auto itemId=std::string(item.id,strnlen(item.id,sizeof item.id));
                        const auto itemHash=std::string(item.sha256,strnlen(item.sha256,sizeof item.sha256));
                        if((step==1 && itemId==id && itemHash==ref.sha256) || (step==2 && itemHash==ref.sha256))
                            return fs::path(std::string(item.path,strnlen(item.path,sizeof item.path)));
                    }
                }
                fail(ref.path+" not installed or its hash does not match");
            }
        }
        std::lock_guard lock(mutex_); load();
        checkRelative(ref.path);
        if(!libraries_.count(ref.library)) { loaded_ = false; load(); } // registered by another process since
        const auto found = libraries_.find(ref.library);
        if(found != libraries_.end())
        {
            std::error_code ec; const auto base = fs::weakly_canonical(found->second.path, ec); // compared with a canonical file
            const auto file = ec ? fs::path() : fs::canonical(base / ref.path, ec);
            if(!ec)
            {
                const auto [end, at] = std::mismatch(base.begin(), base.end(), file.begin(), file.end());
                if(end != base.end()) fail(ref.path + " is outside library " + found->second.name);
                if(!fs::is_regular_file(file)) fail(ref.path + " is not a file");
                const auto hash = hashOf(ref.library, base, ref.path);
                if(ref.sha256.empty() || ref.sha256 == hash) { ref.sha256 = hash; return file; }
            }
        }
        // Identical bytes anywhere satisfy a reference with a known hash (RFC 0009 decisions).
        if(!ref.sha256.empty())
            for(const auto& [id, l] : libraries_)
                for(const auto& [path, e] : index(id))
                {
                    if(e.sha256 != ref.sha256) continue;
                    std::error_code ec; const auto file = fs::path(l.path) / path;
                    if(fs::is_regular_file(file, ec) && hashOf(id, l.path, path) == ref.sha256) return file;
                }
        if(found == libraries_.end()) fail(ref.path + " not found: library " + ref.library + " is not registered");
        std::error_code ec;
        if(fs::exists(fs::path(found->second.path) / ref.path, ec)) fail(ref.path + " changed since it was saved (library " + found->second.name + ")");
        fail(ref.path + " not found in library " + found->second.name + " (" + fs::path(found->second.path).generic_string() + ")");
    }
    std::string Store::resolve(const std::string& library, const std::string& path, std::string& hash)
    {
        Ref ref{library, path, hash}; const auto file = resolve(ref); hash = ref.sha256; return file.string();
    }
}
