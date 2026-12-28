# VST3 and AU through clap-wrapper (RFC 0048 step 10, #401; first built for the DAW plugin, RFC 0047 steps 3 and 4):
# a plugin whose clap_entry is linked into a MODULE target becomes Name.vst3 and, on macOS, Name.component (AU v2).
# The wrapper finds the plugin by looking up clap_entry in its own module and maps CLAP's parameters and state. Included
# with OSCAIRN_DAW_FORMATS on: it fetches clap-wrapper (MIT), the VST3 SDK (MIT since 3.8) and, on macOS, Apple's
# AudioUnitSDK (Apache-2.0), at pinned commits, and refuses to configure unless their licenses are those
# (daw-format-licenses.cmake), so a plugin of any license may export through them.
#
#   oscairn_add_vst3(<module> OUTPUT_NAME <name> BUNDLE_IDENTIFIER <id> BUNDLE_VERSION <version> [PATH_VAR <var>])
#   oscairn_add_auv2(<module> OUTPUT_NAME <name> BUNDLE_IDENTIFIER <id> BUNDLE_VERSION <version>
#                    INSTRUMENT_TYPE aumu|aufx|aumf MANUFACTURER_NAME <name> MANUFACTURER_CODE <4cc> SUBTYPE_CODE <4cc>)
#
# PATH_VAR names a variable set to the bundle's path as Steinberg's validator wants it. The validator is built by
# oscairn_vst3_validator (a debug build of its own, in ${CMAKE_BINARY_DIR}/validator-build/bin/Debug/validator).
if(APPLE)
    # The SDKs' and the test host's, in every folder that includes this (a language is enabled per folder); clap-wrapper
    # enables it for its own folder alone.
    enable_language(OBJCXX)
endif()
include_guard(GLOBAL)
include(FetchContent)

FetchContent_Declare(vst3sdk GIT_REPOSITORY https://github.com/steinbergmedia/vst3sdk.git
    GIT_TAG 9fad9770f2ae8542ab1a548a68c1ad1ac690abe0 # v3.8.0_build_66, the release clap-wrapper 0.18.0 builds with
    GIT_SUBMODULES base cmake pluginterfaces public.sdk
    SOURCE_SUBDIR none) # sources only: clap-wrapper builds the parts it needs
FetchContent_MakeAvailable(vst3sdk)
set(VST3_SDK_ROOT ${vst3sdk_SOURCE_DIR})
set(licenses -DVST3_SDK_ROOT=${VST3_SDK_ROOT})
if(APPLE)
    FetchContent_Declare(audiounitsdk GIT_REPOSITORY https://github.com/apple/AudioUnitSDK.git
        GIT_TAG 53a9a2008aae7fb1b0a9f093dd523b9b12f6c0d9 # AudioUnitSDK-1.1.0
        SOURCE_SUBDIR none)
    FetchContent_MakeAvailable(audiounitsdk)
    set(AUDIOUNIT_SDK_ROOT ${audiounitsdk_SOURCE_DIR})
    list(APPEND licenses -DAUDIOUNIT_SDK_ROOT=${AUDIOUNIT_SDK_ROOT})
endif()
add_library(clap INTERFACE) # the wrapper builds against the repository's CLAP headers, not a second copy
target_link_libraries(clap INTERFACE oscairn_clap_headers)
# Defined (empty: the toolchain's default, as the rest of the build), or clap-wrapper caches 10.13 for every target.
if(NOT DEFINED CMAKE_OSX_DEPLOYMENT_TARGET)
    set(CMAKE_OSX_DEPLOYMENT_TARGET "")
endif()
FetchContent_Declare(clap_wrapper GIT_REPOSITORY https://github.com/free-audio/clap-wrapper.git
    GIT_TAG c3a2531a5e66572b4246fc64271e2103d0de37bb # v0.18.0
    # Undone first: CMake may run the step again on sources it patched already.
    PATCH_COMMAND git checkout -- src/wrapasvst3.cpp COMMAND git apply "${PROJECT_SOURCE_DIR}/hosts/plugin-clap/clap-wrapper-transport.patch")
FetchContent_MakeAvailable(clap_wrapper)
list(APPEND licenses -DCLAP_WRAPPER_ROOT=${clap_wrapper_SOURCE_DIR})

# The license check, before anything is built from them: a later pin of another license stops the configure.
execute_process(COMMAND ${CMAKE_COMMAND} ${licenses} -P "${CMAKE_CURRENT_LIST_DIR}/daw-format-licenses.cmake"
    RESULT_VARIABLE license_result OUTPUT_VARIABLE license_output ERROR_VARIABLE license_output)
