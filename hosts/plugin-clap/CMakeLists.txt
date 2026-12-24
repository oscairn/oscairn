# The DAW plugin as CLAP (RFC 0047 step 2): Oscairn.clap, a shell over the plugin core. In the build tree only;
# nothing installs it into a plugin folder.
#
# Until RFC 0049's step 5 there are two shells, Rust (rust/) and C++ (clap_plugin.cpp). OSCAIRN_CONTROL picks the one in
# every format here, as it does the engine host's control layer; with cpp the Rust one is built too, in rust/, and tested.
set(oscairn_shell cpp)
if(OSCAIRN_CONTROL STREQUAL "rust" AND TARGET oscairn_plugin_rust)
    set(oscairn_shell rust)
endif()
find_package(Threads REQUIRED)
file(CONFIGURE OUTPUT module.c CONTENT "typedef int oscairn_module; /* the shell is all Rust */\n")
file(CONFIGURE OUTPUT clap-exports.ver CONTENT "{ global: clap_entry; local: *; };\n")
function(oscairn_shell_module target shell)
    if(shell STREQUAL "rust") # a static library, its clap_entry asked for by name
        add_library(${target} MODULE "${CMAKE_CURRENT_BINARY_DIR}/module.c")
        target_link_libraries(${target} PRIVATE oscairn_plugin_rust Threads::Threads ${CMAKE_DL_LIBS})
        target_link_options(${target} PRIVATE $<IF:$<PLATFORM_ID:Darwin>,-Wl$<COMMA>-u$<COMMA>_clap_entry,-Wl$<COMMA>-u$<COMMA>clap_entry>
            $<IF:$<PLATFORM_ID:Darwin>,-Wl$<COMMA>-dead_strip,-Wl$<COMMA>--gc-sections>)
        set_target_properties(${target} PROPERTIES LINKER_LANGUAGE CXX) # libm and the unwinder come with the C++ runtime
    else()
        add_library(${target} MODULE clap_plugin.cpp)
        target_link_libraries(${target} PRIVATE oscairn_plugin_core oscairn_clap_headers)
    endif()
endfunction()
function(oscairn_clap_module target shell)
    oscairn_shell_module(${target} ${shell})
    target_compile_options(${target} PRIVATE -Wall -Wextra)
    set_target_properties(${target} PROPERTIES
        PREFIX "" SUFFIX ".clap" OUTPUT_NAME Oscairn
        CXX_VISIBILITY_PRESET hidden VISIBILITY_INLINES_HIDDEN ON)
    if(APPLE)
        # A bundle: Oscairn.clap/Contents/{Info.plist,MacOS/Oscairn}. Only clap_entry is exported.
        set_target_properties(${target} PROPERTIES BUNDLE TRUE BUNDLE_EXTENSION clap SUFFIX ""
            MACOSX_BUNDLE_INFO_PLIST ${CMAKE_CURRENT_SOURCE_DIR}/Info.plist.in
            MACOSX_BUNDLE_BUNDLE_VERSION ${PROJECT_VERSION} MACOSX_BUNDLE_SHORT_VERSION_STRING ${PROJECT_VERSION})
        target_link_options(${target} PRIVATE -Wl,-exported_symbol,_clap_entry)
    elseif(shell STREQUAL "rust")
        target_link_options(${target} PRIVATE -Wl,--version-script=${CMAKE_CURRENT_BINARY_DIR}/clap-exports.ver)
    else()
        target_link_options(${target} PRIVATE -Wl,--exclude-libs,ALL) # the engine's symbols stay in the module
    endif()
endfunction()
oscairn_clap_module(oscairn_clap ${oscairn_shell})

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
if(TARGET oscairn_plugin_rust AND oscairn_shell STREQUAL "cpp")
    oscairn_clap_module(oscairn_clap_rust rust)
    set_target_properties(oscairn_clap_rust PROPERTIES LIBRARY_OUTPUT_DIRECTORY "${CMAKE_CURRENT_BINARY_DIR}/rust")
    add_dependencies(oscairn-clap-shell-test oscairn_clap_rust)
    string(REPLACE ":oscairn_clap>" ":oscairn_clap_rust>" oscairn_clap_rust_path "${oscairn_clap_path}")
    add_test(NAME plugin-clap-rust COMMAND oscairn-clap-shell-test ${oscairn_clap_rust_path} $<TARGET_FILE:oscairn_basic_synth>)
    set_tests_properties(plugin-clap-rust PROPERTIES TIMEOUT 180)
