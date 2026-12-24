// SPDX-License-Identifier: AGPL-3.0-or-later
#pragma once
#include <kick_clap/Host.h>
#include "oscairn/samples.h"
#include <filesystem>
#include <map>
#include <memory>
#include <mutex>
#include <string>
#include <vector>

// Sound assets as dependencies (docs/rfcs/0009-sound-assets-and-dependencies.md): files that
// plugins read, identified by SHA-256, found in registered folders or the user library and
// never copied into a Performance. Control thread only; a mutex guards against misuse.
namespace oscairn::assets
{
    using Ref = kick::clap::AssetReference; // path is relative to the library
    struct Library { std::string id, name, path, fingerprint; size_t files = 0; };

    std::string sha256File(const std::filesystem::path& file);
    std::string sha256(std::string_view bytes);
    // Dotted versions compared part by part, numbers as numbers: is a older than b?
    bool older(const std::string& a, const std::string& b);

    // What an asset library's package says of it, kept beside its tree (AssetLibraries/<id>/.terms,
    // and its license texts in .licenses/): its license, and whether it was installed only because
    // a plugin package needed it (a cleanup candidate once nothing uses it; RFC 0006). Installed
    // again by hand, a library is no longer a dependency only; installed again as a dependency, a
    // library installed by hand stays so.
    struct LibraryTerms { std::string license; bool dependency = false; std::filesystem::path licenses; };

    class Store final : public kick::clap::AssetResolver
    {
    public:
        // root holds the registry, file indexes and the user library. Empty: OSCAIRN_DATA_HOME,
        // else the platform's per-user data directory, followed by "assets".
        explicit Store(std::filesystem::path root = {});
        // Registers a folder used in place (re-registering rescans it) and returns its ID: `id`
        // when given (an installed asset library's), else the folder's earlier one or a new one.
        std::string registerFolder(const std::filesystem::path& folder, const std::string& id = {});
        // Asset libraries from asset packages (RFC 0009): each file kept once by its SHA-256 in
        // store/<sha256> under root, and a read-only tree of hard links to them (copies where a
        // link cannot be made) at <root's parent>/AssetLibraries/<id>/<version>/<path>, the data
        // folder's, registered under the library's ID. One version per library: installing
        // another builds the new tree beside the old, moves it into place and removes the old.
        // Each `from` file (already checked by its caller) is moved into the store when the store
        // lacks it. The id and version must be plain names, each path a safe relative path.
        struct LibraryFile { std::string path, sha256; std::filesystem::path from; };
        // What its package says of it (LibraryTerms above).
        using Terms = LibraryTerms;
        // `staged`: the tree stageLibrary made of these files (off the control thread, on the data
        // folder's file system), moved into place whole; empty: made here.
        void installLibrary(const std::string& id, const std::string& version, const std::string& name, const std::vector<LibraryFile>& files, const Terms& terms = {}, const std::filesystem::path& staged = {});
        // The files into the store, as installLibrary keeps them, and a tree of links to them at
        // `tree`: the slow part of an install (a file at a time), which may run on another thread.
        void stageLibrary(const std::vector<LibraryFile>& files, const std::filesystem::path& tree) const;
        Terms libraryTerms(const std::string& id) const;
        // The IDs of the libraries installed from asset packages.
        std::vector<std::string> installedLibraries() const;
        // The SHA-256 of each file a library's index lists.
        std::vector<std::string> hashes(const std::string& id) const;
        // Removes an installed library's tree and registration; its stored files stay until sweep.
        void removeLibrary(const std::string& id);
        // The stored files no installed library's tree links to any more, and partial ones left by an
        // install cut short: their count and bytes, removed when `remove`. A tree copied where a
        // link could not be made never needs the stored file, so it counts as unlinked too.
        std::pair<size_t, uint64_t> sweep(bool remove);
        // Saved Performances outside the library (performance.save's folders), with the references
        // each had when saved, so a removal knows them while the folder is away (an unmounted drive).
        // Adding one drops the entries whose folder is gone from a folder still there.
        void addRoot(const std::filesystem::path& folder, const std::vector<Ref>& references);
        std::map<std::filesystem::path, std::vector<Ref>> roots() const;
        // The installed version of a library from an asset package, empty when none is.
        std::string libraryVersion(const std::string& id) const;
        // Its tree when a version at least minVersion (empty: any) is installed, else empty.
        std::string libraryRoot(const std::string& id, const std::string& minVersion) const override;
        // Copies one file into the user library; the original can then be moved or deleted.
        Ref import(const std::filesystem::path& file);
        // A file a plugin made or chose (oscairn.assets draft 3, LV2 state paths): referenced where
        // it is when a registered or installed library holds it, else imported.
        // Over maxCreatedBytes it is refused.
        Ref create(const std::string& file) override;
        static constexpr uint64_t maxCreatedBytes = uint64_t(512) << 20;
        // A file a plugin worker made, by a descriptor the engine opened (`name` its file name): copied into the user
        // library, read once through the descriptor, refused over maxCreatedBytes or when it changes while read.
        Ref createOpened(int file, const std::string& name) override;
        std::vector<Library> libraries() const;
        // A registered library containing this absolute directory, and the directory's path in it.
        bool locate(const std::filesystem::path& directory, std::string& library, std::string& relative) const;
        // The local file for ref, verified. An empty sha256 accepts the current file and is filled
        // in; a given sha256 must match, and may be satisfied by identical bytes in any library.
        // A reference to a sample or waveform by its id ("sample:<id>", "waveform:<id>", samples.h)
        // resolves through the stores below, whatever its library: a sample to its pack, a waveform
        // to its file once every sample it names is installed. Its sha256 is the id, filled in when
        // empty, refused when another.
        std::filesystem::path resolve(Ref& ref) const;
        std::string resolve(const std::string& library, const std::string& path, std::string& sha256) override;
        SampleLocation resolveSample(const std::string& id) override;
        // The samples and waveforms installed here: root's samples/ and waveforms/.
        SamplePacks& samples() const;
        Waveforms& waveforms() const;
        const std::filesystem::path& root() const;
    private:
        mutable std::unique_ptr<SamplePacks> samples_; // made on first use, as root is found
        mutable std::unique_ptr<Waveforms> waveforms_;
        struct Entry { uintmax_t size; int64_t modified; std::string sha256; };
        using Index = std::map<std::string, Entry>; // relative path → entry
        mutable std::filesystem::path root_;
        mutable std::mutex mutex_;
        mutable std::map<std::string, Library> libraries_;
        mutable std::map<std::string, Index> indexes_;
        mutable bool loaded_ = false;
        void load() const;
        void save() const;
        Index& index(const std::string& id) const;
        void saveIndex(const std::string& id) const;
        std::string hashOf(const std::string& id, const std::filesystem::path& base, const std::string& relative) const;
        Library& user() const;
    };
}
