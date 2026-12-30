# The Rust plugin SDK (sdk/rust/README.md): its tests, and its two example plugins built with cargo, offline, at
# OSCAIRN_RUST_VERSION, then checked with oscairn-plugin-check through the host the build picked (the Rust one by
# default): the path a musician's sound takes, as any third-party plugin is checked. For the computer the build runs
# on only; a cross build (the device's image) leaves it out.
set(sdk_dir "${CMAKE_CURRENT_SOURCE_DIR}")
set(sdk_target "${CMAKE_BINARY_DIR}/sdk-rust-cargo")
set(sdk_env ${CMAKE_COMMAND} -E env RUSTUP_TOOLCHAIN=${OSCAIRN_RUST_VERSION})
set(sdk_commands)
set(sdk_outputs)
foreach(example gain sine)
    set(built "${sdk_target}/release/${CMAKE_SHARED_LIBRARY_PREFIX}oscairn_example_${example}${CMAKE_SHARED_LIBRARY_SUFFIX}")
    set(bundle "${CMAKE_CURRENT_BINARY_DIR}/${example}/oscairn-example-${example}.clap")
    list(APPEND sdk_commands COMMAND ${CMAKE_COMMAND} -E copy "${built}" "${bundle}")
    list(APPEND sdk_outputs "${bundle}")
    set(sdk_example_${example} "${bundle}")
endforeach()
# reactive-sine: hyphens become underscores in Rust library names, so it is handled outside the loop.
set(built "${sdk_target}/release/${CMAKE_SHARED_LIBRARY_PREFIX}oscairn_example_reactive_sine${CMAKE_SHARED_LIBRARY_SUFFIX}")
set(bundle "${CMAKE_CURRENT_BINARY_DIR}/reactive-sine/oscairn-example-reactive-sine.clap")
list(APPEND sdk_commands COMMAND ${CMAKE_COMMAND} -E copy "${built}" "${bundle}")
list(APPEND sdk_outputs "${bundle}")
set(sdk_example_reactive_sine "${bundle}")
# A plugin's layout files go in Layouts/ beside its build (docs/layout-file.md); the check validates them.
add_custom_target(oscairn_rust_sdk_examples ALL
    ${sdk_env} ${SAMPLEPACK_CARGO} build --release --locked --offline -p oscairn-example-gain -p oscairn-example-sine -p oscairn-example-reactive-sine --target-dir "${sdk_target}"
    ${sdk_commands}
    COMMAND ${CMAKE_COMMAND} -E copy_directory "${sdk_dir}/examples/gain/Layouts" "${CMAKE_CURRENT_BINARY_DIR}/gain/Layouts"
    COMMAND ${CMAKE_COMMAND} -E copy_directory "${sdk_dir}/examples/sine/Layouts" "${CMAKE_CURRENT_BINARY_DIR}/sine/Layouts"
    COMMAND ${CMAKE_COMMAND} -E copy_directory "${sdk_dir}/examples/reactive-sine/Layouts" "${CMAKE_CURRENT_BINARY_DIR}/reactive-sine/Layouts"
    BYPRODUCTS ${sdk_outputs} WORKING_DIRECTORY "${sdk_dir}" COMMENT "cargo build the Rust SDK's examples" VERBATIM)

add_test(NAME rust-sdk-cargo COMMAND ${sdk_env} ${SAMPLEPACK_CARGO} test --release --locked --offline --workspace --target-dir "${sdk_target}"
    WORKING_DIRECTORY "${sdk_dir}")
