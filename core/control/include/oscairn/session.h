// SPDX-License-Identifier: AGPL-3.0-or-later
#pragma once

#include "oscairn/control.h"
#include "oscairn/assets.h"
#include "oscairn/busiest_load.h"
#include "oscairn/parts.h"
#include "oscairn/physical_controls.h" // ControlInput
#include "oscairn/library.h"
#include "oscairn/layout.h"
#include "oscairn/signing.h"
#include "oscairn/sound_context.h"

#include <array>
#include <chrono>
#include <condition_variable>
#include <mutex>
#include <thread>
#include <memory>
#include <atomic>
#include <map>
#include <optional>
#include <deque>
#include <set>
#include <functional>
#include <span>
#include <tuple>

struct json_value_s; // sheredom/json.h: the document readers' parsed values

namespace oscairn
{
    struct Package; // package.h
    struct Package4;
    struct HeldPart;
    struct StagedParts;
    class ControllerInput; // controller_input.h
    /// Device-independent graph session. Construct/configure/service/destroy on the
    /// control thread. One audio thread calls process(); stop it before destruction.
    /// The caller owns audio I/O, MIDI capture, clocks, output buffers and scheduling.
    class Session final : public Control
    {
    public:
        static constexpr uint32_t maxInputEvents = 256;
        static constexpr uint32_t maxClockEvents = 1024;
        static constexpr size_t noteQueueCapacity = 128;
        static constexpr size_t commandCapacity = 4096;
        static constexpr size_t historyCapacity = 4096;

        // mode Offline: the plugins are told clap.render offline (oscairn-plugin-check, which renders faster than real time).
        Session( double sampleRate, uint32_t maxFrames, Lv2BufferLimits lv2Buffers = {}, AudioLayout audio = {}, ProcessingMode mode = ProcessingMode::Realtime );
        ~Session() override; // keeps this device's measurements (RFC 0025)
        Control& control() noexcept { return *this; }
        const Control& control() const noexcept { return *this; }
        // The folder of the plugins bundled with the app (the engine's --plugins), where a document's
        // plugin not at its saved path or in the store is looked for by format and ID. Set before use.
        void setBundledPlugins(const std::filesystem::path& folder) { bundledPlugins_ = folder; }
        // Whether the graph gives notes up for load (RFC 0045's load guard, or a CPU budget set), as the
        // last service() set it. OSCAIRN_LOAD_GUARD=off when the Session is made switches the guard off.
        bool loadGuard() const noexcept { return graph_.voiceBudget() != 0; }

        // Edits are staged; a failed commit leaves the live plan unchanged and the
        // staging area available for correction. Empty names address nodes by ID only.
        void savePerformance(const std::string& directory) override;
        void setBudget(const Budget& budget) override;
        void setShellMemory(uint64_t bytes) override;
        void setAlwaysAvailable(const std::vector<AppMemory>& apps) override;
        Launch launchApp(const AppMemory& app, bool dropNext = false) override;
        void appClosed(const std::string& app) override;
        void reserveApp(const std::string& app, const std::string& reason) override;
        void lockApp(const std::string& app, bool locked) override;
        void appFront(const std::string& app) override;
        void appEnded(const std::string& app) override;
        void letGoApp(const std::string& app, bool force = false) override;
        void onAppLetGo(std::function<void(const std::string& app)> notify) override { appLetGo_ = std::move(notify); }
        MemoryState memoryState() override;
        Released releaseResidents() override;
        Timing engineTiming(bool reset) override;
        /// Audio thread, after each device callback that rendered: when it started and ended and
        /// the device's period, in nanoseconds on one monotonic clock of the host's (engine.timing).
        void blockTimes(int64_t start, int64_t end, int64_t period) noexcept;
        /// The device (re)started: its next callback is late against none, and the next blocks warm up.
        void audioStarted() noexcept { audioStarted_.store(true, std::memory_order_release); callbackTiming_.warmUp(); latenessTiming_.warmUp(); }
        Estimate estimate(const std::string& directory = {}) override;
        void forgetMeasurements() override;
        std::vector<std::string> exportPerformance(const std::string& file, bool editedSounds = false, const ExportSigning& sign = {}) override;
        std::vector<std::string> exportLibraryItem(const std::string& id, const std::string& file, bool editedSounds = false, const ExportSigning& sign = {}) override;
        std::vector<std::string> exportLibrary(const std::string& file, const std::string& name, const std::vector<std::string>& setlists, const ExportSigning& sign = {}) override;
        Setlist setlist(const std::string& id) override;
        std::string saveSetlist(const Setlist& setlist) override;
        std::vector<LibraryType> libraryTypes() override;
        Control::AssetItems assetItems(const std::string& type, uint32_t maxVersion) override;
        std::vector<ItemChoice> chosenItems(NodeId node) override;
        void chooseItem(NodeId node, const std::string& picker, const std::string& id, const std::string& sha256) override;
        // RFC 0052's itemChoices: a picker's last choice per value of its filter parameter, saved with the node.
        struct StoredChoice { std::string picker; int64_t value = 0; std::string type, id, sha256; bool operator==(const StoredChoice&) const = default; };
        std::vector<std::string> libraryFolders() override;
        void addLibraryFolder(const std::string& folder) override;
        void removeLibraryFolder(const std::string& folder) override;
        std::vector<SigningKey> signingKeys() override;
        SigningKey makeSigningKey(const std::string& name) override;
        void loadPerformance(const std::string& directory, bool fresh = false) override;
        void reloadPerformance() override;
        bool preparePerformance(const std::string& directory) override;
        std::vector<bool> preparePerformances(const std::vector<std::string>& directories) override;
        std::vector<bool> performanceWarmth(const std::vector<std::string>& directories) const override;
        PerformanceInfo performanceInfo() const override {auto i=info_;i.unsaved=unsaved();return i;}
        void setPerformanceInfo(const PerformanceInfo& info) override;
        LibraryResult libraryQuery(const LibraryQuery& query) override;
        void libraryFavorite(const std::string& id,bool favorite) override {library().setFavorite(id,favorite);}
        void libraryTag(const std::string& tag, bool hidden, const std::string& color) override {library().setTag(tag,hidden,color);}
        uint32_t libraryRescan() override {return library().rescan();}
        std::string savePerformanceToLibrary(const std::string& name, bool asNew = false) override;
        void loadPerformanceFromLibrary(const std::string& id, bool fresh = false) override;
        std::string reopenPerformance() override;
        bool inLibrary(const std::string& path) override;
        Archive archiveContents(const std::string& file) override;
        Installed installArchive(const std::string& file, bool asLibrary, const std::vector<std::string>& items = {}, bool acceptUnsignedCode = false, const std::optional<std::vector<std::string>>& optional = std::nullopt) override;
        std::vector<InstalledLibrary> libraries() override;
        void uninstallLibrary(const std::string& library) override;
        std::vector<Control::RemovalWarning> deleteLibraryItem(const std::string& item) override;
        std::vector<InstalledPlugin> installedPlugins() override;
        uint64_t planVersionMove(const PluginVersion& plugin, const std::string& to, const VersionScope& scope) override;
        uint64_t moveVersions(const PluginVersion& plugin, const std::string& to, const std::vector<std::string>& items, bool withoutClaim = false) override;
        VersionJob versionJob(uint64_t id) override;
        std::vector<VersionMove> versionMoves() override;
        std::vector<VersionUndone> undoVersionMove(const std::string& move) override;
        void forgetVersionMove(const std::string& move) override;
        VersionUsed useVersion(const PluginVersion& plugin, const std::string& to, const std::vector<NodeId>& nodes = {}, bool withoutClaim = false) override;
        void keepPlugin(const PluginVersion& plugin, bool keep) override;
        std::vector<UnusedPlugin> removeUnusedPlugins(const std::vector<PluginVersion>& remove = {}) override;
        void removePlugin(const std::string& format, const std::string& id, const std::string& version, const std::string& platform = {}) override;
        void addPluginBuild(const std::string& format, const std::string& id, const std::string& version, const std::string& platform, const std::string& path) override;
        uint64_t listRepository(const std::string& source) override;
        std::vector<FoundItem> findItem(const std::string& type, const std::string& sha256, const std::string& id = {}) override;
        uint64_t installFromRepository(const std::string& source, const std::string& id, const std::string& version = {}, bool acceptUnsignedCode = false, bool replace = false, const std::optional<std::vector<std::string>>& optional = std::nullopt) override;
        uint64_t addPackagePart(const std::string& id, const std::string& part) override;
        std::vector<Control::RemovalWarning> removePackagePart(const std::string& id, const std::string& part) override;
        PackageJob packageJob(uint64_t id) override;
        void cancelPackageJob(uint64_t id) override;
        std::vector<InstalledPackage> installedPackages() override;
        PackageRemoval packageRemoval(const std::string& id, const std::string& version = {}) override;
        std::vector<PackagePart> uninstallPackage(const std::string& id, const std::string& version, const std::vector<std::string>& withUnused, bool allUnused, bool evenIfUsed, bool withData = false) override;
        std::string appStarted(const std::string& app, const std::string& version) override;
        std::string appFailed(const std::string& app, const std::string& version) override;
        void removeAppData(const std::string& app) override;
        void confirmApps(std::map<std::string, AppConsent> grant) override { appConsent_ = std::move(grant); }
        void onAppRunning(std::function<bool(const std::string& app)> running) override { appRunning_ = std::move(running); }
        Preinstall preinstalled() override;
        /// From the host at start, on the control thread: installs the packages the repository
        /// snapshot in `folder` holds, unless this release did already (preinstalled.json in the
        /// data folder); service() moves it on. Nothing happens when the folder is not there.
        void preinstall(const std::filesystem::path& folder);
        std::vector<Repository> repositories() override;
        void addRepository(const Repository& repository) override;
        void removeRepository(const std::string& address) override;
        void setRepositoryEnabled(const std::string& address, bool enabled) override;
        void setDeviceRepositories(const std::vector<Repository>& repositories, bool hideOfficial) override;
        std::vector<TrustedKey> trustedKeys() override;
        void setTrustedKey(const TrustedKey& key) override;
        void removeTrustedKey(const std::string& id) override;
        void auditionStart(const std::string& id, uint32_t part = 0, const std::vector<Compared>& versions = {}) override;
        void auditionStop(bool keep = false) override;
        void auditionSwitch(const std::string& side) override;
        Audition audition() const override { return audition_ ? audition_->what : Audition{}; }
        void libraryEdit(const std::string& id, const PerformanceInfo& info) override;
        std::string libraryCopy(const std::string& id) override;
        SoundSaved savePartAsSound(uint32_t part,const std::string& name,bool asNew = false) override;
        std::vector<std::string> loadSound(uint32_t part,const std::string& id) override;
        uint32_t partFromSound(const std::string& id) override;
        PerformanceContents performanceContents(const std::string& directory) override;
        Imported importPerformance(const std::string& directory, const std::vector<uint32_t>& parts = {}, const std::vector<uint32_t>& scenes = {}) override;
        bool supportsState(NodeId node) const override {return graph_.host(node).supportsState();}
        void saveState(NodeId node,const std::string& directory) override;
        bool hasPluginWindow(NodeId node) const override {return graph_.host(node).hasWindow();}
        void showPluginWindow(NodeId node,bool show,const std::string& title = {}) override {graph_.host(node).showWindow(show,title);}
        std::vector<PresetInfo> presets(NodeId node) override {return graph_.host(node).presets();}
        std::vector<PropertyInfo> properties(NodeId node) const override {return graph_.host(node).properties();}
        bool setProperty(NodeId node,const std::string& uri,const PropertyValue& value) override {edited_.insert(node);return graph_.host(node).setProperty(uri,value);}
        bool requestProperty(NodeId node,const std::string& uri) override {return graph_.host(node).requestProperty(uri);}
        std::optional<PropertyValue> propertyValue(NodeId node,const std::string& uri) const override {return graph_.host(node).propertyValue(uri);}
        Sounds sounds(NodeId node) const override;
        assets::Store& assets() noexcept { return assets_; }
        uint32_t prepareSound(NodeId node,const std::string& name,const std::vector<oscairn_sound_parameter_t>& p,const std::string& state={},const std::string& preset={},const std::string& sfz={},const std::string& library={},const std::string& directory={}) override {edited_.insert(node);return graph_.host(node).prepareSound(name,p,state,preset,sfz,library,directory);} // its sounds changed: not kept unseen at a reload (issue 333)
        AssetFolder registerAssetFolder(const std::string& folder) override {AssetFolder f;if(!assets_.locate(folder,f.library,f.directory))f.library=assets_.registerFolder(folder);return f;}
        kick::clap::AssetReference importAsset(const std::string& file) override {return assets_.import(file);}
        std::vector<AssetLibrary> assetLibraries() const override {std::vector<AssetLibrary> r;for(const auto& l:assets_.libraries())r.push_back({l.id,l.name,l.path,l.files});return r;}
        void uninstallAssetLibrary(const std::string& library) override;
        AssetCollection collectAssets(bool remove) override;
        // What uses an asset library (RFC 0009 step 4), each named: library items, the open
        // Performance, Performances saved outside the library, plugin packages in the store.
        std::vector<std::string> assetLibraryUsers(const std::string& library);
        // The installed packages that name this one in dependencies.packages, as "<id> <version>".
        std::vector<std::string> packageDependents(const std::string& id);
        // Whether a package is installed here at least at `least` (one recorded without a version,
        // installed from a file whose manifest carries none, counts as any).
        bool packageInstalled(const std::string& id, const std::string& least);
        bool selectSound(NodeId node,uint32_t id,int16_t channel=-1) override {edited_.insert(node);return graph_.host(node).selectSound(id,channel);}
        bool discardSound(NodeId node,uint32_t id,bool cutTail=false) override {edited_.insert(node);return graph_.host(node).discardSound(id,cutTail);}
        GraphState graphState() const override;
        NodeId add( const std::string& name, const std::string& path, const std::string& pluginId = {} ) override;
        NodeId addEffectContext(const std::string& name,NodeId source) override;
        NodeId shareInstrument(const std::string& name,NodeId source) override;
        std::optional<oscairn_effect_resources_t> effectResources(NodeId node) const override {return graph_.host(node).effectResources();}
        void replace(NodeId node,const std::string& path,const std::string& pluginId,const std::string& preset = {}) override;
        void remove( NodeId node ) override { remove(node, UserWires::Remove); }
        // Audio and note connections are user wires (parts.h), compiled into graph routes.
        void connectAudio( NodeId from, NodeId to ) override;
        void connectAudio( const AudioConnection& c ) override;
        void disconnectAudio( const AudioConnection& c ) override;
        void connectNotes( NodeId from, NodeId to ) override;
        void disconnectAudio( NodeId from, NodeId to ) override;
        void disconnectNotes( NodeId from, NodeId to ) override;

