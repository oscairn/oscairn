// SPDX-License-Identifier: AGPL-3.0-or-later
// A test host for the plugin's other formats (RFC 0047 steps 3 and 4, #295, #296): it loads the built Oscairn.vst3 or
// Oscairn.component through that format's own API, as a DAW does, and checks what the validators cannot, as they pick no
// Performance: one plays, automation moves it, and the project's state brings it back. No audio device is opened, and
// the Audio Unit is registered in this process alone, not installed.
//
//   oscairn-daw-formats-test Oscairn.vst3|Oscairn.component basic-synth.clap oscairn-json-rpc edited-synth.clap
//
// With --plugin, any plugin built through the SDK's wrapper configuration (RFC 0048 step 10, #401): parameter `id`
// automated to `value` (VST3 normalized, AU plain) holds, survives a save and a load into another instance, and a torn
// or foreign state leaves it. With --sounds, a note sounds too (an instrument).
//
//   oscairn-daw-formats-test --plugin Name.vst3|Name.component <name> <id> <value> [--sounds]
#include "AllocationGuard.h"

#include <public.sdk/source/common/memorystream.h>
#include <public.sdk/source/vst/hosting/eventlist.h>
#include <public.sdk/source/vst/hosting/hostclasses.h>
#include <public.sdk/source/vst/hosting/module.h>
#include <public.sdk/source/vst/hosting/parameterchanges.h>
#include <public.sdk/source/vst/utility/stringconvert.h>
#include <pluginterfaces/vst/ivstaudioprocessor.h>
#include <pluginterfaces/vst/ivsteditcontroller.h>

#ifdef __APPLE__
#include <AudioToolbox/AudioToolbox.h>
#include <CoreFoundation/CoreFoundation.h>
#endif

#include <algorithm>
#include <chrono>
#include <cmath>
#include <cstdio>
#include <cstdlib>
#include <filesystem>
#include <fstream>
#include <functional>
#include <memory>
#include <string>
#include <thread>
#include <unistd.h>
#include <vector>

namespace fs = std::filesystem;

namespace
{
    constexpr uint32_t blockFrames = 128;
    constexpr double rate = 48000;
    int failures = 0;

    void check(bool ok, const std::string& what)
    {
        if(!ok) { std::fprintf(stderr, "FAIL: %s\n", what.c_str()); ++failures; }
    }

    // One instance of the plugin, as its format's host holds it.
    struct Plugin
    {
        bool guarded = true; // offline a block may wait, and allocate
        std::vector<float> left = std::vector<float>(blockFrames), right = std::vector<float>(blockFrames);

        virtual ~Plugin() = default;
        virtual bool start() = 0;
        virtual void note(bool on) = 0;                 // key 60, into the next block
        virtual void automate(uint32_t id, float value) = 0; // into the next block
        virtual bool render() = 0;                      // one block, under the allocation guard
        virtual void offline(bool on) = 0;              // the format's own flag of a bounce
        virtual float value(uint32_t id) = 0;
        virtual std::string name(uint32_t id) = 0;
        virtual std::vector<uint8_t> save() = 0;
        virtual void load(const std::vector<uint8_t>& state) = 0;

        float block() // its peak, or -1 when the plugin refused it
        {
            if(!render()) return -1;
            float peak = 0;
            for(uint32_t i = 0; i < blockFrames; ++i) peak = std::max({peak, std::abs(left[i]), std::abs(right[i])});
            return peak;
        }
        float play() // a note's peak over some blocks, then its end
        {
            note(true);
            float peak = 0;
            for(int i = 0; i < 8; ++i) peak = std::max(peak, block());
            note(false);
            for(int i = 0; i < 400; ++i) block();
            return peak;
        }
        bool settle() // whether a note sounds within a minute, struck again and again while the Performance loads
        {
            const auto until = std::chrono::steady_clock::now() + std::chrono::seconds(60);
            while(std::chrono::steady_clock::now() < until)
            {
                if(play() > 0.01f) return true;
                std::this_thread::sleep_for(std::chrono::milliseconds(2));
            }
            return false;
        }
        void move(uint32_t id, float to) // a value plays at the control thread's next tick
        {
            automate(id, to);
            for(int i = 0; i < 50; ++i) { block(); std::this_thread::sleep_for(std::chrono::milliseconds(2)); }
        }
    };

