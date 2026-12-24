// SPDX-License-Identifier: AGPL-3.0-or-later
//
// The Rust worker host (core/engine/rust/src/worker_host; #23 stage 2) as a PluginHost, and plugin_host.h's worker functions
// over it (WorkerHost.cpp, which it replaced, is kept as recorded vectors). A thin face while the engine and the Session are C++
// (as plugin_host.cpp's ClapHost is over the Rust CLAP host): the node's description kept in the C++ types, its WorkerTiming,
// and the AssetResolver's answers to a worker, the rest the Rust host's. It goes with the C++ Session.
#include "Worker.h"
#include "worker_host.h"
#include "clap_host.h"
#include "oscairn/realtime.h"
#include <oscairn-clap/widget-data.h>
#include <algorithm>
#include <cmath>
#include <filesystem>
#include <string_view>
#ifdef _WIN32
#include "posix_win32.h"
#else
#include <fcntl.h>
#include <sys/stat.h>
#include <unistd.h>
#endif

namespace oscairn
{
    namespace
    {
        using namespace worker;

        [[noreturn]] void fail()
        {
            int kind = 0;
            const std::string message = oscairn_worker_host_error(&kind);
            if(kind == 1) throw std::invalid_argument(message);
            throw std::runtime_error(message);
        }
        void check(bool ok) { if(!ok) fail(); }
        void keep(void* to, const char* bytes, size_t size) { static_cast<std::string*>(to)->assign(bytes, size); }
        template<class T> void append(void* to, const T* item) { static_cast<std::vector<T>*>(to)->push_back(*item); }
        // The calling audio thread's deadline for the Rust host (realtime.h's workerDeadline), steady_clock nanoseconds.
        int64_t deadline() noexcept { return std::chrono::duration_cast<std::chrono::nanoseconds>(workerDeadline.time_since_epoch()).count(); }