        // RFC 0011 step 1: parts and wire ownership. Part edits change only their part's wires;
        // user wires stay until removed. Edits are staged, like graph edits.
        uint32_t addPart(const std::string& name, PartInput input = {}, std::optional<uint32_t> output = {}) override;
        void removePart(uint32_t part) override; // its wires; its nodes stay
        void insertIntoPart(uint32_t part, size_t index, NodeId node, ChainPlace place = {}) override;
        void removeFromPart(uint32_t part, NodeId node) override;
        void movePartNode(uint32_t part, size_t from, size_t to, ChainPlace place = {}) override;
        uint32_t addSplit(uint32_t part, size_t index, ChainPlace place = {}, Split::Kind kind = Split::Kind::Copy, NodeId splitter = 0, NodeId joiner = 0) override;
        void removeSplit(uint32_t part, uint32_t split) override;
        uint32_t addLane(uint32_t part, uint32_t split) override;
        void removeLane(uint32_t part, uint32_t split, uint32_t lane) override;
        void setLane(uint32_t part, uint32_t split, uint32_t lane, const Lane& settings) override;
        void setPartInput(uint32_t part, const PartInput& input) override;
        void setPartMidiOut(uint32_t part, const PartMidiOut& midiOut) override;
        MusicalKey key() const override { return key_; }
        void setKey(const MusicalKey& key) override;
        void setPartKey(uint32_t part, const std::optional<MusicalKey>& key) override;
        void setPartOutput(uint32_t part, uint32_t bus, std::optional<uint32_t> port = {}) override; // bus 0: a graph output port
        void setSend(uint32_t part, uint32_t bus, std::optional<double> level) override;            // no level: remove the send
        void setPartLevel(uint32_t part, double level, bool mute) override;
        void setPartName(uint32_t part, const std::string& name) override;
        void setPartSolo(uint32_t part, bool solo) override;
        void setPartPan(uint32_t part, double pan) override;
        void setMaster(double level, double pan) override;
        void setNodeRole(NodeId node, const std::string& role) override;
        History history() const override;
        void recordEdits() override { if(!staged_) record(); }
        void beginStep() override; // undo.cpp
        void endStep() override;
        bool undo() override;
        bool redo() override;
        /// Forgets every step, as opening a Performance does; a host calls it once its startup
        /// graph is built, so undo cannot take that apart. What it has then counts as saved.
        void clearHistory();
        std::vector<PartMeter> partMeters() const override;
        std::vector<WireMeter> wireMeters() const override;
        const std::vector<Part>& parts() const { return parts_; }
        const std::vector<Wire>& wires() const { return wires_; }
        // A user wire between audio ports (channel rules or explicit pairs) or note endpoints.
        uint32_t connectPorts(const Wire& wire) override;
        void disconnectWire(uint32_t wire) override;
        void setNodeEnabled(NodeId node, bool enabled) override;
        void setNodeOffMode(NodeId node, OffMode mode) override;
        void setWireEnabled(uint32_t wire, bool enabled) override;
        // A source's level, pan, mute and solo in its destination input's implicit Mix.
        void setMix(uint32_t wire, double level, double pan, bool mute, bool solo) override;
        void setZones(uint32_t wire, const std::vector<NoteZone>& zones) override;
        uint32_t addScene(const std::string& name) override;
        void storeScene(uint32_t scene) override;
        void selectScene(uint32_t scene) override;
        void removeScene(uint32_t scene) override;
        void setSceneName(uint32_t scene, const std::string& name) override;
        void setSceneUntouched(const std::vector<SceneParameter>& parameters) override;
        void setSceneScope(uint32_t scene, uint32_t scope) override;
        void setSceneTransition(uint32_t scene, uint32_t glide, Scene::Curve curve, Scene::Launch launch) override;
        void setSceneTempo(uint32_t scene, std::optional<double> tempo, double length, Transport::TempoCurve curve) override;
        uint32_t addMacro(const std::string& name, uint32_t part = 0) override;
        void removeMacro(uint32_t macro) override;
        void setMacroName(uint32_t macro, const std::string& name) override;
        void setMacroTargets(uint32_t macro, const std::vector<MacroTarget>& targets) override;
        void setMacro(uint32_t macro, double value) override;
        void setMacroSource(uint32_t macro, NodeId node, uint32_t lane) override;
        void remove(NodeId node, UserWires userWires) override;
        void mapParameter( NodeId from, uint32_t lane, NodeId to, uint32_t param ) override { graph_.mapParamTarget( from, lane, to, param ); staged_ = true; }
        void unmapParameter( NodeId from, uint32_t lane ) override { graph_.unmapParamTarget( from, lane ); staged_ = true; }
        void commit() override;
        /// Call at each control tick (desktop: 5 ms), never on the audio thread.
        void service();
        SessionStatus sessionStatus() const override;
        /// From the host's main loop. A changed list of MIDI inputs re-resolves the parts'
        /// device selectors, applied at once unless edits are staged (then with them).
        void setHostStatus(SessionStatus status);
        AudioDevices audioDevices() override;
        AudioDevices setAudio(const AudioSetting& setting) override;
        /// The host's audio device (AudioEngine): what audioDevices() and setAudio() call; without it they refuse.
        void setAudioHost(std::function<AudioDevices()> list, std::function<AudioDevices(const AudioSetting&)> set) { audioList_ = std::move(list); audioSet_ = std::move(set); }
        /// The device's panel lamps (AudioEngine, on the control thread): what setLamps() calls; without it, not supported.
        Lamps setLamps(const std::vector<Lamp>& lamps) override { return lampHost_ ? lampHost_(lamps) : Lamps{}; }
        void setLampHost(std::function<Lamps(const std::vector<Lamp>&)> host) { lampHost_ = std::move(host); }
        uint64_t changeSequence() const override { return sequence_; }
        Changes changesAfter( uint64_t sequence ) const override;

        NodeId nodeId( const std::string& name ) const override;
        bool hasNode( NodeId node ) const override { return graph_.contains( node ) && !leaving_.count( node ); } // the last Performance's plugins ringing out are not this one's
        bool hasParameter( NodeId node, uint32_t param ) const override;
        std::vector<ParamInfo> parameters( NodeId node ) const override;
        ParamInfo parameterInfo( NodeId node, uint32_t param ) const override;
        double parameter( NodeId node, uint32_t param ) const override;
        std::string parameterText( NodeId node, uint32_t param, double value ) const override;
        std::optional<WidgetFeed> widgetFeed( NodeId node, const std::string& name, std::optional<uint32_t> known ) const override { return graph_.host( node ).widgetFeed( name, known ); }
        bool setParameter( NodeId node, uint32_t param, double value ) override; // an edit (undo.cpp)
        bool parameterGesture( NodeId node, uint32_t param, bool begin ) override;

