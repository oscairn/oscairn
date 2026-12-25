# First-party CLAP plugins. Each builds as a loadable .clap module.
function(oscairn_add_plugin target output source)
    add_library(${target} MODULE ${source})
    target_link_libraries(${target} PRIVATE oscairn_clap_headers)
    target_compile_options(${target} PRIVATE "$<IF:$<CXX_COMPILER_ID:MSVC>,/W4,-Wall;-Wextra>")
    set_target_properties(${target} PROPERTIES
        PREFIX ""
        SUFFIX ".clap"
        OUTPUT_NAME ${output}
        CXX_VISIBILITY_PRESET hidden
        VISIBILITY_INLINES_HIDDEN ON)
    # lib/clap is where CLAP hosts look on Linux (/usr/lib/clap).
    install(TARGETS ${target} LIBRARY DESTINATION lib/clap)
endfunction()

# The step sequencer is Rust (step-sequencer/rust, #441), on every system: a cdylib built by cargo for this build's targets with
# the engine core's flags, as hosts/CMakeLists.txt's programs are. It has no crates.io crates.
set(step_sequencer_env ${OSCAIRN_CORE_CARGO_ENV})
if(CMAKE_CROSSCOMPILING)
    string(ASCII 31 us) # CARGO_ENCODED_RUSTFLAGS separates flags with 0x1f
    list(TRANSFORM step_sequencer_env APPEND "${us}-Clinker=${CMAKE_C_COMPILER}" REGEX "^CARGO_ENCODED_RUSTFLAGS=")
endif()
set(step_sequencer_file "${CMAKE_CURRENT_BINARY_DIR}/oscairn-step-sequencer.clap")
set(step_sequencer_built "")
set(step_sequencer_commands "")
foreach(triple IN LISTS _sp_triples)
    list(APPEND step_sequencer_commands COMMAND ${CMAKE_COMMAND} -E env ${step_sequencer_env} ${SAMPLEPACK_CARGO} build --release --locked --offline
        --target ${triple} --target-dir "${CMAKE_BINARY_DIR}/step-sequencer-cargo")
    list(APPEND step_sequencer_built
        "${CMAKE_BINARY_DIR}/step-sequencer-cargo/${triple}/release/${CMAKE_SHARED_LIBRARY_PREFIX}oscairn_step_sequencer${CMAKE_SHARED_LIBRARY_SUFFIX}")
endforeach()
list(LENGTH step_sequencer_built architectures)
if(architectures GREATER 1) # several macOS architectures: one universal plugin
    list(APPEND step_sequencer_commands COMMAND lipo -create ${step_sequencer_built} -output "${step_sequencer_file}")
else()
    list(APPEND step_sequencer_commands COMMAND ${CMAKE_COMMAND} -E copy_if_different ${step_sequencer_built} "${step_sequencer_file}")
endif()
if(NOT CMAKE_CROSSCOMPILING AND NOT CMAKE_CXX_FLAGS MATCHES "-fsanitize")
    # Its tests, compiled with the build so that ctest only runs them.
    list(GET _sp_triples 0 triple)
    set(step_sequencer_test ${CMAKE_COMMAND} -E env ${step_sequencer_env} ${SAMPLEPACK_CARGO} test --release --locked --offline
        --target ${triple} --target-dir "${CMAKE_BINARY_DIR}/step-sequencer-cargo")
    list(APPEND step_sequencer_commands COMMAND ${step_sequencer_test} --no-run)
    add_test(NAME step-sequencer-cargo COMMAND ${step_sequencer_test} WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}/step-sequencer/rust")
    set_tests_properties(step-sequencer-cargo PROPERTIES TIMEOUT 300)
endif()
add_custom_target(oscairn_step_sequencer_build ALL ${step_sequencer_commands} BYPRODUCTS "${step_sequencer_file}"
    WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}/step-sequencer/rust" COMMENT "cargo build the step sequencer (${_sp_triples})" VERBATIM)