        // What the Rust host is lent: a node's WorkerTiming, and an AssetResolver's answer to a worker's request.
        BlockTiming& measurement(void* t, uint32_t which)
        {
            auto& timing = *static_cast<WorkerTiming*>(t);
            BlockTiming* all[] = {&timing.roundTrip, &timing.collect, &timing.wake, &timing.run, &timing.cpu};
            return *all[which < 5 ? which : 0];
        }
        // A file a worker asks to make an asset of: only one in the temporary folder, where a plugin writes what it makes.
        // Anything else the engine would copy into the user library and so hand back to a worker that could not read it
        // itself (once workers are sandboxed, #648). Opened once, here, and read only through that descriptor: the worker
        // can neither grow it nor swap in a link or a FIFO after the check.
        struct Opened
        {
            int fd = -1; std::string name;
            Opened() = default;
            Opened(Opened&& o) noexcept : fd(o.fd), name(std::move(o.name)) { o.fd = -1; }
            ~Opened() { if(fd >= 0) ::close(fd); }
        };
        Opened madeByWorker(const std::string& file, [[maybe_unused]] uint32_t user)
        {
            namespace fs = std::filesystem;
            const auto refuse = [&](const char* why) { throw std::runtime_error(std::string(why) + file); };
            Opened opened; opened.name = fs::path(file).filename().string();
            std::error_code e;
            const auto temp = fs::temp_directory_path(e);
            if(e) refuse("no temporary folder for ");
#ifdef _WIN32
            // Shared for reading only: while it is open no one writes, renames or deletes it. Its final path, by the handle,
            // must be in the temporary folder's, and it a plain file (no reparse point).
            const auto finalPath = [](HANDLE h) {
                std::wstring p(32768, L'\0');
                p.resize(GetFinalPathNameByHandleW(h, p.data(), DWORD(p.size()), FILE_NAME_NORMALIZED));
                return p;
            };
            const HANDLE folder = CreateFileW(temp.c_str(), FILE_READ_ATTRIBUTES, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, nullptr, OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS, nullptr);
            if(folder == INVALID_HANDLE_VALUE) refuse("no temporary folder for ");
            auto base = finalPath(folder); CloseHandle(folder);
            if(!base.empty() && base.back() == L'\\') base.pop_back();
            const HANDLE h = CreateFileW(fs::path(file).c_str(), GENERIC_READ, FILE_SHARE_READ, nullptr, OPEN_EXISTING, FILE_FLAG_OPEN_REPARSE_POINT, nullptr);
            if(h == INVALID_HANDLE_VALUE) refuse("cannot open (missing, or still open for writing): ");
            FILE_ATTRIBUTE_TAG_INFO tag{};
            const auto at = finalPath(h);
            const bool plain = GetFileInformationByHandleEx(h, FileAttributeTagInfo, &tag, sizeof tag) && GetFileType(h) == FILE_TYPE_DISK
                && !(tag.FileAttributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT));
            const bool inside = !base.empty() && at.size() > base.size() + 1 && _wcsnicmp(at.c_str(), base.c_str(), base.size()) == 0 && at[base.size()] == L'\\';
            if(!plain || !inside) { CloseHandle(h); refuse("a plugin worker may make assets only of files in the temporary folder: "); }
            opened.fd = _open_osfhandle(intptr_t(h), _O_RDONLY | _O_BINARY);
            if(opened.fd < 0) { CloseHandle(h); refuse("cannot open "); }
            return opened;
#else
            // Each component below the folder opened from the last, links not followed, the file without waiting (a FIFO).
            const auto asked = fs::path(file).lexically_normal();
            for(const auto& folder : {temp, fs::path("/tmp")})
                for(auto base : {folder, fs::canonical(folder, e)})
                {
                    base = base.lexically_normal(); if(!base.has_filename()) base = base.parent_path();
                    const auto relative = asked.lexically_relative(base);
                    if(base.empty() || relative.empty() || *relative.begin() == ".." || *relative.begin() == ".") continue;
                    int at = ::open(base.c_str(), O_RDONLY | O_DIRECTORY | O_CLOEXEC);
                    for(auto part = relative.begin(); at >= 0 && part != relative.end();)
                    {
                        const auto name = part->string(); const bool last = ++part == relative.end();
                        const int next = name == ".." ? -1 : ::openat(at, name.c_str(), O_RDONLY | O_NOFOLLOW | O_CLOEXEC | (last ? O_NONBLOCK : O_DIRECTORY));
                        ::close(at); at = next;
                    }
                    opened.fd = at;
                    struct stat info{};
                    if(at < 0 || ::fstat(at, &info) != 0 || !S_ISREG(info.st_mode))
                        refuse("a plugin worker may make assets only of plain files (no link, folder or FIFO) in the temporary folder: ");
                    // Not another worker's, nor one of root's linked in.
                    if(user && info.st_uid != user) refuse("a plugin worker may make assets only of its own files: ");
                    return opened;
                }
            refuse("a plugin worker may make assets only of files in the temporary folder: ");
            return opened; // not reached
#endif
        }
        void answer(void* assets, uint32_t user, const char* request, size_t size, oscairn_worker_keep give, void* to)
        {
            auto* resolver = static_cast<kick::clap::AssetResolver*>(assets);
            const auto kind = request[0];
            Reader r; r.data.assign(request, size); r.at = 1;
            std::string answer;
            try
            {
                if(kind == LibraryRoot)
                {
                    const auto library = r.str(), minVersion = r.str();
                    answer = std::string(1, Done) + Writer().str(resolver->libraryRoot(library, minVersion)).data;
                }
                else if(kind == ResolveSample)
                {
                    const auto at = resolver->resolveSample(r.str());
                    answer = std::string(1, Done) + Writer().str(at.pack).u64(at.offset).u64(at.length).u64(at.preload).data;
                }
                else if(kind == CreateAsset)
                {
                    const auto file = madeByWorker(r.str(), user);
                    const auto ref = resolver->createOpened(file.fd, file.name);
                    answer = std::string(1, Done) + Writer().str(ref.library).str(ref.path).str(ref.sha256).data;
                }
                else
                {
                    const auto library = r.str(), file = r.str(); auto sha256 = r.str();
                    const auto local = resolver->resolve(library, file, sha256);
                    answer = std::string(1, Done) + Writer().str(local).str(sha256).data;
                }
            }
            catch(const std::exception& e) { answer = std::string(1, Failed) + e.what(); }
            give(to, answer.data(), answer.size());
        }
        const oscairn_worker_host_calls calls{
            [](void* t, uint32_t which, int64_t ns, int64_t at, int64_t cpu) { measurement(t, which).record(ns, at, cpu); },
            [](void* t) { return static_cast<WorkerTiming*>(t)->starts.load(std::memory_order_relaxed); },
            [](void* t) { static_cast<WorkerTiming*>(t)->warmUp(); },
#ifdef OSCAIRN_COST_COUNTERS
            [](void* t, uint32_t which, uint64_t n) {
                auto& timing = *static_cast<WorkerTiming*>(t);
                std::atomic<uint64_t>* all[] = {&timing.handed, &timing.copied, &timing.wakes, &timing.sleeps};
                if(which < 4) WorkerTiming::add(*all[which], n);
            },
#else
            nullptr, // the engine carries no counting
#endif
            answer};

