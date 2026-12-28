// SPDX-License-Identifier: MIT
// The CLAP entry of a JUCE plugin with oscairn-juce: clap-juce-extensions' own entry, built as
// oscairn_juce_inner_entry (oscairn_juce_clap() renames it), with every plugin it makes given oscairn.ui.
#ifdef OSCAIRN_JUCE_STUBS
#include OSCAIRN_JUCE_STUBS
#else
#include <juce_audio_processors/juce_audio_processors.h>
#include <clap-juce-extensions/clap-juce-extensions.h>
#endif
#include <oscairn-juce/oscairn-juce.h>

extern "C" const clap_plugin_entry_t oscairn_juce_inner_entry;

namespace
{
std::atomic<const clap_plugin_factory_t*> inner_factory{nullptr};

uint32_t CLAP_ABI count(const clap_plugin_factory_t*)
{
    auto* f = inner_factory.load();
    return (f && f->get_plugin_count) ? f->get_plugin_count(f) : 0;
}

const clap_plugin_descriptor_t* CLAP_ABI descriptor(const clap_plugin_factory_t*, uint32_t index)
{
    auto* f = inner_factory.load();
    return (f && f->get_plugin_descriptor) ? f->get_plugin_descriptor(f, index) : nullptr;
}

const clap_plugin_t* CLAP_ABI create(const clap_plugin_factory_t*, const clap_host_t* host, const char* id)
{
    auto* f = inner_factory.load();
    if (!f || !f->create_plugin)
        return nullptr;
    auto* plugin = f->create_plugin(f, host, id);
    oscairn_juce::attach(plugin); // false leaves the plugin as the wrapper made it, without hints
    return plugin;
}

const clap_plugin_factory_t factory{count, descriptor, create};

bool CLAP_ABI init(const char* path) { return oscairn_juce_inner_entry.init && oscairn_juce_inner_entry.init(path); }
void CLAP_ABI deinit() { if (oscairn_juce_inner_entry.deinit) oscairn_juce_inner_entry.deinit(); }

const void* CLAP_ABI get_factory(const char* id)
{
    if (!id || !oscairn_juce_inner_entry.get_factory)
        return nullptr;
    const void* inner = oscairn_juce_inner_entry.get_factory(id);
    if (!inner || std::strcmp(id, CLAP_PLUGIN_FACTORY_ID))
        return inner;
    inner_factory.store(static_cast<const clap_plugin_factory_t*>(inner));
    return &factory;
}
} // namespace

extern "C" CLAP_EXPORT const clap_plugin_entry_t clap_entry{CLAP_VERSION_INIT, init, deinit, get_factory};