    using namespace Steinberg;

    struct Vst3 : Plugin
    {
        IPtr<Vst::IComponent> component;
        FUnknownPtr<Vst::IAudioProcessor> processor{nullptr};
        FUnknownPtr<Vst::IEditController> controller{nullptr};
        Vst::EventList events;
        Vst::ParameterChanges changes{8}, changesOut{8};

        explicit Vst3(IPtr<Vst::IComponent> c, FUnknown* host) : component(std::move(c)), processor(component), controller(component)
        {
            if(component->initialize(host) != kResultOk) component = nullptr;
        }
        ~Vst3() override
        {
            if(!component) return;
            processor->setProcessing(false);
            component->setActive(false);
            component->terminate();
        }
        int32 mode = Vst::kRealtime;
        bool setUp()
        {
            Vst::ProcessSetup setup{mode, Vst::kSample32, int32(blockFrames), rate};
            return processor->setupProcessing(setup) == kResultOk;
        }
        void offline(bool on) override // as a host does it, the component not active
        {
            guarded = !on;
            mode = on ? Vst::kOffline : Vst::kRealtime;
            processor->setProcessing(false);
            component->setActive(false);
            check(setUp() && component->setActive(true) == kResultOk, "the process mode is taken");
            processor->setProcessing(true);
        }
        bool start() override
        {
            const bool ready = component && processor && controller && setUp()
                && component->activateBus(Vst::kAudio, Vst::kOutput, 0, true) == kResultOk
                && (component->getBusCount(Vst::kEvent, Vst::kInput) == 0 || component->activateBus(Vst::kEvent, Vst::kInput, 0, true) == kResultOk) // an effect may take no notes
                && component->setActive(true) == kResultOk;
            if(ready) processor->setProcessing(true); // kNotImplemented is a fair answer
            return ready;
        }
        void note(bool on) override
        {
            Vst::Event e{};
            e.type = on ? Vst::Event::kNoteOnEvent : Vst::Event::kNoteOffEvent;
            if(on) e.noteOn = {0, 60, 0, 0.8f, 0, -1};
            else e.noteOff = {0, 60, 0.5f, -1, 0};
            events.addEvent(e);
        }
        void automate(uint32_t id, float value) override
        {
            int32 at = 0;
            if(auto* queue = changes.addParameterData(id, at)) queue->addPoint(0, value, at);
            controller->setParamNormalized(id, value); // as a host shows it
        }
        bool render() override
        {
            // Every bus the plugin declares, as VST3 has it, those not activated without buffers: the wrapper plays nothing with fewer.
            float* channels[2] = {left.data(), right.data()};
            float* none[2] = {};
            Vst::AudioBusBuffers out[32];
            for(auto& bus : out) { bus.numChannels = 2; bus.channelBuffers32 = none; }
            out[0].channelBuffers32 = channels;
            Vst::ProcessContext context{};
            context.sampleRate = rate;
            Vst::ProcessData data;
            data.processMode = mode;
            data.symbolicSampleSize = Vst::kSample32;
            data.numSamples = int32(blockFrames);
            data.numOutputs = std::min(component->getBusCount(Vst::kAudio, Vst::kOutput), int32(32));
            data.outputs = out;
            data.inputParameterChanges = &changes;
            data.outputParameterChanges = &changesOut;
            data.inputEvents = &events;
            data.processContext = &context;
            forbidAllocation = guarded;
            const bool ok = processor->process(data) == kResultOk;
            forbidAllocation = false;
            events.clear();
            changes.clearQueue();
            changesOut.clearQueue();
            return ok;
        }
        float value(uint32_t id) override { return float(controller->getParamNormalized(id)); }
        std::string name(uint32_t id) override
        {
            for(int32 i = 0; i < controller->getParameterCount(); ++i)
            {
                Vst::ParameterInfo info{};
                if(controller->getParameterInfo(i, info) == kResultOk && info.id == id && (info.flags & Vst::ParameterInfo::kCanAutomate)) return Vst::StringConvert::convert(info.title);
            }
            return {};
        }
        std::vector<uint8_t> save() override
        {
            MemoryStream stream;
            if(component->getState(&stream) != kResultOk) return {};
            return {stream.getData(), stream.getData() + stream.getSize()};
        }
        void load(const std::vector<uint8_t>& state) override
        {
            MemoryStream stream(const_cast<uint8_t*>(state.data()), TSize(state.size()));
            component->setState(&stream);
        }
    };

#ifdef __APPLE__
    struct Au : Plugin
    {
        AudioUnit unit = nullptr;
        double at = 0;

