# SPDX-License-Identifier: AGPL-3.0-or-later
# The C++ Modular (plugins/modular/src and upstream/) as a .clap, for record.sh to record tests/vectors from.
cmake_minimum_required(VERSION 3.22)
project(modular_reference C CXX)
set(CMAKE_CXX_STANDARD 20)
# Rust does not fuse a multiply and an add; neither may the reference.
set(CMAKE_CXX_FLAGS "${CMAKE_CXX_FLAGS} -ffp-contract=off")
set(CMAKE_C_FLAGS "${CMAKE_C_FLAGS} -ffp-contract=off")
add_subdirectory(${JUCE_DIR} juce)
set(M ${MODULAR_DIR})
set(upstream ${M}/upstream/modular/mt_modular_engine.cpp ${M}/upstream/modular/mt_modular_modules.cpp ${M}/upstream/modular/mt_modular_patch.cpp)
add_library(modref MODULE ${M}/src/modular.cpp ${M}/src/compat.cpp ${upstream})
set_source_files_properties(${upstream} PROPERTIES COMPILE_OPTIONS "-include;${M}/src/prefix.h;-w")
target_include_directories(modref PRIVATE ${CLAP_DIR})
target_link_libraries(modref PRIVATE juce::juce_core juce::juce_audio_basics juce::juce_data_structures)
target_compile_definitions(modref PRIVATE JUCE_GLOBAL_MODULE_SETTINGS_INCLUDED=1 JUCE_STANDALONE_APPLICATION=0
    JUCE_USE_CURL=0 JUCE_WEB_BROWSER=0 JUCE_MODAL_LOOPS_PERMITTED=0 JUCE_DISPLAY_SPLASH_SCREEN=0 NDEBUG=1)
set_target_properties(modref PROPERTIES PREFIX "" SUFFIX ".clap" OUTPUT_NAME oscairn-modular-cpp)
