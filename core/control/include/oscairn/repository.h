// SPDX-License-Identifier: AGPL-3.0-or-later
#pragma once
#include <atomic>
#include <cstdint>
#include <filesystem>
#include <functional>
#include <memory>
#include <optional>
#include <string>
#include <string_view>
#include <vector>

// A package repository as a device reads it (RFC 0031): repository.json, the root, signed by the
// index key in repository.sig; the index key, signed by the root key; the index, named in the
// root by its hash; and package files (blobs), named by theirs. Every byte is untrusted until it
// verifies, and every refusal says why.
namespace oscairn::repository
{
    // Where a repository's files come from: a folder (a disk, a USB drive or a share), or the web.
    class Source
    {
    public:
        virtual ~Source() = default;
        // A small file whole, refused past maxBytes.
        virtual std::string read(const std::string& path, uint64_t maxBytes) = 0;
        // A blob of `size` bytes and this SHA-256 into the file `to`, resuming what an interrupted
        // fetch left there; one that does not verify is refused and removed.
        // `here`, when set, is told how many of its bytes are in `to` as they arrive.
        virtual void fetch(const std::string& sha256, uint64_t size, const std::filesystem::path& to, const std::function<void(uint64_t)>& here = {}) = 0;
        // The file itself, where it can be read in place (a folder): no copy is made first.
        virtual std::filesystem::path local(const std::string&) { return {}; }
        // Where else the root says its files are, once it verifies: mirrors (copies of the whole
        // tree) and the blob base (blobs at <blobBase><ab>/<sha256>).
        virtual void places(const std::vector<std::string>&, const std::string&) {}
    };
    // A repository in a folder: the same tree a web host serves, blobs under blobs/<ab>/.
    std::unique_ptr<Source> folder(const std::filesystem::path& root);

    // An HTTP(S) GET of `url` from byte `from` (a Range request when not 0), following
    // redirects; the body goes to `sink` as it arrives, with the status, and it returns false to
    // stop. Returns the status (200, or 206 for a range), or throws when the server cannot be
    // reached. The core links no TLS: the host provides this (hosts/audio: libcurl on Linux, NSURLSession on macOS).
    using Transport = std::function<int(const std::string& url, uint64_t from, const std::function<bool(int status, const char* data, size_t size)>& sink)>;
    void setTransport(Transport transport);
    // A repository on the web at `base` (ending in '/'): the root and index from there, the index
    // from the mirrors when it is not; blobs from the mirrors in turn, then the blob base, then
    // the base itself, each checked by its hash, the next tried when one does not verify. A
    // download cut short is resumed with a Range request. `cancel`, when set, stops it.
    std::unique_ptr<Source> web(const std::string& base, const std::atomic<bool>* cancel = nullptr);