set_tests_properties(rust-sdk-cargo PROPERTIES TIMEOUT 300)
# RFC 0048 step 12's gate: the Rust plugins pass the same checks as a C++ one (plugins/'s Delay, control-plugin-check-audio-effect).
add_test(NAME control-plugin-check-rust-effect COMMAND "${OSCAIRN_PLUGIN_CHECK}" "${sdk_example_gain}" org.oscairn.example.gain effect --param 1=-12)
add_test(NAME control-plugin-check-rust-instrument COMMAND "${OSCAIRN_PLUGIN_CHECK}" "${sdk_example_sine}" org.oscairn.example.sine synth --param 1=-24)
add_test(NAME control-plugin-check-rust-reactive-instrument COMMAND "${OSCAIRN_PLUGIN_CHECK}" "${sdk_example_reactive_sine}" org.oscairn.example.reactive-sine synth --param 1=-24)
set_tests_properties(control-plugin-check-rust-effect control-plugin-check-rust-instrument control-plugin-check-rust-reactive-instrument PROPERTIES TIMEOUT 60)
set_tests_properties(control-plugin-check-rust-effect PROPERTIES PASS_REGULAR_EXPRESSION "ok: layout .*gain.json is valid")
set_tests_properties(control-plugin-check-rust-effect control-plugin-check-rust-instrument control-plugin-check-rust-reactive-instrument PROPERTIES FAIL_REGULAR_EXPRESSION "FAIL")
# Layouts per plugin id (#699), on bundles of the gain example (layout_bundle.cmake): its layout in
# Layouts/org.oscairn.example.gain/ is checked against that file and not the plain Layouts/ one (which is not a layout),
# the widgets/ folders are RFC 0051's and never a plugin id, and a folder for an id the bundle lacks is warned about; a
# folder whose name cannot be a plugin id, one that is the id but for case (or Widgets/), and a link are refused.
# The example instrument's layout has the widgets guide's example widget (RFC 0051, #625): the widget check passes it.
if(OSCAIRN_UI AND OSCAIRN_UI_WIDGETS)
    set_tests_properties(control-plugin-check-rust-instrument PROPERTIES PASS_REGULAR_EXPRESSION
        "ok: widget sine.json/pages/0/elements/0 widgets/envelope.slint \\(Envelope\\) compiles and draws within the limits")
endif()
set(layout_kinds own hostile case)
if(OSCAIRN_UI AND OSCAIRN_UI_WIDGETS)
    list(APPEND layout_kinds widget memory) # a widget the check refuses, one that runs it out of memory
    # A widget check that crashes: the plugin check refuses what it could not check.
    if(NOT WIN32)
        add_test(NAME control-plugin-check-widget-crash COMMAND ${CMAKE_COMMAND} -E env
            OSCAIRN_WIDGET_CHECK=${PROJECT_SOURCE_DIR}/core/control/tests/widget-check/crashes.sh
            "${OSCAIRN_PLUGIN_CHECK}" "${sdk_example_sine}" org.oscairn.example.sine synth)
        set_tests_properties(control-plugin-check-widget-crash PROPERTIES TIMEOUT 60
            PASS_REGULAR_EXPRESSION "FAIL: widgets of sine.json: the widget check ended abnormally \\(signal")
    endif()
endif()
if(NOT WIN32) # making a link there needs a privilege
    list(APPEND layout_kinds link)
endif()
foreach(kind ${layout_kinds})
    set(out "${CMAKE_CURRENT_BINARY_DIR}/layout-bundle-${kind}")
    add_test(NAME control-plugin-check-layouts-${kind}-setup COMMAND ${CMAKE_COMMAND} -DBUILD=${sdk_example_gain}
        -DLAYOUT=${sdk_dir}/examples/gain/Layouts/gain.json -DOUT=${out} -DKIND=${kind} -P "${sdk_dir}/layout_bundle.cmake")
    add_test(NAME control-plugin-check-layouts-${kind} COMMAND "${OSCAIRN_PLUGIN_CHECK}" "${out}/oscairn-example-gain.clap" org.oscairn.example.gain effect)
    set_tests_properties(control-plugin-check-layouts-${kind}-setup PROPERTIES FIXTURES_SETUP layout-bundle-${kind})
    set_tests_properties(control-plugin-check-layouts-${kind} PROPERTIES FIXTURES_REQUIRED layout-bundle-${kind} TIMEOUT 60)
endforeach()
# Each passes only with all of its lines: the bundle's output must say each one, in order.
set_tests_properties(control-plugin-check-layouts-own PROPERTIES PASS_REGULAR_EXPRESSION
    "warning: layout folder [^\n]*Layouts.org.not.here names no plugin of this bundle.*ok: layout [^\n]*Layouts.org.oscairn.example.gain.gain.json is valid"
    FAIL_REGULAR_EXPRESSION "FAIL;widgets names a plugin id")
