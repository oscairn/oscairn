// SPDX-License-Identifier: AGPL-3.0-or-later
//
// Test fixture: a sampler as far as loading goes. The Basic Synth, silent until it has its one sample, the file
// "kick.txt" of the library "sampling-test", which it names as its asset dependency. It asks the host for it on the main
// thread once it plays, as the Sampler does when given a sound, and keeps it for every instance in the process while one
// uses it. Each time it really loads the file it adds a line, its process's ID, to the file OSCAIRN_SAMPLING_REPORT names.
// Key 127 crashes its process.
#define clap_entry basic_synth_entry
#include "../../../plugins/basic-synth/basic_synth.cpp"
#undef clap_entry
#include <oscairn-clap/assets.h>
#include <atomic>
#include <csignal>
#include <cstdio>
#include <fstream>
#include <iterator>
#include <map>
#include <memory>
#include <mutex>
#include <string>
#include <unistd.h>

namespace
{
    clap_plugin_descriptor_t samplingDescriptor = descriptor;

    struct Sampling
    {
        const clap_host_t* host;
        std::shared_ptr<const std::string> sample; // the main thread's
        std::atomic<bool> asked{false}, ready{false};
    };
    std::mutex mutex; // instances of several Sessions, each with a main thread of its own
    std::map<const clap_plugin_t*, std::unique_ptr<Sampling>> instances;
    std::weak_ptr<const std::string> cache;

    Sampling& of(const clap_plugin_t* p) // the audio thread's too: a test's shortcut, never waiting on a load
    {
        const std::lock_guard lock(mutex);
        return *instances.at(p);
    }
    void reference(oscairn_asset_ref_t* ref)
    {
        *ref = {};
        std::strcpy(ref->library, "sampling-test");
        std::strcpy(ref->path, "kick.txt");
        std::strcpy(ref->sha256, "0db10f2c2f332cd27cf1407fa16c686337b2b23f46125d6e17740dbfc6df427e");
    }
    void load(const clap_plugin_t* p)
    {
        auto& self = of(p);
        const auto* assets = static_cast<const oscairn_host_assets_t*>(self.host->get_extension(self.host, OSCAIRN_EXT_ASSETS));
        oscairn_asset_ref_t ref;
        reference(&ref);
        char path[4096] = "", message[512] = "";
        if(!assets || !assets->resolve || !assets->resolve(self.host, &ref, path, sizeof path, message, sizeof message)) return;
        const std::lock_guard lock(mutex);
        self.sample = cache.lock();
        if(!self.sample)
        {
            std::ifstream in(path, std::ios::binary);
            self.sample = std::make_shared<const std::string>(std::istreambuf_iterator<char>(in), std::istreambuf_iterator<char>());
            cache = self.sample;
            if(const char* report = std::getenv("OSCAIRN_SAMPLING_REPORT"))
                std::ofstream(report, std::ios::app) << getpid() << "\n";
        }
        self.ready = *self.sample == "kick";
    }
    const oscairn_plugin_asset_dependencies_t dependencies = {
        [](const clap_plugin_t*) -> uint32_t { return 1; },
        [](const clap_plugin_t*, uint32_t i, oscairn_asset_ref_t* ref) { if(i) return false; reference(ref); return true; },
        nullptr,
    };

    const clap_plugin_t* createSamplingSynth(const clap_host_t* host)
    {
        auto* plugin = const_cast<clap_plugin_t*>(create());
        plugin->desc = &samplingDescriptor;
        {
            const std::lock_guard lock(mutex);
            instances[plugin] = std::make_unique<Sampling>();
            instances[plugin]->host = host;
        }
        static const auto destroy = plugin->destroy;
        static const auto process = plugin->process;
        static const auto extension = plugin->get_extension;
        static const auto onMainThread = plugin->on_main_thread;
        plugin->destroy = [](const clap_plugin_t* p) {
            { const std::lock_guard lock(mutex); instances.erase(p); }
            destroy(p);
        };
        plugin->get_extension = [](const clap_plugin_t* p, const char* id) { return std::strcmp(id, OSCAIRN_EXT_ASSET_DEPENDENCIES) == 0 ? &dependencies : extension(p, id); };
        plugin->on_main_thread = [](const clap_plugin_t* p) { onMainThread(p); if(!of(p).ready) load(p); };
        plugin->process = [](const clap_plugin_t* p, const clap_process_t* block) -> clap_process_status {
            for(uint32_t i = 0; i < block->in_events->size(block->in_events); ++i)
                if(const auto* e = block->in_events->get(block->in_events, i); e->type == CLAP_EVENT_NOTE_ON && reinterpret_cast<const clap_event_note_t*>(e)->key == 127) std::raise(SIGSEGV);
            process(p, block);
            auto& self = of(p);
            if(!self.asked.exchange(true)) self.host->request_callback(self.host);
            if(!self.ready)
                for(uint32_t c = 0; c < 2; ++c) std::fill_n(block->audio_outputs[0].data32[c], block->frames_count, 0.f);
            return CLAP_PROCESS_CONTINUE;
        };
        return plugin;
    }
    const clap_plugin_factory_t samplingFactory = {
        [](const clap_plugin_factory_t*) -> uint32_t { return 1; },
        [](const clap_plugin_factory_t*, uint32_t index) -> const clap_plugin_descriptor_t* { return index == 0 ? &samplingDescriptor : nullptr; },
        [](const clap_plugin_factory_t*, const clap_host_t* host, const char* id) -> const clap_plugin_t* { return std::strcmp(id, samplingDescriptor.id) == 0 ? createSamplingSynth(host) : nullptr; },
    };
}

extern "C" CLAP_EXPORT const clap_plugin_entry_t clap_entry = {
    CLAP_VERSION_INIT,
    [](const char*) { samplingDescriptor.id = "org.oscairn.test.sampling-synth"; samplingDescriptor.name = "Sampling Synth"; return true; },
    []() {},
    [](const char* id) -> const void* { return std::strcmp(id, CLAP_PLUGIN_FACTORY_ID) == 0 ? &samplingFactory : nullptr; },
};