        explicit Au(AudioComponent component) { AudioComponentInstanceNew(component, &unit); }
        ~Au() override
        {
            AudioUnitUninitialize(unit);
            AudioComponentInstanceDispose(unit);
        }
        bool start() override
        {
            const Float64 sampleRate = rate;
            const UInt32 most = blockFrames;
            return unit && AudioUnitSetProperty(unit, kAudioUnitProperty_SampleRate, kAudioUnitScope_Output, 0, &sampleRate, sizeof sampleRate) == noErr
                && AudioUnitSetProperty(unit, kAudioUnitProperty_MaximumFramesPerSlice, kAudioUnitScope_Global, 0, &most, sizeof most) == noErr
                && AudioUnitInitialize(unit) == noErr;
        }
        void offline(bool on) override
        {
            guarded = !on;
            const UInt32 flag = on;
            check(AudioUnitSetProperty(unit, kAudioUnitProperty_OfflineRender, kAudioUnitScope_Global, 0, &flag, sizeof flag) == noErr, "OfflineRender is taken");
        }
        void note(bool on) override { MusicDeviceMIDIEvent(unit, on ? 0x90 : 0x80, 60, 100, 0); }
        void automate(uint32_t id, float value) override { AudioUnitSetParameter(unit, id, kAudioUnitScope_Global, 0, value, 0); }
        bool render() override
        {
            struct { AudioBufferList list; AudioBuffer second; } buffers{};
            buffers.list.mNumberBuffers = 2;
            buffers.list.mBuffers[0] = {1, blockFrames * 4, left.data()};
            (&buffers.list.mBuffers[0])[1] = {1, blockFrames * 4, right.data()};
            AudioTimeStamp time{};
            time.mSampleTime = at;
            time.mFlags = kAudioTimeStampSampleTimeValid;
            at += blockFrames;
            AudioUnitRenderActionFlags flags = 0;
            forbidAllocation = guarded;
            const bool ok = AudioUnitRender(unit, &flags, &time, 0, blockFrames, &buffers.list) == noErr;
            forbidAllocation = false;
            return ok;
        }
        float value(uint32_t id) override
        {
            AudioUnitParameterValue v = -1;
            AudioUnitGetParameter(unit, id, kAudioUnitScope_Global, 0, &v);
            return v;
        }
        std::string name(uint32_t id) override
        {
            AudioUnitParameterInfo info{};
            UInt32 size = sizeof info;
            if(AudioUnitGetProperty(unit, kAudioUnitProperty_ParameterInfo, kAudioUnitScope_Global, id, &info, &size) != noErr) return {};
            if((info.flags & (kAudioUnitParameterFlag_IsWritable | kAudioUnitParameterFlag_NonRealTime)) != kAudioUnitParameterFlag_IsWritable || !info.cfNameString) return {};
            char text[64] = {};
            CFStringGetCString(info.cfNameString, text, sizeof text, kCFStringEncodingUTF8);
            CFRelease(info.cfNameString);
            return text;
        }
        std::vector<uint8_t> save() override // the whole property list, as a project keeps it
        {
            CFPropertyListRef list = nullptr;
            UInt32 size = sizeof list;
            if(AudioUnitGetProperty(unit, kAudioUnitProperty_ClassInfo, kAudioUnitScope_Global, 0, &list, &size) != noErr || !list) return {};
            const auto data = CFPropertyListCreateData(nullptr, list, kCFPropertyListBinaryFormat_v1_0, 0, nullptr);
            CFRelease(list);
            std::vector<uint8_t> bytes(CFDataGetBytePtr(data), CFDataGetBytePtr(data) + CFDataGetLength(data));
            CFRelease(data);
            return bytes;
        }
        void load(const std::vector<uint8_t>& state) override
        {
            const auto data = CFDataCreate(nullptr, state.data(), CFIndex(state.size()));
            const auto list = CFPropertyListCreateWithData(nullptr, data, kCFPropertyListImmutable, nullptr, nullptr);
            CFRelease(data);
            if(!list) return; // what a host does with a broken project, before the plugin sees any
            AudioUnitSetProperty(unit, kAudioUnitProperty_ClassInfo, kAudioUnitScope_Global, 0, &list, sizeof list);
            CFRelease(list);
        }
    };

