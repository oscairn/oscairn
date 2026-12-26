# The DAW plugin's core and its CLAP shell in Rust (rust/, ../plugin-clap/rust), built by cargo. Not in a cross build, which runs
# no tests and ships no DAW plugin. Panics unwind, so that one in the engine ends a call, not the DAW.
if(CMAKE_CROSSCOMPILING)
    return()
endif()
set(plugin_cargo "${CMAKE_BINARY_DIR}/plugin-cargo")
set(plugin_features "")
if(OSCAIRN_LV2)
    set(plugin_features --features lv2)
endif()
set(cmds "")
set(libs "")
foreach(triple IN LISTS _sp_triples)
    list(APPEND cmds COMMAND ${CMAKE_COMMAND} -E env ${OSCAIRN_CORE_CARGO_ENV} OSCAIRN_VERSION=${PROJECT_VERSION} CARGO_PROFILE_RELEASE_PANIC=unwind
        ${SAMPLEPACK_CARGO} build --release --locked ${OSCAIRN_CORE_CARGO_SOURCE} -p oscairn-plugin-core -p oscairn-plugin-clap --lib --examples ${plugin_features}
        --target ${triple} --target-dir "${plugin_cargo}")
    list(APPEND libs "${plugin_cargo}/${triple}/release/liboscairn_plugin_clap.a")
endforeach()
list(GET _sp_triples 0 triple)
set(plugin_core_test "${plugin_cargo}/${triple}/release/examples/plugin_core")
set(plugin_clap_transport_test "${plugin_cargo}/${triple}/release/examples/clap_transport" PARENT_SCOPE) # ../plugin-clap runs it
set(plugin_formats_transport_test "${plugin_cargo}/${triple}/release/examples/formats_transport" PARENT_SCOPE) # with OSCAIRN_DAW_FORMATS
set(plugin_clap_shell_test "${plugin_cargo}/${triple}/release/examples/clap_shell" PARENT_SCOPE) # and this one
set(plugin_clap_gui_test "${plugin_cargo}/${triple}/release/examples/clap_gui" PARENT_SCOPE) # and this
list(GET libs 0 lib)
if(NOT libs STREQUAL lib) # several macOS architectures: one universal library
    set(lib "${plugin_cargo}/liboscairn_plugin_clap.a")
    list(APPEND cmds COMMAND lipo -create ${libs} -output "${lib}")
endif()
add_custom_target(oscairn_plugin_rust_build ALL ${cmds} BYPRODUCTS "${lib}" "${plugin_core_test}" "${plugin_cargo}/${triple}/release/examples/clap_transport" "${plugin_cargo}/${triple}/release/examples/clap_shell"
    "${plugin_cargo}/${triple}/release/examples/clap_gui" "${plugin_cargo}/${triple}/release/examples/formats_transport"
    WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}/rust" COMMENT "cargo build the DAW plugin (${_sp_triples})" VERBATIM)
add_library(oscairn_plugin_rust STATIC IMPORTED GLOBAL)
set_target_properties(oscairn_plugin_rust PROPERTIES IMPORTED_LOCATION "${lib}")
if(APPLE) # the engine core's windows (core/CMakeLists.txt), and the editor's view and fonts (ui/)
    set_target_properties(oscairn_plugin_rust PROPERTIES INTERFACE_LINK_LIBRARIES "-framework AppKit;-framework Foundation;-framework CoreFoundation;-framework CoreGraphics;-framework CoreText;-lobjc")
endif()
if(OSCAIRN_LV2) # a static library does not carry what the LV2 host's crate links
    set_property(TARGET oscairn_plugin_rust APPEND PROPERTY INTERFACE_LINK_LIBRARIES PkgConfig::LILV)
endif()
add_dependencies(oscairn_plugin_rust oscairn_plugin_rust_build)

# A plugin heard only once its asset resolved, through the core's own store (hosts/engine/tests/asset_synth.cpp).
add_library(oscairn-plugin-core-asset-synth MODULE ../engine/tests/asset_synth.cpp)
target_link_libraries(oscairn-plugin-core-asset-synth PRIVATE oscairn_clap_headers)
set_target_properties(oscairn-plugin-core-asset-synth PROPERTIES PREFIX "" SUFFIX ".clap" CXX_VISIBILITY_PRESET hidden VISIBILITY_INLINES_HIDDEN ON)
# A plugin whose editor notes work, for what is learned from one (#298).
add_library(oscairn-plugin-core-edited-synth MODULE tests/edited_synth.cpp)
target_link_libraries(oscairn-plugin-core-edited-synth PRIVATE oscairn_clap_headers)
set_target_properties(oscairn-plugin-core-edited-synth PROPERTIES PREFIX "" SUFFIX ".clap" CXX_VISIBILITY_PRESET hidden VISIBILITY_INLINES_HIDDEN ON)
# A sampler as far as loading goes, for the samples instances share and those that are missing (#303, #300).
add_library(oscairn-plugin-core-sampling-synth MODULE tests/sampling_synth.cpp)
target_link_libraries(oscairn-plugin-core-sampling-synth PRIVATE oscairn_clap_headers)
set_target_properties(oscairn-plugin-core-sampling-synth PROPERTIES PREFIX "" SUFFIX ".clap" CXX_VISIBILITY_PRESET hidden VISIBILITY_INLINES_HIDDEN ON)
set(run "${plugin_core_test}" $<TARGET_FILE:oscairn_basic_synth> $<TARGET_FILE:oscairn-test-delay> $<TARGET_FILE:oscairn-plugin-core-asset-synth>
    $<TARGET_FILE:oscairn_step_sequencer> $<TARGET_FILE:oscairn_transpose> $<TARGET_FILE:oscairn-plugin-core-edited-synth>
    $<TARGET_FILE:oscairn-voice-fixture> $<TARGET_FILE:oscairn-plugin-core-sampling-synth>)
add_test(NAME plugin-core-rust COMMAND ${run})
add_test(NAME plugin-core-workers-rust COMMAND ${run} $<TARGET_FILE:oscairn-plugin-worker>)
set_tests_properties(plugin-core-rust plugin-core-workers-rust PROPERTIES TIMEOUT 120)
set_tests_properties(plugin-core-workers-rust PROPERTIES ENVIRONMENT "OSCAIRN_PLUGIN_SCAN=$<TARGET_FILE:oscairn-plugin-scan>;OSCAIRN_WORKER_BUDGET_US=50000")
