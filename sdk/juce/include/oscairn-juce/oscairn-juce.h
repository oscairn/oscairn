/* SPDX-License-Identifier: MIT */
#pragma once
/* oscairn-juce: oscairn.ui hints for a JUCE plugin built as a CLAP with clap-juce-extensions, read from its
 * parameters, with no change to the plugin's code. Include JUCE and <clap-juce-extensions/clap-juce-extensions.h>
 * first (juce::AudioProcessorParameter, juce::RangedAudioParameter, juce::AudioParameterChoice and JUCEParameterVariant).
 *
 * The wrapper already gives each parameter its module path (from the AudioProcessorParameterGroup tree), which is
 * where the host's pages and tabs come from, and its value texts. This adds what CLAP's param info cannot say:
 * - a boolean parameter is a switch; a choice whose values the CLAP range spans one for one is a list;
 * - parameters named for an envelope's stages ("Amp Attack" ... "Amp Release", in one module) are one envelope
 *   view and one group, needing an attack and a release;
 * - with a label in seconds or milliseconds on every stage time, the view's seconds().
 * Roles, priorities and icons are left to the host's own guesses from names and value texts.
 *
 * The adapter answers through the plugin's own params extension: each param info's cookie is the wrapper's
 * JUCEParameterVariant (clap-juce-extensions.h documents it). Everything here is main-thread except
 * get_extension, which takes no lock and allocates nothing. */
#include <oscairn-clap/ui.h>

#include <algorithm>
#include <atomic>
#include <cctype>
#include <cmath>
#include <cstring>
#include <map>
#include <mutex>
#include <string>
#include <string_view>
#include <vector>

