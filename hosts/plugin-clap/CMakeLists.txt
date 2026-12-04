# The DAW plugin as CLAP (RFC 0047 step 2): Oscairn.clap, a shell over the plugin core. In the build tree only;
# nothing installs it into a plugin folder.
add_library(oscairn_clap MODULE clap_plugin.cpp)
target_link_libraries(oscairn_clap PRIVATE oscairn_plugin_core oscairn_clap_headers)
target_compile_options(oscairn_clap PRIVATE -Wall -Wextra)
set_target_properties(oscairn_clap PROPERTIES
    PREFIX "" SUFFIX ".clap" OUTPUT_NAME Oscairn
    CXX_VISIBILITY_PRESET hidden VISIBILITY_INLINES_HIDDEN ON)
if(APPLE)
    # A bundle: Oscairn.clap/Contents/{Info.plist,MacOS/Oscairn}. Only clap_entry is exported.
    set_target_properties(oscairn_clap PROPERTIES BUNDLE TRUE BUNDLE_EXTENSION clap SUFFIX ""
        MACOSX_BUNDLE_INFO_PLIST ${CMAKE_CURRENT_SOURCE_DIR}/Info.plist.in
        MACOSX_BUNDLE_BUNDLE_VERSION ${PROJECT_VERSION} MACOSX_BUNDLE_SHORT_VERSION_STRING ${PROJECT_VERSION})
    target_link_options(oscairn_clap PRIVATE -Wl,-exported_symbol,_clap_entry)
else()
    target_link_options(oscairn_clap PRIVATE -Wl,--exclude-libs,ALL) # the engine's symbols stay in the module
endif()

add_executable(oscairn-clap-shell-test tests/clap_shell.cpp)
target_include_directories(oscairn-clap-shell-test PRIVATE ${PROJECT_SOURCE_DIR}/core/clap-host/tests) # AllocationGuard.h
target_link_libraries(oscairn-clap-shell-test PRIVATE oscairn_control oscairn_clap_headers ${CMAKE_DL_LIBS})
target_compile_options(oscairn-clap-shell-test PRIVATE -Wall -Wextra)
add_dependencies(oscairn-clap-shell-test oscairn_clap oscairn_basic_synth)
if(APPLE)
    set(oscairn_clap_path $<TARGET_BUNDLE_DIR:oscairn_clap>) # the test opens the bundle as a host does
else()
    set(oscairn_clap_path $<TARGET_FILE:oscairn_clap>)
endif()
add_test(NAME plugin-clap COMMAND oscairn-clap-shell-test ${oscairn_clap_path} $<TARGET_FILE:oscairn_basic_synth>)
set_tests_properties(plugin-clap PROPERTIES TIMEOUT 180)

