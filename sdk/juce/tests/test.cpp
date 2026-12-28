// SPDX-License-Identifier: MIT
// oscairn-juce's tests: a fake plugin as clap-juce-extensions makes one (each param info's cookie a
// JUCEParameterVariant), given oscairn.ui through the adapter's CLAP entry (entry.cpp, built with the stubs).
#include "juce_stubs.h"

#include <oscairn-juce/oscairn-juce.h>

#include <chrono>
#include <cstdio>
#include <cstdlib>
#include <memory>

static int failures = 0;
#define CHECK(x)                                                                                                       \
    do                                                                                                                 \
    {                                                                                                                  \
        if (!(x))                                                                                                      \
        {                                                                                                              \
            std::fprintf(stderr, "%s:%d: CHECK(%s) failed\n", __FILE__, __LINE__, #x);                                 \
            ++failures;                                                                                                \
        }                                                                                                              \
    } while (0)

namespace
{
struct FakeParam
{
    clap_id id;
    std::string name, module;
    double min, max;
    std::unique_ptr<juce::AudioProcessorParameter> juce;
    JUCEParameterVariant variant{};
    bool fails = false;     // get_info returns false
    bool no_cookie = false; // a null cookie
};

std::vector<FakeParam> fakes;
uint32_t claimed_count = 0; // nonzero: what count() says, whatever fakes holds
int activations = 0, destroys = 0, info_reads = 0;

void add(clap_id id, std::string name, std::string module, juce::AudioProcessorParameter* p, double min = 0, double max = 1)
{
    FakeParam f{id, std::move(name), std::move(module), min, max, std::unique_ptr<juce::AudioProcessorParameter>(p)};
    f.variant.processorParam = f.juce.get();
    f.variant.rangedParameter = dynamic_cast<juce::RangedAudioParameter*>(f.juce.get());
    fakes.push_back(std::move(f));
}

uint32_t CLAP_ABI params_count(const clap_plugin_t*) { return claimed_count ? claimed_count : (uint32_t)fakes.size(); }

bool CLAP_ABI params_info(const clap_plugin_t*, uint32_t index, clap_param_info_t* info)
{
    ++info_reads;
    if (index >= fakes.size() || fakes[index].fails)
        return false;
    auto& f = fakes[index];
    *info = {};
    info->id = f.id;
    std::snprintf(info->name, sizeof info->name, "%s", f.name.c_str());
    std::snprintf(info->module, sizeof info->module, "%s", f.module.c_str());
    info->min_value = f.min;
    info->max_value = f.max;
    info->cookie = f.no_cookie ? nullptr : &f.variant;
    return true;
}

const clap_plugin_params_t params{params_count, params_info, nullptr, nullptr, nullptr, nullptr};
bool has_params = true;

const void* CLAP_ABI wrapper_extension(const clap_plugin_t*, const char* id)
{
    return has_params && !std::strcmp(id, CLAP_EXT_PARAMS) ? &params : nullptr;
}
bool CLAP_ABI wrapper_activate(const clap_plugin_t*, double, uint32_t, uint32_t) { return ++activations, true; }
void CLAP_ABI wrapper_destroy(const clap_plugin_t* p)
{
    ++destroys;
    delete p;
}

const clap_plugin_descriptor_t descriptor{CLAP_VERSION_INIT, "org.example.juce", "J", "", "", "", "", "", "", nullptr};

const clap_plugin_t* make_plugin()
{
    auto* p = new clap_plugin_t{};
    p->desc = &descriptor;
    p->get_extension = wrapper_extension;
    p->activate = wrapper_activate;
    p->destroy = wrapper_destroy;
    return p;
}

uint32_t CLAP_ABI factory_count(const clap_plugin_factory_t*) { return 1; }
const clap_plugin_descriptor_t* CLAP_ABI factory_descriptor(const clap_plugin_factory_t*, uint32_t) { return &descriptor; }
const clap_plugin_t* CLAP_ABI factory_create(const clap_plugin_factory_t*, const clap_host_t*, const char*)
{
    return make_plugin();
}
const clap_plugin_factory_t inner_factory{factory_count, factory_descriptor, factory_create};
bool CLAP_ABI inner_init(const char*) { return true; }
void CLAP_ABI inner_deinit() {}
const void* CLAP_ABI inner_get_factory(const char* id)
{
    return !std::strcmp(id, CLAP_PLUGIN_FACTORY_ID) ? &inner_factory : nullptr;
}
} // namespace

// clap-juce-extensions' entry, as oscairn_juce_clap() renames it.
extern "C" const clap_plugin_entry_t oscairn_juce_inner_entry{CLAP_VERSION_INIT, inner_init, inner_deinit, inner_get_factory};
extern "C" const clap_plugin_entry_t clap_entry;

namespace
{
const clap_plugin_t* create()
{
    clap_entry.init("");
    auto* f = static_cast<const clap_plugin_factory_t*>(clap_entry.get_factory(CLAP_PLUGIN_FACTORY_ID));
    return f->create_plugin(f, nullptr, "org.example.juce");
}

const oscairn_plugin_ui_t* ui_of(const clap_plugin_t* p)
{
    return static_cast<const oscairn_plugin_ui_t*>(p->get_extension(p, OSCAIRN_EXT_UI));
}

oscairn_param_hint_t hint(const clap_plugin_t* p, clap_id id, bool* found = nullptr)
{
    oscairn_param_hint_t h{};
    bool ok = ui_of(p)->param_hint(p, id, &h);
    if (found)
        *found = ok;
    return h;
}

juce::AudioParameterFloat* seconds_param(float end, const char* label)
{
    return new juce::AudioParameterFloat(juce::NormalisableRange<float>(0, end, 0, 0.5f), label);
}

void test_hints()
{
    fakes.clear();
    add(0xFFFFFFF0, "Hold Pedal", "", new juce::AudioParameterBool); // ids need not come in order
    add(1, "Amp Attack", "Amp Env", seconds_param(5, "s"));
    add(2, "Amp Decay", "Amp Env", seconds_param(5000, "ms"));
    add(3, "Amp Sustain", "Amp Env", new juce::AudioParameterFloat({0, 1}));
    add(4, "Amp Release", "Amp Env", seconds_param(10, " sec "));
    add(5, "Filter Atk", "Amp Env", seconds_param(5, "s")); // a second envelope in the same module, by its other words
    add(6, "Filter Rel", "Amp Env", seconds_param(5, "s"));
    add(7, "Bypass", "", new juce::AudioParameterBool);
    add(8, "Wave", "Osc", new juce::AudioParameterChoice({{"Sine", "Saw", "Square"}}), 0, 2);
    add(9, "Wave 2", "Osc", new juce::AudioParameterChoice({{"Sine", "Saw", "Square"}})); // the wrapper's 0 to 1 range
    add(10, "Transpose", "Osc", new juce::AudioParameterInt(0, 3), 0, 3);
    add(11, "Cutoff", "Filter", new juce::AudioParameterFloat({20, 20000}, "Hz"));
    auto* p = create();
    CHECK(ui_of(p) != nullptr);
    CHECK(p->get_extension(p, OSCAIRN_EXT_UI_DRAFT_5) == ui_of(p));
    CHECK(p->get_extension(p, OSCAIRN_EXT_UI_DRAFT_4) == ui_of(p));
    CHECK(p->get_extension(p, OSCAIRN_EXT_UI_DRAFT_3) == nullptr); // its hint is shorter than ours
    CHECK(p->get_extension(p, CLAP_EXT_PARAMS) == &params);        // the wrapper's own, untouched

    auto amp = hint(p, 1).view;
    CHECK(amp != 0);
    CHECK(hint(p, 1).field == OSCAIRN_FIELD_ATTACK && hint(p, 1).group == amp && hint(p, 1).index == 0);
    CHECK(hint(p, 2).field == OSCAIRN_FIELD_DECAY && hint(p, 2).view == amp);
    CHECK(hint(p, 3).field == OSCAIRN_FIELD_SUSTAIN && hint(p, 3).view == amp);
    CHECK(hint(p, 4).field == OSCAIRN_FIELD_RELEASE && hint(p, 4).view == amp);
    CHECK(hint(p, 5).view != 0 && hint(p, 5).view != amp && hint(p, 6).view == hint(p, 5).view);
    CHECK(hint(p, 5).field == OSCAIRN_FIELD_ATTACK && hint(p, 6).field == OSCAIRN_FIELD_RELEASE);
    CHECK(hint(p, 7).widget == OSCAIRN_WIDGET_SWITCH);
    CHECK(hint(p, 0xFFFFFFF0).widget == OSCAIRN_WIDGET_SWITCH && hint(p, 0xFFFFFFF0).view == 0); // a hold alone
    CHECK(hint(p, 8).widget == OSCAIRN_WIDGET_LIST);
    bool found = true;
    hint(p, 9, &found); // a list over a 0 to 1 range would not be the choices
    CHECK(!found);
    hint(p, 10, &found);
    CHECK(!found);
    hint(p, 11, &found);
    CHECK(!found);
    hint(p, 99, &found);
    CHECK(!found);
    CHECK(!ui_of(p)->param_hint(p, 1, nullptr));

    // Seconds: the wrapper's normalized value through JUCE's skewed range, in the label's unit.
    double s = -1;
    CHECK(ui_of(p)->seconds(p, 1, 1.0, &s) && std::fabs(s - 5) < 1e-6);
    CHECK(ui_of(p)->seconds(p, 1, 0.25, &s) && std::fabs(s - 5 * 0.0625) < 1e-5); // skew 0.5: 0.25^2
    CHECK(ui_of(p)->seconds(p, 2, 1.0, &s) && std::fabs(s - 5) < 1e-6);           // 5000 ms
    CHECK(ui_of(p)->seconds(p, 4, 1.0, &s) && std::fabs(s - 10) < 1e-6);
    CHECK(ui_of(p)->seconds(p, 1, 7.0, &s) && std::fabs(s - 5) < 1e-6); // past the range: clamped
    CHECK(!ui_of(p)->seconds(p, 1, std::nan(""), &s));
    CHECK(!ui_of(p)->seconds(p, 3, 0.5, &s));  // a level, not a time
    CHECK(!ui_of(p)->seconds(p, 11, 0.5, &s)); // in no envelope
    CHECK(!ui_of(p)->seconds(p, 1, 0.5, nullptr));
    p->destroy(p);
}

void test_hostile()
{
    fakes.clear();
    // No release: not an envelope. A stage twice: not one. Two stage words in one name: neither.
    add(1, "Attack", "A", seconds_param(1, "s"));
    add(2, "Decay", "A", seconds_param(1, "s"));
    add(3, "Attack", "B", seconds_param(1, "s"));
    add(4, "ATTACK", "B", seconds_param(1, "s"));
    add(5, "Release", "B", seconds_param(1, "s"));
    add(6, "Attack Release", "C", seconds_param(1, "s"));
    add(7, "Release", "C", seconds_param(1, "s"));
    // One time without a unit: the envelope stays, its seconds go, every stage's.
    add(8, "Attack", "D", seconds_param(1, "s"));
    add(9, "Release", "D", seconds_param(1, "%"));
    // A failed info, a missing cookie, a plain (unranged) JUCE parameter.
    add(10, "Attack", "E", seconds_param(1, "s"));
    fakes.back().fails = true;
    add(11, "Attack", "F", seconds_param(1, "s"));
    fakes.back().no_cookie = true;
    add(12, "Release", "F", new juce::AudioParameterBool);
    fakes.back().variant.rangedParameter = nullptr;
    // A name and module longer than CLAP allows; bytes that are not ASCII.
    add(13, std::string(400, 'x'), std::string(400, 'y'), new juce::AudioParameterBool);
    add(14, "\xff\xfe Attack", "G", seconds_param(1, "s"));
    add(15, "\xff\xfe Release", "G", seconds_param(1, "s"));
    auto* p = create();
    CHECK(ui_of(p) != nullptr); // a second plugin of the same wrapper gets hints too
    if (!ui_of(p))
        return;
    bool found = true;
    for (clap_id id : {1u, 2u, 3u, 4u, 5u, 6u})
    {
        hint(p, id, &found);
        CHECK(!found);
    }
    CHECK(hint(p, 7).view == 0);
    CHECK(hint(p, 8).view != 0 && hint(p, 9).view == hint(p, 8).view);
    double s;
    CHECK(!ui_of(p)->seconds(p, 8, 1, &s) && !ui_of(p)->seconds(p, 9, 1, &s));
    hint(p, 10, &found);
    CHECK(!found);
    CHECK(hint(p, 11).view != 0 && hint(p, 12).view == hint(p, 11).view); // names alone, without JUCE
    CHECK(hint(p, 12).widget == OSCAIRN_WIDGET_SWITCH);
    CHECK(!ui_of(p)->seconds(p, 11, 1, &s));
    CHECK(hint(p, 13).widget == OSCAIRN_WIDGET_SWITCH);
    CHECK(hint(p, 14).view != 0 && hint(p, 14).view == hint(p, 15).view);
    p->destroy(p);

    // A count far past what the plugin has: read up to the limit only, and quickly.
    claimed_count = 0xFFFFFFFF;
    info_reads = 0;
    p = create();
    hint(p, 1);
    CHECK(info_reads == (int)oscairn_juce::max_params);
    claimed_count = 0;
    p->destroy(p);

    // No params extension: no hints, no crash.
    has_params = false;
    p = create();
    hint(p, 1, &found);
    CHECK(!found);
    has_params = true;
    p->destroy(p);
}

void test_lifetime()
{
    fakes.clear();
    add(1, "Mode", "", new juce::AudioParameterBool);
    activations = destroys = info_reads = 0;
    auto* p = create();
    hint(p, 1);
    hint(p, 1);
    CHECK(info_reads == 1); // read once, then kept
    CHECK(p->activate(p, 48000, 1, 512) && activations == 1);
    // After activation the hints are read again: the plugin may have changed its parameters.
    fakes.clear();
    add(1, "Mode", "", new juce::AudioParameterChoice({{"A", "B"}}), 0, 1);
    CHECK(hint(p, 1).widget == OSCAIRN_WIDGET_LIST);
    p->destroy(p);
    CHECK(destroys == 1);
    CHECK(oscairn_juce::detail::tables.empty()); // a destroyed plugin's table goes with it

    // A plugin with entry points other than the first one's is left as it is.
    auto* other = new clap_plugin_t{};
    other->get_extension = [](const clap_plugin_t*, const char*) -> const void* { return nullptr; };
    other->activate = wrapper_activate;
    other->destroy = wrapper_destroy;
    auto original = other->get_extension;
    CHECK(!oscairn_juce::attach(other));
    CHECK(other->get_extension == original);
    CHECK(!oscairn_juce::attach(nullptr));
    delete other;
}

void test_stage_words()
{
    std::string rest;
    CHECK(oscairn_juce::stage("Env2-Decay", rest) == OSCAIRN_FIELD_DECAY && rest == "env2");
    CHECK(oscairn_juce::stage("Delay Time", rest) == OSCAIRN_FIELD_DELAY);
    CHECK(oscairn_juce::stage("Decimate", rest) == OSCAIRN_FIELD_NONE); // words, not prefixes
    CHECK(oscairn_juce::stage("", rest) == OSCAIRN_FIELD_NONE);
    CHECK(oscairn_juce::stage("Attack Release", rest) == OSCAIRN_FIELD_NONE);
    CHECK(oscairn_juce::unit_seconds("MS") == 0.001 && oscairn_juce::unit_seconds("Hz") == 0);
}
} // namespace

int main()
{
    test_stage_words();
    test_hints();
    test_hostile();
    test_lifetime();
    if (failures)
        std::fprintf(stderr, "%d failed\n", failures);
    else
        std::printf("oscairn-juce: all passed\n");
    return failures ? 1 : 0;
}
