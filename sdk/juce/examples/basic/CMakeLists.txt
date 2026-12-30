# Example CMakeLists.txt showing zero-code-change oscairn-juce integration with JUCE + clap-juce-extensions.
# Not added to Oscairn's own build (Oscairn stays JUCE-free; see tools/check-no-juce.sh).
cmake_minimum_required(VERSION 3.21)
project(OscairnJuceExample VERSION 0.1.0 LANGUAGES C CXX)

set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)

# Point these at your local checkouts of JUCE, clap-juce-extensions, and oscairn:
#   -DJUCE_DIR=/path/to/JUCE
#   -DCLAP_JUCE_EXTENSIONS_DIR=/path/to/clap-juce-extensions
#   -DOSCAIRN_DIR=/path/to/oscairn
add_subdirectory("${JUCE_DIR}" juce)
add_subdirectory("${CLAP_JUCE_EXTENSIONS_DIR}" clap-juce-extensions)

juce_add_plugin(ExampleJuceSynth
    COMPANY_NAME "Example"
    IS_SYNTH TRUE
    NEEDS_MIDI_INPUT TRUE
    FORMATS Standalone
    PRODUCT_NAME "Example JUCE Synth"
)

# Your existing JUCE AudioProcessor sources — unchanged:
# target_sources(ExampleJuceSynth PRIVATE PluginProcessor.cpp PluginEditor.cpp)

clap_juce_extensions_plugin(
    TARGET ExampleJuceSynth
    CLAP_ID "com.example.juce-synth"
    CLAP_FEATURES instrument synthesizer stereo
    CLAP_USE_JUCE_PARAMETER_RANGES DISCRETE
)

# Wrap clap-juce-extensions' entry with oscairn-juce (no C++ edits required):
set(OSCAIRN_CLAP_INCLUDE_DIR "${OSCAIRN_DIR}/core/clap-ext/include")
include("${OSCAIRN_DIR}/sdk/juce/oscairn-juce.cmake")
oscairn_juce_clap(ExampleJuceSynth)