# VST3 and AU (RFC 0047 steps 3 and 4, #295, #296): the same plugin through clap-wrapper (free-audio/clap-wrapper,
# MIT), which carries the CLAP shell inside each format's module: Oscairn.vst3 and, on macOS, Oscairn.component (AU
# v2). Same parameters (the wrapper maps CLAP's) and state (the CLAP state, kept whole). Off by default: it fetches
# clap-wrapper, the VST3 SDK (MIT since 3.8) and, on macOS, Apple's AudioUnitSDK (Apache-2.0), at pinned commits.
option(OSCAIRN_DAW_FORMATS "Build the DAW plugin as VST3 and, on macOS, AU through clap-wrapper (downloads clap-wrapper and the SDKs)" OFF)
if(OSCAIRN_DAW_FORMATS)
    FetchContent_Declare(vst3sdk GIT_REPOSITORY https://github.com/steinbergmedia/vst3sdk.git
        GIT_TAG 9fad9770f2ae8542ab1a548a68c1ad1ac690abe0 # v3.8.0_build_66, the release clap-wrapper 0.18.0 builds with
        GIT_SUBMODULES base cmake pluginterfaces public.sdk
        SOURCE_SUBDIR none) # sources only: clap-wrapper builds the parts it needs
    FetchContent_MakeAvailable(vst3sdk)
    set(VST3_SDK_ROOT ${vst3sdk_SOURCE_DIR})
    if(APPLE)
        FetchContent_Declare(audiounitsdk GIT_REPOSITORY https://github.com/apple/AudioUnitSDK.git
            GIT_TAG 53a9a2008aae7fb1b0a9f093dd523b9b12f6c0d9 # AudioUnitSDK-1.1.0
            SOURCE_SUBDIR none)
        FetchContent_MakeAvailable(audiounitsdk)
        set(AUDIOUNIT_SDK_ROOT ${audiounitsdk_SOURCE_DIR})
    endif()
    add_library(clap INTERFACE) # the wrapper builds against the repository's CLAP headers, not a second copy
    target_link_libraries(clap INTERFACE oscairn_clap_headers)
    # Defined (empty: the toolchain's default, as the rest of the build), or clap-wrapper caches 10.13 for every target.
    if(NOT DEFINED CMAKE_OSX_DEPLOYMENT_TARGET)
        set(CMAKE_OSX_DEPLOYMENT_TARGET "")
    endif()
    FetchContent_Declare(clap_wrapper GIT_REPOSITORY https://github.com/free-audio/clap-wrapper.git
        GIT_TAG c3a2531a5e66572b4246fc64271e2103d0de37bb) # v0.18.0
    FetchContent_MakeAvailable(clap_wrapper)

    # Each format's module compiles the shell itself, so clap_entry is in the module's own objects; only the format's
    # entry points and clap_entry (the wrapper finds the plugin through it) are exported.
    set(oscairn_wrapper_version_script ${CMAKE_CURRENT_BINARY_DIR}/vst3-exports.ver)
    file(WRITE ${oscairn_wrapper_version_script} "{ global: clap_entry; GetPluginFactory; ModuleEntry; ModuleExit; local: *; };\n")
    add_library(oscairn_vst3 MODULE clap_plugin.cpp)
    target_link_libraries(oscairn_vst3 PRIVATE oscairn_plugin_core oscairn_clap_headers)
    target_add_vst3_wrapper(TARGET oscairn_vst3 OUTPUT_NAME Oscairn
        BUNDLE_IDENTIFIER org.oscairn.oscairn.vst3 BUNDLE_VERSION ${PROJECT_VERSION})
    if(APPLE)
        target_link_options(oscairn_vst3 PRIVATE -Wl,-exported_symbol,_clap_entry -Wl,-exported_symbol,_GetPluginFactory
            -Wl,-exported_symbol,_bundleEntry -Wl,-exported_symbol,_bundleExit)

        add_library(oscairn_auv2 MODULE clap_plugin.cpp)
        target_link_libraries(oscairn_auv2 PRIVATE oscairn_plugin_core oscairn_clap_headers)
        # A music device; manufacturer code Oscn (Apple keeps all-lowercase codes for itself), subtype Oscr.
        target_add_auv2_wrapper(TARGET oscairn_auv2 OUTPUT_NAME Oscairn
            BUNDLE_IDENTIFIER org.oscairn.oscairn.component BUNDLE_VERSION ${PROJECT_VERSION}
            INSTRUMENT_TYPE aumu MANUFACTURER_NAME Oscairn MANUFACTURER_CODE Oscn SUBTYPE_CODE Oscr)
        target_link_options(oscairn_auv2 PRIVATE -Wl,-exported_symbol,_clap_entry -Wl,-exported_symbol,_*Factory)
    else()
        target_link_options(oscairn_vst3 PRIVATE -Wl,--version-script=${oscairn_wrapper_version_script})
    endif()

    # Steinberg's validator, which clap-wrapper builds from the same SDK (a debug build of its own), loads Oscairn.vst3
    # and runs the SDK's conformance tests on it: no Performance picked, so the plugin plays silence.
    add_custom_target(oscairn_vst3_validator ALL)
    add_dependencies(oscairn_vst3_validator vst3_validator)
    if(APPLE)
        set(oscairn_vst3_path $<TARGET_BUNDLE_DIR:oscairn_vst3>)
    else()
        set(oscairn_vst3_path $<PATH:GET_PARENT_PATH,$<PATH:GET_PARENT_PATH,$<TARGET_FILE_DIR:oscairn_vst3>>>) # Oscairn.vst3/Contents/<arch>-linux/Oscairn.so; the validator names the module by the folder
    endif()
    add_test(NAME plugin-vst3 COMMAND ${CMAKE_BINARY_DIR}/validator-build/bin/Debug/validator ${oscairn_vst3_path})
    set_tests_properties(plugin-vst3 PROPERTIES TIMEOUT 300)
endif()