        // A stop also ends what note effects hold (stopNoteEffects), whether or not the transport was playing.
        void setPlaying( bool playing ) override { playing_.store( playing ); if( !playing ) stopped_.store( true, std::memory_order_release ); }
        // What a stop sends every note effect (a plugin whose notes feed another node: an
        // arpeggiator holding a latched chord) at the next service, straight to the plugin.
        // Release (the default): MIDI CC 123, All Notes Off, on every channel: it stops generating
        // and lets its notes go, ringing through their release. Cut: an all-notes choke (key and
        // channel -1), cutting them. Neither changes its settings (an arpeggiator's Hold stays on).
        enum class StopNoteEffects { Release, Cut };
        void setStopNoteEffects( StopNoteEffects policy ) noexcept { stopPolicy_ = policy; }
        void setTempo( double bpm ) override;
        void rampTempo( double bpm, double length, Transport::TempoCurve curve ) override;
        void setClockSource( Transport::ClockSource source ) override { clockSource_.store( source ); }
        Transport::ClockSource clockSource() const override { return clockSource_.load(); }
        void setClockOutputs( const std::vector<DeviceRule>& devices ) override;
        TransportState transportState() const override;
        uint32_t recordStart( const std::vector<RecordTap>& taps = {}, const std::string& name = {}, const RecordWhen& when = {} ) override;
        void recordStop( uint32_t take ) override;
        std::vector<Take> recordTakes() const override;
        void recordRetro( double seconds, const std::vector<RecordTap>& taps = {} ) override;
        double recordRetroSeconds() const override { return recorder_.retroSeconds(); }
        void setCaptureBuffer( double seconds ) override;
        void setCaptureBufferPolicy( double defaultSeconds, double maxSeconds ) override { captureBufferDefault_ = defaultSeconds; captureBufferMax_ = maxSeconds; }
        double captureBuffer() const override { return captureBuffer_; }
        double captureBufferDefault() const override { return captureBufferDefault_; }
        double captureBufferMax() const override { return captureBufferMax_; }
        std::vector<double> captureBufferChoices() const override;
        uint64_t captureBufferBytes( double seconds ) override;
        void recordDelete( uint32_t take ) override;
        void recordRename( uint32_t take, const std::string& name ) override;
        void recordPlay( uint32_t take ) override;
        void setKeepTempo( bool keep ) override;
        bool keepTempo() const override;
        void setSceneSelect( const std::string& control ) override;
        std::string sceneSelect() const override { return sceneSelect_; }
        Recorder& recorder() noexcept { return recorder_; } // its ring length, disk reserve and test hooks
        bool note( bool on, int key, double velocity, int channel = 0, const std::string& input = {} ) override;
        bool controller( int controller, int value, int channel = 0, const std::string& input = {} ) override;
        // A panel control's pitch bend (0..16383, 8192 centered) and channel pressure (0..127), from the built-in source as a MIDI keyboard's reach the parts.
        bool pitchBend( int value, int channel = 0 );
        bool channelPressure( int value, int channel = 0 );
        void allNotesOff() override { allOff_.store( true, std::memory_order_relaxed ); panic_.store( true, std::memory_order_release ); endRinging_.store( true, std::memory_order_release ); } // the queue overflow's emergency release, every plugin taking notes reset; ringOut ends the last Performance's
        void ignoreMidiInputs( const std::vector<std::string>& names ) override;
        std::vector<MidiPort> midiPorts() override;
        std::vector<MidiPort> chooseMidiPort( const std::string& input, const std::optional<std::vector<std::string>>& profiles ) override;
        std::vector<MidiPort> ignoreMidiPort( const std::string& input, bool ignored ) override;
        /// The host's controllers (AudioEngine's ControllerPorts, RFC 0024): what midiPorts(),
        /// chooseMidiPort() and ignoreMidiPort() call; without it they refuse.
        struct ControllerHost
        {
            std::function<std::vector<MidiPort>()> list;
            std::function<std::vector<MidiPort>( const std::string&, const std::optional<std::vector<std::string>>& )> choose;
            std::function<std::vector<MidiPort>( const std::string&, bool )> ignore;
        };
        void setControllerHost( ControllerHost host ) { controllerHost_ = std::move( host ); }
        /// What the host's controllers add (RFC 0024): their groups after those setControllers()
        /// gives, their ports beside its ports, and inputs left out beside ignoreMidiInputs()'s
        /// (the musician's, a port that duplicates another's, a Mackie Control port the app reads).
        void setHostControllers( std::vector<ControlGroup> groups, std::vector<ControllerPort> ports, std::vector<std::string> ignored );
        PadMap padMap() const override { return padMap_; }
        void setPadMap( const PadMap& map ) override;
        bool pad( uint32_t pad, bool on, double velocity, int channel = 0 ) override;
        bool padPressure( uint32_t pad, double pressure ) override;
        std::vector<AssignmentOverride> assignments() const override;
        void setControllers( const std::vector<ControlGroup>& groups, const std::vector<ControllerPort>& ports ) override;
        void setControlView( const ControlView& view ) override;
        ControllerState controllerState() const override;
        SurfaceView controllerSurface() const;
        LiveValues liveValues() const override;
        /// RFC 0011's instant controls (controller_input.h). A MIDI input thread's message from the
        /// input numbered `source`; never the audio thread. `wake` is called on a MIDI thread when a
        /// move waits for the control thread, which should then call service().
        void controllerMidi( uint8_t source, const uint8_t* bytes, size_t size ) noexcept;
        /// The same for a device panel's own control, by identity ("fader:1"), from any thread but
        /// the audio thread (a device's reader, devices/); false when it played nothing. The
        /// transport's buttons come by their function's name: "play" pressed starts the transport,
        /// "stop" pressed stops it (a take recording goes on), "record" pressed starts a take, or
        /// ends the one recording, as the apps' record button.
        bool controllerControl( const std::string& control, ControlInput input ) noexcept;
        /// The same, for a control the device's map gives a list navigation: with the screen showing
        /// lists (ControlView::lists) it navigates and plays nothing; otherwise it plays what it is
        /// assigned, and navigates only if it plays nothing. The navigation is counted for the apps
        /// (ControllerState::navigation).
        bool controllerControl( const std::string& control, ControlInput input, const Navigation& navigation ) noexcept;
        void setControllerWake( std::function<void()> wake );
        void serviceControllers(); // the control thread, woken: the moves to the model and the parameters to their plugins, and no more of service()
        void assign( const std::string& control, const Assignment& target, uint32_t part = 0, bool passes = false ) override;
        void addAssignment( const std::string& control, const Assignment& target ) override;
        void resetControl( const std::string& control ) override;
        std::vector<ControlState> controlStates( uint32_t part = 0 ) override;
        uint32_t takeUp( uint32_t part, NodeId node = 0 ) override;
        std::vector<std::string> unlinked() const override { return unlinked_; }
        void link( const std::string& control, bool linked ) override;
        void syncUnlinked(); // the controllers' copy of unlinked_
        std::vector<std::string> momentary() const override { return momentary_; }
        void latch( const std::string& control, bool latch ) override;
        bool polyAftertouch() const override { return polyAftertouch_.load( std::memory_order_relaxed ); }
        void setPolyAftertouch( bool poly ) override { polyAftertouch_.store( poly, std::memory_order_relaxed ); }
        bool controls() const override { return controls_.load( std::memory_order_relaxed ); }
        void setControls( bool on ) override { controls_.store( on, std::memory_order_relaxed ); }

        struct MidiClockEvent
        {
            uint8_t status = 0;
            int64_t sampleTime = 0; // absolute sample time, in an already rendered block
            uint16_t songPosition = 0;
        };
        /// Audio thread only. Stereo planar output, 1..maxFrames frames. Direct events
        /// must be sorted, with offsets within this block (at most maxInputEvents).
        /// MIDI-clock events (at most maxClockEvents) describe the preceding interval,
        /// as Transport requires.
        /// UI notes precede direct events at sample 0. No wall clock, locks or allocation.
        /// `sources`, empty or one per direct event, says which MIDI input each came from
        /// (note_zone.h); UI notes are built in, direct events without one untagged.
        bool process( float* const* outputs, uint32_t frames,
                      std::span<const kick::clap::Event> events = {},
                      std::span<const MidiClockEvent> clocks = {},
                      std::span<const uint8_t> sources = {} ) noexcept;

        bool process(const float* const* inputs, uint32_t inputChannels, float* const* outputs, uint32_t outputChannels,
                     uint32_t frames, std::span<const kick::clap::Event> events = {},
                     std::span<const MidiClockEvent> clocks = {}, std::span<const uint8_t> sources = {}) noexcept;

        /// Audio thread, after process(): the block's MIDI for hardware outputs (RFC 0012), the
        /// parts', in time order; each message's ports are the output numbers in the session
        /// status's midiOutputs, a bit each.
        std::span<const Graph::MidiMessage> midiOutput() const noexcept { return { midiOut_.data(), midiOutCount_ }; }
        void panicInput() noexcept { graph_.panicInput(); } // audio thread only
        uint64_t droppedNotes() const noexcept { return droppedNotes_.load(); }
        double sampleRate() const noexcept { return sampleRate_; }
        /// Control thread: the audio device's new sample rate. The audio thread is kept out (its
        /// blocks meanwhile are silent) while every plugin is activated again at it, in the engine
        /// and in workers, keeping its state (Graph::setSampleRate); the transport keeps its place;
        /// a take recording ends; instances kept warm and Performances prepared ahead are let go.
        /// The block size stays maxFrames. Throws as Graph::setSampleRate does, after the rest.
        void setSampleRate( double sampleRate );
        size_t leaving() const noexcept { return leaving_.size(); } // the last Performance's plugins still ringing out
        uint64_t reusedInstances() const noexcept { return reused_; } // plugin instances a Performance opened took over instead of loading (RFC 0021)
        size_t warmInstances() const noexcept { return warm_.size(); }  // instances kept loaded once rung out, for the next change (RFC 0021)
        uint64_t keptStates() const noexcept { return keptStates_; }      // of those taken over, ones already holding the node's state: reset, not loaded
        uint64_t besideSounds() const noexcept { return beside_; }        // of those, native instruments whose sounds were prepared beside the playing ones
        uint64_t parametersCompared() const noexcept { return parametersCompared_; } // the parameter values service() compared so far
        size_t ringOutRoutes() const;                                     // hidden routes ringing their outgoing sounds out through the outgoing chain (RFC 0021), for tests
        // RFC 0025: memory runs short (Linux PSI, polled at each service with memory classes):
        // one more item let go in the eviction order, a further entry prepared ahead (issue 475,
        // the farthest first), a next entry prepared to cut, then, since the estimates were wrong,
        // a committed one. False when nothing was left to let go.
        bool memoryPressure();
        size_t heldRemoved() const noexcept { return graph_.heldRemoved(); } // removed plugins not freed yet
        uint64_t plansCompiled() const noexcept { return graph_.plansCompiled(); } // for tests: a fader moved live compiles none
        void saveMeasurementsNow() { measurementsChanged_ = true; saveMeasurements(); } // for tests: measurements.json now, not within 30 seconds
        uint32_t maxFrames() const noexcept { return maxFrames_; }

