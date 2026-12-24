// SPDX-License-Identifier: AGPL-3.0-or-later
#pragma once
#include "oscairn/item_types.h"
#include "oscairn/signing.h"
#include <filesystem>
#include <map>
#include <optional>
#include <string>
#include <tuple>
#include <vector>

namespace oscairn
{
    /// A license expression naming the GPL, LGPL or AGPL, any version (package.cpp).
    bool copyleft(const std::string& license);

    /// A library or an exported Performance as one archive file (RFC 0021, RFC 0006): a zip
    /// holding library.json, the manifest, its items' folders under Performances/ and Sounds/, as
    /// the library keeps them, the samples they use under Assets/, each named by its SHA-256, and
    /// the plugins they use under Plugins/, a build per platform. Every file's SHA-256 is in the
    /// manifest and checked when it is extracted. Items, plugin builds and the whole archive can
    /// each be signed (signing.h); every signature there must verify.
    struct Package
    {
        // An item: kind "performance" or "sound", its ID and name, its folder in the archive, and
        // signatures over its content hash (signing::itemMessage).
        struct Item { std::string kind, id, name, path; std::vector<signing::Signature> signatures = {}; };
        // A plugin's build for one platform (platform()): its folder or file in the archive, its
        // digest (bundleDigest) and its publishers' signatures (signing::buildMessage). cpu and
        // memory: its declared estimate (RFC 0025), as oscairn-plugin-check measures it on that
        // platform: its busiest block's share of the block's time and the bytes it holds; 0 for
        // none. A device counts a plugin it has not measured itself at this, not at a default.
        // license, sourceUrl and sourceRevision: the build part's own, empty when it has none (the package's then).
        struct Build { std::string platform, path, sha256; std::vector<signing::Signature> signatures = {}; double cpu = 0; uint64_t memory = 0; std::string license = {}, sourceUrl = {}, sourceRevision = {}; };
        // absent: the platforms whose builds the manifest lists and the archive leaves out, as an
        // archive made for one device may (RFC 0031); those builds are not in `builds`.
        // opensStateFrom and soundChanges: the publisher's claim (RFC 0043), empty for none: the
        // oldest version of the same format and ID whose saved state this one opens (both dotted
        // numbers, opensStateFrom not newer), and what may sound different from those (at most
        // 1,000 bytes; empty: the same sound). Signed by library.sig only.
        struct Plugin { std::string format, id, version, name; std::vector<Build> builds; std::vector<std::string> absent = {}; std::string opensStateFrom = {}, soundChanges = {}; };
        std::string id, name;
        // "library"; "performance" or "sound" for an exported item; "plugin" for a plugin package,
        // which holds plugin builds and no items; "asset" for an asset package, which holds an
        // asset library and nothing else. Apps are to be another kind, with their own list.
        std::string kind = "library";
        std::vector<Item> items;
        std::vector<Plugin> plugins;
        // The item types it declares (RFC 0023 step 3), read from Types/<package ID>/<file>.json,
        // each owned by the package ID in its path; filled by readPackage.
        std::vector<ItemType> types = {};
        // Its license (an SPDX expression) and where its source is: an https:// URL and the exact
        // commit or tag. A plugin package needs a license, and one under the GPL, LGPL or AGPL
        // needs the source and its license texts and notices under Licenses/ (their §6).
        std::string license, sourceUrl, sourceRevision;
        // An asset package (kind "asset", RFC 0009): an asset library whose ID is the package's,
        // its version, and each file under Assets/ by its path there, SHA-256 and size.
        struct AssetFile { std::string path, sha256; uint64_t size = 0; };
        std::string assetVersion;
        std::vector<AssetFile> assets;
        // A plugin package's asset libraries, each by ID and the least version it needs.
        struct Dependency { std::string id, version; };
        std::vector<Dependency> assetDependencies;
        // The packages it needs, of any kind, each by ID and the least version (dependencies.packages):
        // installed first from a repository, said when missing from a file.
        std::vector<Dependency> packageDependencies = {};
        // The files of the types a handler keeps (samples and waveforms, RFC 0023), each
        // <type folder>/<id><extension>, in the archive's order: writePackage packs them last, in
        // this order (one sound's samples together); readPackage lists them as the archive has them.
        std::vector<std::string> contents = {};
        std::map<std::string, std::string> files; // each file's SHA-256 by its path; filled by writePackage
        signing::Signature signature;              // library.sig, the whole archive's over the manifest; an empty key for none
        std::string manifestSha256;                // the manifest's, as read: a package's identity (RFC 0006)
    };