set_tests_properties(control-plugin-check-layouts-hostile PROPERTIES PASS_REGULAR_EXPRESSION "FAIL: layout folder [^\n]*Layouts.org example: not a plugin id")
set_tests_properties(control-plugin-check-layouts-case PROPERTIES PASS_REGULAR_EXPRESSION
    "FAIL: layout folder [^\n]*Layouts.ORG.OSCAIRN.EXAMPLE.GAIN: not org.oscairn.example.gain, which differs only in case.*FAIL: layout folder [^\n]*Layouts.Widgets: write widgets/ in lower case|FAIL: layout folder [^\n]*Layouts.Widgets: write widgets/ in lower case.*FAIL: layout folder [^\n]*Layouts.ORG.OSCAIRN.EXAMPLE.GAIN: not org.oscairn.example.gain, which differs only in case")
if(TEST control-plugin-check-layouts-widget)
    set_tests_properties(control-plugin-check-layouts-widget PROPERTIES PASS_REGULAR_EXPRESSION
        "FAIL: widget gain.json/pages/0/elements/0 widgets/ticks.slint \\(Ticks\\): ticks.slint:5: a widget may not run a timer")
endif()
if(TEST control-plugin-check-layouts-memory)
    set_tests_properties(control-plugin-check-layouts-memory PROPERTIES PASS_REGULAR_EXPRESSION
        "FAIL: widgets of gain.json: the widget check (used more than 256 MiB|ended abnormally)")
endif()
if(TEST control-plugin-check-layouts-link)
    set_tests_properties(control-plugin-check-layouts-link PROPERTIES PASS_REGULAR_EXPRESSION "FAIL: layout entry [^\n]*Layouts.org.oscairn.example.gain is a link")
endif()

# The VST3 and AU license check (RFC 0048 step 10, #401; sdk/cmake/daw-format-licenses.cmake), on SDK trees made here:
# the pinned SDKs' licenses pass; a VST 3 SDK under the GPL, one before 3.8, a missing clap-wrapper license and an
# AudioUnitSDK under another license are each refused. Built without the formats too: it needs no download.
set(licenses_dir "${CMAKE_CURRENT_BINARY_DIR}/daw-licenses")
set(mit "MIT License\n\nPermission is hereby granted, free of charge, to any person obtaining a copy\n")
function(sdk_tree name version license)
    set(root "${licenses_dir}/${name}")
    string(REGEX REPLACE "^([0-9]+)\\.([0-9]+)$" "#define kVstVersionMajor\t\\1\n#define kVstVersionMinor\t\\2\n" lines "${version}")
    file(WRITE "${root}/vst3/pluginterfaces/vst/vsttypes.h" "#define kVstVersionString \"VST ${version}.0\"\n${lines}")
    foreach(part . base cmake pluginterfaces public.sdk)
        file(WRITE "${root}/vst3/${part}/LICENSE.txt" "${license}")
    endforeach()
    file(WRITE "${root}/wrapper/LICENSE" "${mit}")
    file(WRITE "${root}/au/LICENSE.txt" "                                 Apache License\n                           Version 2.0, January 2004\n")
endfunction()
sdk_tree(mit 3.8 "${mit}")
sdk_tree(gpl 3.8 "                    GNU GENERAL PUBLIC LICENSE\n This program is free software: GNU General Public License\n")
sdk_tree(old 3.7 "${mit}")
sdk_tree(other 3.8 "${mit}")
file(REMOVE "${licenses_dir}/other/wrapper/LICENSE")
file(WRITE "${licenses_dir}/other/au/LICENSE.txt" "${mit}")
foreach(kind mit gpl old other)
    set(root "${licenses_dir}/${kind}")
    add_test(NAME sdk-daw-licenses-${kind} COMMAND ${CMAKE_COMMAND} -DVST3_SDK_ROOT=${root}/vst3 -DCLAP_WRAPPER_ROOT=${root}/wrapper
        -DAUDIOUNIT_SDK_ROOT=${root}/au -P "${PROJECT_SOURCE_DIR}/sdk/cmake/daw-format-licenses.cmake")