    private:
        static ParamInfo describe( const kick::clap::Parameter& param );
        // off: plugins switched off; rungOut: those of them whose notes and sound have ended.
        // leaving: the last Performance's plugins ringing out (RFC 0021); their routes are left alone.
        // live: the parts' live gain slots (faderSlots_), and what could not be live, out; null: every
        // gain baked into the routes, as for a Performance not yet open.
        // pans: each part's left and right slots; sends: each part's send's (part, bus). passed: empty
        // buses wires pass, whose pans and sends are in those wires' fixed gains.
        struct Live
        {
            const std::map<uint32_t, uint8_t>* slots = nullptr;
            const std::map<uint32_t, std::array<uint8_t, 2>>* pans = nullptr;
            const std::map<std::pair<uint32_t, uint32_t>, uint8_t>* sends = nullptr;
            std::set<uint32_t> staticFaders, staticPans, passed;
            std::set<std::pair<uint32_t, uint32_t>> staticSends;
            bool staticMaster = false;
        };
        static void compileWires(Graph& graph, std::vector<Wire>& wires, const std::set<NodeId>& off, const std::set<NodeId>& rungOut, const std::set<NodeId>& leaving, double masterLevel, double masterPan, const std::map<NodeId, OffMode>& offModes, Live* live = nullptr);
        void compileWires(); // the open Performance's, live
        // Live gains (RFC 0011's instant controls): each part's slot in the graph's table (from
        // firstPartSlot; the master's left and right are 1 and 2), the parts whose wires could not
        // be live and whether the master could not, and a fader edit applied without a plan.
        static constexpr uint8_t masterSlots[2] = {1, 2}, firstPartSlot = 3;
        std::map<uint32_t, uint8_t> faderSlots_;
        std::set<uint8_t> freshSlots_;           // given since they were last written: they start at their value, not ramp to it
        std::set<uint32_t> staticFaders_;
        // A part's pan (left and right slots, the balance of its fader wires) and each send's level.
        std::map<uint32_t, std::array<uint8_t, 2>> panSlots_;
        std::map<std::pair<uint32_t, uint32_t>, uint8_t> sendSlots_;
        std::set<uint32_t> staticPans_;
        std::set<std::pair<uint32_t, uint32_t>> staticSends_;
        bool staticMaster_ = true, liveEdit_ = false, liveMute_ = false; // liveMute_: a live edit changed a mute (the views' wires show it)
        void assignSlots();
        void assignTo( const std::string& control, const Assignment& target, uint32_t part, bool passes, bool stack ); // assign(); stack: keep the control's other Performance targets
        void writeLiveGains();                   // the slots from the parts' levels and mutes and the master
        bool liveFader(uint32_t part) const { return faderSlots_.count(part) && !staticFaders_.count(part); }
        bool livePan(uint32_t part) const { return panSlots_.count(part) && !staticPans_.count(part); }
        bool liveSend(uint32_t part, uint32_t bus) const { return sendSlots_.count({part, bus}) && !staticSends_.count({part, bus}); }
        template<class Edit> void editFaders(Edit&& edit, bool live = true); // levels and mutes only: the wires the views read, and the slots (live)
        // A scene's edit: live gains alone when only live levels, mutes, pans, send levels and the
        // master changed (a glide's step), otherwise (or with compile) as editWires.
        template<class Edit> void editMix(bool compile, Edit&& edit);
        bool liveOnly(const std::vector<Part>& before, const std::vector<Wire>& wiresBefore, double masterLevel, double masterPan) const;
        void enable(NodeId node, bool enabled);  // the flags and the graph's retiring count; wires are the caller's
        // The mode a node is off with: its own (offModes_), or the default where it is placed.
        OffMode offMode(NodeId node) const;
        void ringOut();                          // service(): an off plugin that has rung out stops sounding
        bool enqueue(const kick::clap::Event& event, uint8_t source = builtInSource);
        void syncWires();
        std::vector<Graph::MidiTap> midiTaps(const Graph& graph, const std::vector<Part>& parts, const std::vector<Wire>& wires) const; // parts' MIDI out
        std::vector<Graph::Harmony> harmonies(const std::vector<Part>& parts, const MusicalKey& key) const; // parts' oscairn.harmony (RFC 0033)
        void clock(const clap_event_transport_t& t, uint32_t frames) noexcept; // process(): clock out
        void dropNode(NodeId node);
        template<class Edit> void editWires(Edit&& edit);
        void buildPart(const Part& part);
        void buildParts();
        // A part's input as its instruments hear it: its own receive settings, and the controllers (pedals, pitch bend, CC 1...)
        // a Sound's own assignment of a control with that function replaces for it (physical_controls.cpp).
        PartInput inputFor( const Part& part, const std::vector<AssignmentOverride>& assignments ) const;
        struct BusEntry { NodeId node = 0; uint32_t port = 0; double level = 1, pan = 0; bool mute = false; uint32_t split = 0, lane = 0; bool fader = false; std::vector<WireVia> via{}; double fixed = 1; bool fixedMute = false; std::vector<uint32_t> faders{}; }; // fader: passes an empty bus's fader; via: the empty buses on the way; fixed, fixedMute, faders: as Wire's
        std::vector<BusEntry> busEntries(uint32_t bus);
        std::vector<BusEntry> busEntries(uint32_t bus, size_t& visits);
        static constexpr size_t busVisits = 256; // the buses one busEntries visits at most, over all its ways (#697)
        // The most buses one busEntries visits from a bus (each as often as ways reach it), counted up to busVisits + 1:
        // edits and documents past busVisits are refused, so busEntries never stops short.
        static size_t busWays(const std::vector<Part>& parts);
        static constexpr size_t splitVisits = 4096; // the entries one part's split walk visits at most, over all its ways (#706)
        // The most entries one part's split walk visits (each as often as ways reach it), counted up to splitVisits + 1:
        // edits and documents past splitVisits are refused, so buildPart and busEntries never walk an exponential tree.
        static size_t splitPaths(const std::vector<Part>& parts, const std::set<NodeId>& disabled, const std::map<NodeId, OffMode>& offModes);
        bool splitNode(NodeId node, bool modes = false) const; // a split's Split or Join node, or a ports split's plugin; modes: only those its kind sets the modes of
        bool heard(const Part& part);            // not silenced by another part's solo
        void meter();                            // service(): updates the meters from the graph's peaks
        // Resource budgets (budget.cpp, RFC 0025): this device's measurements of each plugin build,
        // kept in the data folder once a budget is set.
        // cpu: the busiest sustained load, falling; rest: with no note sounding or held; voice: added
        // per sounding note; voices: the most notes seen sounding at once. All shares of a block's
        // time, from blocks that ran undisturbed (budget.cpp, measure).
        struct Measurement { double cpu = 0, rest = 0, voice = 0; uint32_t voices = 0; uint64_t memory = 0; uint32_t samples = 0; uint64_t declared = 0; uint32_t contexts = 0; uint64_t perContext = 0; uint32_t sounds = 0; uint32_t day = 0; bool earlier = false; }; // earlier: not this version's own record but the newest older version's (measurementFor); day: when its CPU was last sampled, in days since 1970 (0: not known), from which an unused busiest figure wears off (costOf); samples: the blocks measured, at rest and voiced; declared: the plugin's oscairn.memory total, as last activated here; contexts: the nodes one instance of it carried at most when parts shared it (0: not seen sharing); perContext: what each sound past the first was measured to add to an instance (0: not measured); sounds: the sounds its instance held when its memory was read (1 for an instance of one part)
        Budget budget_;
        uint64_t shell_ = 0; // the UI's own resident memory (setShellMemory), reserved beside budget_.system
        bool loadGuard_ = true; // OSCAIRN_LOAD_GUARD=off: a diagnostic and test setting, not a product mode
        std::map<std::string, Measurement> measured_;          // by plugin ID, version and build digest, and what it declared (pluginKey)
        std::map<std::string, std::string> states_;            // a saved node's state (stateDigest) to the key it was last measured under, so a Performance not open counts each part at its own sound's figures
        std::map<NodeId, std::string> stateOf_;                // the open Performance's nodes, the saved state each opened with (stateDigest)
        static std::string stateDigest(const std::filesystem::path& folder); // a node's saved state's files, as a short digest; empty when too large to read
        bool measurementsLoaded_ = false, measurementsChanged_ = false;
        std::chrono::steady_clock::time_point measurementsSaved_{};
        uint64_t measureTicks_ = 0;
        // What measure() keeps of each plugin between ticks, not saved. A sample waits one tick for the
        // worker's CPU times of its blocks (recorded as the next block is handed over) before it counts.
        struct Learning
        {
            uint64_t blocks = 0, seen = 0; // the plugin's blocks at the last tick (0: none yet); blocks since it joined
            double cpu = 0;                 // its statistics().cpuMicroseconds at the last tick
            uint64_t misses = 0, restarts = 0; // its statistics()' deadlineMisses and restarts at the last tick
            uint64_t settle = 0;            // blocks not measured after its worker restarted (0: warmupBlocks)
            uint32_t restN = 0, voiceN = 0;
            BusiestLoad busiest;
        };
        std::map<NodeId, Learning> learning_;
        std::map<NodeId, uint64_t> loadedBytes_;               // this process's growth as an in-process plugin loaded
        std::atomic<uint32_t> blockFrames_{0};                 // the audio thread's last block
        void measure();                                        // service()
        void loadMeasurements();
        void saveMeasurements();
        std::string pluginKey(NodeId node) const { return pluginKey(graph_, node); }
        std::string pluginKey(const Graph& graph, NodeId node) const;
        // limit: the notes its part may play at once (RFC 0018), 0 for none.
        Cost costOf(const std::string& key, const std::string& name, const std::string& plugin, uint32_t limit = 0, const std::string& path = {}) const; // path: its build, for the guess
        // A loaded plugin's cost: its measurement, its memory the larger of that and what it
        // declared (oscairn.memory); an effect context made from another counts its own bytes.
        Cost nodeCost(const Graph& graph, NodeId node, const std::string& name = {}, uint32_t limit = 0) const;
        // A node ringing out (RFC 0021): it takes no new notes, so its CPU is its rest and its cost per voice for the notes
        // still held or pedaled through it (its whole measured figure for one never measured per voice, and for an effect).
        Cost ringingCost(const Graph& graph, NodeId node, const std::string& name = {}) const;
        // What the memory budget leaves for one more plugin to declare beside these (0: no memory budget).
        uint64_t memoryRoom(const Graph& graph, const std::vector<NodeId>& beside) const;
        uint64_t memoryRoom() const;                            // beside the open Performance
        // Memory classes (RFC 0025): the apps reserved, a next entry prepared only to cut, and the arithmetic.
        std::vector<AppMemory> alwaysAvailable_, running_;
        std::vector<RecentApp> recent_; // the most recent first
        void usedNow(const std::string& app); // the first of recent_
        std::function<void(const std::string&)> appLetGo_;
        std::function<bool(const std::string&)> appRunning_;
        std::map<std::string, AppConsent> appConsent_; // confirmApps: what the person confirmed, for the install asked now
        std::vector<std::string> appNotices_; // said once the Performance is open (opening replaces the notices)
        uint64_t useClock_ = 0; // counts starts and fronts of apps
        std::vector<AppMemory> ending_; // let go, their processes maybe still alive (the transport ends them in the background); not counted in admission
        // Real memory (issue 360): with an app still ending, waits, bounded, while the system's available memory is below the floor
        // plus `need`, the incoming Performance's own.
        void waitForAppExit(uint64_t need);
        // Issue 360: running apps a switch may let go (not always available, reserved or locked), least recently used first (AppMemory::used).
        std::vector<AppMemory> evictable() const;
        bool preparedOpportunistic_ = false;
        bool memoryClasses() const { return budget_.cpu > 0 && budget_.device > 0; }
        uint64_t reservedMemory(bool closedAlwaysAvailable = true) const; // system and apps; with or without closed always-available ones
        uint64_t memoryCeiling() const;                                     // the committed share, or the flat memory budget
        uint64_t preparedMemory() const;                                    // the prepared next entry's plugins
        uint64_t committedMemory() const;                                   // open, ringing, a committed next entry
        void evictOpportunistic();                                          // until it fits what reservations and commitments leave
        int pressureFd_ = -1;                                               // Linux: a PSI trigger on memory pressure
        void* pressureSource_ = nullptr;                                    // macOS: a dispatch source on the system's memory pressure, counting its firings
        void armPressure(bool on);
        void pollPressure();
        uint32_t noteLimit(NodeId node) const; // its part's, or 0
        using Feeds = std::map<std::string, std::vector<std::string>>; // each part's buses (estimateOf)
        std::optional<Measurement> measurementFor(const std::string& key) const; // by plugin key, as costOf finds it: the build's, or the most of its builds'
        // A shared instance's further part (`rank` 1 its second) by its plugin's measurement and declared total: nothing where none applies.
        static std::optional<uint64_t> furtherPart(const std::optional<Measurement>& m, uint32_t rank, uint64_t declared);
        Estimate estimateOf(const std::vector<Cost>& plugins, const std::vector<Cost>& playing, const Feeds& feeds = {}, const Feeds& playingFeeds = {}) const; // playingFeeds: the parts of `playing`'s
        // RFC 0045's sharing: OSCAIRN_SHARING "memory" or "balanced" forms shared instances of a plugin's parts on their own; unset or
        // "cpu" (the owner, 2026-11-17), each part's instrument an instance of its own, a Performance saved sharing split as it opens.
        static bool sharesParts() noexcept;
        // How a Performance not open opens: its estimate, whether its parts share instances (sharesParts, or apart they would not fit
        // the memory and shared they would), and the notice that says it fell back.
        // Issue 330, how a change to it gives up the open Performance (and what still rings out of the last): kept, nodes whose
        // instance one of its nodes keeps as it is (holding); released, nodes let go before it loads so that it fits beside the
        // rest, the silent first, then the least missed of those sounding; cut: none fits beside it, all of them go. Only for
        // openPerformance; an estimate alone counts every node but the kept.
        // fits: it rings out beside what is left (released may be empty: short of CPU alone, the silent stay); memory: short of memory.
        struct Steps { std::set<NodeId> kept, released; bool cut = false, fits = false, memory = false, soundingCut = false; }; // soundingCut: fits (or cuts) only by giving up sounding nodes, not the silent ones alone
        struct Sharing { Estimate estimate; bool share = false; std::string notice; Steps steps; };
        Sharing sharing(const std::string& directory, bool steps = false);
        Estimate estimate(const std::string& directory, bool share, Steps* steps = nullptr);
        // Issue 330 (A): an open node whose instance holds the saved state of node `key` of the Performance in `root` (opened from it,
        // or from a state of the same bytes), of plugin `id` `version`, changed by nothing since, and not in `skip`: that node keeps
        // it as it is while it sounds (no save, load or reset, so a held note goes on; a silent one is taken over, compared); 0: none.
        NodeId holding(const std::filesystem::path& root, const std::string& key, const std::string& id, const std::string& version, const std::set<NodeId>& skip) const;
        // Those of `kept` that no outgoing node not kept plays into while it sounds: a tail ringing out through its own chain
        // needs that chain carried over (Graph::ringOut), so a node it feeds is not kept for the next one.
        std::set<NodeId> unfed(std::set<NodeId> kept) const;
        std::set<NodeId> edited_; // open nodes changed since the Performance opened, so not kept unseen at a reload (holding): a gesture in their plugin's own
                                  // editor, a sound prepared, selected or discarded or a property set, a scene recalled (issue 333: not edits of the Performance)
        bool memoryFits(const Estimate& e) const;
        // A switch's room for the incoming Performance (issue 360): lets evictable apps go until it fits beside the outgoing one,
        // or throws (naming the apps) when reserved or locked apps leave it no room even with the outgoing one gone.
        void makeRoomFromApps(const std::string& root, Sharing& shares);
        // Whether a saved item names a plugin build this device does not have, so it opens with a
        // stand-in: true when any node's plugin (id and exact version) is neither in the store for
        // this platform nor bundled with the app (library.query's `missing`).
        bool missingPlugins(const std::string& directory) const;
        std::string tooMuch(const Estimate& e) const;          // what does not fit, for a refusal
        std::map<uint32_t, std::vector<double>> meters_, wireMeters_; // per part and per wire, per channel