    // The largest manifest read, in an archive or an installed library. A library of thousands of
    // items lists every file's hash (a converted MONTAGE M library's passes 4 MiB); bounded all
    // the same, as archives are untrusted.
    constexpr uint64_t maxManifestBytes = 64ull << 20;

    // This build's platform: its operating system and CPU, such as "macos-arm64" or "linux-arm64".
    std::string platform();
    // A platform plugin builds are kept for: linux-arm64, linux-x86_64, macos-arm64, macos-x86_64
    // or windows-x86_64. It names a folder in the plugin store, so nothing else is accepted.
    bool knownPlatform(const std::string& name);
    // A version a publisher's claim may name (RFC 0043): one to four dot-separated numbers, such
    // as "0.4.6", compared numerically (assets::older); a CLAP version may be any text.
    bool dottedVersion(const std::string& version);
    // A plugin's folder in the plugin store and in archives, "<id>@<version>" with characters other
    // than letters, digits, '.', '-', '@' and '_' made '_'.
    std::string pluginFolderName(const std::string& id, const std::string& version);
    // This platform's build folder of each plugin in the store (Plugins/<format>/<id>@<version>/<platform>
    // in the data folder), where a plugin scan finds what archives installed.
    std::vector<std::filesystem::path> pluginStoreFolders();
    // A plugin build's digest: a file's SHA-256, or for a bundle (a folder), the SHA-256 of each
    // file's path and SHA-256 in path order. Hidden files (a component starting with '.') are not
    // part of a build and are left out, as archives leave them out.
    std::string bundleDigest(const std::filesystem::path& build);

    // What a plugin build loads from outside the platform's system libraries and the build itself,
    // one line per problem ("<file in the build>: <library or rpath> (why)"); empty when nothing.
    // Reads each Mach-O (thin or fat) and ELF file in the build directly, whatever this platform
    // is. macOS: every LC_LOAD_DYLIB, weak, reexport, lazy and upward library under /usr/lib/ or
    // /System/, or in the bundle through @loader_path or @rpath (an @rpath library found through
    // a system rpath counts as the system's), and every rpath a system folder or @loader_path;
    // @executable_path is the host's folder, so it is outside. Linux: every DT_NEEDED one of the
    // libraries every Oscairn image carries (docs/library-archive.md), or found in the bundle
    // through an $ORIGIN rpath, and no rpath but $ORIGIN's. A file that does not parse is a
    // problem; other files (resources, Windows DLLs) are not checked. Untrusted input: every read
    // is bounds-checked.
    std::vector<std::string> outsideLibraries(const std::filesystem::path& build);

    // A path an archive may hold: relative, plain components, none hidden, `..`, with a backslash,
    // drive or control character, at most 1024 bytes (docs/library-archive.md's reading rules).
    bool safeArchivePath(const std::string& name);
    // Unpacks a zip piece of a release (RFC 0031, "Pieces: the format") into `into`, entry by entry
    // with a fixed buffer: each a safe path at or under `under`, not a link, not written already,
    // at most 2 GiB, at most 1,048,576 of them and `most` bytes in all, each the size it declares.
    // Untrusted: refuses anything else, leaving what it wrote for the caller to remove.
    void unpackPiece(const std::filesystem::path& zip, const std::filesystem::path& into, const std::string& under, uint64_t most);

    // The manifest, library.json, as the archive and an installed library hold it.
    std::string manifestJson(const Package& package);

    // Writes `root` (a folder holding Performances/, Sounds/, Assets/, Plugins/ and Licenses/) and the manifest
    // into a new archive, every file's SHA-256 in it; with `key`, library.sig, signing the whole
    // archive. Refuses an archive that exists; written beside it and moved in once complete.
    void writePackage(const std::filesystem::path& archive, const Package& package, const std::filesystem::path& root, const signing::Key* key = nullptr);
    // Signs an archive whole: rewrites it with library.sig by `key`, replacing any there. The
    // archive is read and checked first, so one whose hashes or signatures do not hold is refused.
    void signPackage(const std::filesystem::path& archive, const signing::Key& key);

