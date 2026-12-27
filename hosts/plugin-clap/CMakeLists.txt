# The DAW plugin as CLAP (RFC 0047 step 2): Oscairn.clap, a shell over the plugin core. In the build tree only;
# nothing installs it into a plugin folder.
if(NOT TARGET oscairn_plugin_rust) # a cross build (../plugin-core)
    return()
endif()
find_package(Threads REQUIRED)
file(CONFIGURE OUTPUT module.c CONTENT "typedef int oscairn_module; /* the shell is all Rust */\n")
file(CONFIGURE OUTPUT clap-exports.ver CONTENT "{ global: clap_entry; local: *; };\n")
file(CONFIGURE OUTPUT clap-exports.def CONTENT "EXPORTS\n    clap_entry\n")
function(oscairn_shell_module target) # a static library, its clap_entry asked for by name
    add_library(${target} MODULE "${CMAKE_CURRENT_BINARY_DIR}/module.c")
    target_link_libraries(${target} PRIVATE oscairn_plugin_rust Threads::Threads ${CMAKE_DL_LIBS})
    if(MSVC)
        target_link_options(${target} PRIVATE /INCLUDE:clap_entry /OPT:REF /DEF:${CMAKE_CURRENT_BINARY_DIR}/clap-exports.def)
    else()
        target_link_options(${target} PRIVATE $<IF:$<PLATFORM_ID:Darwin>,-Wl$<COMMA>-u$<COMMA>_clap_entry,-Wl$<COMMA>-u$<COMMA>clap_entry>
            $<IF:$<PLATFORM_ID:Darwin>,-Wl$<COMMA>-dead_strip,-Wl$<COMMA>--gc-sections>)
    endif()
    set_target_properties(${target} PROPERTIES LINKER_LANGUAGE CXX) # libm and the unwinder come with the C++ runtime
    add_dependencies(${target} oscairn-plugin-worker) # ships with it (tools/release-daw-plugins.sh)
endfunction()
oscairn_shell_module(oscairn_clap)
if(NOT MSVC)
    target_compile_options(oscairn_clap PRIVATE -Wall -Wextra)
endif()
set_target_properties(oscairn_clap PROPERTIES
    PREFIX "" SUFFIX ".clap" OUTPUT_NAME Oscairn
    CXX_VISIBILITY_PRESET hidden VISIBILITY_INLINES_HIDDEN ON)
if(APPLE)
    # A bundle: Oscairn.clap/Contents/{Info.plist,MacOS/Oscairn}. Only clap_entry is exported.
    set_target_properties(oscairn_clap PROPERTIES BUNDLE TRUE BUNDLE_EXTENSION clap SUFFIX ""
        MACOSX_BUNDLE_INFO_PLIST ${CMAKE_CURRENT_SOURCE_DIR}/Info.plist.in
        MACOSX_BUNDLE_BUNDLE_VERSION ${PROJECT_VERSION} MACOSX_BUNDLE_SHORT_VERSION_STRING ${PROJECT_VERSION})
    target_link_options(oscairn_clap PRIVATE -Wl,-exported_symbol,_clap_entry)
elseif(NOT MSVC)
    target_link_options(oscairn_clap PRIVATE -Wl,--version-script=${CMAKE_CURRENT_BINARY_DIR}/clap-exports.ver)