        // Undo (undo.cpp). The model: what an edit can change, with the nodes it holds.
        struct Model
        {
            std::vector<Part> parts;
            std::vector<Wire> wires;
            std::vector<Scene> scenes;
            std::vector<SceneParameter> untouched;
            std::vector<Macro> macros;
            PadMap pads;
            std::vector<AssignmentOverride> assignments;
            std::vector<Graph::Mapping> mappings;
            std::map<NodeId, std::pair<std::string, Graph::Node>> nodes;
            std::set<NodeId> disabled;
            std::map<NodeId, OffMode> offModes; // each node's stored mode when off (setNodeOffMode); absent: the default where it is placed
            MusicalKey key;
            std::pair<double, double> master{1, 0};
            std::map<NodeId, std::string> roles;
            std::vector<std::string> unlinked;
            std::vector<std::string> momentary;
            bool polyAftertouch = true;
            bool controls = true; // the Performance's `input.controls`: on lets assignable controls reach the parts
            std::map<NodeId, std::vector<StoredChoice>> itemChoices; // RFC 0052
        };
        // An item picker's choice (RFC 0052): the picker's item before and after ({id, sha256}, empty for the built-in), and its node's itemChoices.
        struct ChoiceStep { NodeId node = 0; std::string picker, type; std::pair<std::string, std::string> before, after; std::vector<StoredChoice> mapBefore, mapAfter; };
        struct ParameterChange { NodeId node; uint32_t param; double from, to; };
        struct Step
        {
            std::string label, key; // key: the one thing it changed, for merging; empty when several
            std::chrono::steady_clock::time_point when;
            std::shared_ptr<const Model> before, after; // a model step; otherwise a parameter step:
            NodeId node = 0; uint32_t param = 0; double from = 0, to = 0;
            std::vector<ParameterChange> changes; // else several values of one request: undone last to first
            std::shared_ptr<const ChoiceStep> choice; // else an item picker's choice
            uint64_t serial = 0; // the state it leads to, new at each change of it
        };
        // Changes made while one is alive are not edits (switching scenes, moving controls).
        struct Quiet
        {
            Session& s;
            explicit Quiet(Session& session);
            ~Quiet();
        };
        // The edits made while one is alive, however many commits, are one step with this label (a part made from a
        // Sound adds the part, then its plugins); nothing is one when they come to no change.
        struct Together
        {
            Session& s;
            std::shared_ptr<const Model> start;
            std::string label;
            Together(Session& session, std::string name);
            ~Together();
        };
        Model model() const;
        static std::pair<std::string, std::string> summarize(const Model& before, const Model& after);
        void record();                                         // a step for what changed since the baseline
        void markEdited(const Model& before);                  // parts from Sounds that the step since `before` changed
        void markEdited(NodeId node);                          // the part from a Sound holding this plugin, after a parameter step
        std::set<uint32_t> loading_;                           // parts a Sound is being loaded into: that step is no edit of it
        void push(Step step);                                  // merging it into the last when they change the same thing
        void apply(const Model& from, const Model& to);        // the change from one to the other, onto now
        bool applyParameter(NodeId node, uint32_t param, double value, double* applied = nullptr, bool bounded = true); // not an edit; bounded: see queue
        std::vector<Step> undo_, redo_;
        std::shared_ptr<const Model> baseline_;
        // Unsaved changes: the state now (the last step's serial, or floor_ with none left) differs
        // from the one the last save or open left (saved_; never, after an info edit).
        uint64_t serial_ = 0, floor_ = 0, saved_ = 0;
        uint64_t state() const { return undo_.empty() ? floor_ : undo_.back().serial; }
        bool unsaved() const;
        void markSaved();
        // An audition: what it set aside (the model before it, holding those plugins) and what
        // stopping puts back that the model does not hold.
        struct Auditioning
        {
            Audition what;
            std::shared_ptr<const Model> before;
            std::vector<Step> undo, redo;
            uint64_t floor = 0, saved = 0;
            PerformanceInfo info;
            double tempo = 120;
            Transport::ClockSource clock = Transport::ClockSource::Internal;
            uint32_t scene = 0, mappingScene = 0;
            std::shared_ptr<const Model> other; // comparing versions: the side not playing, holding its plugins
            char side = 0;                      // 'a' or 'b' when comparing
        };
        std::optional<Auditioning> audition_;
        void soundInstead(const Model& to); // what plays rings out; `to`, with its own plugins, plays in its place
        int quiet_ = 0;
        int together_ = 0; // Together objects alive: record() waits for the last
        bool mergeable_ = false; // the last step may take in the next
        uint32_t grouping_ = 0; // beginStep() calls open: parameter values wait in grouped_ for one step
        std::vector<ParameterChange> grouped_;
        std::string groupLabel_;
        void dropSplitNodes(const Split& split); // removes them from the graph, with their wires
        bool feeds(uint32_t from, uint32_t to);
        Part& findBus(uint32_t id);
        Scene& findScene(uint32_t id);
        Macro& findMacro(uint32_t id);
        double currentFraction(const MacroTarget& target) const;
        // The summing rule (RFC 0011): every control's offset into t's destination, `macro` taken
        // at `value`; the destination's base; and noting where the controls left each destination.
        // The value is the base plus each relative target's offset plus each absolute target's point
        // less the base: `fixed` + (1 - `absolute`) x base.
        struct Sum
        {
            double fixed = 0; int absolute = 0;
            double at(double base) const { return fixed + (1 - absolute) * base; }
            // The base that gives `value`; with one absolute target the base does not count, and stays.
            double baseFor(double value, double base) const { return absolute == 1 ? base : (value - fixed) / (1 - absolute); }
        };
        Sum contributions(const MacroTarget& t, uint32_t macro, double value) const;
        void setBase(const MacroTarget& t, double base);
        void noteBases(); // after controls arrive (a load, a Sound, an import): one base per destination, as it plays now
        using Destination = std::tuple<int, NodeId, uint32_t, uint32_t, uint32_t>;
        static Destination destination(const MacroTarget& t) { return {int(t.kind), t.node, t.param, t.part, t.bus}; }
        std::map<Destination, double> written_; // what the controls last set each destination to; anything else moving it since rebases it
        void driveMacro(uint32_t id, double value, bool& faders); // sets it and its targets
        // The controls driven by plugin lanes, flattened for the graph: each lane's final parameters,
        // the curves on the way and the summing rule's rest there (Graph::ControlTarget).
        static Graph::ControlTargets flattenControls(const Graph& graph, const std::vector<Macro>& macros, uint32_t mappingScene);
        bool stageControls(); // into the graph when they changed (at the next commit); true then
        // Marks each target's delivery (MacroTarget::delivery) from the graph and returns the
        // controls flattened for it: a relative parameter target is modulation where the parameter
        // takes it, carried by a lane where one reaches that parameter as modulation.
        static Graph::ControlTargets deliver(const Graph& graph, std::vector<Macro>& macros, uint32_t mappingScene);
        // The sum of the relative targets' offsets modulating t's parameter, each at its control's value.
        static double modulation(const std::vector<Macro>& macros, uint32_t mappingScene, const MacroTarget& t);
        // Sends each parameter's modulation from the controls (Delivery::Modulation) where it changed,
        // through the graph at the next block; a parameter no longer modulated gets 0.
        void syncModulation();
        struct SentModulation { std::weak_ptr<PluginHost> host; uint32_t param = 0; double amount = 0; };
        std::vector<SentModulation> modulation_; // by plugin instance: a new one starts unmodulated
        // A lane's absolute targets back where the control's own value puts them: what a Performance
        // saved while a lane drove them loads as, and where they go when the lane stops driving.
        void settle(uint32_t macro);
        void settleLanes(const std::vector<Macro>& arriving); // settles those of a load, a Sound or an import that a lane drives
        void checkControlLoops(const std::vector<Macro>& macros) const; // throws for a lane reaching its own plugin
        // The summing rule on any copy of the controls (the controller input's too): drives control
        // `id` to `value` and the controls it targets, reading each destination with `current`
        // (nothing: it is gone, and left alone) and setting it with `apply`. A target sent as
        // modulation (Delivery::Modulation) goes to `modulate`, if given, with its parameter's
        // whole modulation as a fraction of its range; its value is never set.
        using MacroCurrent = std::function<std::optional<double>(const MacroTarget&)>;
        using MacroApply = std::function<void(const MacroTarget&, double)>;
        static void drive(std::vector<Macro>& macros, std::map<Destination, double>& written, uint32_t mappingScene, uint32_t id, double value, const MacroCurrent& current, const MacroApply& apply, const MacroApply& modulate = {});
        static void drive(std::vector<Macro>& macros, std::map<Destination, double>& written, uint32_t mappingScene, uint32_t id, double value, const MacroCurrent& current, const MacroApply& apply, const MacroApply& modulate, size_t& visits);
        // The controls one drive, or one lane's flattening, visits at most: their paths, not their count, are the
        // work, and a hostile document's controls may share many (#697).
        static constexpr size_t controlVisits = 4096;
        // The most controls one drive visits (each as often as paths reach it), counted up to controlVisits + 1: edits and
        // documents past controlVisits are refused, so a drive or a lane's flattening never stops short.
        static size_t controlPaths(const std::vector<Macro>& macros);
        static Sum contributions(const std::vector<Macro>& macros, uint32_t mappingScene, const MacroTarget& t, uint32_t macro, double value);
        static void setBase(std::vector<Macro>& macros, const MacroTarget& t, double base);
        // Played by the controller input: a control, and a part's fader; live: write the live
        // gains (false: the controller input wrote them already).
        void playMacro(uint32_t id, double value, bool live);
        void playPartLevel(uint32_t id, double level, bool mute);
        friend class ControllerInput;
        std::unique_ptr<ControllerInput> controllers_;
        void capture(Scene& scene) const;
        // Scenes moving (parts.cpp): applied at once, blended between two, a glide's steps and a morph.
        void applyScene(const Scene& scene, uint32_t scope);
        void blendScenes(const Scene& from, const Scene& to, double t, Scene::Curve curve, double switchAt, uint32_t scope);
        void startScene(const Scene& scene);
        void advanceScenes(); // service()
        void morphScenes(uint32_t from, uint32_t to, double t);
        std::vector<std::pair<double, bool>> faderLevels() const; // each part's level and mute, to notice a hand on a fader
        struct Transition { Scene from, to; uint64_t start = 0, frames = 1; std::vector<std::pair<double, bool>> applied; };
        std::optional<Transition> transition_;
        struct PendingScene { uint32_t scene = 0; double at = 0; }; // waiting for beat `at`
        std::optional<PendingScene> pendingScene_;
        bool applyingScene_ = false;
        std::atomic<uint64_t> framesProcessed_{0}; // the audio thread's count, for glides
        bool touched(NodeId node, const ParamInfo& param) const; // a parameter scenes touch
        Part& findPart(uint32_t id);
        void removePairs(const AudioConnection& c);
        void remapPorts(NodeId node, const std::vector<kick::clap::Port>& oldInputs, const std::vector<kick::clap::Port>& oldOutputs,
                        const std::vector<uint32_t>& oldMainIn, const std::vector<uint32_t>& oldMainOut);
        const kick::clap::Parameter& findParameter( NodeId node, uint32_t param ) const;
        // bounded: refused once commandCapacity commands wait. A scene's values are not: each parameter
        // keeps at most one waiting value, so they never outnumber the parameters.
        bool queue( NodeId node, uint32_t param, ChangeKind kind, double value, bool bounded = true );
        void sendParameters(); // service(): the commands waiting, to their plugins
        bool keepsBus( NodeId node, uint32_t param ) const; // a shared node's Output bus: its refusal is for good
        void publish( ChangeKind kind, NodeId node = 0, uint32_t param = 0, double value = 0, bool plugin = false );

