# The permissive standalone (RFC 0048 step 11a, #407): clap-wrapper's standalone app (MIT) carrying a plugin whose
# clap_entry is in a static library, with its audio and MIDI settings and a window that shows the plugin's own CLAP GUI.
# No Oscairn code is in it beyond the MIT SDK and headers, so the developer's license stands; the license check
# (standalone-licenses.cmake) runs at configure and refuses a build that would carry anything else. Audio and MIDI run on
# the platform's own APIs (CoreAudio and CoreMIDI, WASAPI and WinMM, PipeWire or JACK and the ALSA sequencer, each found
# at configure); Linux without PipeWire's or JACK's headers is refused, unless RtAudio is chosen and its sources given.
#
#   oscairn_add_standalone(<target> LIBRARY <static library target> PLUGIN_ID <id> OUTPUT_NAME <name>
#                          BUNDLE_IDENTIFIER <id> BUNDLE_VERSION <version> CARGO_DIR <dir> PACKAGE <crate>)
#
# CARGO_DIR and PACKAGE name the plugin's crate, whose dependency graph the check reads. The app's own sources are
# clap-wrapper's; ${target}-clap-wrapper-standalone-lib is its host, which a test may link with backends of its own.
if(APPLE)
    enable_language(OBJCXX) # the wrapper's app is Objective-C++, and a language is enabled per folder
endif()
include_guard(GLOBAL)
include(FetchContent)

# The wrapper at the pin the VST3 and AU builds use; declared once, so a build that has it already keeps that one.
if(NOT TARGET clap)
    add_library(clap INTERFACE) # the wrapper builds against the repository's CLAP headers, not a second copy
    target_link_libraries(clap INTERFACE oscairn_clap_headers)
endif()
if(NOT COMMAND target_add_standalone_wrapper)
    # Defined (empty: the toolchain's default, as the rest of the build), or clap-wrapper caches 10.13 for every target.
    if(NOT DEFINED CMAKE_OSX_DEPLOYMENT_TARGET)
        set(CMAKE_OSX_DEPLOYMENT_TARGET "")
    endif()
    FetchContent_Declare(clap_wrapper GIT_REPOSITORY https://github.com/free-audio/clap-wrapper.git
        GIT_TAG c3a2531a5e66572b4246fc64271e2103d0de37bb) # v0.18.0
    FetchContent_MakeAvailable(clap_wrapper)
endif()
FetchContent_GetProperties(clap_wrapper SOURCE_DIR oscairn_clap_wrapper_root)

# Whether the standalone has its audio here: always on macOS and Windows; on Linux, PipeWire's or JACK's headers, or
# RtAudio chosen (CLAP_WRAPPER_STANDALONE_RTAUDIO) with its sources given (RTAUDIO_SDK_ROOT), as the wrapper fetches none.
function(oscairn_standalone_audio_found result)
    set(found TRUE)
    if(NOT APPLE AND NOT WIN32 AND NOT (CLAP_WRAPPER_STANDALONE_RTAUDIO AND RTAUDIO_SDK_ROOT))
        find_package(PkgConfig QUIET)
        if(PkgConfig_FOUND)
            pkg_check_modules(OSCAIRN_STANDALONE_PIPEWIRE QUIET libpipewire-0.3)
        endif()
        find_path(OSCAIRN_STANDALONE_JACK_INCLUDE_DIR jack/jack.h)
        if(NOT OSCAIRN_STANDALONE_PIPEWIRE_FOUND AND NOT OSCAIRN_STANDALONE_JACK_INCLUDE_DIR)
            set(found FALSE)
        endif()
    endif()
    set(${result} ${found} PARENT_SCOPE)
endfunction()

function(oscairn_add_standalone target)
    cmake_parse_arguments(arg "" "LIBRARY;PLUGIN_ID;OUTPUT_NAME;BUNDLE_IDENTIFIER;BUNDLE_VERSION;CARGO_DIR;PACKAGE" "" ${ARGN})
    foreach(required LIBRARY PLUGIN_ID OUTPUT_NAME BUNDLE_IDENTIFIER BUNDLE_VERSION CARGO_DIR PACKAGE)
        if(NOT arg_${required})
            message(FATAL_ERROR "oscairn_add_standalone(${target}): ${required} is required")
        endif()
    endforeach()
    oscairn_standalone_audio_found(audio)
    if(NOT audio)
        message(FATAL_ERROR "oscairn_add_standalone(${target}): no audio API for the standalone on Linux: install PipeWire's "
            "headers (libpipewire-0.3-dev) or JACK's (libjack-jackd2-dev), or set CLAP_WRAPPER_STANDALONE_RTAUDIO and RTAUDIO_SDK_ROOT")
    endif()
    find_package(Threads REQUIRED)
    add_executable(${target})
    target_link_libraries(${target} PRIVATE ${arg_LIBRARY} Threads::Threads ${CMAKE_DL_LIBS})
    set_target_properties(${target} PROPERTIES LINKER_LANGUAGE CXX) # libm and the unwinder come with the C++ runtime
    # The plugin is found by its clap_entry, linked in; the app opens it by id.
    target_add_standalone_wrapper(TARGET ${target} OUTPUT_NAME ${arg_OUTPUT_NAME} PLUGIN_ID ${arg_PLUGIN_ID}
        STATICALLY_LINKED_CLAP_ENTRY TRUE BUNDLE_IDENTIFIER ${arg_BUNDLE_IDENTIFIER} BUNDLE_VERSION ${arg_BUNDLE_VERSION})
    target_link_libraries(${target}-clap-wrapper-standalone-lib PUBLIC ${arg_LIBRARY} Threads::Threads ${CMAKE_DL_LIBS})

    # The license check, before anything is built: what the wrapper fetched and the crate's graph.
    set(roots -DCLAP_WRAPPER_ROOT=${oscairn_clap_wrapper_root} -DCLAP_ROOT=${PROJECT_SOURCE_DIR}/core/clap-host/third_party/clap
        -DCLAP_EXT_ROOT=${PROJECT_SOURCE_DIR}/core/clap-ext)
    foreach(sdk rtaudio rtmidi)
        if(TARGET ${sdk})
            get_target_property(source ${sdk} SOURCE_DIR)
            string(TOUPPER ${sdk} name)
            list(APPEND roots -D${name}_ROOT=${source})
        endif()
    endforeach()
    set(metadata "${CMAKE_CURRENT_BINARY_DIR}/${target}-cargo-metadata.json")
    execute_process(COMMAND ${SAMPLEPACK_CARGO} metadata --format-version 1 --locked --offline
        WORKING_DIRECTORY "${arg_CARGO_DIR}" OUTPUT_FILE "${metadata}" RESULT_VARIABLE metadata_result ERROR_VARIABLE metadata_error)
    if(NOT metadata_result EQUAL 0)
        message(FATAL_ERROR "${target}: cargo metadata failed in ${arg_CARGO_DIR}:\n${metadata_error}")
    endif()
    execute_process(COMMAND ${CMAKE_COMMAND} ${roots} -DCARGO_METADATA=${metadata} -DPACKAGE=${arg_PACKAGE}
        -P "${CMAKE_CURRENT_FUNCTION_LIST_DIR}/standalone-licenses.cmake"
        RESULT_VARIABLE license_result OUTPUT_VARIABLE license_output ERROR_VARIABLE license_output)
    if(NOT license_result EQUAL 0)
        message(FATAL_ERROR "${target} fails the standalone's license check:\n${license_output}")
    endif()
    message(STATUS "${target}: ${license_output}")
endfunction()