add_library(oscairn_step_sequencer MODULE IMPORTED GLOBAL)
set_target_properties(oscairn_step_sequencer PROPERTIES IMPORTED_LOCATION "${step_sequencer_file}")
add_dependencies(oscairn_step_sequencer oscairn_step_sequencer_build)
install(PROGRAMS "${step_sequencer_file}" DESTINATION lib/clap)
oscairn_add_plugin(oscairn_basic_synth oscairn-basic-synth basic-synth/basic_synth.cpp)
# Its layout file goes in Layouts/<its CLAP id>/ beside the build (docs/layout-file.md), so the plugins sharing the folder
# do not read it, and is installed the same way.
add_custom_command(TARGET oscairn_basic_synth POST_BUILD COMMAND ${CMAKE_COMMAND} -E copy_directory "${CMAKE_CURRENT_SOURCE_DIR}/basic-synth/Layouts" "$<TARGET_FILE_DIR:oscairn_basic_synth>/Layouts")
install(DIRECTORY basic-synth/Layouts DESTINATION lib/clap)
# A modulator with no sound: sends on a param-target lane (RFC 0002) to parameters and controls.
oscairn_add_plugin(oscairn_lfo oscairn-lfo lfo/lfo.cpp)
# Keep the LFO's arithmetic unfused like Rust's default, so the Rust differential compares exact bits
# on clang and GCC alike (lfo.cpp has multiply-adds in wave/blep).
target_compile_options(oscairn_lfo PRIVATE $<$<NOT:$<CXX_COMPILER_ID:MSVC>>:-ffp-contract=off>)
# One lane of a motion sequence (#564), in Rust alone.
add_subdirectory(motion-sequencer)
# How loud the sound through it is, as a control source (#16), in Rust alone.
add_subdirectory(envelope-follower)
# Split and Join, the nodes at either end of a part's left/right, mid/side and band lanes.
oscairn_add_plugin(oscairn_splitters oscairn-splitters splitters/splitters.cpp)
# GCC 13.3 miscompiles lround inside a conditional array's subscript at -O2.
# Build the production source at that level for the focused Join text test.
add_library(oscairn_splitters_o2 MODULE splitters/splitters.cpp)
target_link_libraries(oscairn_splitters_o2 PRIVATE oscairn_clap_headers)
target_compile_options(oscairn_splitters_o2 PRIVATE "$<IF:$<CXX_COMPILER_ID:MSVC>,/O2,-O2>")
set_target_properties(oscairn_splitters_o2 PROPERTIES
    PREFIX "" SUFFIX ".clap" OUTPUT_NAME "oscairn-splitters-o2"
    CXX_VISIBILITY_PRESET hidden VISIBILITY_INLINES_HIDDEN ON
    LIBRARY_OUTPUT_DIRECTORY "${CMAKE_CURRENT_BINARY_DIR}/gcc-round-test"
    RUNTIME_OUTPUT_DIRECTORY "${CMAKE_CURRENT_BINARY_DIR}/gcc-round-test")
add_executable(oscairn-splitters-value-text-test splitters/value_text_test.cpp)
target_link_libraries(oscairn-splitters-value-text-test PRIVATE oscairn_clap_headers ${CMAKE_DL_LIBS})
target_compile_options(oscairn-splitters-value-text-test PRIVATE "$<IF:$<CXX_COMPILER_ID:MSVC>,/W4,-Wall;-Wextra>")
add_dependencies(oscairn-splitters-value-text-test oscairn_splitters_o2)
add_test(NAME splitters-value-text COMMAND oscairn-splitters-value-text-test $<TARGET_FILE:oscairn_splitters_o2>)

oscairn_add_plugin(oscairn_transpose oscairn-transpose midi-effects/midi_effect.cpp)
oscairn_add_plugin(oscairn_midi_delay oscairn-midi-delay midi-effects/midi_effect.cpp)
target_compile_definitions(oscairn_midi_delay PRIVATE OSCAIRN_MIDI_DELAY=1)