endif()
if(TARGET oscairn_plugin_rust) # the Rust shell alone follows the DAW's transport (#305), plays every event of a dense block and resets (#813)
    set(oscairn_rust_shell oscairn_clap)
    if(TARGET oscairn_clap_rust)
        set(oscairn_rust_shell oscairn_clap_rust)
    endif()
    add_test(NAME plugin-clap-transport COMMAND "${plugin_clap_transport_test}" $<TARGET_FILE:${oscairn_rust_shell}>
        $<TARGET_FILE:oscairn_basic_synth> $<TARGET_FILE:oscairn-test-sequencer> $<TARGET_FILE:oscairn-test-delay>)
    set_tests_properties(plugin-clap-transport PROPERTIES TIMEOUT 180)
    # clap_shell.cpp's checks on the Rust shell, as a Rust host: the descriptor, ports, parameters, notes at many block sizes, automation, state
    add_test(NAME plugin-clap-shell-rust COMMAND "${plugin_clap_shell_test}" $<TARGET_FILE:${oscairn_rust_shell}> $<TARGET_FILE:oscairn_basic_synth>)
    set_tests_properties(plugin-clap-shell-rust PROPERTIES TIMEOUT 180)
    if(OSCAIRN_LV2) # a Performance's LV2 plugins, the LV2 host's test bundle
        add_test(NAME plugin-clap-lv2 COMMAND "${plugin_clap_transport_test}" $<TARGET_FILE:${oscairn_rust_shell}>
            "${PROJECT_BINARY_DIR}/core/lv2-host/tests/test fixture.lv2")
        set_tests_properties(plugin-clap-lv2 PROPERTIES TIMEOUT 180)
    endif()