        double sampleRate_;
        uint32_t maxFrames_;
        // The capture buffer as a setting (issue #19), saved in the engine's config: the chosen
        // length (0: Off), the device default and maximum, and the discrete choices (Off or up to
        // the maximum; the buffer's memory at the current sample rate per choice in the answer).
        double captureBuffer_ = 30, captureBufferDefault_ = 30, captureBufferMax_ = 120;
        // A Settings-level option (issue #471), saved in the engine's config: keep the current
        // tempo when switching Performances.
        bool keepTempo_ = false;
        std::string sceneSelect_; // the system-wide scene select's control (issue #15), saved in the engine's config; empty: none
        AudioPause pause_; // see setSampleRate
        assets::Store assets_; // outlives the graph whose plugins resolve through it
        Graph graph_;
        SessionStatus hostStatus_;
        std::function<AudioDevices()> audioList_;
        std::function<AudioDevices(const AudioSetting&)> audioSet_;
        std::function<Lamps(const std::vector<Lamp>&)> lampHost_;
        std::map<NodeId,std::string> nodes_;
        PadMap padMap_;
        MusicalKey key_; // the Performance's (RFC 0033)
        struct HeldPad { int16_t key = -1; int8_t channel = 0; PadAssignment::Pressure pressure = PadAssignment::Pressure::None; };
        std::array<HeldPad, PadMap::pads> heldPads_{};
        std::vector<Part> parts_;
        std::vector<Wire> wires_;
        std::set<NodeId> disabled_, rungOut_; // plugins switched off, and those of them done sounding
        std::map<NodeId, OffMode> offModes_; // each node's stored mode when off (setNodeOffMode); absent: the default where it is placed
        std::set<NodeId> leaving_;            // the last Performance's plugins, ringing out after a change; not part of this one
        uint64_t reused_ = 0;                 // reusedInstances()
        uint64_t keptStates_ = 0;             // keptStates()
        uint64_t parametersCompared_ = 0;     // parametersCompared()
        Timing::Open lastOpen_;               // engine.timing's open: the last Performance opened
        uint32_t nextPart_ = 1, nextWire_ = 1;
        std::vector<Scene> scenes_;
        std::vector<SceneParameter> untouched_; // parameters scenes never touch
        uint32_t scene_ = 0, nextScene_ = 1;
        uint32_t mappingScene_ = 0; // the scene last selected that set the mappings: those off in it are off
        std::vector<Macro> macros_;
        double masterLevel_ = 1, masterPan_ = 0; // the Performance's main output
        std::map<NodeId, std::string> roles_;   // RFC 0016's node roles
        std::vector<std::string> notices_;      // SessionStatus::notices
        // RFC 0052's item pickers (item_choice.cpp): each node's item-picker elements, read from its plugin's layouts once per
        // instance; its itemChoices; what the load rule found for a picker ("changed", "missing"; absent: ok); and each filter
        // parameter's value as last sent, with the frames processed then: the mode rule runs once a block has played it.
        std::map<NodeId, std::pair<const PluginHost*, std::vector<LayoutPicker>>> pickers_;
        std::map<NodeId, std::vector<StoredChoice>> itemChoices_;
        std::map<std::pair<NodeId, std::string>, std::string> choiceStates_;
        struct ModeSeen { double value = 0; uint64_t frames = 0; bool pending = false; };
        std::map<std::pair<NodeId, std::string>, ModeSeen> modes_;
        const std::vector<LayoutPicker>& pickersOf(NodeId node);
        void watchModes();                                   // at each control tick
        void applyMode(NodeId node, const LayoutPicker& picker, int64_t value);
        // Hands the picker the item {id, sha256} names by the load rule's steps 1 and 2 (or 3 and 4 when `fallback`), the
        // built-in when empty; returns the state it found ("ok", "changed", "missing"). Throws what the plugin's refusal says.
        std::string handItem(NodeId node, const LayoutPicker& picker, const std::pair<std::string, std::string>& item, bool fallback);
        bool applyChoice(const ChoiceStep& step, bool undoing); // false: refused, the history stays
        uint64_t refusedLoads_ = 0; std::string refusal_; // SessionStatus::refusedLoads and refusal
        SessionStatus::RingOut ringOut_;          // SessionStatus::ringOut
        void tailNotice(const std::string& notice); // a notice in session.status and the log
        void openPerformance(const std::string& directory); // loadPerformance's work: a failure is counted there
        std::vector<AssignmentOverride> assignments_; // physical controls' overrides (physical_controls.cpp)
        std::vector<std::string> unlinked_;           // extra inputs the Performance has unlinked from the controls they follow, sorted (physical_controls.cpp)
        std::vector<std::string> momentary_;          // its switches set not to latch: on only while held, sorted (physical_controls.cpp)
        std::atomic<bool> polyAftertouch_{ true };    // its input.aftertouch: poly (the default) passes key pressure per note; channel (false) folds it (foldPressure)
        std::atomic<bool> controls_{ true }; // its input.controls: on (true, the default) lets assignable controls reach the parts; off, they play nothing
        uint32_t nextMacro_ = 1;
        bool staged_ = false;
        bool rampGains_ = false; // the next commit is played (a control moved): its gains ramp
        PerformanceInfo info_; // the open Performance's; its ID is made at its first save
        std::unique_ptr<Library> library_; // made at first use, so a session without the library never reads the user's folders
        // What oscairn.assets draft 5's list answers plugins from (RFC 0052), through assets_.items.
        std::shared_ptr<ItemListing> itemListing_ = std::make_shared<ItemListing>();
        Library& library()
        {
            if(!library_)
            {
                { std::lock_guard held(itemListing_->lock); library_ = std::move(itemListing_->opened); }
                if(!library_) library_ = std::make_unique<Library>();
                library_->publishTo(itemListing_);
            }
            return *library_;
        }
        // The Performance last opened or saved, remembered in last_ once reopenPerformance has set it,
        // so tests and tools that never ask never write the user's data folder. Control thread.
        std::filesystem::path last_;
        std::string remembered_; // what last_ holds, as read or last written
        // The folder the open Performance was opened from or last saved to; empty when it has none
        // (Untitled, never saved). reloadPerformance reads it again. Control thread.
        std::filesystem::path openRoot_;
        std::filesystem::path bundledPlugins_; // setBundledPlugins
        bool opened_ = false; // a Performance opened or saved in this engine
        void remember(const std::filesystem::path& folder);
        PerformanceInfo writeDocument(const std::string& directory,PerformanceInfo info,const Part* sound,std::vector<std::string>* left);
        std::vector<std::string> loadSoundInto(uint32_t part,const std::filesystem::path& folder);
        // A document's nodes (a Performance's or a Sound's), each its saved plugin or, not here, its stand-in.
        std::map<std::string,NodeId> addNodes(const ::json_value_s* document,const std::filesystem::path& root,std::vector<NodeId>& added,const std::set<std::string>* only); // only: these keys (and their engines); null: all
        NodeId adopt(const std::string& name, std::shared_ptr<PluginHost> host); // a stand-in (RFC 0006), with no budget check
        // RFC 0021: an instance of its own (add without sharing); a node of this Performance whose
        // instance a new instrument of that plugin could share; a node's engine, making a plain
        // instance that can share its first node (null where it cannot).
        NodeId addInstance(const std::string& name, const std::string& path, const std::string& pluginId);
        std::optional<NodeId> sharingSource(const std::string& path, const std::string& pluginId) const;
        std::shared_ptr<SoundContext::Engine> lead(NodeId node);
        // An outgoing node of a shared engine that goes while its engine plays on: its channel selects
        // the Default and its sound is discarded once idle (retireSounds).
        void retireShared(const SoundContext& node);
    public:
        // A plugin build a document was saved with (RFC 0006), for one platform.
        struct LockEntry { std::string format, id, version, platform, sha256; bool operator==(const LockEntry&) const = default; };
    private:
        std::vector<LockEntry> lock_;                       // what the documents loaded said, merged
        // Each plugin build's digest by its path, as of its newest write, last looked at when checked.
        struct Digest { std::filesystem::file_time_type newest; std::string digest; std::chrono::steady_clock::time_point checked; };
        mutable std::map<std::string, Digest> digests_;
        // The digest (bundleDigest) of the build at path; empty where there is none. Its writes are
        // looked at again after a second, or now when fresh.
        std::string buildDigest(const std::string& path, bool fresh = false) const;
        // A document's pathHint where it names an installed build (the plugin store, the bundled folder, the plugin
        // folders this machine scans, or a build add() was given in this process); empty anywhere else.
        std::filesystem::path savedBuild(const std::string& hint) const;
        static void addedBuild(const std::string& path); // a build add() or replace() was given: the caller chose it
        void lockPlugin(std::vector<LockEntry>& lock, const std::string& format, const std::string& id, const std::string& version, const std::string& path, bool standIn);
        void mergeLock(const std::vector<LockEntry>& more);
        // What an instance was loaded from (RFC 0021): its bundle's digest, and the snapshot whose state
        // it took (folder and document time), so a node with that same state may skip loading it.
        struct Loaded { std::string build, source; };
        // RFC 0021: an incoming node's sounds prepared beside the outgoing node's in its playing native
        // instance, which the incoming node takes over at the cue. Never opened, its sounds are discarded.
        struct Beside
        {
            NodeId was = 0, now = 0;            // the outgoing node, and the incoming one in the replacement
            std::shared_ptr<PluginHost> host;
            std::vector<uint32_t> old, fresh;   // its sounds before (the Default aside), and those prepared
            std::array<uint32_t, 16> selected{}; // the prepared sound each MIDI channel selects at the cue
            bool chokes = false;                // an earlier change's tail rings out of it: cut at the cue (RFC 0005)
            Beside() = default;
            Beside(const Beside&) = delete;
            Beside& operator=(const Beside&) = delete;
            ~Beside();
        };
        // RFC 0021 slice 3: an incoming Performance's nodes on the playing Performance's shared engines,
        // their sounds prepared beside the playing ones and selected at the cue (SoundContext::select).
        // Never opened, every sound it prepared there is discarded.
        struct Claimed
        {
            std::vector<std::shared_ptr<SoundContext>> contexts;
            std::vector<std::pair<std::shared_ptr<PluginHost>, uint32_t>> sounds;
            Claimed() = default;
            Claimed(Claimed&&) = default;
            Claimed& operator=(Claimed&&) = default;
            ~Claimed();
        };
        // A Performance read and its plugins loaded with their state, not playing yet (RFC 0021).
        struct Prepared
        {
            std::filesystem::path root;
            std::filesystem::file_time_type stamp;
            std::unique_ptr<Graph> next;
            PadMap pads;
            PerformanceInfo info;
            std::vector<LockEntry> lock;
            double tempo = 120;
            Transport::ClockSource clock = Transport::ClockSource::Internal;
            std::set<NodeId> disabled;
            std::map<NodeId,OffMode> offModes; // each node's stored mode when off; absent: the default where it is placed
            std::map<NodeId,std::string> names;
            std::vector<Wire> wires;
            std::vector<Part> parts;
            uint32_t nextPart = 1, nextWire = 1;
            std::vector<Scene> scenes;
            std::vector<SceneParameter> untouched;
            uint32_t nextScene = 1, selectedScene = 0, mappingScene = 0;
            std::vector<Macro> macros;
            uint32_t nextMacro = 1;
            std::vector<AssignmentOverride> assignments;
            MusicalKey key;
            double masterLevel = 1, masterPan = 0;
            std::map<NodeId,std::string> roles;
            std::vector<std::string> notices;
            std::vector<NodeId> taken;            // the playing graph's nodes whose instances it took over (RFC 0021)
            std::vector<const PluginHost*> warm;  // the instances kept warm it took over
            std::map<NodeId,Loaded> loaded; // what each instance it may give up again was loaded from
            uint64_t reused = 0, kept = 0;        // its nodes opened in an instance already loaded; of them, holding their state already
            std::vector<std::unique_ptr<Beside>> beside; // its nodes whose sounds were prepared in a playing instance
            Claimed claimed;                      // its nodes on the playing Performance's shared engines
            Timing::Open stats;                   // engine.timing's open: its counts and the read's times
            std::vector<std::string> unlinked;    // the extra inputs it unlinks
            std::vector<std::string> momentary;   // its switches on only while held (`physicalControls`)
            bool polyAftertouch = true;           // its `input.aftertouch` is poly (the default, so too when left out)
            bool controls = true;                 // its `input.controls` lets assignable controls reach the parts (on, the default, so too when left out)
            std::map<NodeId,std::string> states;  // each node's saved state (stateDigest), with a budget
            std::vector<std::pair<NodeId,NodeId>> held; // the playing graph's nodes whose instance its node keeps as it is (holding), and that node
            std::map<NodeId,std::vector<StoredChoice>> itemChoices; // RFC 0052
        };
        // A loaded instance a Performance being read may take over: kept warm (node 0), or a free one
        // of the playing graph (its node), whose state is loaded last.
        struct Free { NodeId node = 0; std::shared_ptr<PluginHost> host; Loaded loaded; bool keep = false; std::chrono::steady_clock::time_point idle{}; }; // keep: a playing one to keep warm, not take, unless it holds the node's state; idle: since when it was kept warm
        std::vector<Free> freeInstances(bool all, const std::set<NodeId>& except = {}) const; // all: every one that could be (a cut cuts them anyway); except: sound as if silent (let go)
        // The outgoing nodes sounding in the last three seconds, but those in `except`, and every one they reach by audio or notes.
        std::set<NodeId> busyNodes(const std::set<NodeId>& except = {}) const;
        // released: the open Performance's nodes let go for it (Steps), taken over where they can be and none kept warm.
        std::unique_ptr<Prepared> readTaking(const std::filesystem::path& root, bool playing, bool all, uint64_t incoming, const Sharing& sharing, const std::set<NodeId>& released = {}, bool forMemory = false); // read with what it may take over; incoming: its memory estimate; forMemory: released for want of memory
        void keepWarm(NodeId node);                       // ringOut: a node rung out kept loaded, or removed
        uint64_t warmMemory() const;
        // RFC 0045: instances kept warm let go, those `which` picks: one in a worker is destroyed on a
        // thread of its own (its process's exit never holds the control thread); one in the engine's
        // process here (CLAP destroys a plugin on its main thread).
        void letGo(const std::function<bool(const Free&)>& which);
        // RFC 0045: instances kept warm (none of a plugin in `keep`) let go, oldest and largest first (the
        // longest idle times their resident memory), until those let go held `bytes`; what they held.
        uint64_t letGoResidents(uint64_t bytes, const std::set<std::string>& keep = {});
        // Once a second, from service(): instances kept warm serviced (a plugin's main-thread callbacks,
        // which an idle instance needs rarely); one whose build was replaced on disk let go, as no load
        // can take it; and with the budget's `available`, the oldest and largest let go while the
        // system has less available.
        void tendResidents();
        std::chrono::steady_clock::time_point residentsTended_{};
        // What the system has available now (Linux's MemAvailable; OSCAIRN_MEMINFO names another
        // file in /proc/meminfo's form, for tests); 0 when it is not known.
        static uint64_t systemAvailable();
        std::mutex releaseMutex_;
        std::mutex enqueueLock_; // enqueue's producers; the audio thread never takes it
        std::condition_variable releaseWake_;
        std::vector<std::shared_ptr<PluginHost>> releasing_; // under releaseMutex_
        bool releaseStop_ = false;                           // under releaseMutex_
        ServiceThread releaser_;                             // started at the first instance let go
        std::map<NodeId,Loaded> loaded_;                  // Prepared::loaded of the nodes in graph_
        std::vector<Free> warm_;                          // instances kept warm, least recently used first
        // The outgoing sounds of instances taken over with sounds prepared beside (RFC 0021), discarded
        // once idle (service()); weak: an instance gone takes its sounds with it.
        // node: the incoming node, whose ring-out routes (Graph::ringOut) go once they are gone; older:
        // a later change choked them, and only node's routes from the buffer's channels 2 and 3 go.
        struct Retiring { std::weak_ptr<PluginHost> host; std::vector<uint32_t> ids; NodeId node = 0; bool older = false; };
        std::vector<Retiring> retiringSounds_;
        void retireSounds();
        uint64_t beside_ = 0;                             // besideSounds()
        static constexpr size_t warmLimit = 32; // without memory classes; with them, memory bounds them (evictOpportunistic)
        bool keepInstances_ = false;                      // an audition opening a Performance: take over nothing set aside
        bool fresh_ = false;                              // a fresh load (issue 333): no instance reused, every node loaded anew
        std::unique_ptr<Prepared> read(const std::filesystem::path& root, std::vector<Free> free, const Sharing& sharing);
        void open(Prepared& prepared, bool seamless, bool fades = false, const std::set<NodeId>& released = {}); // released: not carried over
        // Issue 330 (C): the ways out of `nodes` into the rest of the playing graph fade from 1 to 0 over fadeSeconds on this live
        // gain, from the control thread before a change reads its plugins (blocking it that long), so those it lets go while they
        // sound end without a click and their instances can be taken over. unfade: a load that failed gives them their ways back.
        static constexpr uint8_t releaseSlot = 254;
        void fadeOut(const std::set<NodeId>& nodes);
        void unfade();
        // A change over the CPU budget with the memory there (Estimate::fades): the last Performance is carried over as in a
        // seamless change, its ways to the outputs on this live gain, which service() takes from 1 to 0 over fadeSeconds;
        // then what rings out of it goes at once (endRinging_), its retiring sounds choked (RFC 0021, 2026-11-19).
        static constexpr uint8_t retiringSlot = 255;
        static constexpr double fadeSeconds = .15;
        std::optional<uint64_t> fading_, faded_; // framesProcessed_ when the fade began, and when its gain was set to 0
        bool fadeChokes_ = false; // the last change faded: its retiring sounds are choked once silent
        std::set<NodeId> fadingNodes_, endNow_; // carried over fading; faded, for ringOut() to remove at once
        void fade();
        std::unique_ptr<Prepared> prepared_; // the next one, prepared ahead; after graph_, so it goes first
        // Further Performances prepared ahead (issue 475), the list the UI gave, nearest first after
        // prepared_: held as opportunistic data, the farthest (the back) given up first. After graph_,
        // so they go first.
        std::vector<std::unique_ptr<Prepared>> preparedMore_;
        uint64_t preparedMemory(const Prepared& p) const;               // one prepared entry's plugins
        uint64_t preparedMoreMemory() const;                            // the further prepared entries' plugins
        std::unique_ptr<Prepared> prepareMore(const std::string& directory, uint64_t held); // read one, if the budget leaves room beside what is committed and held
        bool prepareNext(const std::string& directory);                   // preparePerformance's work, the list kept
        std::set<NodeId> nodesOf(const Part& part) const;
        void dropSendTargets(); // the control targets on sends that no longer exist
        bool hasOutput(NodeId node, uint32_t port) const; // an audio output port by its ID
        void tellActiveOutputs(); // after compiling the wires: each plugin's ports the graph takes sound from
        std::map<std::weak_ptr<PluginHost>, uint64_t, std::owner_less<>> activeOutputs_; // as last told, by instance
        static std::vector<assets::Ref> assetsOf(const std::filesystem::path& manifest);
        std::vector<std::string> exportArchive(const std::string& file, const std::string& kind, const std::function<std::vector<PartSource>(const std::filesystem::path&, Package&)>& write, bool editedSounds, const ExportSigning& sign);
        void stageItem(const LibraryItem& item, const std::filesystem::path& stage, Package& package, std::vector<PartSource>& from, std::vector<std::string>& notes);
        static signing::Key signingKey(const std::string& name); // Keys/<name>.key in the data folder
        Signer judge(const std::string& kind, const std::vector<signing::Signature>& signatures) const; // against the trust store
        Installed installUnpacked(const Package& package, const std::filesystem::path& into, bool asLibrary, const std::vector<std::string>& items, bool acceptUnsignedCode, bool thisPlatformOnly, bool checkOnly = false, bool dependency = false, bool replace = false); // checkOnly: refuse as it would, installing nothing; dependency: an asset library a plugin package brought; replace: a different build of its plugins here is replaced, not kept
        // Records in packages.json in the data folder the package an install put in place (RFC 0031): a plugin or asset package, or one installed as a locked library; not an archive copied into the user's own storage.
        // sha256: the archive's; otherBuild: the install kept a different build of its plugins (Installed::otherBuild).
        void recordPackage(const Package& package, bool asLibrary, const std::string& version, const std::string& repository, const std::string& sha256, bool otherBuild);
        // A format 4 package (RFC 0050) staged by stageParts, installed part by part in its order: asset libraries
        // (shared: the signer's, never downgraded, one listing per version), builds, required libraries, the optional
        // ones in `optional`. Each part already here as it is (the same listing, the same build) is left. A failure
        // puts the device back on what it had: parts first installed removed, folders it changed (asset libraries, plugin
        // versions, locked libraries) and packages.json restored. checkOnly: every refusal it would give, nothing installed.
        // recordAs: records it (recordParts) from that repository address, inside the rollback; none: not recorded.
        // A library a package installs under its own ID (kind "library", locked, or "asset"): why it may not replace the one
        // here (another key owns that ID; an unsigned one, or an older version, unless chosen, the user's choice to replace), empty when it may; ownerKept records it.
        std::string ownerConflict(const std::string& kind, const std::string& id, const std::string& version, const std::string& signer, bool chosen);
        std::pair<std::string, std::string> libraryOwner(const std::string& kind, const std::string& id);
        void ownerKept(const std::string& kind, const std::string& id, const std::string& version, const std::string& signer);
        Installed installParts(const Package4& package, StagedParts& staged, bool asLibrary, const std::vector<std::string>& items, const std::vector<std::string>& optional,
                               bool acceptUnsignedCode, bool checkOnly, bool replace, const std::optional<std::string>& recordAs = std::nullopt,
                               const std::map<std::string, AppConsent>& consent = {}); // consent: confirmApps' at the request
        // Records a format 4 package as kind "package" with its parts and the optional ones chosen (packages.json version 2).
        void recordParts(const Package4& package, const std::vector<std::string>& optional, const std::string& repository, bool otherBuild, const std::map<std::string, std::vector<std::string>>& appGrants = {}); // appGrants: each app's permissions granted, by ID
        void settleApps(); // what an install or removal cut short is swept from the app store; a complete version never
        // The parts recorded as installed that are still here as recorded (a library part's library, an asset
        // part's library at its version, a build part's plugins in the store, an app part's installed.json),
        // which a repository install neither fetches nor installs again when the full part identity matches.
        std::vector<HeldPart> heldListings();
        // The installed packages, of parts or plugins, holding this plugin version, each with its parts' listings: an export's
        // source packages (RFC 0050). An installed export is none.
        std::vector<std::pair<InstalledPackage, std::vector<std::string>>> packagesHolding(const std::string& format, const std::string& id, const std::string& version);
        // The removals, also of what something still uses (packages.uninstall's evenIfUsed): its users are not asked about.
        void uninstallLibrary(const std::string& library, bool evenIfUsed);
        void uninstallAssetLibrary(const std::string& library, bool evenIfUsed);
        void removePlugin(const std::string& format, const std::string& id, const std::string& version, const std::string& platform, bool evenIfUsed);
        void forgetRemoved(); // drops the records of packages no longer installed, after a removal
        struct PackageWork;                        // the package job off the control thread (packages.cpp)
        std::shared_ptr<PackageWork> packageWork_; // joins its thread when it goes
        uint64_t packageJobs_ = 0;
        struct VersionWork;                        // the version move job off the control thread (versions.cpp)
        std::shared_ptr<VersionWork> versionWork_; // joins its thread when it goes
        uint64_t versionJobs_ = 0;
        bool versionJobRunning();   // a version job is checking or moving items now
        void recoverVersionMoves(); // a move or undo cut short (a crash), settled from its journal: at the start
        uint64_t startVersionJob(const PluginVersion& plugin, const std::string& to, std::vector<LibraryItem> items, std::vector<std::string> unknown, bool move, bool withoutClaim);
        std::vector<Repository> deviceRepositories_; // the profile's, set by the app; control thread only
        bool hideOfficial_ = false;
        std::filesystem::path preinstallFolder_; // the app's repository snapshot; control thread only
        Preinstall preinstall_;                  // how it goes; control thread only
        void advancePreinstall();                // service() and preinstalled(): its next step
        std::vector<Repository> shipped() const;     // the official repository and the device's: their root keys trusted for repositories without trust.json
        void markWithdrawn(std::vector<InstalledPackage>& packages, const std::vector<std::vector<std::string>>& builds); // each one's withdrawal, by the revocation lists last read; builds: the first ones' plugin builds here, by path (packages.cpp)
        std::string revokedFile(const Package& package); // an archive from a file against those lists of the repositories on: the refusal, or empty (packages.cpp)
        std::string revokedFile(const Package4& package);
        // RFC 0052: describes a model package's soft `modelsFor` relation: whether the target package
        // is installed, and when not, a short warning and a trusted repository link if one has it.
        ModelsFor describeModelsFor(const std::string& id, const std::string& version, const std::string& repoAddress = {}, const std::string& repoName = {}, bool repoHasIt = false);
        // Publisher keys trusted without being in trust.json, as the shipped root keys are
        // (trust.cpp): the official publisher's, unless the profile hides the official repository.
        // withBuiltIn: these after trust.json's `keys`, but for a key trust.json has an entry for.
        std::vector<TrustedKey> builtInKeys() const;
        std::vector<TrustedKey> withBuiltIn(std::vector<TrustedKey> keys) const;
        std::optional<std::vector<TrustedKey>> builtInKeys_; // setBuiltInKeys', in place of the official publisher's
    public:
        // Built-in publisher keys in place of the official one's, for a test: no one else has its private key.
        void setBuiltInKeys(std::vector<TrustedKey> keys) { builtInKeys_ = std::move(keys); }
    private:
        uint64_t revision_ = 0, sequence_ = 0;
        using Address = std::pair<NodeId,uint32_t>;
        struct Command { ChangeKind kind; double value; };
        std::map<Address,std::deque<Command>> pending_;
        size_t commandCount_ = 0;
        std::deque<Change> history_;
        std::map<Address,double> observed_;
        std::map<NodeId,uint64_t> outputDrops_;
        std::set<NodeId> stateRefusalNoticed_; // nodes whose worker gave up refusing the state it was given back, already noticed (oscairn#331)
        std::map<NodeId,uint64_t> parameterRevisions_; // each plugin's parameter info as last seen
        std::map<NodeId,uint64_t> valueRevisions_; // each node's valueRevision when service last compared its values; none: at the next tick
        // Each node's parameter info as graphState() gave it: its plugin, that plugin's info revision,
        // and the revision clients were given. The count goes on past the revisions earlier engines
        // reserved in the data folder (or from the clock, if later), so a new engine's revisions
        // never match those a client still holds from an earlier one, whatever the clock says.
        struct InfoRevision { std::weak_ptr<PluginHost> host; uint64_t seen = 0, revision = 0; };
        mutable std::map<NodeId,InfoRevision> infoRevisions_;
        mutable uint64_t infoRevision_ = 0, infoReserved_ = 0;
        uint64_t nextInfoRevision() const;
        Transport transport_; // audio thread after construction
        // Recording (RFC 0020): the taps asked for, compiled again when the wires change.
        Recorder recorder_;
        std::vector<std::pair<uint32_t, std::vector<RecordTap>>> recordTaps_; // each live take's, by take
        std::vector<RecordTap> retroTaps_;
        std::vector<Wire> recordWires_;
        uint64_t recordRevision_ = 0;
        // The panel's record button lamp (issue 345), as last set (false: known off): the engine clears
        // it once on startup (so a lamp left lit by an engine before a restart goes off), then follows
        // recorder_.recording() — a take the record button toggles on and off, never the capture rings.
        bool recordLamp_ = false, recordLampSeen_ = false;
        Recorder::Taps compileTaps( const std::vector<RecordTap>& taps, bool strict ); // parts.cpp; strict: an unknown tap throws
        std::vector<RecordTap> defaultTaps() const;
        void admitRecording( uint64_t adding, uint64_t freeing ) const; // std::length_error past the memory budget
        Take closedTake( uint32_t take ) const;
        // Takes found in recordings/, read again when the folder changes; numbers given to those found.
        mutable std::vector<Take> scanned_;
        mutable std::filesystem::file_time_type scannedAt_{};
        mutable std::map<std::string, uint32_t> takeIds_;
        mutable uint32_t nextFound_ = 1u << 24; // apart from this run's own numbers
        Transport::ClockSource following_ = Transport::ClockSource::Internal;
        std::atomic<bool> playing_{ false };
        std::atomic<bool> recordPressed_{ false }; // a "record" press since the last service: toggle a take
        std::atomic<bool> stopped_{ false }; // setPlaying(false) since the last service: note effects to stop
        StopNoteEffects stopPolicy_ = StopNoteEffects::Release;
        void stopNoteEffects();
        std::atomic<double> tempo_{ 120.0 };
        // The tempo ramp the control thread asked for with the last tempo (issue #471): the
        // target (0: an instant change), its length in seconds, or negative for beats, and the
        // curve, under the seqlock rampSeq_ (publishRamp). The audio thread takes it with tempo_.
        std::atomic<uint32_t> rampSeq_{ 0 };
        std::atomic<double> rampTarget_{ 0.0 }, rampLength_{ 0.0 };
        std::atomic<int> rampCurve_{ 0 };
        void publishRamp( double target, double length, Transport::TempoCurve curve ) noexcept;
        uint32_t rampTaken_ = 0; // audio thread: the request last taken
        double followingTempo_ = 120.0; // audio thread: the tempo last handed to the transport
        std::atomic<Transport::ClockSource> clockSource_{ Transport::ClockSource::Internal };
        // engine.timing's callback histograms (blockTimes, audio thread) and the last callback's start.
        BlockTiming callbackTiming_, latenessTiming_;
        // Issue 340: the callback's longest block in each phase of the last Performance load (engine.timing's open): openPhase_ 0 none, 1 read,
        // 2 publish, 3 the blocks after (the audio thread ends it after BlockTiming::warmupBlocks); phaseMaxNs_ by phase, written by the audio thread.
        std::atomic<uint32_t> openPhase_{ 0 }; std::atomic<int64_t> phaseMaxNs_[3]{}; uint32_t afterBlocks_ = 0;
        std::map<const PluginHost*, uint64_t> eventsBase_; // control thread: each worker's events handed at the last reset
        std::map<const PluginHost*, kick::clap::Statistics> timingBase_; // control thread: each worker's counts at the last reset
        std::map<const PluginHost*, kick::clap::Statistics> reusedBase_; // control thread: a reused instance's counts when a Performance took it over (session.status)
        int64_t lastStart_ = 0;
        std::atomic<bool> audioStarted_{ false };
        std::atomic<bool> statusPlaying_{ false };
        std::atomic<double> statusTempo_{ 120.0 }, statusBeat_{ 0.0 };