# The Rust port of midi-effects (plugins/midi-effects/rust, #452), beside the C++ plugins until the cutover: both
# modes are built with cargo and the differential test compares every output against the C++ CLAP modules.
if(OSCAIRN_POSIX_HOST AND NOT CMAKE_CROSSCOMPILING)
    set(midi_effects_rust_dir "${CMAKE_CURRENT_SOURCE_DIR}/midi-effects/rust")
    set(midi_effects_rust_target "${CMAKE_BINARY_DIR}/midi-effects-rust-cargo")
    set(midi_effects_rust_env ${CMAKE_COMMAND} -E env RUSTUP_TOOLCHAIN=${OSCAIRN_RUST_VERSION})
    set(midi_effects_rust_dir_out "${CMAKE_CURRENT_BINARY_DIR}/midi-effects-rust")
    set(midi_effects_rust_transpose "${midi_effects_rust_dir_out}/oscairn-transpose-rust.clap")
    set(midi_effects_rust_delay "${midi_effects_rust_dir_out}/oscairn-midi-delay-rust.clap")
    set(midi_effects_rust_lib "${CMAKE_SHARED_LIBRARY_PREFIX}oscairn_midi_effects${CMAKE_SHARED_LIBRARY_SUFFIX}")
    set(midi_effects_rust_sources
        "${midi_effects_rust_dir}/Cargo.toml"
        "${midi_effects_rust_dir}/Cargo.lock"
        "${midi_effects_rust_dir}/rust-toolchain.toml"
        "${midi_effects_rust_dir}/src/lib.rs"
        "${CMAKE_CURRENT_SOURCE_DIR}/../sdk/rust/oscairn-plugin/Cargo.toml"
        "${CMAKE_CURRENT_SOURCE_DIR}/../sdk/rust/oscairn-plugin/src/lib.rs"
        "${CMAKE_CURRENT_SOURCE_DIR}/../sdk/rust/oscairn-plugin/src/ffi.rs"
        "${CMAKE_CURRENT_SOURCE_DIR}/../sdk/rust/oscairn-plugin/src/contexts.rs"
        "${CMAKE_CURRENT_SOURCE_DIR}/../sdk/rust/oscairn-plugin/src/presets.rs"
        "${CMAKE_CURRENT_SOURCE_DIR}/../sdk/rust/oscairn-plugin/src/voices.rs"
        "${CMAKE_CURRENT_SOURCE_DIR}/../sdk/rust/oscairn-plugin/src/state.rs"
        "${CMAKE_CURRENT_SOURCE_DIR}/../sdk/rust/oscairn-plugin/src/testing.rs")
    add_custom_command(
        OUTPUT "${midi_effects_rust_transpose}" "${midi_effects_rust_delay}"
        COMMAND ${midi_effects_rust_env} ${SAMPLEPACK_CARGO} build --release --locked --offline --target-dir "${midi_effects_rust_target}/transpose"
        COMMAND ${CMAKE_COMMAND} -E make_directory "${midi_effects_rust_dir_out}"
        COMMAND ${CMAKE_COMMAND} -E copy "${midi_effects_rust_target}/transpose/release/${midi_effects_rust_lib}" "${midi_effects_rust_transpose}"
        COMMAND ${midi_effects_rust_env} ${SAMPLEPACK_CARGO} build --release --locked --offline --features delay --target-dir "${midi_effects_rust_target}/delay"
        COMMAND ${CMAKE_COMMAND} -E copy "${midi_effects_rust_target}/delay/release/${midi_effects_rust_lib}" "${midi_effects_rust_delay}"
        DEPENDS ${midi_effects_rust_sources}
        WORKING_DIRECTORY "${midi_effects_rust_dir}" COMMENT "cargo build the Rust midi-effects plugins" VERBATIM)
    add_custom_target(oscairn_midi_effects_rust ALL DEPENDS "${midi_effects_rust_transpose}" "${midi_effects_rust_delay}")
    add_test(NAME rust-midi-effects-cargo COMMAND ${midi_effects_rust_env} ${SAMPLEPACK_CARGO} test --release --locked --offline
        --target-dir "${midi_effects_rust_target}/test" WORKING_DIRECTORY "${midi_effects_rust_dir}")
    add_test(NAME rust-midi-effects-cargo-delay COMMAND ${midi_effects_rust_env} ${SAMPLEPACK_CARGO} test --release --locked --offline
        --features delay --target-dir "${midi_effects_rust_target}/test-delay" WORKING_DIRECTORY "${midi_effects_rust_dir}")
    set_tests_properties(rust-midi-effects-cargo rust-midi-effects-cargo-delay PROPERTIES TIMEOUT 300)
    add_executable(oscairn-midi-effects-differential midi-effects/rust/tests/differential.cpp)
    target_link_libraries(oscairn-midi-effects-differential PRIVATE oscairn_clap_headers ${CMAKE_DL_LIBS})
    target_compile_options(oscairn-midi-effects-differential PRIVATE "$<IF:$<CXX_COMPILER_ID:MSVC>,/W4,-Wall;-Wextra>")
    add_dependencies(oscairn-midi-effects-differential oscairn_transpose oscairn_midi_delay oscairn_midi_effects_rust)
    add_test(NAME rust-midi-effects-differential COMMAND oscairn-midi-effects-differential
        $<TARGET_FILE:oscairn_transpose> $<TARGET_FILE:oscairn_midi_delay> "${midi_effects_rust_transpose}" "${midi_effects_rust_delay}")
    set_tests_properties(rust-midi-effects-differential PROPERTIES TIMEOUT 300)