if(NOT license_result EQUAL 0)
    message(FATAL_ERROR "The DAW formats' SDKs fail the license check:\n${license_output}")
endif()
message(STATUS "${license_output}")

# Steinberg's validator, which clap-wrapper builds from the same SDK (a debug build of its own).
add_custom_target(oscairn_vst3_validator ALL)
add_dependencies(oscairn_vst3_validator vst3_validator)
file(WRITE ${CMAKE_BINARY_DIR}/oscairn-vst3-exports.ver "{ global: clap_entry; GetPluginFactory; ModuleEntry; ModuleExit; local: *; };\n")

function(oscairn_add_vst3 target)
    cmake_parse_arguments(arg "" "OUTPUT_NAME;BUNDLE_IDENTIFIER;BUNDLE_VERSION;PATH_VAR" "" ${ARGN})
    target_add_vst3_wrapper(TARGET ${target} OUTPUT_NAME ${arg_OUTPUT_NAME}
        BUNDLE_IDENTIFIER ${arg_BUNDLE_IDENTIFIER} BUNDLE_VERSION ${arg_BUNDLE_VERSION})
    # Only the format's entry points and clap_entry (the wrapper finds the plugin through it) are exported.
    if(APPLE)
        target_link_options(${target} PRIVATE -Wl,-exported_symbol,_clap_entry -Wl,-exported_symbol,_GetPluginFactory
            -Wl,-exported_symbol,_bundleEntry -Wl,-exported_symbol,_bundleExit)
        set(path $<TARGET_BUNDLE_DIR:${target}>)
    else()
        # A version script, as --exclude-libs ALL would hide ModuleEntry/ModuleExit, which live in the static base-sdk-vst3.
        target_link_options(${target} PRIVATE -Wl,--version-script=${CMAKE_BINARY_DIR}/oscairn-vst3-exports.ver)
        # Name.vst3/Contents/<arch>-linux/Name.so; the validator names the module by the folder.
        set(path $<PATH:GET_PARENT_PATH,$<PATH:GET_PARENT_PATH,$<TARGET_FILE_DIR:${target}>>>)
    endif()
    if(arg_PATH_VAR)
        set(${arg_PATH_VAR} ${path} PARENT_SCOPE)
    endif()
endfunction()

function(oscairn_add_auv2 target)
    if(NOT APPLE)
        return()
    endif()
    cmake_parse_arguments(arg "" "OUTPUT_NAME;BUNDLE_IDENTIFIER;BUNDLE_VERSION;INSTRUMENT_TYPE;MANUFACTURER_NAME;MANUFACTURER_CODE;SUBTYPE_CODE" "" ${ARGN})
    # Apple keeps all-lowercase manufacturer codes for itself.
    if(NOT arg_MANUFACTURER_CODE MATCHES "^[ -~][ -~][ -~][ -~]$" OR arg_MANUFACTURER_CODE MATCHES "^[a-z]+$")
        message(FATAL_ERROR "${target}: MANUFACTURER_CODE '${arg_MANUFACTURER_CODE}' must be four characters, not all lowercase")
    endif()
    target_add_auv2_wrapper(TARGET ${target} OUTPUT_NAME ${arg_OUTPUT_NAME}
        BUNDLE_IDENTIFIER ${arg_BUNDLE_IDENTIFIER} BUNDLE_VERSION ${arg_BUNDLE_VERSION}
        INSTRUMENT_TYPE ${arg_INSTRUMENT_TYPE} MANUFACTURER_NAME ${arg_MANUFACTURER_NAME}
        MANUFACTURER_CODE ${arg_MANUFACTURER_CODE} SUBTYPE_CODE ${arg_SUBTYPE_CODE})
    target_link_options(${target} PRIVATE -Wl,-exported_symbol,_clap_entry -Wl,-exported_symbol,_*Factory)
    # Each configure writes CMake's own Info.plist over the wrapper's, which names the Audio Unit and is copied at a link alone.
    add_custom_target(${target}_plist ALL COMMAND ${CMAKE_COMMAND} -E copy_if_different
        "${CMAKE_CURRENT_BINARY_DIR}/${target}-build-helper-output/auv2_Info.plist" $<TARGET_BUNDLE_CONTENT_DIR:${target}>/Info.plist)
    add_dependencies(${target}_plist ${target})
endfunction()
