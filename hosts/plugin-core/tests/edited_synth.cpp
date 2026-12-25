// SPDX-License-Identifier: AGPL-3.0-or-later
//
// Test fixture: a plugin whose own editor is worked by notes, as no test has a hand to put on one. The Basic Synth, in
// which a note of key 1 to 9 is that parameter taken hold of, moved to the velocity's share of its range and let go:
// what a plugin tells its host of a control moved in its window (plugin-core-rust, plugin-clap-transport). Told that it
// renders offline (clap.render), it plays at half the level, so that a test hears the mode.
#include <atomic>
#define clap_entry basic_synth_entry
#include "../../../plugins/basic-synth/basic_synth.cpp"
#undef clap_entry

namespace
{
    clap_plugin_descriptor_t editedDescriptor = descriptor;

    void edit(const clap_plugin_t* p, clap_id id, double share, const clap_output_events_t* out)
    {
        clap_event_param_gesture_t gesture{};
        gesture.header = {sizeof gesture, 0, CLAP_CORE_EVENT_SPACE_ID, CLAP_EVENT_PARAM_GESTURE_BEGIN, 0};
        gesture.param_id = id;
        out->try_push(out, &gesture.header);
        clap_event_param_value_t value{};
        value.header = {sizeof value, 0, CLAP_CORE_EVENT_SPACE_ID, CLAP_EVENT_PARAM_VALUE, 0};
        value.param_id = id;
        value.note_id = value.port_index = value.channel = value.key = -1;
        value.value = share * parameters[id - 1].maximum;
        const clap_input_events_t in = {&value, [](const clap_input_events_t*) { return 1u; },
                                        [](const clap_input_events_t* l, uint32_t) { return &static_cast<const clap_event_param_value_t*>(l->ctx)->header; }};
        const clap_output_events_t none = {nullptr, [](const clap_output_events_t*, const clap_event_header_t*) { return true; }};
        params.flush(p, &in, &none);
        out->try_push(out, &value.header);
        gesture.header.type = CLAP_EVENT_PARAM_GESTURE_END;
        out->try_push(out, &gesture.header);
    }

    std::atomic<const clap_plugin_t*> offline[16];
    void setOffline(const clap_plugin_t* p, bool on)
    {
        for(auto& o : offline)
            if(const clap_plugin_t* from = on ? nullptr : p; o.compare_exchange_strong(from, on ? p : nullptr) && on) return;
    }
    const clap_plugin_render_t render = {
        [](const clap_plugin_t*) { return false; },
        [](const clap_plugin_t* p, clap_plugin_render_mode mode) {
            setOffline(p, false);
            if(mode == CLAP_RENDER_OFFLINE) setOffline(p, true);
            return true;
        },
    };

    const clap_plugin_t* createEditedSynth()
    {
        auto* plugin = const_cast<clap_plugin_t*>(create());
        setOffline(plugin, false); // one freed before was at this address
        static const void* (*extension)(const clap_plugin_t*, const char*) = plugin->get_extension;
        plugin->get_extension = [](const clap_plugin_t* p, const char* id) { return std::strcmp(id, CLAP_EXT_RENDER) == 0 ? &render : extension(p, id); };
        plugin->desc = &editedDescriptor;
        static clap_process_status (*process)(const clap_plugin_t*, const clap_process_t*) = plugin->process;
        plugin->process = [](const clap_plugin_t* p, const clap_process_t* block) {
            for(uint32_t i = 0; i < block->in_events->size(block->in_events); ++i)
            {
                const auto* h = block->in_events->get(block->in_events, i);
                if(h->space_id != CLAP_CORE_EVENT_SPACE_ID || h->type != CLAP_EVENT_NOTE_ON) continue;
                const auto& n = *reinterpret_cast<const clap_event_note_t*>(h);
                if(n.key >= 1 && n.key <= 9) edit(p, clap_id(n.key), n.velocity, block->out_events);
            }
            const auto status = process(p, block);
            for(const auto& o : offline)
                if(o == p)
                    for(uint32_t c = 0; c < 2; ++c)
                        for(uint32_t i = 0; i < block->frames_count; ++i) block->audio_outputs[0].data32[c][i] *= .5f;
            return status;
        };
        return plugin;
    }
    const clap_plugin_factory_t editedFactory = {
        [](const clap_plugin_factory_t*) -> uint32_t { return 1; },
        [](const clap_plugin_factory_t*, uint32_t index) -> const clap_plugin_descriptor_t* { return index == 0 ? &editedDescriptor : nullptr; },
        [](const clap_plugin_factory_t*, const clap_host_t*, const char* id) -> const clap_plugin_t* { return std::strcmp(id, editedDescriptor.id) == 0 ? createEditedSynth() : nullptr; },
    };
}

extern "C" CLAP_EXPORT const clap_plugin_entry_t clap_entry = {
    CLAP_VERSION_INIT,
    [](const char*) { editedDescriptor.id = "org.oscairn.test.edited-synth"; editedDescriptor.name = "Edited Synth"; return true; },
    []() {},
    [](const char* id) -> const void* { return std::strcmp(id, CLAP_PLUGIN_FACTORY_ID) == 0 ? &editedFactory : nullptr; },
};