        class RustWorkerHost final : public PluginHost
        {
        public:
            explicit RustWorkerHost(oscairn_worker_node* node) : node_(node)
            {
                oscairn_worker_host_bind(node_, &timing_);
                // The description as WorkerHost's constructor read it, the node's index left out.
                std::string description;
                oscairn_worker_host_description(node_, keep, &description);
                Reader r; r.data = std::move(description);
                descriptor_.path = r.str(); descriptor_.id = r.str(); descriptor_.name = r.str(); descriptor_.vendor = r.str();
                descriptor_.version = r.str(); descriptor_.description = r.str();
                for(auto n = r.u32(); n--;) descriptor_.features.push_back(r.str());
                for(auto n = std::min(r.u32(), 64u); n--;) { const auto lane = r.u32(); descriptor_.lanes.emplace_back(lane, r.str()); }
                parameters_ = readParameters(r);
                inputs_ = readPorts(r); outputs_ = readPorts(r);
                noteInputs_ = r.u32(); noteOutputs_ = r.u32();
                for(uint32_t i = 0; i < noteInputs_; ++i) clapNotes_.push_back(r.u8());
                state_ = r.u8(); contexts_ = r.u32(); r.u8();
                window_ = r.u8(); snapshots_ = r.u8(); ringOut_ = r.u8(); savesSounds_ = r.u8();
                voiceBudget_ = r.u8(); honorsVolume_ = r.u8();
                sysexIn_ = r.u8(); sysexOut_ = r.u8();
                wants_ = r.u8();
                revision_ = oscairn_worker_host_parameter_revision(node_);
            }
            ~RustWorkerHost() override { oscairn_worker_host_free(node_); }
            RustWorkerHost(const RustWorkerHost&) = delete;
            RustWorkerHost& operator=(const RustWorkerHost&) = delete;
            const oscairn_worker_node* node() const noexcept { return node_; }