endif()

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

    file(WRITE ${CMAKE_CURRENT_BINARY_DIR}/vst3-exports.ver "{ global: clap_entry; GetPluginFactory; ModuleEntry; ModuleExit; local: *; };\n")

    # Steinberg's validator, which clap-wrapper builds from the same SDK (a debug build of its own), loads Oscairn.vst3
    # and runs the SDK's conformance tests on it: no Performance picked, so the plugin plays silence.
    add_custom_target(oscairn_vst3_validator ALL)

    # Our own host for both formats, through the SDK's hosting classes and AudioToolbox: a Performance plays, automation
    # moves it, the state brings it back.
    set(hosting ${VST3_SDK_ROOT}/public.sdk/source/vst/hosting)
    add_executable(oscairn-daw-formats-test tests/daw_formats.cpp ${hosting}/eventlist.cpp ${hosting}/hostclasses.cpp
        ${hosting}/module.cpp ${hosting}/parameterchanges.cpp ${hosting}/pluginterfacesupport.cpp
        ${hosting}/$<IF:$<PLATFORM_ID:Darwin>,module_mac.mm,module_linux.cpp>)
    target_include_directories(oscairn-daw-formats-test PRIVATE ${PROJECT_SOURCE_DIR}/core/clap-host/tests) # AllocationGuard.h
    target_link_libraries(oscairn-daw-formats-test PRIVATE base-sdk-vst3 ${CMAKE_DL_LIBS})
    if(APPLE)
        set_source_files_properties(${hosting}/module_mac.mm PROPERTIES COMPILE_OPTIONS -fobjc-arc)
        target_link_libraries(oscairn-daw-formats-test PRIVATE "-framework Cocoa" "-framework AudioToolbox")
    endif()
    set_source_files_properties(tests/daw_formats.cpp PROPERTIES COMPILE_OPTIONS "-Wall;-Wextra")
    add_dependencies(oscairn-daw-formats-test oscairn_basic_synth)

    # Each format's module carries the shell itself (compiled in, or linked from the Rust library); only the format's entry
    # points and clap_entry (the wrapper finds the plugin through it) are exported. `suffix` names the targets and tests,
    # `dir` the folder of the bundles (empty: the wrapper's own).
    function(oscairn_daw_formats shell suffix dir)
        string(REPLACE "_" "-" test_suffix "${suffix}")
        set(vst3 oscairn_vst3${suffix})
        oscairn_shell_module(${vst3} ${shell})
        target_add_vst3_wrapper(TARGET ${vst3} OUTPUT_NAME Oscairn ASSET_OUTPUT_DIRECTORY "${dir}"
            BUNDLE_IDENTIFIER org.oscairn.oscairn.vst3 BUNDLE_VERSION ${PROJECT_VERSION})
        if(APPLE)
            target_link_options(${vst3} PRIVATE -Wl,-exported_symbol,_clap_entry -Wl,-exported_symbol,_GetPluginFactory
                -Wl,-exported_symbol,_bundleEntry -Wl,-exported_symbol,_bundleExit)
            set(vst3_path $<TARGET_BUNDLE_DIR:${vst3}>)

            set(auv2 oscairn_auv2${suffix})
            oscairn_shell_module(${auv2} ${shell})
            # A music device; manufacturer code Oscn (Apple keeps all-lowercase codes for itself), subtype Oscr.
            target_add_auv2_wrapper(TARGET ${auv2} OUTPUT_NAME Oscairn
                BUNDLE_IDENTIFIER org.oscairn.oscairn.component BUNDLE_VERSION ${PROJECT_VERSION}
                INSTRUMENT_TYPE aumu MANUFACTURER_NAME Oscairn MANUFACTURER_CODE Oscn SUBTYPE_CODE Oscr)
            target_link_options(${auv2} PRIVATE -Wl,-exported_symbol,_clap_entry -Wl,-exported_symbol,_*Factory)
            add_test(NAME plugin-auv2-host${test_suffix} COMMAND oscairn-daw-formats-test $<TARGET_BUNDLE_DIR:${auv2}> $<TARGET_FILE:oscairn_basic_synth> ${shell} "${CMAKE_BINARY_DIR}/control-cargo/release/oscairn-json-rpc")
            set_tests_properties(plugin-auv2-host${test_suffix} PROPERTIES TIMEOUT 180)
            if(dir)
                set_target_properties(${auv2} PROPERTIES LIBRARY_OUTPUT_DIRECTORY "${dir}")
            endif()
            # Each configure writes CMake's own Info.plist over the wrapper's, which names the Audio Unit and is copied at a link alone.
            add_custom_target(${auv2}_plist ALL COMMAND ${CMAKE_COMMAND} -E copy_if_different
                "${CMAKE_CURRENT_BINARY_DIR}/${auv2}-build-helper-output/auv2_Info.plist" $<TARGET_BUNDLE_CONTENT_DIR:${auv2}>/Info.plist)
            add_dependencies(${auv2}_plist ${auv2})
            add_dependencies(oscairn-daw-formats-test ${auv2}_plist)
        else()
            target_link_options(${vst3} PRIVATE -Wl,--version-script=${CMAKE_CURRENT_BINARY_DIR}/vst3-exports.ver)
            set(vst3_path $<PATH:GET_PARENT_PATH,$<PATH:GET_PARENT_PATH,$<TARGET_FILE_DIR:${vst3}>>>) # Oscairn.vst3/Contents/<arch>-linux/Oscairn.so; the validator names the module by the folder
        endif()
        add_test(NAME plugin-vst3${test_suffix} COMMAND ${CMAKE_BINARY_DIR}/validator-build/bin/Debug/validator ${vst3_path})
        set_tests_properties(plugin-vst3${test_suffix} PROPERTIES TIMEOUT 300)
        add_test(NAME plugin-vst3-host${test_suffix} COMMAND oscairn-daw-formats-test ${vst3_path} $<TARGET_FILE:oscairn_basic_synth> ${shell} "${CMAKE_BINARY_DIR}/control-cargo/release/oscairn-json-rpc")
        set_tests_properties(plugin-vst3-host${test_suffix} PROPERTIES TIMEOUT 180)
        add_dependencies(oscairn-daw-formats-test ${vst3})
    endfunction()
    oscairn_daw_formats(${oscairn_shell} "" "")
    if(TARGET oscairn_clap_rust) # the Rust shell's beside the C++ one's, as Oscairn.clap above
        file(MAKE_DIRECTORY "${CMAKE_CURRENT_BINARY_DIR}/rust") # the wrapper runs a command in it
        oscairn_daw_formats(rust _rust "${CMAKE_CURRENT_BINARY_DIR}/rust")
    endif()
    add_dependencies(oscairn_vst3_validator vst3_validator)
endif()