endforeach()
set_tests_properties(sdk-daw-licenses-mit PROPERTIES PASS_REGULAR_EXPRESSION "ok: the VST 3 SDK is 3.8.*ok: the AudioUnitSDK is under the Apache License 2.0\nok: the DAW formats' SDKs leave" FAIL_REGULAR_EXPRESSION "FAIL")
set_tests_properties(sdk-daw-licenses-gpl PROPERTIES PASS_REGULAR_EXPRESSION "FAIL: the VST 3 SDK \\([^\n]*\\) is under the GPL.*FAIL: the VST 3 SDK's public.sdk \\([^\n]*\\) is under the GPL")
set_tests_properties(sdk-daw-licenses-old PROPERTIES PASS_REGULAR_EXPRESSION "FAIL: the VST 3 SDK is 3.7: before 3.8")
set_tests_properties(sdk-daw-licenses-other PROPERTIES PASS_REGULAR_EXPRESSION "FAIL: clap-wrapper: no license in [^\n]*\nFAIL: the AudioUnitSDK \\([^\n]*\\) is not under the Apache License 2.0")

# The examples as VST3 and, on macOS, AU (RFC 0048 step 10, #401), as a plugin of its own builds them from the SDK's wrapper
# configuration: the crate built once more as a static library, linked into each format's module, clap_entry kept.
# Steinberg's validator checks each VST3, and the formats' test host (hosts/plugin-clap/tests/daw_formats.cpp --plugin)
# that automation and state hold through each format; CI's auval checks the Audio Units.
if(OSCAIRN_DAW_FORMATS)
    include(${PROJECT_SOURCE_DIR}/sdk/cmake/daw-formats.cmake)
    find_package(Threads REQUIRED)
    set(static_target "${CMAKE_BINARY_DIR}/sdk-rust-static") # its own: the crate types differ from the examples' build
    file(CONFIGURE OUTPUT module.c CONTENT "typedef int oscairn_module; /* the plugin is all Rust */\n")
    # name, AU type and subtype, the parameter and a value each format's host takes (VST3 normalized, AU plain), what sounds
    set(formats_gain "Example Gain" aufx Exgn 1 0.25 -24 "")
    set(formats_sine "Example Sine" aumu Exsn 1 0.5 -30 --sounds)
    foreach(example gain sine)
        list(GET formats_${example} 0 name)
        list(GET formats_${example} 1 au_type)
        list(GET formats_${example} 2 au_subtype)
        list(GET formats_${example} 3 param)
        list(GET formats_${example} 4 vst3_value)
        list(GET formats_${example} 5 au_value)
        list(GET formats_${example} 6 sounds)
        set(lib "${static_target}/release/${CMAKE_STATIC_LIBRARY_PREFIX}oscairn_example_${example}${CMAKE_STATIC_LIBRARY_SUFFIX}")
        add_custom_target(oscairn_example_${example}_static
            ${sdk_env} ${SAMPLEPACK_CARGO} rustc --release --locked --offline -p oscairn-example-${example} --crate-type staticlib --target-dir "${static_target}"
            BYPRODUCTS "${lib}" WORKING_DIRECTORY "${sdk_dir}" COMMENT "cargo build the ${example} example as a static library" VERBATIM)
        add_library(oscairn_example_${example}_code STATIC IMPORTED)
        set_target_properties(oscairn_example_${example}_code PROPERTIES IMPORTED_LOCATION "${lib}")
        add_dependencies(oscairn_example_${example}_code oscairn_example_${example}_static)
        set(formats vst3)
        if(APPLE)
            list(APPEND formats auv2)
        endif()
        foreach(format ${formats})
            set(module oscairn_example_${example}_${format})
            add_library(${module} MODULE "${CMAKE_CURRENT_BINARY_DIR}/module.c")
            target_link_libraries(${module} PRIVATE oscairn_example_${example}_code Threads::Threads ${CMAKE_DL_LIBS})
            target_link_options(${module} PRIVATE $<IF:$<PLATFORM_ID:Darwin>,-Wl$<COMMA>-u$<COMMA>_clap_entry,-Wl$<COMMA>-u$<COMMA>clap_entry>
                $<IF:$<PLATFORM_ID:Darwin>,-Wl$<COMMA>-dead_strip,-Wl$<COMMA>--gc-sections>)
            set_target_properties(${module} PROPERTIES LINKER_LANGUAGE CXX) # libm and the unwinder come with the C++ runtime
        endforeach()
        oscairn_add_vst3(oscairn_example_${example}_vst3 OUTPUT_NAME oscairn-example-${example}
            BUNDLE_IDENTIFIER org.oscairn.example.${example}.vst3 BUNDLE_VERSION 0.1.0 PATH_VAR vst3_path)
        add_dependencies(oscairn_vst3_validator oscairn_example_${example}_vst3)
        add_test(NAME sdk-vst3-${example} COMMAND ${CMAKE_BINARY_DIR}/validator-build/bin/Debug/validator ${vst3_path})
        add_test(NAME sdk-vst3-host-${example} COMMAND oscairn-daw-formats-test --plugin ${vst3_path} ${name} ${param} ${vst3_value} ${sounds})
        set_tests_properties(sdk-vst3-${example} sdk-vst3-host-${example} PROPERTIES TIMEOUT 300)
        if(APPLE)
            oscairn_add_auv2(oscairn_example_${example}_auv2 OUTPUT_NAME oscairn-example-${example}
                BUNDLE_IDENTIFIER org.oscairn.example.${example}.component BUNDLE_VERSION 0.1.0
                INSTRUMENT_TYPE ${au_type} MANUFACTURER_NAME Oscairn MANUFACTURER_CODE Oscn SUBTYPE_CODE ${au_subtype})
            add_dependencies(oscairn_vst3_validator oscairn_example_${example}_auv2_plist) # the formats' build target
            add_test(NAME sdk-auv2-host-${example} COMMAND oscairn-daw-formats-test --plugin
                $<TARGET_BUNDLE_DIR:oscairn_example_${example}_auv2> ${name} ${param} ${au_value} ${sounds})
            set_tests_properties(sdk-auv2-host-${example} PROPERTIES TIMEOUT 300)
        endif()
    endforeach()
    # reactive-sine: hyphens become underscores in Rust library names, handled separately.
    set(lib "${static_target}/release/${CMAKE_STATIC_LIBRARY_PREFIX}oscairn_example_reactive_sine${CMAKE_STATIC_LIBRARY_SUFFIX}")
    add_custom_target(oscairn_example_reactive_sine_static
        ${sdk_env} ${SAMPLEPACK_CARGO} rustc --release --locked --offline -p oscairn-example-reactive-sine --crate-type staticlib --target-dir "${static_target}"
        BYPRODUCTS "${lib}" WORKING_DIRECTORY "${sdk_dir}" COMMENT "cargo build the reactive-sine example as a static library" VERBATIM)
    add_library(oscairn_example_reactive_sine_code STATIC IMPORTED)
    set_target_properties(oscairn_example_reactive_sine_code PROPERTIES IMPORTED_LOCATION "${lib}")
    add_dependencies(oscairn_example_reactive_sine_code oscairn_example_reactive_sine_static)
    set(formats vst3)
    if(APPLE)
        list(APPEND formats auv2)
    endif()
    foreach(format ${formats})
        set(module oscairn_example_reactive_sine_${format})
        add_library(${module} MODULE "${CMAKE_CURRENT_BINARY_DIR}/module.c")
        target_link_libraries(${module} PRIVATE oscairn_example_reactive_sine_code Threads::Threads ${CMAKE_DL_LIBS})
        target_link_options(${module} PRIVATE $<IF:$<PLATFORM_ID:Darwin>,-Wl$<COMMA>-u$<COMMA>_clap_entry,-Wl$<COMMA>-u$<COMMA>clap_entry>
            $<IF:$<PLATFORM_ID:Darwin>,-Wl$<COMMA>-dead_strip,-Wl$<COMMA>--gc-sections>)
        set_target_properties(${module} PROPERTIES LINKER_LANGUAGE CXX)
    endforeach()
    oscairn_add_vst3(oscairn_example_reactive_sine_vst3 OUTPUT_NAME oscairn-example-reactive-sine
        BUNDLE_IDENTIFIER org.oscairn.example.reactive-sine.vst3 BUNDLE_VERSION 0.1.0 PATH_VAR reactive_sine_vst3_path)
    add_dependencies(oscairn_vst3_validator oscairn_example_reactive_sine_vst3)
    add_test(NAME sdk-vst3-reactive-sine COMMAND ${CMAKE_BINARY_DIR}/validator-build/bin/Debug/validator ${reactive_sine_vst3_path})
    add_test(NAME sdk-vst3-host-reactive-sine COMMAND oscairn-daw-formats-test --plugin ${reactive_sine_vst3_path} "Example Reactive Sine" 1 0.5 --sounds)
    set_tests_properties(sdk-vst3-reactive-sine sdk-vst3-host-reactive-sine PROPERTIES TIMEOUT 300)
    if(APPLE)
        oscairn_add_auv2(oscairn_example_reactive_sine_auv2 OUTPUT_NAME oscairn-example-reactive-sine
            BUNDLE_IDENTIFIER org.oscairn.example.reactive-sine.component BUNDLE_VERSION 0.1.0
            INSTRUMENT_TYPE aumu MANUFACTURER_NAME Oscairn MANUFACTURER_CODE Oscn SUBTYPE_CODE Exrs)
        add_dependencies(oscairn_vst3_validator oscairn_example_reactive_sine_auv2_plist)
        add_test(NAME sdk-auv2-host-reactive-sine COMMAND oscairn-daw-formats-test --plugin
            $<TARGET_BUNDLE_DIR:oscairn_example_reactive_sine_auv2> "Example Reactive Sine" 1 -30 --sounds)
        set_tests_properties(sdk-auv2-host-reactive-sine PROPERTIES TIMEOUT 300)
    endif()