        // Single producer (control), single consumer (audio). A process call drains
        // only the published snapshot, so a busy producer cannot extend its deadline.
        std::array<kick::clap::Event, noteQueueCapacity> notes_{};
        std::array<uint8_t, noteQueueCapacity> noteSources_{}; // each queued note's source (note(input))
        std::atomic<size_t> noteHead_{ 0 }, noteTail_{ 0 };
        // The keys held on each source, two words of bits each: set and cleared by the audio
        // thread as notes enter the graph, read by sessionStatus(); a panic clears them.
        std::array<std::atomic<uint64_t>, maxSources * 2> heldKeys_{};
        void holdKeys( const kick::clap::Event& event, uint8_t source ) noexcept;
        std::atomic<bool> panic_{ false };
        std::atomic<bool> allOff_{ false }; // allNotesOff, not a queue overflow: plugins behind note effects are reset too
        std::atomic<bool> endRinging_{ false }; // allNotesOff: ringOut ends the last Performance's plugins at once
        std::atomic<uint64_t> droppedNotes_{ 0 };
        std::vector<std::string> ignoredInputs_, hostIgnored_; // control thread: ignoreMidiInputs()'s, setHostControllers()'s
        void applyIgnored();                          // both, as sources now
        // Control thread: setControllers()'s groups and ports, and setHostControllers()'s, after them.
        std::vector<ControlGroup> groups_, hostGroups_;
        std::vector<ControllerPort> ports_, hostPorts_;
        ControllerHost controllerHost_;
        std::atomic<uint64_t> ignoredSources_{ 0 };   // their sources now, a bit each, for the audio thread
        // MIDI for hardware outputs (midiOutput), audio thread.
        std::array<Graph::MidiMessage, Graph::maxMidiOut + 8> midiOut_{};
        uint32_t midiOutCount_ = 0;
        // Clock out (setClockOutputs): its outputs, and on the audio thread whether the transport
        // played at the last block, where that block ended, the next pulse's number, and the
        // outputs the last block went to (one added is started, one dropped is stopped).
        std::vector<DeviceRule> clockOutputs_;          // control thread
        std::atomic<uint64_t> clockPorts_{ 0 };         // their outputs now, a bit each
        bool clockPlaying_ = false;
        uint64_t lastClockPorts_ = 0;
        double clockEnd_ = 0;
        int64_t nextPulse_ = 0;
        std::array<kick::clap::Event, noteQueueCapacity + maxInputEvents + 1> merged_{};
        std::array<uint8_t, noteQueueCapacity + maxInputEvents + 1> mergedSources_{};
        // Audio thread: channel aftertouch made of key pressure, each channel's keys' last pressure and the value sent on.
        std::array<std::array<uint8_t, 128>, 16> keyPressure_{};
        std::array<uint8_t, 16> pressureSent_{};
        bool foldPressure( kick::clap::Event& event ) noexcept; // false: nothing to send
    };
}