    // Extracts an archive into `into`, a folder that must not exist yet, and returns its manifest.
    // The archive is a zip, read in place, or an unpacked package folder (the same tree; hidden
    // files in it are skipped), read by the same rules. Nothing is written unless `into`'s file
    // system has room for every entry and the largest once more.
    // Untrusted input: refuses entries outside library.json, Performances/, Sounds/, Assets/,
    // Plugins/ and Licenses/, an asset package with items or plugins, without a license or a
    // version, with no files, a file listed twice or not plain, not in the archive, not the size
    // or SHA-256 it lists, or a file under Assets/ it does not list; asset dependencies anywhere
    // but in a plugin package, or not plain; a plugin package without a license, or under the GPL, LGPL or AGPL
    // without its source (an https:// URL and a commit or tag) and a file under Licenses/, paths that climb out or are absolute, links, duplicates, more than 1,048,576 entries
    // or 64 MiB of names, more than 8 GiB in all, an entry over 2 GiB or a manifest over maxManifestBytes (as declared; each file extracted must be the
    // size it declares), a file whose SHA-256 is not the manifest's or that the manifest does not
    // list, a plugin build whose digest is not its own, and a manifest whose ID or an item's is
    // not a plain folder name (1 to 64 letters, digits, `.`, `-` and `_`, starting with a letter
    // or digit and not ending in `.`), or whose items or builds are
    // not in the archive, not for a knownPlatform, or whose build is not a .clap or .lv2 bundle,
    // a plugin listed twice (several plugins may list one bundle's path: a bundle holding them all),
    // and a signature that does not verify (each
    // build's over its listed digest, library.sig over the manifest, each item's over its content
    // hash). On refusal `into` is removed. With `into` empty, nothing is extracted: the same
    // checks but the hashes and the items' signatures (listed, unchecked), and the manifest.
    // A build the manifest lists for a platform other than `device` may be absent, with the files
    // under its path: such a build is left out of `builds` and its platform named in `absent`
    // (RFC 0031, an archive made for one device). One for `device` must be there; an empty
    // `device` allows any to be absent. A build that is there is checked whole either way.
    // A package of format 4 (RFC 0050) is read by the Rust reader and returned as the version 3 package it holds (packageView).
    // The version 3 path is the last archive reader in C++ and only this C++ Session's (the Rust one refuses version 3): it
    // goes with format 3 (#799) or with this Session (#23), whichever is first.
    Package readPackage(const std::filesystem::path& archive, const std::filesystem::path& into, const std::string& device = platform());