    // The bundle's one Audio Unit, as its Info.plist names it, for this process alone.
    AudioComponent registerComponent(const std::string& path, bool oscairn)
    {
        const auto url = CFURLCreateFromFileSystemRepresentation(nullptr, reinterpret_cast<const UInt8*>(path.data()), CFIndex(path.size()), true);
        const auto bundle = CFBundleCreate(nullptr, url); // never released: the unit's code
        CFRelease(url);
        const auto units = bundle ? static_cast<CFArrayRef>(CFBundleGetValueForInfoDictionaryKey(bundle, CFSTR("AudioComponents"))) : nullptr;
        if(!units || CFArrayGetCount(units) != 1) return nullptr;
        const auto entry = static_cast<CFDictionaryRef>(CFArrayGetValueAtIndex(units, 0));
        const auto text = [&](CFStringRef key) { return static_cast<CFStringRef>(CFDictionaryGetValue(entry, key)); };
        const auto code = [&](CFStringRef key) -> OSType {
            char c[5] = {};
            if(!text(key) || !CFStringGetCString(text(key), c, sizeof c, kCFStringEncodingASCII)) return 0;
            return OSType(c[0]) << 24 | OSType(c[1]) << 16 | OSType(c[2]) << 8 | OSType(c[3]);
        };
        const AudioComponentDescription description = {code(CFSTR("type")), code(CFSTR("subtype")), code(CFSTR("manufacturer")), 0, 0};
        if(oscairn) check(description.componentType == 'aumu' && description.componentSubType == 'Oscr' && description.componentManufacturer == 'Oscn', "the Audio Unit is aumu Oscr Oscn: a project finds it by these");
        const auto factory = reinterpret_cast<AudioComponentFactoryFunction>(CFBundleGetFunctionPointerForName(bundle, text(CFSTR("factoryFunction"))));
        return factory ? AudioComponentRegister(&description, text(CFSTR("name")), 0x100, factory) : nullptr;
    }
#endif
}

// The bundle's plugin `name` as a maker of instances; `oscairn`: the Audio Unit must have Oscairn's codes.
bool openBundle(const std::string& bundle, const std::string& name, bool oscairn, IPtr<Vst::HostApplication>& host,
    VST3::Hosting::Module::Ptr& module, std::function<std::unique_ptr<Plugin>()>& make)
{
    if(fs::path(bundle).extension() == ".vst3")
    {
        std::string error;
        module = VST3::Hosting::Module::create(bundle, error);
        check(module != nullptr, "the VST3 loads: " + error);
        if(!module) return false;
        module->getFactory().setHostContext(host);
        for(const auto& c : module->getFactory().classInfos())
            if(c.category() == kVstAudioEffectClass && c.name() == name)
                make = [&module, &host, id = c.ID()]() -> std::unique_ptr<Plugin> {
                    auto component = module->getFactory().createInstance<Vst::IComponent>(id);
                    return component ? std::make_unique<Vst3>(component, host) : nullptr;
                };
    }
#ifdef __APPLE__
    else if(const auto component = registerComponent(bundle, oscairn)) make = [=] { return std::make_unique<Au>(component); };
#endif
    check(bool(make), "the bundle has " + name);
    return bool(make);
}