endif()

# The permissive standalone's license check (RFC 0048 step 11a, #407; sdk/cmake/standalone-licenses.cmake), on trees made
# here and the SDK's own crates: MIT trees and the example's crates pass; a wrapper and RtMidi under the GPL and CLAP
# headers with no license are refused, and so is a crate graph that reaches an AGPL crate (as the Oscairn core's would),
# while a GPL crate in the workspace that the package does not reach is not counted. No download.
set(standalone_licenses "${CMAKE_CURRENT_BINARY_DIR}/standalone-licenses")
set(standalone_mit "MIT License\n\nPermission is hereby granted, free of charge, to any person obtaining a copy\n")
file(WRITE "${standalone_licenses}/mit/LICENSE" "${standalone_mit}")
file(WRITE "${standalone_licenses}/gpl/LICENSE" "                    GNU GENERAL PUBLIC LICENSE\n This program is free software: GNU General Public License\n")
file(MAKE_DIRECTORY "${standalone_licenses}/none")
# A crate graph as cargo metadata writes it: the plugin, the SDK it uses, and an AGPL crate the SDK reaches.
file(WRITE "${standalone_licenses}/agpl.json" [=[{"packages":[
  {"id":"plugin 0.1.0","name":"plugin","license":"MIT"},
  {"id":"sdk 0.1.0","name":"sdk","license":"MIT OR Apache-2.0"},
  {"id":"engine 0.1.0","name":"engine","license":"AGPL-3.0-or-later"},
  {"id":"other 0.1.0","name":"other","license":"GPL-3.0-only"}],
 "resolve":{"nodes":[{"id":"plugin 0.1.0","dependencies":["sdk 0.1.0"]},{"id":"sdk 0.1.0","dependencies":["engine 0.1.0"]},
  {"id":"engine 0.1.0","dependencies":[]},{"id":"other 0.1.0","dependencies":[]}]}}]=])