namespace oscairn_juce
{

// The most parameters read; a plugin claiming more gets hints for its first ones only.
inline constexpr uint32_t max_params = 65536;

struct Param
{
    clap_id id = CLAP_INVALID_ID;
    oscairn_param_hint_t hint{OSCAIRN_WIDGET_AUTO, 0, CLAP_INVALID_ID, 0, OSCAIRN_ROLE_NONE, 0, OSCAIRN_FIELD_NONE, 0};
    double min = 0, max = 1;          // the CLAP range
    float start = 0, end = 1;         // the JUCE range, with seconds
    double scale = 0;                 // seconds per unit of the plain value; 0: no seconds()
    const juce::RangedAudioParameter* ranged = nullptr;
};

using Table = std::vector<Param>;

// The envelope field a name's one stage word gives, and the name without it; NONE when it has none or several.
inline uint32_t stage(std::string_view name, std::string& rest)
{
    static constexpr std::pair<std::string_view, uint32_t> words[] = {
        {"delay", OSCAIRN_FIELD_DELAY}, {"attack", OSCAIRN_FIELD_ATTACK}, {"atk", OSCAIRN_FIELD_ATTACK},
        {"hold", OSCAIRN_FIELD_HOLD}, {"decay", OSCAIRN_FIELD_DECAY}, {"dec", OSCAIRN_FIELD_DECAY},
        {"sustain", OSCAIRN_FIELD_SUSTAIN}, {"sus", OSCAIRN_FIELD_SUSTAIN}, {"release", OSCAIRN_FIELD_RELEASE},
        {"rel", OSCAIRN_FIELD_RELEASE}};
    uint32_t field = OSCAIRN_FIELD_NONE;
    rest.clear();
    size_t i = 0;
    while (i < name.size())
    {
        auto word_char = [](unsigned char c) { return c >= 0x80 || std::isalnum(c); };
        if (!word_char((unsigned char)name[i]))
        {
            ++i;
            continue;
        }
        std::string word;
        for (; i < name.size() && word_char((unsigned char)name[i]); ++i)
            word += (char)std::tolower((unsigned char)name[i]);
        auto found = std::find_if(std::begin(words), std::end(words), [&](auto& w) { return w.first == word; });
        if (found == std::end(words))
            rest += (rest.empty() ? "" : " ") + word;
        else if (field != OSCAIRN_FIELD_NONE)
            return OSCAIRN_FIELD_NONE;
        else
            field = found->second;
    }
    return field;
}

// Seconds per unit of a label ("ms", "s"); 0 for any other.
inline double unit_seconds(std::string label)
{
    for (auto& c : label)
        c = (char)std::tolower((unsigned char)c);
    label.erase(std::remove(label.begin(), label.end(), ' '), label.end());
    if (label == "s" || label == "sec" || label == "secs" || label == "second" || label == "seconds")
        return 1;
    if (label == "ms" || label == "msec" || label == "msecs" || label == "milliseconds")
        return 0.001;
    return 0;
}

inline bool is_time(uint32_t field)
{
    return field == OSCAIRN_FIELD_DELAY || field == OSCAIRN_FIELD_ATTACK || field == OSCAIRN_FIELD_HOLD
           || field == OSCAIRN_FIELD_DECAY || field == OSCAIRN_FIELD_RELEASE;
}

// The hints of every parameter `params` lists, from the JUCE parameters their cookies carry.
inline Table read(const clap_plugin_t* plugin, const clap_plugin_params_t* params)
{
    Table table;
    if (!plugin || !params || !params->count || !params->get_info)
        return table;
    uint32_t count = std::min(params->count(plugin), max_params);
    struct Stage { size_t at; uint32_t field; };
    std::map<std::pair<std::string, std::string>, std::vector<Stage>> envelopes; // by module and name less the stage
    std::string rest;
    for (uint32_t i = 0; i < count; ++i)
    {
        clap_param_info_t info{};
        if (!params->get_info(plugin, i, &info))
            continue;
        info.name[sizeof info.name - 1] = 0;
        info.module[sizeof info.module - 1] = 0;
        Param p;
        p.id = info.id;
        p.min = info.min_value;
        p.max = info.max_value;
        auto* variant = static_cast<const JUCEParameterVariant*>(info.cookie);
        const juce::AudioProcessorParameter* juce_param = variant ? variant->processorParam : nullptr;
        if (juce_param)
        {
            p.ranged = variant->rangedParameter;
            auto* choice = dynamic_cast<const juce::AudioParameterChoice*>(juce_param);
            if (juce_param->isBoolean())
                p.hint.widget = OSCAIRN_WIDGET_SWITCH;
            // Only where the CLAP range is the choices' indexes (CLAP_USE_JUCE_PARAMETER_RANGES on for discrete ones).
            else if (choice && choice->choices.size() >= 2 && p.min == 0 && p.max == double(choice->choices.size() - 1))
                p.hint.widget = OSCAIRN_WIDGET_LIST;
            if (p.ranged)
            {
                auto& range = p.ranged->getNormalisableRange();
                p.start = range.start;
                p.end = range.end;
                p.scale = unit_seconds(juce_param->getLabel().toStdString());
            }
        }
        if (uint32_t field = stage(info.name, rest); field != OSCAIRN_FIELD_NONE)
            envelopes[{info.module, rest}].push_back({table.size(), field});
        table.push_back(p);
    }
    uint32_t view = 0;
    for (auto& [key, stages] : envelopes)
    {
        uint32_t seen = 0;
        bool timed = true;
        for (auto& s : stages)
        {
            seen = (seen & (1u << s.field)) ? ~0u : seen | (1u << s.field);
            timed = timed && (!is_time(s.field) || table[s.at].scale > 0);
        }
        if (seen == ~0u || !(seen & (1u << OSCAIRN_FIELD_ATTACK)) || !(seen & (1u << OSCAIRN_FIELD_RELEASE)))
            continue; // a stage twice, or no attack or release: not an envelope
        ++view;
        for (auto& s : stages)
        {
            auto& p = table[s.at];
            p.hint.view = p.hint.group = view;
            p.hint.field = s.field;
            if (!timed || !is_time(s.field))
                p.scale = 0; // the host drops every stage's seconds when one is missing
        }
    }
    for (auto& p : table)
        if (!p.hint.view)
            p.scale = 0;
    std::stable_sort(table.begin(), table.end(), [](auto& a, auto& b) { return a.id < b.id; }); // for with()'s search
    return table;
}

namespace detail
{
// The wrapper's own entry points, the same for every instance of its one plugin class.
inline std::atomic<const void*(CLAP_ABI*)(const clap_plugin_t*, const char*)> get_extension{nullptr};
inline std::atomic<bool(CLAP_ABI*)(const clap_plugin_t*, double, uint32_t, uint32_t)> activate{nullptr};
inline std::atomic<void(CLAP_ABI*)(const clap_plugin_t*)> destroy{nullptr};
inline std::mutex lock;
inline std::map<const clap_plugin_t*, Table> tables;

// Runs `f` on the plugin's parameter `id` under the lock; false without one.
template <class F> bool with(const clap_plugin_t* plugin, clap_id id, F f)
{
    if (!plugin)
        return false;
    std::lock_guard guard(lock);
    auto found = tables.find(plugin);
    if (found == tables.end())
    {
        auto* params = static_cast<const clap_plugin_params_t*>(plugin->get_extension(plugin, CLAP_EXT_PARAMS));
        found = tables.emplace(plugin, read(plugin, params)).first;
    }
    auto& table = found->second;
    auto p = std::lower_bound(table.begin(), table.end(), id, [](auto& p, clap_id id) { return p.id < id; });
    return p != table.end() && p->id == id && f(*p);
}

inline bool CLAP_ABI param_hint(const clap_plugin_t* plugin, clap_id id, oscairn_param_hint_t* hint)
{
    return hint && with(plugin, id, [&](const Param& p) {
               if (!p.hint.widget && !p.hint.view)
                   return false;
               *hint = p.hint;
               return true;
           });
}

inline bool CLAP_ABI seconds(const clap_plugin_t* plugin, clap_id id, double value, double* out)
{
    return out && std::isfinite(value) && with(plugin, id, [&](const Param& p) {
               if (p.scale <= 0 || !p.ranged || !std::isfinite(p.min) || !std::isfinite(p.max)
                   || !(p.max > p.min) || !std::isfinite(p.max - p.min))
                   return false;
               value = std::clamp(value, p.min, p.max);
               // The CLAP value is the plain one where the wrapper reports JUCE's range, else JUCE's normalized one.
               double plain = (p.min == p.start && p.max == p.end) ? value
                                                                   : p.ranged->convertFrom0to1(float((value - p.min) / (p.max - p.min)));
               if (!std::isfinite(plain) || plain < 0)
                   return false;
               *out = plain * p.scale;
               return true;
           });
}

inline const oscairn_plugin_ui_t ui{param_hint, nullptr, seconds, nullptr, nullptr, nullptr, nullptr};

inline void forget(const clap_plugin_t* plugin)
{
    std::lock_guard guard(lock);
    tables.erase(plugin);
}

inline const void* CLAP_ABI plugin_get_extension(const clap_plugin_t* plugin, const char* id)
{
    if (!plugin)
        return nullptr;
    // Draft 3's hint is shorter than ours: a draft 3 host is left without hints.
    if (id && (!std::strcmp(id, OSCAIRN_EXT_UI) || !std::strcmp(id, OSCAIRN_EXT_UI_DRAFT_5)
               || !std::strcmp(id, OSCAIRN_EXT_UI_DRAFT_4)))
        return &ui;
    auto fn = get_extension.load();
    return fn ? fn(plugin, id) : nullptr;
}

// The host asks for hints at every activation: read them again then.
inline bool CLAP_ABI plugin_activate(const clap_plugin_t* plugin, double rate, uint32_t min, uint32_t max)
{
    if (!plugin)
        return false;
    forget(plugin);
    auto fn = activate.load();
    return fn ? fn(plugin, rate, min, max) : false;
}

inline void CLAP_ABI plugin_destroy(const clap_plugin_t* plugin)
{
    if (!plugin)
        return;
    forget(plugin);
    if (auto fn = destroy.load())
        fn(plugin);
}

template <class T> bool take(std::atomic<T>& slot, T f)
{
    T expected = nullptr;
    return f && (slot.compare_exchange_strong(expected, f) || expected == f);
}
} // namespace detail

/* Gives a plugin the wrapper made (create_plugin's result, before init) oscairn.ui, by taking its get_extension,
 * activate and destroy; false, leaving it as it is, when they are not the ones an earlier plugin had. */
inline bool attach(const clap_plugin_t* plugin)
{
    if (!plugin || !detail::take(detail::get_extension, plugin->get_extension)
        || !detail::take(detail::activate, plugin->activate) || !detail::take(detail::destroy, plugin->destroy))
        return false;
    // The wrapper's clap_plugin is a member of its own (non-const) object.
    auto* mutable_plugin = const_cast<clap_plugin_t*>(plugin);
    mutable_plugin->get_extension = detail::plugin_get_extension;
    mutable_plugin->activate = detail::plugin_activate;
    mutable_plugin->destroy = detail::plugin_destroy;
    return true;
}

} // namespace oscairn_juce
