// SPDX-License-Identifier: MIT
// The parts of JUCE and clap-juce-extensions oscairn-juce uses, with their real names and signatures, so its tests
// build without downloading JUCE. Only the members the adapter calls are here.
#pragma once
#include <clap/clap.h>

#include <cmath>
#include <string>
#include <utility>
#include <vector>

namespace juce
{
class String
{
  public:
    String() = default;
    String(const char* s) : text(s) {}
    std::string toStdString() const { return text; }

  private:
    std::string text;
};

class StringArray
{
  public:
    StringArray() = default;
    StringArray(std::vector<String> s) : strings(std::move(s)) {}
    int size() const noexcept { return (int)strings.size(); }

  private:
    std::vector<String> strings;
};

template <typename ValueType> class NormalisableRange
{
  public:
    NormalisableRange(ValueType rangeStart, ValueType rangeEnd, ValueType intervalValue = 0, ValueType skewFactor = 1)
        : start(rangeStart), end(rangeEnd), interval(intervalValue), skew(skewFactor)
    {
    }
    ValueType convertFrom0to1(ValueType proportion) const noexcept
    {
        if (skew != 1 && proportion > 0)
            proportion = std::exp(std::log(proportion) / skew);
        return start + (end - start) * proportion;
    }
    ValueType start, end, interval, skew;
};

class AudioProcessorParameter
{
  public:
    virtual ~AudioProcessorParameter() = default;
    virtual String getLabel() const { return {}; }
    virtual bool isDiscrete() const { return false; }
    virtual bool isBoolean() const { return false; }
};

class RangedAudioParameter : public AudioProcessorParameter
{
  public:
    virtual const NormalisableRange<float>& getNormalisableRange() const = 0;
    float convertFrom0to1(float proportion) const noexcept { return getNormalisableRange().convertFrom0to1(proportion); }
};

class AudioParameterFloat : public RangedAudioParameter
{
  public:
    AudioParameterFloat(NormalisableRange<float> r, String l = {}) : range(r), label(std::move(l)) {}
    const NormalisableRange<float>& getNormalisableRange() const override { return range; }
    String getLabel() const override { return label; }

    NormalisableRange<float> range;
    String label;
};

class AudioParameterBool : public RangedAudioParameter
{
  public:
    const NormalisableRange<float>& getNormalisableRange() const override { return range; }
    bool isDiscrete() const override { return true; }
    bool isBoolean() const override { return true; }
    NormalisableRange<float> range{0, 1, 1};
};

class AudioParameterChoice : public RangedAudioParameter
{
  public:
    AudioParameterChoice(StringArray c) : choices(std::move(c)), range(0, float(choices.size() - 1), 1) {}
    const NormalisableRange<float>& getNormalisableRange() const override { return range; }
    bool isDiscrete() const override { return true; }
    const StringArray choices;
    NormalisableRange<float> range;
};

// An int, discrete but no choice: no list.
class AudioParameterInt : public RangedAudioParameter
{
  public:
    AudioParameterInt(int lo, int hi) : range(float(lo), float(hi), 1) {}
    const NormalisableRange<float>& getNormalisableRange() const override { return range; }
    bool isDiscrete() const override { return true; }
    NormalisableRange<float> range;
};
} // namespace juce

namespace clap_juce_extensions
{
struct clap_juce_parameter_capabilities;
}

struct JUCEParameterVariant
{
    juce::AudioProcessorParameter* processorParam = nullptr;
    juce::RangedAudioParameter* rangedParameter = nullptr;
    clap_juce_extensions::clap_juce_parameter_capabilities* clapExtParameter = nullptr;
};