            bool hasWindow() const override { return window_; }
            void showWindow(bool show, const std::string& title) override { check(oscairn_worker_host_show_window(node_, show, title.data(), title.size())); }
            std::string failure() const override { std::string s; oscairn_worker_host_failure(node_, keep, &s); return s; }
            // An info rescan keeps the parameters and their order: the description's copy read again when it moved.
            void service() override
            {
                oscairn_worker_host_service(node_);
                if(const auto revision = oscairn_worker_host_parameter_revision(node_); revision != revision_)
                {
                    std::string blob;
                    if(!oscairn_worker_host_parameters(node_, keep, &blob)) return;
                    Reader r; r.data = std::move(blob);
                    try { parameters_ = readParameters(r); revision_ = revision; } catch(const std::exception&) {}
                }
            }
            uint64_t parameterRevision() const noexcept override { return revision_; } // moves once parameters_ holds the rescan
            uint64_t valueRevision() const noexcept override { return oscairn_worker_host_value_revision(node_); }
            bool supportsState() const noexcept override { return state_; }
            void saveState(const std::string& directory) override { check(oscairn_worker_host_save_state(node_, directory.data(), directory.size())); }
            void loadState(const std::string& directory) override { check(oscairn_worker_host_load_state(node_, directory.data(), directory.size())); }
            void saveSnapshot(const std::string& directory) override { check(oscairn_worker_host_save_snapshot(node_, directory.data(), directory.size())); }
            // The scan helper's listing (RFC 0005): the plugin's provider never runs in the worker, nor in this process.
            std::vector<PresetInfo> presets() override { return scanPluginPresets(descriptor_.path, descriptor_.id); }
            void loadPreset(const std::string& uri) override { check(oscairn_worker_host_load_preset(node_, uri.data(), uri.size())); }
            void loadSnapshot(const std::string& directory) override { check(oscairn_worker_host_load_snapshot(node_, directory.data(), directory.size())); }
            std::shared_ptr<PluginHost> createEffectContext() override
            {
                auto* context = oscairn_worker_host_create_effect_context(node_);
                if(!context) fail();
                return std::make_shared<RustWorkerHost>(context);
            }
            std::optional<oscairn_effect_resources_t> effectResources() const override
            {
                oscairn_effect_resources_t r{};
                const int n = oscairn_worker_host_effect_resources(node_, &r);
                if(n < 0) fail();
                if(!n) return {};
                return r;
            }
            std::optional<oscairn_memory_t> declaredMemory() const override
            {
                oscairn_memory_t m{};
                const int n = oscairn_worker_host_declared_memory(node_, &m);
                if(n < 0) fail();
                if(!n) return {};
                return m;
            }
            void setMemoryRoom(uint64_t bytes) override { check(oscairn_worker_host_set_memory_room(node_, bytes)); }
            void setActiveOutputs(uint64_t ports) override { oscairn_worker_host_set_active_outputs(node_, ports); }
            uint32_t soundContextCapacity() const noexcept override { return contexts_; }
            std::vector<oscairn_sound_context_info_t> soundContexts() const override
            {
                std::vector<oscairn_sound_context_info_t> r;
                check(oscairn_worker_host_sound_contexts(node_, append<oscairn_sound_context_info_t>, &r));
                return r;
            }
            uint32_t prepareSound(const std::string& name, const std::vector<oscairn_sound_parameter_t>& values, const std::string& state, const std::string& preset,
                                  const std::string& sfz, const std::string& library, const std::string& directory) override
            {
                uint32_t id = 0;
                check(oscairn_worker_host_prepare_sound(node_, name.data(), name.size(), values.data(), uint32_t(values.size()), state.data(), state.size(),
                                                        preset.data(), preset.size(), sfz.data(), sfz.size(), library.data(), library.size(),
                                                        directory.data(), directory.size(), &id));
                return id;
            }
            static bool answered(int n) { if(n < 0) fail(); return n != 0; }
            bool selectSound(uint32_t id, int16_t channel) override { return answered(oscairn_worker_host_select_sound(node_, id, channel)); }
            bool discardSound(uint32_t id, bool cutTail) override { return answered(oscairn_worker_host_discard_sound(node_, id, cutTail)); }
            bool voiceBudget() const noexcept override { return voiceBudget_; }
            bool honorsVolume() const noexcept override { return honorsVolume_; }
            void setVoiceLimits(uint32_t limit, const oscairn_voice_budget_context_t* contexts, uint32_t count) noexcept override
            {
                oscairn_worker_host_set_voice_limits(node_, limit, contexts, count);
            }
            uint32_t voiceReport(double& voiceCost, const oscairn_voice_budget_note_t*& notes, uint32_t& count) const noexcept override
            {
                return oscairn_worker_host_voice_report(node_, &voiceCost, &notes, &count);
            }
            uint32_t importanceReport(const oscairn_voice_budget_importance_t*& lists) const noexcept override { return oscairn_worker_host_importance_report(node_, &lists); }
            bool preparesSnapshots() const noexcept override { return snapshots_; }
            bool savesSounds() const noexcept override { return savesSounds_; }
            void saveSound(uint32_t id, const std::string& directory) override { check(oscairn_worker_host_save_sound(node_, id, directory.data(), directory.size())); }
            std::vector<oscairn_sound_parameter_t> soundValues(uint32_t id) const override
            {
                std::vector<oscairn_sound_parameter_t> r;
                check(oscairn_worker_host_sound_values(node_, id, append<oscairn_sound_parameter_t>, &r));
                return r;
            }
            bool ringsOut() const noexcept override { return ringOut_; }
            bool chokeRetiring() override { return answered(oscairn_worker_host_choke_retiring(node_)); }
            std::array<uint32_t, 16> prepareSnapshot(const std::string& directory) override
            {
                std::array<uint32_t, 16> ids{};
                check(oscairn_worker_host_prepare_snapshot(node_, directory.data(), directory.size(), ids.data()));
                return ids;
            }
            void setAssets(kick::clap::AssetResolver* assets) noexcept override { const auto table = oscairn_clap_assets_of(assets); oscairn_worker_host_set_assets(node_, assets ? &table : nullptr); }
            std::vector<kick::clap::AssetReference> assetDependencies() const override
            {
                std::vector<kick::clap::AssetReference> refs;
                check(oscairn_worker_host_asset_dependencies(node_, [](void* to, const char* l, size_t ln, const char* p, size_t pn, const char* s, size_t sn, bool optional) {
                    static_cast<std::vector<kick::clap::AssetReference>*>(to)->push_back({std::string(l, ln), std::string(p, pn), std::string(s, sn), optional}); }, &refs));
                return refs;
            }
            bool hasItemChoice() const noexcept override { return oscairn_worker_host_has_item_choice(node_); }
            void setItem(const std::string& picker, const std::string& type, const oscairn_item_t* item) override
            {
                check(oscairn_worker_host_set_item(node_, picker.data(), picker.size(), type.data(), type.size(), item));
            }
            std::optional<std::pair<std::string, std::string>> getItem(const std::string& picker) const override
            {
                char id[65]{}, sha256[65]{};
                if (!answered(oscairn_worker_host_get_item(node_, picker.data(), picker.size(), id, sha256))) return {};
                return std::pair<std::string, std::string>{id, sha256};
            }
            std::optional<WidgetFeed> widgetFeed(const std::string& name, std::optional<uint32_t> known) const override {
                std::vector<float> values(OSCAIRN_WIDGET_DATA_MAX_LENGTH); uint32_t revision = 0, count = 0;
                const int got = oscairn_worker_host_widget_feed(node_, name.data(), name.size(), known ? &*known : nullptr, &revision, values.data(), &count);
                if (got <= 0) return {};
                if (got == 1) return WidgetFeed{revision, {}};
                values.resize(count);
                return WidgetFeed{revision, std::move(values)};
            }
            const kick::clap::Descriptor& descriptor() const noexcept override { return descriptor_; }
            const std::vector<kick::clap::Parameter>& parameters() const noexcept override { return parameters_; }
            const std::vector<kick::clap::Port>& inputPorts() const noexcept override { return inputs_; }
            const std::vector<kick::clap::Port>& outputPorts() const noexcept override { return outputs_; }
            uint32_t noteInputPorts() const noexcept override { return noteInputs_; }
            uint32_t noteOutputPorts() const noexcept override { return noteOutputs_; }
            bool usesClapNotes(uint32_t port) const noexcept override { return port < clapNotes_.size() && clapNotes_[port]; }
            bool takesSysex() const noexcept override { return sysexIn_; }
            uint32_t wantsEvents() const noexcept override { return wants_; }
            bool emitsSysex() const noexcept override { return sysexOut_; }
            void panic() noexcept override { oscairn_worker_host_panic(node_); }
            bool inWorker() const noexcept override { return true; }
            bool reset() override { return answered(oscairn_worker_host_reset(node_)); }
            void reconfigure(double rate, uint32_t frames) override { check(oscairn_worker_host_reconfigure(node_, rate, frames)); }
            double cpuSeconds() const override { return oscairn_worker_host_cpu_seconds(node_); }
            uint64_t residentBytes() const override { return oscairn_worker_host_resident_bytes(node_); }
            bool asleep() const noexcept override { return oscairn_worker_host_asleep(node_); }
            bool rest(uint32_t frames) noexcept override { return oscairn_worker_host_rest(node_, frames); }
            bool wasReset() const noexcept override { return oscairn_worker_host_was_reset(node_); }
            bool eventsKept() const noexcept override { return oscairn_worker_host_events_kept(node_); }
            bool oneBlockLate() const noexcept override { return oscairn_worker_host_one_block_late(node_); }
            const void* lane() const noexcept override { return oscairn_worker_host_lane(node_); }
            long workerPid() const override { return long(oscairn_worker_host_worker_pid(node_)); }
            double parameterValue(clap_id id) const noexcept override { return oscairn_worker_host_parameter_value(node_, id); }
            std::string parameterText(clap_id id, double value) const override
            {
                std::string s;
                check(oscairn_worker_host_parameter_text(node_, id, value, keep, &s));
                return s;
            }
            bool setParameter(clap_id id, double value) noexcept override { return oscairn_worker_host_set_parameter(node_, id, value); }
            bool sendEvent(const kick::clap::Event& e) noexcept override { return oscairn_worker_host_send_event(node_, &e); }
            bool parameterGesture(clap_id id, bool begin) noexcept override { return oscairn_worker_host_parameter_gesture(node_, id, begin); }
            bool popOutput(kick::clap::Event& event) noexcept override { return oscairn_worker_host_pop_output(node_, &event); }
            uint64_t outputEventDrops() const noexcept override { return oscairn_worker_host_output_event_drops(node_); }
            const kick::clap::Event* outputEvents(uint32_t& count) const noexcept override { return oscairn_worker_host_output_events(node_, &count); }
            WorkerTiming* workerTiming() noexcept override { return &timing_; }
            double blockMicroseconds() const noexcept override { return oscairn_worker_host_block_microseconds(node_); }
            bool blockTimes(float& cpu, float& wait) const noexcept override { return oscairn_worker_host_block_times(node_, &cpu, &wait); }
            uint64_t missedBlocks() const noexcept override { return oscairn_worker_host_missed_blocks(node_); }
            kick::clap::Statistics statistics() const noexcept override { kick::clap::Statistics s; oscairn_worker_host_statistics(node_, &s); return s; }
            InputEvents inputEvents(bool reset) noexcept override { InputEvents e; oscairn_worker_host_input_events(node_, reset, &e.total, &e.largest); return e; }
            bool process(const float* const* inputs, uint32_t ni, float* const* outputs, uint32_t no, uint32_t frames,
                         const kick::clap::Event* events, uint32_t count, const clap_event_transport_t* transport) noexcept override
            {
                return oscairn_worker_host_process(node_, inputs, ni, outputs, no, frames, events, count, transport, deadline(), workerDeadlineOnly);
            }
            bool startProcess(const float* const* inputs, uint32_t ni, float* const* outputs, uint32_t no, uint32_t frames,
                              const kick::clap::Event* events, uint32_t count, const clap_event_transport_t* transport) noexcept override
            {
                return oscairn_worker_host_start_process(node_, inputs, ni, outputs, no, frames, events, count, transport, deadline(), workerDeadlineOnly);
            }
            bool finishProcess() noexcept override { return oscairn_worker_host_finish_process(node_, deadline(), workerDeadlineOnly); }
            bool groupable() const noexcept override { return !oscairn_worker_host_one_block_late(node_); }
            bool handed() const noexcept override { return oscairn_worker_host_handed(node_); }
            // RFC 0045's plugin groups: each route's source a node of this face (groupable), named to the Rust host by its node.
            bool startGrouped(const GroupRoute* routes, uint32_t n, const float* const* inputs, uint32_t ni, float* const* outputs, uint32_t no, uint32_t frames,
                              const kick::clap::Event* events, uint32_t count, const clap_event_transport_t* transport) noexcept override
            {
                std::array<oscairn_worker_group_route, maxGroupRoutes> list{};
                const uint32_t k = std::min(n, maxGroupRoutes);
                for(uint32_t i = 0; i < k; ++i)
                {
                    const auto& r = routes[i];
                    list[i] = {static_cast<const RustWorkerHost*>(r.source)->node(), r.sourceOutputs, r.sourceChannels, r.from, r.to, r.gain, r.start, r.end, r.live, r.first};
                }
                if(n > maxGroupRoutes) return startProcess(inputs, ni, outputs, no, frames, events, count, transport);
                return oscairn_worker_host_start_grouped(node_, list.data(), k, inputs, ni, outputs, no, frames, events, count, transport, deadline(), workerDeadlineOnly);
            }