    /// A package of format version 4 (RFC 0050, docs/library-archive.md "Version 4"): one signed
    /// manifest listing typed parts, read by the Rust reader (core/package/rust), which checks the
    /// manifest, the listings and every blob. Each part as its manifest gives it: kind "build",
    /// "assets", "library" or "licenses" (any other refuses the package), optional (only a library
    /// part may be), its listing's SHA-256 (its identity) and size, the bytes it installs, and per
    /// kind its platform and builds, or its ID, version, name, license and items. root: where it
    /// was staged, empty when it was not read; files: each file's path in it and SHA-256.
    struct Package4
    {
        struct Build { std::string format, id, version, path, sha256; std::vector<signing::Signature> signatures; double cpu = 0; uint64_t memory = 0; };
        struct Part
        {
            std::string kind; bool optional = false; std::string listing; uint64_t listingSize = 0, installed = 0;
            std::string platform, id, version, name, license, sourceUrl, sourceRevision; std::vector<Build> builds; std::vector<Package::Item> items;
            std::vector<signing::Signature> signatures; // an app part's (oscairn-app-1), verified by the reader
            std::filesystem::path root; std::vector<std::pair<std::string, std::string>> files;
        };
        // Each plugin: assets, the asset libraries it needs (ID and least version); the claim as in version 3.
        struct Plugin { std::string format, id, version, name, opensStateFrom, soundChanges; std::vector<Package::Dependency> assets; };
        std::string id, name, release, license, sourceUrl, sourceRevision;
        std::vector<Package::Dependency> dependencies; // dependencies.packages
        std::optional<Package::Dependency> modelsFor; // RFC 0052: soft relation to the plugin package (id, optional least version)
        std::vector<Plugin> plugins;
        std::vector<Part> parts;
        signing::Signature signature; // library.sig, verified over the manifest; an empty key for none
        std::string manifestSha256;
    };
    // Where a format 4 package's blobs are: the container (a .olib or a package folder), blob
    // stores (folders of <sha256> files) and blob trees (folders holding blobs/<ab>/<sha256>, a
    // folder repository's).
    struct PackageSource { std::filesystem::path container; std::vector<std::filesystem::path> stores, trees; };
    // The manifest alone, checked, when `container` is a format 4 container; nullopt when it is
    // not one (a version 3 archive), and a refusal when it is one whose manifest does not hold.
    // A part whose listing the container lacks has the root "-"; the others none.
    std::optional<Package4> openPackage4(const std::filesystem::path& container);
    // A part already held on this device (or superseded), matched by its full identity so a
    // listing held under one part never skips a different part reusing the same listing hash.
    // builds: a build part's plugins (format, ID, version), as it has no ID of its own (#585).
    using BuildKeys = std::vector<std::tuple<std::string, std::string, std::string>>;
    struct HeldPart { std::string kind, id, version, platform, listing; BuildKeys builds = {}; };
    // Whether `part` holds exactly these builds, in any order (none, for a part that is not a build).
    bool holdsBuilds(const Package4::Part& part, const BuildKeys& builds);
    // The blobs a download must still fetch to read the parts this device needs (its platform's
    // builds, every other required part and the optional parts named), by SHA-256 and size: the
    // listings first, then once they are there what they name.
    // skip: parts the device has already, by full part identity: not needed.
    std::vector<std::pair<std::string, uint64_t>> missingBlobs(const PackageSource& source, const std::string& device, const std::vector<std::string>& optional, const std::vector<HeldPart>& skip = {});
    // Reads and checks the package whole and stages each part it holds into `into` (which must not
    // exist), its kept listing written to `keep` as <sha256>.json. The parts this device needs must
    // be there; another platform's build or an optional part not named may be absent, and is
    // checked whole when it is there. On refusal `into` is removed.
    Package4 readPackage4(const PackageSource& source, const std::filesystem::path& into, const std::string& device, const std::vector<std::string>& optional, const std::filesystem::path& keep = {}, const std::vector<HeldPart>& skip = {});
    // A staged library part as the version 3 package its install takes (kind "library"): its
    // items, the item types it declares under Types/, the files of handler-kept types and every
    // file's SHA-256, each item checked as readPackage checks one: in its type's folder, its
    // signatures verifying, a setlist naming only Performances the part holds.
    Package libraryPart(const Package4& package, const Package4::Part& part);
    // A read package's staged parts as the version 3 packages the installer takes, each in a folder
    // of its own under the folder readPackage4 staged into (an install removes its folder): every
    // build part read (only this device's when thisPlatformOnly) as one plugin package, with the
    // licenses part under Licenses/; each assets part read as an asset package, its own Licenses/
    // or else the licenses part beside it; each library part read (libraryPart). part: the index of
    // the part in the manifest. A required library naming an item only an optional part holds is refused.
    struct StagedParts
    {
        struct Unit { size_t part = 0; Package package; std::filesystem::path into; };
        std::optional<Unit> plugins;
        std::vector<Unit> assets, libraries;
    };
    StagedParts stageParts(const Package4& package, const std::filesystem::path& into, bool thisPlatformOnly);
    // A package of format 4 seen as the version 3 package readPackage returns, for its readers that are not the installer
    // (the item types' and plugin check's): its own library part's items (every library part's when
    // none is its own) at their paths, its plugins and each build there is under Plugins/<format>/<id@version>/<platform>/,
    // an asset library alone as an asset package, its licenses under Licenses/; with `into`, that tree staged there.
    Package packageView(const std::filesystem::path& archive, const std::filesystem::path& into, const std::string& device, const Package4& opened);
    // Writes a new package of format 4 at `out` through the Rust writer: `manifest` is its manifest's text, each part's listing,
    // installed bytes and build digests filled in from the folder at the same index of `folders`; signed whole by `key` when given.
    void writePackage4(const std::filesystem::path& out, const std::string& manifest, const std::vector<std::filesystem::path>& folders, const signing::Key* key = nullptr);
    // A `.olib` of format 4 signed whole by `key` again, its manifest and blobs unchanged (signPackage's for that format).
    void signPackage4(const std::filesystem::path& archive, const signing::Key& key);
}