endif()
# The editor's widget checker beside the binary, where the editor looks for it (ui/src/embed.rs) and the release has it.
add_custom_command(TARGET oscairn_clap POST_BUILD COMMAND ${CMAKE_COMMAND} -E copy "${plugin_widget_check}" $<TARGET_FILE_DIR:oscairn_clap> VERBATIM)
# And the plugin scanner, for the editor's + Add and + Plugin (ui/src/scan.rs, #969).
add_dependencies(oscairn_clap oscairn-plugin-scan_build)
add_custom_command(TARGET oscairn_clap POST_BUILD COMMAND ${CMAKE_COMMAND} -E copy $<TARGET_FILE:oscairn-plugin-scan> $<TARGET_FILE_DIR:oscairn_clap> VERBATIM)
# It checks in a DAW's process (RFC 0051 step 7, #627): with Slint's variables in its environment and the DAW's files in its
# working folder, the guide's example passes, and widgets naming the working folder's files are refused.
set(widget_check_dir "${CMAKE_CURRENT_BINARY_DIR}/widget-check")
set(widget_head "import { OscairnWidget } from \"@oscairn/widget-1.slint\";\n")
file(WRITE "${widget_check_dir}/daw/project.slint" "export component Theirs inherits Rectangle { }\n")
file(COPY "${PROJECT_SOURCE_DIR}/sdk/rust/examples/sine/Layouts" DESTINATION "${widget_check_dir}")
file(COPY_FILE "${PROJECT_SOURCE_DIR}/sdk/rust/blank.png" "${widget_check_dir}/daw/project.png")
file(WRITE "${widget_check_dir}/Layouts/widgets/imports.slint" "${widget_head}import { Theirs } from \"project.slint\";\nexport component W inherits OscairnWidget { Theirs { } }\n")
file(WRITE "${widget_check_dir}/Layouts/widgets/image.slint" "${widget_head}export component W inherits OscairnWidget { Image { source: @image-url(\"project.png\"); } }\n")
set(widget_rest "\"component\":\"W\",\"api\":1,\"parameters\":[{\"id\":1}],\"fallback\":{\"element\":\"knob\",\"parameter\":{\"id\":1}},\"place\":{\"w\":4,\"h\":2,\"y\":0,\"x\"")
file(WRITE "${widget_check_dir}/Layouts/theirs.json" "{\"format\":\"oscairn.layout\",\"version\":2,\"screen\":{\"mode\":\"compact\",\"min\":{\"width\":320,\"height\":240}},\"pages\":[{\"id\":\"main\",\"elements\":[{\"element\":\"widget\",\"source\":\"widgets/imports.slint\",${widget_rest}:0}},{\"element\":\"widget\",\"source\":\"widgets/image.slint\",${widget_rest}:4}}]}]}")
set(widget_env SLINT_EMBED_RESOURCES=true SLINT_STYLE=the-daws-style SLINT_SCALE_FACTOR=3 SLINT_ENABLE_EXPERIMENTAL_FEATURES=1)
add_test(NAME plugin-widget-check COMMAND ${CMAKE_COMMAND} -E env ${widget_env} $<TARGET_FILE_DIR:oscairn_clap>/oscairn-widget-check
    --check-widgets "${widget_check_dir}/Layouts/sine.json" WORKING_DIRECTORY "${widget_check_dir}/daw")
add_test(NAME plugin-widget-check-refused COMMAND ${CMAKE_COMMAND} -E env ${widget_env} $<TARGET_FILE_DIR:oscairn_clap>/oscairn-widget-check
    --check-widgets "${widget_check_dir}/Layouts/theirs.json" WORKING_DIRECTORY "${widget_check_dir}/daw")
set_tests_properties(plugin-widget-check PROPERTIES TIMEOUT 60 PASS_REGULAR_EXPRESSION
    "^ok: widget sine.json/pages/0/elements/0 widgets/envelope.slint \\(Envelope\\) compiles and draws within the limits")
set_tests_properties(plugin-widget-check-refused PROPERTIES TIMEOUT 60 PASS_REGULAR_EXPRESSION
    "^FAIL: widget theirs.json/pages/0/elements/0 widgets/imports.slint \\(W\\): [^\n]*\"project.slint\": outside the widget's folder\nFAIL: widget theirs.json/pages/0/elements/1 widgets/image.slint \\(W\\): [^\n]*in the widget's folder")

# It follows the DAW's transport (#305), plays every event of a dense block and resets (#813).
add_test(NAME plugin-clap-transport COMMAND "${plugin_clap_transport_test}" $<TARGET_FILE:oscairn_clap>
    $<TARGET_FILE:oscairn_basic_synth> $<TARGET_FILE:oscairn_step_sequencer> $<TARGET_FILE:oscairn-test-delay>
    $<TARGET_FILE:oscairn-plugin-core-edited-synth> $<TARGET_FILE:oscairn-plugin-worker>)