add_custom_command(OUTPUT "${standalone_licenses}/sdk.json" COMMAND ${sdk_env} ${SAMPLEPACK_CARGO} metadata --format-version 1
    --locked --offline > "${standalone_licenses}/sdk.json" WORKING_DIRECTORY "${sdk_dir}" DEPENDS "${sdk_dir}/Cargo.lock")
add_custom_target(oscairn_sdk_standalone_metadata ALL DEPENDS "${standalone_licenses}/sdk.json")
set(clap_root "${PROJECT_SOURCE_DIR}/core/clap-host/third_party/clap")
set(check -P "${PROJECT_SOURCE_DIR}/sdk/cmake/standalone-licenses.cmake")
add_test(NAME sdk-standalone-licenses-ok COMMAND ${CMAKE_COMMAND} -DCLAP_WRAPPER_ROOT=${standalone_licenses}/mit
    -DCLAP_ROOT=${clap_root} -DCLAP_EXT_ROOT=${PROJECT_SOURCE_DIR}/core/clap-ext -DRTAUDIO_ROOT=${standalone_licenses}/mit
    -DCARGO_METADATA=${standalone_licenses}/sdk.json -DPACKAGE=oscairn-example-sine ${check})
add_test(NAME sdk-standalone-licenses-gpl COMMAND ${CMAKE_COMMAND} -DCLAP_WRAPPER_ROOT=${standalone_licenses}/gpl
    -DCLAP_ROOT=${standalone_licenses}/none -DRTMIDI_ROOT=${standalone_licenses}/gpl
    -DCARGO_METADATA=${standalone_licenses}/sdk.json -DPACKAGE=oscairn-example-sine ${check})