endif()

# The sampler the host's tests use (a stand-in for org.oscairn.sampler, which has its own repository): a sound's SFZ-shaped
# patch names a WAV resolved through the asset store, held in memory and played by a note. Beside the other plugins so the
# app's plugin list finds it; not installed.
add_library(oscairn-test-sampler MODULE ../core/engine/tests/test_sampler.cpp)
target_link_libraries(oscairn-test-sampler PRIVATE oscairn_clap_headers)
set_target_properties(oscairn-test-sampler PROPERTIES PREFIX "" SUFFIX ".clap" CXX_VISIBILITY_PRESET hidden VISIBILITY_INLINES_HIDDEN ON)

# The effect the host's tests use, with native effect contexts, a tail and a state: a stand-in for org.oscairn.delay, which
# ships from oscairn/effects. It keeps the 0.1.0 ID and state the recorded transcripts hold; not installed.
add_library(oscairn-test-delay MODULE ../core/engine/tests/test_delay.cpp)
target_link_libraries(oscairn-test-delay PRIVATE oscairn_clap_headers)
set_target_properties(oscairn-test-delay PROPERTIES PREFIX "" SUFFIX ".clap" CXX_VISIBILITY_PRESET hidden VISIBILITY_INLINES_HIDDEN ON)

# The Rust port of Split and Join (issue #452): built with cargo as its own crate, and proven equal to the C++ build
# through the CLAP C API by a differential over scripted and hostile inputs. For this computer only.
if(OSCAIRN_POSIX_HOST AND NOT CMAKE_CROSSCOMPILING)
    set(splitters_rust_dir "${CMAKE_CURRENT_SOURCE_DIR}/splitters/rust")
    set(splitters_rust_target "${CMAKE_BINARY_DIR}/splitters-rust-cargo")
    set(splitters_rust_env ${CMAKE_COMMAND} -E env RUSTUP_TOOLCHAIN=${OSCAIRN_RUST_VERSION})
    set(splitters_rust_built "${splitters_rust_target}/release/${CMAKE_SHARED_LIBRARY_PREFIX}oscairn_splitters${CMAKE_SHARED_LIBRARY_SUFFIX}")
    set(splitters_rust_bundle "${CMAKE_CURRENT_BINARY_DIR}/rust-splitters/oscairn-splitters-rust.clap")
    add_custom_command(
        OUTPUT "${splitters_rust_bundle}"
        COMMAND ${splitters_rust_env} ${SAMPLEPACK_CARGO} build --release --locked --offline --target-dir "${splitters_rust_target}"
        COMMAND ${CMAKE_COMMAND} -E make_directory "${CMAKE_CURRENT_BINARY_DIR}/rust-splitters"
        COMMAND ${CMAKE_COMMAND} -E copy "${splitters_rust_built}" "${splitters_rust_bundle}"
        DEPENDS "${splitters_rust_dir}/Cargo.toml" "${splitters_rust_dir}/Cargo.lock" "${splitters_rust_dir}/rust-toolchain.toml"
                "${splitters_rust_dir}/src/lib.rs" "${splitters_rust_dir}/tests/splitters.rs"
                "${PROJECT_SOURCE_DIR}/sdk/rust/oscairn-plugin/Cargo.toml" "${PROJECT_SOURCE_DIR}/sdk/rust/oscairn-plugin/src/lib.rs"
                "${PROJECT_SOURCE_DIR}/sdk/rust/oscairn-plugin/src/ffi.rs" "${PROJECT_SOURCE_DIR}/sdk/rust/oscairn-plugin/src/state.rs"
                "${PROJECT_SOURCE_DIR}/sdk/rust/oscairn-plugin/src/testing.rs" "${PROJECT_SOURCE_DIR}/sdk/rust/oscairn-plugin/src/contexts.rs"
                "${PROJECT_SOURCE_DIR}/sdk/rust/oscairn-plugin/src/presets.rs" "${PROJECT_SOURCE_DIR}/sdk/rust/oscairn-plugin/src/voices.rs"
        WORKING_DIRECTORY "${splitters_rust_dir}"
        COMMENT "cargo build the Rust Split and Join" VERBATIM)
    add_custom_target(oscairn_rust_splitters ALL DEPENDS "${splitters_rust_bundle}")

    add_executable(oscairn-splitters-rust-differential splitters/rust/tests/differential.cpp)
    target_include_directories(oscairn-splitters-rust-differential PRIVATE
        "${PROJECT_SOURCE_DIR}/core/clap-host/third_party/clap/include"
        "${PROJECT_SOURCE_DIR}/core/clap-host/tests") # AllocationGuard.h
    target_link_libraries(oscairn-splitters-rust-differential PRIVATE ${CMAKE_DL_LIBS})
    target_compile_options(oscairn-splitters-rust-differential PRIVATE "$<IF:$<CXX_COMPILER_ID:MSVC>,/W4,-Wall;-Wextra>")
    add_dependencies(oscairn-splitters-rust-differential oscairn_splitters oscairn_rust_splitters)
    add_test(NAME splitters-rust-differential COMMAND oscairn-splitters-rust-differential $<TARGET_FILE:oscairn_splitters> "${splitters_rust_bundle}")
    set_tests_properties(splitters-rust-differential PROPERTIES TIMEOUT 300)
    add_test(NAME splitters-rust-cargo COMMAND ${splitters_rust_env} ${SAMPLEPACK_CARGO} test --release --locked --offline --target-dir "${splitters_rust_target}"
        WORKING_DIRECTORY "${splitters_rust_dir}")
    set_tests_properties(splitters-rust-cargo PROPERTIES TIMEOUT 300)