set_tests_properties(plugin-clap-transport PROPERTIES TIMEOUT 180)
# As a host: the descriptor, ports, parameters, notes at many block sizes, automation, state
add_test(NAME plugin-clap-shell-rust COMMAND "${plugin_clap_shell_test}" $<TARGET_FILE:oscairn_clap> $<TARGET_FILE:oscairn_basic_synth>)
set_tests_properties(plugin-clap-shell-rust PROPERTIES TIMEOUT 180)
# The editor in a host's window (#304), on macOS one never on the screen. X11 needs a display: 77, skipped, without.
add_test(NAME plugin-clap-gui COMMAND "${plugin_clap_gui_test}" $<TARGET_FILE:oscairn_clap> $<TARGET_FILE:oscairn_basic_synth>
    $<TARGET_FILE:kick-clap-fixture-normal>)
set_tests_properties(plugin-clap-gui PROPERTIES TIMEOUT 180 SKIP_RETURN_CODE 77)
if(WIN32)
    set_tests_properties(plugin-clap-gui PROPERTIES ENVIRONMENT "KICK_FIXTURE_GUI_EMBEDDED=1")
endif()
if(OSCAIRN_LV2) # a Performance's LV2 plugins, the LV2 host's test bundle
    add_test(NAME plugin-clap-lv2 COMMAND "${plugin_clap_transport_test}" $<TARGET_FILE:oscairn_clap>
        "${PROJECT_BINARY_DIR}/core/lv2-host/tests/test fixture.lv2")
    set_tests_properties(plugin-clap-lv2 PROPERTIES TIMEOUT 180)
endif()