// --plugin: what a DAW's project keeps of any plugin, automation and state.
int plugin(int argc, char** argv)
{
    if(argc < 6) { std::fprintf(stderr, "usage: oscairn-daw-formats-test --plugin Name.vst3|Name.component <name> <id> <value> [--sounds]\n"); return 2; }
    const std::string bundle = argv[2];
    const auto id = uint32_t(std::strtoul(argv[4], nullptr, 10));
    const float to = std::strtof(argv[5], nullptr);
    const bool sounds = argc > 6 && std::string(argv[6]) == "--sounds";
    std::function<std::unique_ptr<Plugin>()> make;
    IPtr<Vst::HostApplication> host = owned(new Vst::HostApplication);
    VST3::Hosting::Module::Ptr module;
    if(!openBundle(bundle, argv[3], false, host, module, make)) return 1;
    const auto near = [&](float v) { return std::abs(v - to) < 1e-4f; };

    auto a = make();
    if(!a || !a->start()) { std::fprintf(stderr, "FAIL: an instance is made and starts\n"); return 1; }
    check(a->block() >= 0, "it renders a block, allocating nothing");
    if(sounds) check(a->play() > 0.01f, "a note sounds");
    check(!a->name(id).empty(), "parameter " + std::to_string(id) + " is automatable");
    a->move(id, to);
    check(near(a->value(id)), "automation moves it: " + std::to_string(a->value(id)));
    if(sounds) check(a->play() > 0.01f, "and a note still sounds");
    const auto state = a->save();
    check(!state.empty(), "the state saves");
    a.reset();

    auto b = make();
    if(!b) { std::fprintf(stderr, "FAIL: a second instance is made\n"); return 1; }
    b->load(state);
    check(b->start() && near(b->value(id)), "a second instance takes the saved value: " + std::to_string(b->value(id)));
    if(sounds) check(b->play() > 0.01f, "and sounds");
    // Torn or foreign states change nothing; the wrappers answer a value from their own copy, so another instance reads it.
    b->load({});
    b->load({state.begin(), state.begin() + long(state.size() / 2)});
    b->load(std::vector<uint8_t>(100000, 0xa5));
    check(b->block() >= 0, "states that are none are refused, and it plays on");
    auto c = make();
    if(c) c->load(b->save());
    check(c && c->start() && near(c->value(id)), "and what it saves after them is what it held");
    c.reset();
    b.reset();
    make = nullptr;
    module.reset();
    if(failures) { std::fprintf(stderr, "%d failures\n", failures); return 1; }
    std::printf("%s: all checks passed\n", fs::path(bundle).filename().c_str());
    return 0;
}