        private:
            oscairn_worker_node* node_;
            WorkerTiming timing_;
            uint64_t revision_ = 0; // the parameters' revision parameters_ holds
            kick::clap::Descriptor descriptor_;
            std::vector<kick::clap::Parameter> parameters_;
            std::vector<kick::clap::Port> inputs_, outputs_;
            uint32_t noteInputs_ = 0, noteOutputs_ = 0, contexts_ = 0;
            std::vector<uint8_t> clapNotes_;
            bool state_ = false, window_ = false, snapshots_ = false, ringOut_ = false, savesSounds_ = false, voiceBudget_ = false, honorsVolume_ = false;
            bool sysexIn_ = true, sysexOut_ = true;
            uint8_t wants_ = 3;
        };
    }

    uint64_t workerRequests() noexcept { return oscairn_worker_host_requests(); }
    uint64_t workerFailures() noexcept { return oscairn_worker_host_failures(); }
    ReplyBound::ReplyBound(std::chrono::milliseconds stall) noexcept : previous_(std::chrono::milliseconds(oscairn_worker_host_reply_bound(uint64_t(stall.count())))) {}
    ReplyBound::~ReplyBound() { oscairn_worker_host_reply_bound(uint64_t(previous_.count())); }
    void setWorkerServiceInterval(std::chrono::milliseconds interval) noexcept { oscairn_worker_host_set_service_interval(interval.count()); }
    std::chrono::milliseconds workerServiceInterval() noexcept { return std::chrono::milliseconds(oscairn_worker_host_service_interval()); }

    std::shared_ptr<PluginHost> loadPluginInWorker(const std::string& program, const std::string& path, const std::string& id,
                                                   double sampleRate, uint32_t maxFrames, ProcessingMode mode, uint64_t memoryLimit, uint64_t memoryRoom,
                                                   kick::clap::AssetResolver* assets)
    {
        oscairn_worker_host_init(&calls);
        // RFC 0045: the policy's plugin hosts and chains, and this thread's group; an own-host entry ending in ".*" names a
        // publisher (every plugin whose ID starts with what comes before it).
        const auto& policy = placementPolicy();
        const auto& group = placementGroup();
        const bool own = policy.ownHost.count(id) || std::any_of(policy.ownHost.begin(), policy.ownHost.end(), [&](const std::string& o) {
            return o.size() > 2 && o.ends_with(".*") && id.starts_with(std::string_view(o).substr(0, o.size() - 1)); });
        const auto table = oscairn_clap_assets_of(assets);
        auto* node = oscairn_worker_host_load(program.data(), program.size(), path.data(), path.size(), id.data(), id.size(), sampleRate, maxFrames,
                                              mode == ProcessingMode::Offline, memoryLimit, memoryRoom, policy.hosts, policy.chain, own,
                                              group.key.data(), group.key.size(), group.alone, assets ? &table : nullptr);
        if(!node) fail();
        return std::make_shared<RustWorkerHost>(node);
    }

    void setPluginCost(const std::string& pluginId, double share) { oscairn_worker_host_set_plugin_cost(pluginId.data(), pluginId.size(), share); }
    size_t checkWorkers() { return oscairn_worker_host_check_workers(); }
    void prestartWorkers(double sampleRate, uint32_t maxFrames, size_t count)
    {
        const auto& policy = placementPolicy();
        if(policy.worker.empty() || policy.hosts) return; // no workers, or the pool's resident hosts
        oscairn_worker_host_init(&calls);
        oscairn_worker_host_prestart(policy.worker.data(), policy.worker.size(), sampleRate, maxFrames, policy.memoryLimit, policy.chain, count);
    }
    void dropSpareWorkers() { oscairn_worker_host_drop_spares(); }
    void lendAssets(kick::clap::AssetResolver* assets, void (*use)(void* context, const void* table, AssetAnswer answer), void* context)
    {
        const auto table = oscairn_clap_assets_of(assets);
        use(context, assets ? &table : nullptr, answer);
    }
    std::vector<PluginHostInfo> pluginHosts()
    {
        std::vector<PluginHostInfo> result;
        oscairn_worker_host_plugin_hosts(
            [](void* to, int64_t pid, bool pooled, double cost) { static_cast<std::vector<PluginHostInfo>*>(to)->push_back({long(pid), pooled, {}, cost}); },
            [](void* to, const char* id, size_t size) { static_cast<std::vector<PluginHostInfo>*>(to)->back().plugins.emplace_back(id, size); }, &result);
        return result;
    }
}