add_test(NAME sdk-standalone-licenses-agpl COMMAND ${CMAKE_COMMAND} -DCLAP_WRAPPER_ROOT=${standalone_licenses}/mit
    -DCLAP_ROOT=${clap_root} -DCARGO_METADATA=${standalone_licenses}/agpl.json -DPACKAGE=plugin ${check})
set_tests_properties(sdk-standalone-licenses-ok PROPERTIES FAIL_REGULAR_EXPRESSION "FAIL" PASS_REGULAR_EXPRESSION
    "ok: clap-wrapper: an MIT-style license\nok: the CLAP headers: an MIT-style license\nok: Oscairn's CLAP extension headers: an MIT-style license\nok: RtAudio: an MIT-style license\nok: [0-9]+ crate\\(s\\) of oscairn-example-sine checked\nok: the standalone leaves")
set_tests_properties(sdk-standalone-licenses-gpl PROPERTIES PASS_REGULAR_EXPRESSION
    "FAIL: clap-wrapper: [^\n]* is the GPL, which would bind the standalone\nFAIL: the CLAP headers: no license in [^\n]*\nFAIL: RtMidi: [^\n]* is the GPL")
set_tests_properties(sdk-standalone-licenses-agpl PROPERTIES PASS_REGULAR_EXPRESSION
    "ok: 3 crate\\(s\\) of plugin checked\nFAIL: the crate engine is under 'AGPL-3.0-or-later'" FAIL_REGULAR_EXPRESSION "the crate other")

# The example instrument as clap-wrapper's standalone app (RFC 0048 step 11a, #407), as a plugin of its own builds it
# with sdk/cmake/standalone.cmake: the crate built once more as a static library, linked into the app. Built with the
# other formats (OSCAIRN_DAW_FORMATS), which fetch the wrapper. The smoke test is the app's host with a device and a
# MIDI port of its own (tests/standalone_smoke.cpp), so it opens no real one.
if(OSCAIRN_DAW_FORMATS)
    include(${PROJECT_SOURCE_DIR}/sdk/cmake/standalone.cmake)
    oscairn_standalone_audio_found(standalone_audio)
endif()
if(OSCAIRN_DAW_FORMATS AND NOT standalone_audio)
    message(WARNING "The SDK's standalone example is not built: Linux needs PipeWire's headers (libpipewire-0.3-dev) or JACK's (libjack-jackd2-dev)")
