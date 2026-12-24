// SPDX-License-Identifier: AGPL-3.0-or-later
#pragma once
#include "Host.h"
#include <atomic>
#include <filesystem>
#include <map>

// Plugin discovery for C++ callers: the Rust host's (core/clap-host/rust/src/discovery.rs and isolated.rs), through
// core/plugin-host/src/clap_discovery.cpp; a scan crosses in the scan wire format (encodeScan).
namespace kick::clap {
struct ScanFailure { std::string path, message; };
struct ScanResult { std::vector<Descriptor> plugins; std::vector<ScanFailure> failures; };
std::vector<std::filesystem::path> defaultSearchPaths();
std::vector<std::filesystem::path> findBinaries(const std::vector<std::filesystem::path>& roots, const std::string& extension = ".clap");
// Loads native code. Only call in the scanner worker or with a trusted fixture. With presets,
// also indexes each plugin's presets (indexPresets), its providers finding asset libraries through assets.
ScanResult inspect(const std::filesystem::path& binary, bool presets = false, const AssetResolver* assets = nullptr);
// Runs the scanner helper's --presets mode on one binary: a fresh preset index for it, with
// the scan's timeout, crash isolation and stderr capture, so a slow or hung preset provider
// runs in another process and this one waits at most presetTimeoutMilliseconds. False with
// the reason in failure. Call it off any thread that must keep answering.
bool indexPresetsWithHelper(const std::filesystem::path& helper, const std::filesystem::path& binary,
                           uint32_t timeoutMilliseconds, ScanResult& result, std::string& failure);
// That isolation for any helper program (arguments[0], run with the rest): a process group of its
// own, its stdout kept up to maxOutput bytes, the last 2 KiB of its stderr (newlines as spaces),
// and a stdin pipe it can watch (watchParentPipe). It is killed with its group at the timeout,
// when canceled, when its output passes maxOutput, or when memoryOf(its pid), read every 10 ms or
// so, passes memoryLimit (0: no limit; a spike between two readings is not seen). Exited: it
// ended with status 0. Linux and macOS (NoLaunch elsewhere). Call it off any thread that must
// keep answering.
struct IsolatedRun {
    enum Outcome { Exited, Failed, TimedOut, Canceled, Oversized, OverMemory, NoPipe, NoLaunch } outcome = NoLaunch;
    std::string output, stderrTail;
};
IsolatedRun runIsolated(const std::vector<std::string>& arguments, uint32_t timeoutMilliseconds, size_t maxOutput,
                        const std::atomic<bool>* canceled = nullptr, uint64_t memoryLimit = 0, uint64_t (*memoryOf)(long pid) = nullptr);
// Scanner-helper side of that isolation: watch the stdin pipe runHelper hands the helper and
// exit when its launcher dies, so a hung provider never leaves the helper running on alone.
// Call at the start of a --worker/--presets run.
void watchParentPipe();
#ifdef _WIN32
// The rest of it on Windows, before the helper loads anything: a Job Object of its own with at most
// `memory` bytes committed per process, which ends what a plugin started with the helper. False: not done.
bool confineHelper(uint64_t memory);
#endif
// That helper's too, first of all, before it starts a thread or loads a plugin: started as root (Linux, the devices) it
// becomes a user of its own with no privileges. False, the reason on stderr: it could not, and must end.
bool dropRoot();
// Each binary is inspected by a fresh helper process with timeout/crash isolation; one whose
// library offers preset discovery has its presets indexed by a second helper process with its
// own timeout (presetTimeoutMilliseconds), so a failed index leaves its plugins listed.
ScanResult scan(const std::vector<std::filesystem::path>& roots,
                const std::filesystem::path& scannerExecutable,
                uint32_t timeoutMilliseconds = 5000,
                const std::atomic<bool>* canceled = nullptr, const std::string& extension = ".clap",
                uint32_t presetTimeoutMilliseconds = 15000);
std::string encodeScan(const ScanResult&);
bool decodeScan(const std::string&, ScanResult&);

// CLAP preset discovery (RFC 0005, Presets). The presets a plugin library offers for each of
// pluginIds: inside the plugin, and files of the declared types in the declared places, each
// under the plugins it names (one naming none is listed for all). Runs plugin code: call it off
// the audio thread. Stops at maxPresets, and starts no new read after budgetMilliseconds;
// either, and a provider that does not initialize, is noted in problems. With assets, the
// indexer answers oscairn.assets (draft 2) with library_root, so a provider can declare an
// installed asset library's folder as a location.
struct PresetIndex { std::map<std::string, std::vector<Preset>> presets; std::vector<std::string> problems; };
constexpr size_t maxPresets = 4096, maxPresetNameBytes = 255, maxPresetLocationBytes = 4096;
PresetIndex indexPresets(const clap_plugin_entry_t* entry, const std::vector<std::string>& pluginIds, uint32_t budgetMilliseconds = 10000, const AssetResolver* assets = nullptr);
} // namespace kick::clap