    struct Version
    {
        std::string version, channel, yanked, needs;    // needs: requires.oscairn, the oldest Oscairn it runs on, empty for any
        std::string manifestSha256, piecesSha256;       // its manifest (its identity) and its pieces list, each a blob
        uint64_t piecesSize = 0;
        bool code = false;                              // it brings plugin builds
        std::vector<std::string> platforms;             // those it has builds for
        uint64_t size = 0, installed = 0;               // on this platform: download, and installed
        std::vector<std::pair<std::string, uint64_t>> types;          // items of each type and plugins by format, as the index counts them
        std::vector<std::pair<std::string, std::string>> dependencies; // requires.packages: each package ID and the least version
        std::optional<std::pair<std::string, std::string>> modelsFor;  // RFC 0052: soft relation to a plugin package (id, optional least version)
        // The platforms with a ready-made archive (RFC 0031): each in `platforms` the index's
        // noExport leaves; one empty name for a package with no builds whose archive exists.
        std::vector<std::string> exports;
        // Index version 2 (RFC 0050): the release is a package with parts, its manifest and its
        // signature named by hash and size (no pieces), and its assets and library parts listed:
        // kind, role, ID, version, items (a library's), size and installed.
        uint64_t manifestSize = 0, signatureSize = 0;
        std::string signatureSha256;
        struct TypedItem { std::string type, id, sha256; };
        struct Part { std::string kind, role, id, version; uint64_t items = 0, size = 0, installed = 0; std::vector<TypedItem> typed; };
        std::vector<Part> parts;
    };
    // A piece of a release (RFC 0031, "Pieces: the format"): a blob by its SHA-256 and size, the
    // bytes its entries restore to, its type ("file", the entry itself; "zip", its entries at or
    // under `path`), the archive path it restores to, and the platform of the build it holds,
    // empty for what every platform shares.
    struct Piece { std::string sha256, type, path, platform; uint64_t size = 0, installed = 0; };
    // A pieces list's JSON read and checked: format oscairn.repository-pieces version 1, each piece
    // whole, its path a safe archive path given once, its platform a known one; refused otherwise.
    std::vector<Piece> pieces(const std::string& json);
    struct Package { std::string id, name, summary, license, publisherId, publisherName, publisherKey; std::vector<std::string> tags; std::vector<Version> versions; };
    // A repository's revocation list (RFC 0031, revocations/<sha256>.json, named in its root by its
    // hash and so signed with it): each entry with its reason and date (YYYY-MM-DD). keys: publisher
    // keys revoked (`key`, 64 hex digits); versions: package versions withdrawn (`id`, `version`);
    // builds: plugin builds revoked by their digest as manifests list it (`sha256`).
    struct Revoked { std::string key, id, version, sha256, reason, date; };
    struct Revocations { std::vector<Revoked> keys, versions, builds; };
    // A revocation list's JSON read and checked; one that is not whole and well formed is refused.
    Revocations revocations(const std::string& json);
    // The revocation lists kept in a folder (<repository>.revocations.json, beside the kept index); one
    // that no longer reads (damaged on disk) is left out until the next listing keeps it again.
    std::vector<Revocations> keptRevocations(const std::filesystem::path& folder);
    // format: the index's version, 2 for packages with parts (RFC 0050).
    struct Index { std::string repository, name, rootKey, indexKey, blobBase; uint64_t serial = 0, format = 1; std::vector<std::string> mirrors; std::vector<Package> packages;
                   Revocations revoked; std::string revocationsJson; }; // its revocation list, read and as published
    // Whether a repository ID can name a file: letters, digits, '.', '-' and '_', at most 64, not starting with '.'.
    bool plainId(const std::string& id);

    // Reads and checks the root, the index key and the index. `trusted` holds the root keys this
    // device trusts for repositories and `revoked` the keys it has revoked (public keys, hex).
    // rootKey is set to the root's key as soon as it is read, and name to the root's name once
    // its signatures verify, so a refusal for an untrusted one can offer it to the user by both
    // (an untrusted root whose signatures do not verify is refused for that). The revocation list the
    // root names is read and checked by its hash: one missing or malformed refuses the repository, as
    // does one revoking the root's own root or index key. With a `cache` folder, an index key revoked by a list kept there
    // from this root key is refused too, whatever the new root's list says; and the index last read from this repository
    // is kept there: used again while the root's serial is the same, and brought up to date by
    // the delta the root names from its serial, else fetched whole (RFC 0031). `expected`, when not
    // empty, holds the only root keys this source may have (the key recorded for a known
    // repository's address): a root with another is refused, naming both, before anything of it is
    // checked further or kept.
    Index open(Source& source, const std::vector<std::string>& trusted, const std::vector<std::string>& revoked, std::string& rootKey,
               std::string& name, const std::filesystem::path& cache = {}, const std::vector<std::string>& expected = {});

    // Why this device cannot install a version, or empty: it needs a newer system than `system`,
    // or brings code with no build for `platform`.
    std::string incompatible(const Version& v, const std::string& system, const std::string& platform);
    // Dotted versions compared part by part, numbers as numbers: is a older than b?
    bool older(const std::string& a, const std::string& b);
    // A blob's path in a repository: blobs/<first two hex digits>/<sha256>.
    std::string blobPath(const std::string& sha256);
    // A gzip file's contents, refused past maxBytes or when its CRC or length does not hold.
    std::string gunzip(std::string_view gz, uint64_t maxBytes);
}
