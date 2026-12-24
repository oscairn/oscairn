// SPDX-License-Identifier: AGPL-3.0-or-later
// The file halves of packages.cpp, preinstall.cpp and versions.cpp: what they read and write in the
// data folder, apart from the Session. Declared here so the files vectors (tests/files_vectors.cpp,
// RFC 0049 step 2) can call them; the Session calls them as before.
#pragma once
#include "oscairn/control.h"
#include "oscairn/repository.h"
#include <cstdint>
#include <filesystem>
#include <map>
#include <mutex>
#include <optional>
#include <set>
#include <string>
#include <vector>

namespace oscairn::files {
// packages.cpp: repositories.json, the revocation lists kept beside each repository's index, and withdrawals.
struct Known { std::map<std::string,std::map<std::string,uint64_t>> seen; std::map<std::string,uint64_t> unkeyed; std::vector<Control::Repository> added; std::map<std::string,bool> enabled; };
constexpr size_t maxAdded=256; // the repositories a user may add, and repositories.json's that are read
Known readKnown();
void writeKnown(const Known& k);
void see(const std::string& rootKey,const std::string& repository,uint64_t serial,const std::vector<std::string>& trusted);
extern const Control::Repository official;
bool web(const std::string& a);
std::string addressOf(std::string a);
Control::Repository checked(const Control::Repository& in,const std::string& origin);
const Control::Repository* knownAs(const std::vector<Control::Repository>& known,const std::string& source,const std::string& rootKey);
std::vector<std::string> recordedKeys(const std::vector<Control::Repository>& known,const std::vector<Control::Repository>& ships,const std::string& source,const std::filesystem::path& snapshot);
void keepRevocations(const repository::Index& index);
std::vector<repository::Revocations> keptRevocations(const std::string& rootKey);
void keepMirrors(const Control::Repository& r,const std::vector<std::string>& mirrors);
std::vector<std::string> keptMirrors(const Control::Repository& r);
struct Lists { std::vector<repository::Revocations> own, official; std::string ownName, officialName; };
Control::Withdrawal withdrawal(const Lists& l,const std::string& id,const std::string& version,const std::vector<std::string>& signers,const std::vector<std::string>& builds={});
std::string withdrawnSaying(const std::string& id,const std::string& version,const Control::Withdrawal& w);
// The repositories this device knows: those it ships (the official one first), then the user's, each named apart.
std::vector<Control::Repository> listed(std::vector<Control::Repository> shipped,bool hideOfficial);

// preinstall.cpp: preinstalled.json.
struct Record { std::vector<std::string> releases; std::vector<Control::PreinstalledPackage> packages; };
Record readRecord();
void writeRecord(const Record& r);
void rememberPreinstalled(const Control::PreinstalledPackage& p,const std::string& release);

// versions.cpp: the plugin store's builds, the publisher's claim, and the moves' journals under Moves/.
std::map<std::string, std::filesystem::path> storedBuilds(const std::string& format, const std::string& id, const std::string& version);
std::optional<Control::VersionClaim> claimFor(const Control::PluginVersion& p, const std::string& to, const std::set<std::string>& trusted);
std::string insideData(const std::filesystem::path& folder);
struct MovesLock
{
    int fd = -1;
    std::lock_guard<std::mutex> guard; // one at a time in this process too
    MovesLock();
    ~MovesLock();
    MovesLock(const MovesLock&) = delete;
    MovesLock& operator=(const MovesLock&) = delete;
    bool held() const { return fd >= 0; }
    void require() const;
};
struct Journal
{
    std::string move, date, state; Control::PluginVersion plugin; std::string to;
    struct Item { std::string id, kind, revision, path; };
    std::vector<Item> items;
    std::vector<std::string> undoing;
};
void removeMoveDir(const std::filesystem::path& dir);
Journal readJournal(const std::string& move);
void writeJournal(const Journal& j);
std::set<std::string> settleSwap(Journal& j);
std::set<std::string> settleUndo(Journal& j);
}