# VST3 and AU (RFC 0047 steps 3 and 4, #295, #296): the same plugin through clap-wrapper (free-audio/clap-wrapper,
# MIT), which carries the CLAP shell inside each format's module: Oscairn.vst3 and, on macOS, Oscairn.component (AU
# v2). Same parameters (the wrapper maps CLAP's) and state (the CLAP state, kept whole). Off by default: it fetches
# clap-wrapper, the VST3 SDK (MIT since 3.8) and, on macOS, Apple's AudioUnitSDK (Apache-2.0), at pinned commits.
option(OSCAIRN_DAW_FORMATS "Build the DAW plugin as VST3 and, on macOS, AU through clap-wrapper (downloads clap-wrapper and the SDKs)" OFF)
if(OSCAIRN_DAW_FORMATS)
    if(APPLE)
        enable_language(OBJCXX) # the SDKs' and the test host's; clap-wrapper enables it for its own folder alone
    endif()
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
        GIT_TAG c3a2531a5e66572b4246fc64271e2103d0de37bb # v0.18.0
        # Undone first: CMake may run the step again on sources it patched already.
        PATCH_COMMAND git checkout -- src/wrapasvst3.cpp COMMAND git apply "${CMAKE_CURRENT_SOURCE_DIR}/clap-wrapper-transport.patch")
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
    add_dependencies(oscairn-daw-formats-test oscairn_basic_synth oscairn_step_sequencer oscairn-plugin-core-edited-synth oscairn_control_rust) # which builds oscairn-json-rpc

    # Each format's module carries the shell itself, linked from the Rust library; only the format's entry points and
    # clap_entry (the wrapper finds the plugin through it) are exported.
    oscairn_shell_module(oscairn_vst3)
    target_add_vst3_wrapper(TARGET oscairn_vst3 OUTPUT_NAME Oscairn
        BUNDLE_IDENTIFIER org.oscairn.oscairn.vst3 BUNDLE_VERSION ${PROJECT_VERSION})
    if(APPLE)
        target_link_options(oscairn_vst3 PRIVATE -Wl,-exported_symbol,_clap_entry -Wl,-exported_symbol,_GetPluginFactory
            -Wl,-exported_symbol,_bundleEntry -Wl,-exported_symbol,_bundleExit)
        set(vst3_path $<TARGET_BUNDLE_DIR:oscairn_vst3>)

        oscairn_shell_module(oscairn_auv2)
        # A music device; manufacturer code Oscn (Apple keeps all-lowercase codes for itself), subtype Oscr.
        target_add_auv2_wrapper(TARGET oscairn_auv2 OUTPUT_NAME Oscairn
            BUNDLE_IDENTIFIER org.oscairn.oscairn.component BUNDLE_VERSION ${PROJECT_VERSION}
            INSTRUMENT_TYPE aumu MANUFACTURER_NAME Oscairn MANUFACTURER_CODE Oscn SUBTYPE_CODE Oscr)
        target_link_options(oscairn_auv2 PRIVATE -Wl,-exported_symbol,_clap_entry -Wl,-exported_symbol,_*Factory)
        add_test(NAME plugin-auv2-host COMMAND oscairn-daw-formats-test $<TARGET_BUNDLE_DIR:oscairn_auv2> $<TARGET_FILE:oscairn_basic_synth> "${CMAKE_BINARY_DIR}/control-cargo/release/oscairn-json-rpc" $<TARGET_FILE:oscairn-plugin-core-edited-synth>)
        add_test(NAME plugin-auv2-transport COMMAND "${plugin_formats_transport_test}" $<TARGET_FILE:oscairn_auv2>
            $<TARGET_FILE:oscairn_basic_synth> $<TARGET_FILE:oscairn_step_sequencer>)
        set_tests_properties(plugin-auv2-host plugin-auv2-transport PROPERTIES TIMEOUT 180)
        # Each configure writes CMake's own Info.plist over the wrapper's, which names the Audio Unit and is copied at a link alone.
        add_custom_target(oscairn_auv2_plist ALL COMMAND ${CMAKE_COMMAND} -E copy_if_different
            "${CMAKE_CURRENT_BINARY_DIR}/oscairn_auv2-build-helper-output/auv2_Info.plist" $<TARGET_BUNDLE_CONTENT_DIR:oscairn_auv2>/Info.plist)
        add_dependencies(oscairn_auv2_plist oscairn_auv2)
        add_dependencies(oscairn-daw-formats-test oscairn_auv2_plist)
    else()
        target_link_options(oscairn_vst3 PRIVATE -Wl,--version-script=${CMAKE_CURRENT_BINARY_DIR}/vst3-exports.ver)
        set(vst3_path $<PATH:GET_PARENT_PATH,$<PATH:GET_PARENT_PATH,$<TARGET_FILE_DIR:oscairn_vst3>>>) # Oscairn.vst3/Contents/<arch>-linux/Oscairn.so; the validator names the module by the folder
    endif()
    add_test(NAME plugin-vst3 COMMAND ${CMAKE_BINARY_DIR}/validator-build/bin/Debug/validator ${vst3_path})
    set_tests_properties(plugin-vst3 PROPERTIES TIMEOUT 300)
    add_test(NAME plugin-vst3-host COMMAND oscairn-daw-formats-test ${vst3_path} $<TARGET_FILE:oscairn_basic_synth> "${CMAKE_BINARY_DIR}/control-cargo/release/oscairn-json-rpc" $<TARGET_FILE:oscairn-plugin-core-edited-synth>)
    # Tempo, position, play and stop through each format, whose host gives a VST3 only what it asks for (#305).
    add_test(NAME plugin-vst3-transport COMMAND "${plugin_formats_transport_test}" $<TARGET_FILE:oscairn_vst3>
        $<TARGET_FILE:oscairn_basic_synth> $<TARGET_FILE:oscairn_step_sequencer>)
    set_tests_properties(plugin-vst3-host plugin-vst3-transport PROPERTIES TIMEOUT 180)
    add_dependencies(oscairn-daw-formats-test oscairn_vst3)
    add_dependencies(oscairn_vst3_validator vst3_validator)
endif()