int main(int argc, char** argv)
{
    if(argc > 1 && std::string(argv[1]) == "--plugin") return plugin(argc, argv);
    if(argc < 5) { std::fprintf(stderr, "usage: oscairn-daw-formats-test Oscairn.vst3|Oscairn.component basic-synth.clap oscairn-json-rpc edited-synth.clap\n"); return 2; }
    const std::string bundle = argv[1], synthPath = argv[2];
    const auto home = fs::temp_directory_path() / ("oscairn-daw-formats-test-" + std::to_string(getpid()));
    fs::remove_all(home);
    fs::create_directories(home);
    setenv("OSCAIRN_DATA_HOME", home.c_str(), 1); // the library the test builds, not the user's
    setenv("OSCAIRN_BUNDLED_PLUGINS", fs::path(synthPath).parent_path().c_str(), 1);

    // In the library: this plugin alone, saved by a control session (core/control/rust/src/bin/oscairn-json-rpc.rs).
    const auto saved = [&](const std::string& plugin, const std::string& name) {
        const auto requests = home / "requests";
        std::ofstream(requests) << R"({"jsonrpc":"2.0","id":1,"method":"parts.add","params":{"name":"Synth"}})" "\n"
            << R"({"jsonrpc":"2.0","id":2,"method":"graph.add","params":{"name":"synth","path":")" << plugin << "\"}}\n"
            << R"({"jsonrpc":"2.0","id":3,"method":"parts.insert","params":{"part":1,"index":0,"node":"synth"}})" "\n"
               R"({"jsonrpc":"2.0","id":4,"method":"graph.commit","params":{}})" "\n"
               R"({"jsonrpc":"2.0","id":5,"method":"library.save","params":{"name":")" << name << "\"}}\n";
        std::string id, answers;
        if(auto* const session = popen(("'" + std::string(argv[3]) + "' < '" + requests.string() + "'").c_str(), "r"))
        {
            for(int c; (c = std::fgetc(session)) != EOF;) answers += char(c);
            pclose(session);
        }
        const std::string result = R"("id":5,"result":{"id":")";
        if(const auto at = answers.find(result); at != std::string::npos) id = answers.substr(at + result.size(), answers.find('"', at + result.size()) - at - result.size());
        check(!id.empty(), name + " is saved: " + answers);
        return id;
    };
    const auto performance = saved(synthPath, "DAW Synth");

    std::function<std::unique_ptr<Plugin>()> make;
    IPtr<Vst::HostApplication> host = owned(new Vst::HostApplication);
    VST3::Hosting::Module::Ptr module;
    if(!openBundle(bundle, "Oscairn", true, host, module, make)) return 1;

    // Picked by the environment (temporary, until the editor), at init.
    setenv("OSCAIRN_CLAP_PERFORMANCE", performance.c_str(), 1);
    auto a = make();
    unsetenv("OSCAIRN_CLAP_PERFORMANCE");
    if(!a || !a->start()) { std::fprintf(stderr, "FAIL: an instance is made and starts\n"); return 1; }
    check(a->settle(), "the Performance picked at init loads, and a note sounds");
    check(a->block() >= 0 && a->block() < 0.001f, "and ends");

    // Automation finds a parameter by the ID a project saved, so the wrapper must keep the core's.
    check(a->name(2) == "Knob 3" && a->name(8) == "Slider 1" && a->name(16) == "Pitch Wheel", "parameters at the core's IDs, automatable");
    a->move(8, 0);
    check(a->value(8) == 0 && a->play() < 0.001f, "slider 1 automated down silences part 1");
    a->move(8, 1);
    check(a->value(8) == 1 && a->play() > 0.01f, "and up brings it back");
    a->move(2, 0.25f);
    // The wrapper lets a note go once the plugin ends it; the notes kept would grow its list on the audio thread.
    for(int i = 0; i < 100; ++i) { a->note(true); a->block(); a->note(false); a->block(); }

    const auto state = a->save();
    check(!state.empty(), "the state saves");
    a.reset();

    auto b = make(); // nothing picked: what it plays is the state's
    if(!b) { std::fprintf(stderr, "FAIL: a second instance is made\n"); return 1; }
    b->load(state);
    check(b->start() && b->settle(), "a second instance plays the saved state's Performance");
    check(b->value(2) == 0.25f && b->value(8) == 1, "with the parameters' values");

    // A torn or foreign state changes nothing. The wrappers answer a value from their own copy, so what the plugin itself
    // holds is read through another instance.
    b->load({});
    b->load({state.begin(), state.begin() + long(state.size() / 2)});
    b->load(std::vector<uint8_t>(100000, 0xa5));
    check(b->play() > 0.01f, "states that are none are refused, and it plays on");
    auto c = make();
    if(c) c->load(b->save());
    check(c && c->start() && c->settle() && c->value(2) == 0.25f, "and what it saves after them is what it held");
    c.reset();
    b.reset();

    // A bounce (#301): the format's offline flag reaches the plugins, of which the Edited Synth then plays at half the level.
    setenv("OSCAIRN_BUNDLED_PLUGINS", fs::path(argv[4]).parent_path().c_str(), 1);
    setenv("OSCAIRN_CLAP_PERFORMANCE", saved(argv[4], "DAW Edited").c_str(), 1);
    auto d = make();
    unsetenv("OSCAIRN_CLAP_PERFORMANCE");
    if(d && d->start() && d->settle())
    {
        const float before = d->play();
        d->offline(true);
        const float bounced = d->play();
        d->offline(false);
        const float after = d->play();
        check(before > 0.01f && std::abs(bounced / before - 0.5f) < 0.05f && std::abs(after / before - 1) < 0.05f,
            "the plugins render offline while the host does: " + std::to_string(before) + " " + std::to_string(bounced) + " " + std::to_string(after));
    }
    else check(false, "the Edited Synth plays");

    make = nullptr;
    module.reset();
    fs::remove_all(home);
    if(failures) { std::fprintf(stderr, "%d failures\n", failures); return 1; }
    std::printf("%s: all checks passed\n", fs::path(bundle).filename().c_str());
    return 0;
}