elseif(OSCAIRN_DAW_FORMATS)
    set(static_target "${CMAKE_BINARY_DIR}/sdk-rust-static") # its own: the crate types differ from the examples' build
    set(lib "${static_target}/release/${CMAKE_STATIC_LIBRARY_PREFIX}oscairn_example_sine${CMAKE_STATIC_LIBRARY_SUFFIX}")
    if(NOT TARGET oscairn_example_sine_static)
        add_custom_target(oscairn_example_sine_static
            ${sdk_env} ${SAMPLEPACK_CARGO} rustc --release --locked --offline -p oscairn-example-sine --crate-type staticlib --target-dir "${static_target}"
            BYPRODUCTS "${lib}" WORKING_DIRECTORY "${sdk_dir}" COMMENT "cargo build the sine example as a static library" VERBATIM)
    endif()
    add_library(oscairn_example_sine_standalone_code STATIC IMPORTED)
    set_target_properties(oscairn_example_sine_standalone_code PROPERTIES IMPORTED_LOCATION "${lib}")
    add_dependencies(oscairn_example_sine_standalone_code oscairn_example_sine_static)
    oscairn_add_standalone(oscairn_example_sine_standalone LIBRARY oscairn_example_sine_standalone_code
        PLUGIN_ID org.oscairn.example.sine OUTPUT_NAME "Example Sine" BUNDLE_IDENTIFIER org.oscairn.example.sine.standalone
        BUNDLE_VERSION 0.1.0 CARGO_DIR "${sdk_dir}" PACKAGE oscairn-example-sine)

    # The reactive-sine standalone (same mechanism, its own static library).
    set(lib_rs "${static_target}/release/${CMAKE_STATIC_LIBRARY_PREFIX}oscairn_example_reactive_sine${CMAKE_STATIC_LIBRARY_SUFFIX}")
    if(NOT TARGET oscairn_example_reactive_sine_static)
        add_custom_target(oscairn_example_reactive_sine_static
            ${sdk_env} ${SAMPLEPACK_CARGO} rustc --release --locked --offline -p oscairn-example-reactive-sine --crate-type staticlib --target-dir "${static_target}"
            BYPRODUCTS "${lib_rs}" WORKING_DIRECTORY "${sdk_dir}" COMMENT "cargo build the reactive-sine example as a static library" VERBATIM)
    endif()
    add_library(oscairn_example_reactive_sine_standalone_code STATIC IMPORTED)
    set_target_properties(oscairn_example_reactive_sine_standalone_code PROPERTIES IMPORTED_LOCATION "${lib_rs}")
    add_dependencies(oscairn_example_reactive_sine_standalone_code oscairn_example_reactive_sine_static)
    oscairn_add_standalone(oscairn_example_reactive_sine_standalone LIBRARY oscairn_example_reactive_sine_standalone_code
        PLUGIN_ID org.oscairn.example.reactive-sine OUTPUT_NAME "Example Reactive Sine" BUNDLE_IDENTIFIER org.oscairn.example.reactive-sine.standalone
        BUNDLE_VERSION 0.1.0 CARGO_DIR "${sdk_dir}" PACKAGE oscairn-example-reactive-sine)

    add_executable(oscairn-sdk-standalone-smoke tests/standalone_smoke.cpp)
    target_link_libraries(oscairn-sdk-standalone-smoke PRIVATE oscairn_example_sine_standalone-clap-wrapper-standalone-lib)
    add_test(NAME sdk-standalone-smoke COMMAND oscairn-sdk-standalone-smoke)
    set_tests_properties(sdk-standalone-smoke PROPERTIES TIMEOUT 60 FAIL_REGULAR_EXPRESSION "FAIL"
        ENVIRONMENT "XDG_CONFIG_HOME=${CMAKE_CURRENT_BINARY_DIR}/standalone-config"
        PASS_REGULAR_EXPRESSION "ok: the standalone plays the plugin with audio and MIDI")

    add_executable(oscairn-sdk-standalone-smoke-reactive-sine tests/standalone_smoke.cpp)
    target_compile_definitions(oscairn-sdk-standalone-smoke-reactive-sine PRIVATE
        OSCAIRN_STANDALONE_PLUGIN_ID="org.oscairn.example.reactive-sine"
        OSCAIRN_STANDALONE_EXPECT_GUI=1)
    target_link_libraries(oscairn-sdk-standalone-smoke-reactive-sine PRIVATE
        oscairn_example_reactive_sine_standalone-clap-wrapper-standalone-lib)
    set(reactive_env "XDG_CONFIG_HOME=${CMAKE_CURRENT_BINARY_DIR}/standalone-config-reactive")
    if(UNIX AND NOT APPLE)
        list(APPEND reactive_env "DISPLAY=:0")
    endif()
    add_test(NAME sdk-standalone-smoke-reactive-sine COMMAND oscairn-sdk-standalone-smoke-reactive-sine)
    set_tests_properties(sdk-standalone-smoke-reactive-sine PROPERTIES TIMEOUT 60 FAIL_REGULAR_EXPRESSION "FAIL"
        ENVIRONMENT "${reactive_env}"
        PASS_REGULAR_EXPRESSION "ok: the standalone verifies CLAP GUI support.*ok: the standalone plays the plugin with audio and MIDI")
endif()