endif()

# The Rust LFO (issue #452) and its differential against the C++ build, for the build computer only.
if(OSCAIRN_POSIX_HOST AND NOT CMAKE_CROSSCOMPILING)
    add_subdirectory(lfo/rust)
endif()

# The Rust port of Basic Synth (plugins/basic-synth/rust), built beside the C++ plugin without replacing it, and
# compared to it sample by sample and state by state. Only where a POSIX host can dlopen both.
if(OSCAIRN_POSIX_HOST AND NOT CMAKE_CROSSCOMPILING)
    set(basic_synth_rust_dir "${CMAKE_CURRENT_SOURCE_DIR}/basic-synth/rust")
    set(basic_synth_rust_target "${CMAKE_BINARY_DIR}/basic-synth-rust")
    set(basic_synth_rust_built "${basic_synth_rust_target}/release/${CMAKE_SHARED_LIBRARY_PREFIX}oscairn_basic_synth${CMAKE_SHARED_LIBRARY_SUFFIX}")
    add_custom_command(
        OUTPUT "${basic_synth_rust_built}"
        COMMAND ${CMAKE_COMMAND} -E env RUSTUP_TOOLCHAIN=${OSCAIRN_RUST_VERSION} ${SAMPLEPACK_CARGO}
            build --release --locked --offline --target-dir "${basic_synth_rust_target}"
        WORKING_DIRECTORY "${basic_synth_rust_dir}"
        DEPENDS
            "${basic_synth_rust_dir}/Cargo.toml"
            "${basic_synth_rust_dir}/Cargo.lock"
            "${basic_synth_rust_dir}/rust-toolchain.toml"
            "${basic_synth_rust_dir}/src/lib.rs"
            "${CMAKE_SOURCE_DIR}/sdk/rust/oscairn-plugin/Cargo.toml"
            "${CMAKE_SOURCE_DIR}/sdk/rust/oscairn-plugin/src/lib.rs"
            "${CMAKE_SOURCE_DIR}/sdk/rust/oscairn-plugin/src/ffi.rs"
            "${CMAKE_SOURCE_DIR}/sdk/rust/oscairn-plugin/src/contexts.rs"
            "${CMAKE_SOURCE_DIR}/sdk/rust/oscairn-plugin/src/presets.rs"
            "${CMAKE_SOURCE_DIR}/sdk/rust/oscairn-plugin/src/voices.rs"
            "${CMAKE_SOURCE_DIR}/sdk/rust/oscairn-plugin/src/state.rs"
            "${CMAKE_SOURCE_DIR}/sdk/rust/oscairn-plugin/src/testing.rs"
            "${CMAKE_SOURCE_DIR}/core/clap-host/rust/vendor/oscairn-clap-sys/src/bindings.rs"
        COMMENT "cargo build the Rust Basic Synth"
        VERBATIM)
    add_custom_target(oscairn_rust_basic_synth ALL DEPENDS "${basic_synth_rust_built}")
    add_executable(oscairn-basic-synth-rust-differential basic-synth/rust/tests/differential.cpp)
    target_include_directories(oscairn-basic-synth-rust-differential PRIVATE
        "${CMAKE_SOURCE_DIR}/core/clap-ext/include"
        "${CMAKE_SOURCE_DIR}/core/clap-host/third_party/clap/include"
        "${CMAKE_SOURCE_DIR}/core/clap-host/tests")
    target_link_libraries(oscairn-basic-synth-rust-differential PRIVATE ${CMAKE_DL_LIBS})
    add_dependencies(oscairn-basic-synth-rust-differential oscairn_basic_synth oscairn_rust_basic_synth)
    add_test(NAME basic-synth-rust-differential
        COMMAND oscairn-basic-synth-rust-differential $<TARGET_FILE:oscairn_basic_synth> "${basic_synth_rust_built}")
    set_tests_properties(basic-synth-rust-differential PROPERTIES TIMEOUT 300)
    add_test(NAME basic-synth-rust-cargo
        COMMAND ${CMAKE_COMMAND} -E env RUSTUP_TOOLCHAIN=${OSCAIRN_RUST_VERSION} ${SAMPLEPACK_CARGO}
            test --release --locked --offline --target-dir "${basic_synth_rust_target}"
        WORKING_DIRECTORY "${basic_synth_rust_dir}")
    set_tests_properties(basic-synth-rust-cargo PROPERTIES TIMEOUT 300)
endif()
