# First-party CLAP plugins. Each builds as a loadable .clap module.

# Shared cargo environment for the built-in plugins ported from C++ (#452), following the pattern
# the motion sequencer (motion-sequencer/CMakeLists.txt) and envelope follower established.
set(builtin_flags ${SAMPLEPACK_RUSTFLAGS})
if(CMAKE_CROSSCOMPILING)
    list(APPEND builtin_flags "-Clinker=${CMAKE_C_COMPILER}")
endif()
if(OSCAIRN_RUST_SANITIZER)
    list(APPEND builtin_flags -Cforce-frame-pointers=yes)
endif()
if(MSVC)
    list(APPEND builtin_flags "-Clink-arg=legacy_stdio_definitions.lib")
endif()
string(ASCII 31 builtin_us)
list(JOIN builtin_flags "${builtin_us}" builtin_flags)
set(builtin_cargo ${CMAKE_COMMAND} -E env RUSTUP_AUTO_INSTALL=0 RUSTUP_TOOLCHAIN=${OSCAIRN_RUST_VERSION} "CARGO_ENCODED_RUSTFLAGS=${builtin_flags}"
    ${SAMPLEPACK_CARGO})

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

# The Basic Synth: a small polyphonic instrument for tests and demos, in Rust (basic-synth/rust, #452).
set(basic_synth_dir "${CMAKE_BINARY_DIR}/basic-synth-cargo")
set(basic_synth_cmds)
set(basic_synth_libs)
foreach(triple IN LISTS _sp_triples)
    list(APPEND basic_synth_cmds COMMAND ${builtin_cargo} build --release --locked --offline
        --target ${triple} --target-dir "${basic_synth_dir}")
    list(APPEND basic_synth_libs "${basic_synth_dir}/${triple}/release/${CMAKE_SHARED_LIBRARY_PREFIX}oscairn_basic_synth${CMAKE_SHARED_LIBRARY_SUFFIX}")
endforeach()
set(basic_synth_clap "${CMAKE_CURRENT_BINARY_DIR}/oscairn-basic-synth.clap")
list(LENGTH basic_synth_libs basic_synth_architectures)
if(basic_synth_architectures GREATER 1)
    list(APPEND basic_synth_cmds COMMAND lipo -create ${basic_synth_libs} -output "${basic_synth_clap}")
else()
    list(APPEND basic_synth_cmds COMMAND ${CMAKE_COMMAND} -E copy_if_different ${basic_synth_libs} "${basic_synth_clap}")
endif()
# Its layout file goes in Layouts/<its CLAP id>/ beside the build (docs/layout-file.md).
list(APPEND basic_synth_cmds COMMAND ${CMAKE_COMMAND} -E copy_directory
    "${CMAKE_CURRENT_SOURCE_DIR}/basic-synth/Layouts" "${CMAKE_CURRENT_BINARY_DIR}/Layouts")
add_custom_target(oscairn_basic_synth_build ALL ${basic_synth_cmds} BYPRODUCTS "${basic_synth_clap}"
    WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}/basic-synth/rust" COMMENT "cargo build the basic synth (${_sp_triples})" VERBATIM)
add_library(oscairn_basic_synth MODULE IMPORTED GLOBAL)
set_target_properties(oscairn_basic_synth PROPERTIES IMPORTED_LOCATION "${basic_synth_clap}")
add_dependencies(oscairn_basic_synth oscairn_basic_synth_build)
install(PROGRAMS "${basic_synth_clap}" DESTINATION lib/clap)
install(DIRECTORY basic-synth/Layouts DESTINATION lib/clap)
if(NOT CMAKE_CROSSCOMPILING)
    list(GET _sp_triples 0 basic_synth_triple)
    add_test(NAME basic-synth-cargo COMMAND ${builtin_cargo} test --release --locked --offline
        --target ${basic_synth_triple} --target-dir "${basic_synth_dir}"
        WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}/basic-synth/rust")
    set_tests_properties(basic-synth-cargo PROPERTIES TIMEOUT 300)
endif()

# Modular, in Rust (modular/rust, #451): built and tested against the C++ it replaces, not installed, as the C++ was
# not (it moves to a repository of its own, #441).
set(modular_dir "${CMAKE_BINARY_DIR}/modular-cargo")
set(modular_cmds)
set(modular_libs)
foreach(triple IN LISTS _sp_triples)
    list(APPEND modular_cmds COMMAND ${builtin_cargo} build --release --locked --offline
        --target ${triple} --target-dir "${modular_dir}")
    list(APPEND modular_libs "${modular_dir}/${triple}/release/${CMAKE_SHARED_LIBRARY_PREFIX}oscairn_modular${CMAKE_SHARED_LIBRARY_SUFFIX}")
endforeach()
set(modular_clap "${CMAKE_CURRENT_BINARY_DIR}/oscairn-modular.clap")
list(LENGTH modular_libs modular_architectures)
if(modular_architectures GREATER 1)
    list(APPEND modular_cmds COMMAND lipo -create ${modular_libs} -output "${modular_clap}")
else()
    list(APPEND modular_cmds COMMAND ${CMAKE_COMMAND} -E copy_if_different ${modular_libs} "${modular_clap}")
endif()
add_custom_target(oscairn_modular_build ALL ${modular_cmds} BYPRODUCTS "${modular_clap}"
    WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}/modular/rust" COMMENT "cargo build Modular (${_sp_triples})" VERBATIM)
if(NOT CMAKE_CROSSCOMPILING)
    list(GET _sp_triples 0 modular_triple)
    add_test(NAME modular-cargo COMMAND ${builtin_cargo} test --release --locked --offline
        --target ${modular_triple} --target-dir "${modular_dir}"
        WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}/modular/rust")
    set_tests_properties(modular-cargo PROPERTIES TIMEOUT 300)
endif()

# The LFO: a modulator that sends on a param-target lane (RFC 0002), in Rust (lfo/rust, #452).
set(lfo_dir "${CMAKE_BINARY_DIR}/lfo-cargo")
set(lfo_cmds)
set(lfo_libs)
foreach(triple IN LISTS _sp_triples)
    list(APPEND lfo_cmds COMMAND ${builtin_cargo} build --release --locked --offline
        --target ${triple} --target-dir "${lfo_dir}")
    list(APPEND lfo_libs "${lfo_dir}/${triple}/release/${CMAKE_SHARED_LIBRARY_PREFIX}oscairn_lfo${CMAKE_SHARED_LIBRARY_SUFFIX}")
endforeach()
set(lfo_clap "${CMAKE_CURRENT_BINARY_DIR}/oscairn-lfo.clap")
list(LENGTH lfo_libs lfo_architectures)
if(lfo_architectures GREATER 1)
    list(APPEND lfo_cmds COMMAND lipo -create ${lfo_libs} -output "${lfo_clap}")
else()
    list(APPEND lfo_cmds COMMAND ${CMAKE_COMMAND} -E copy_if_different ${lfo_libs} "${lfo_clap}")
endif()
add_custom_target(oscairn_lfo_build ALL ${lfo_cmds} BYPRODUCTS "${lfo_clap}"
    WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}/lfo/rust" COMMENT "cargo build the LFO (${_sp_triples})" VERBATIM)
add_library(oscairn_lfo MODULE IMPORTED GLOBAL)
set_target_properties(oscairn_lfo PROPERTIES IMPORTED_LOCATION "${lfo_clap}")
add_dependencies(oscairn_lfo oscairn_lfo_build)
install(PROGRAMS "${lfo_clap}" DESTINATION lib/clap)
if(NOT CMAKE_CROSSCOMPILING)
    list(GET _sp_triples 0 lfo_triple)
    add_test(NAME lfo-cargo COMMAND ${builtin_cargo} test --release --locked --offline
        --target ${lfo_triple} --target-dir "${lfo_dir}"
        WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}/lfo/rust")
    set_tests_properties(lfo-cargo PROPERTIES TIMEOUT 300)
endif()

# One lane of a motion sequence (#564), in Rust alone.
add_subdirectory(motion-sequencer)
# How loud the sound through it is, as a control source (#16), in Rust alone.
add_subdirectory(envelope-follower)

# Split and Join: the nodes at either end of a part's left/right, mid/side and band lanes, in Rust (splitters/rust, #452).
set(splitters_dir "${CMAKE_BINARY_DIR}/splitters-cargo")
set(splitters_cmds)
set(splitters_libs)
foreach(triple IN LISTS _sp_triples)
    list(APPEND splitters_cmds COMMAND ${builtin_cargo} build --release --locked --offline
        --target ${triple} --target-dir "${splitters_dir}")
    list(APPEND splitters_libs "${splitters_dir}/${triple}/release/${CMAKE_SHARED_LIBRARY_PREFIX}oscairn_splitters${CMAKE_SHARED_LIBRARY_SUFFIX}")
endforeach()
set(splitters_clap "${CMAKE_CURRENT_BINARY_DIR}/oscairn-splitters.clap")
list(LENGTH splitters_libs splitters_architectures)
if(splitters_architectures GREATER 1)
    list(APPEND splitters_cmds COMMAND lipo -create ${splitters_libs} -output "${splitters_clap}")
else()
    list(APPEND splitters_cmds COMMAND ${CMAKE_COMMAND} -E copy_if_different ${splitters_libs} "${splitters_clap}")
endif()
add_custom_target(oscairn_splitters_build ALL ${splitters_cmds} BYPRODUCTS "${splitters_clap}"
    WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}/splitters/rust" COMMENT "cargo build Split and Join (${_sp_triples})" VERBATIM)
add_library(oscairn_splitters MODULE IMPORTED GLOBAL)
set_target_properties(oscairn_splitters PROPERTIES IMPORTED_LOCATION "${splitters_clap}")
add_dependencies(oscairn_splitters oscairn_splitters_build)
install(PROGRAMS "${splitters_clap}" DESTINATION lib/clap)
if(NOT CMAKE_CROSSCOMPILING)
    list(GET _sp_triples 0 splitters_triple)
    add_test(NAME splitters-cargo COMMAND ${builtin_cargo} test --release --locked --offline
        --target ${splitters_triple} --target-dir "${splitters_dir}"
        WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}/splitters/rust")
    set_tests_properties(splitters-cargo PROPERTIES TIMEOUT 300)
endif()

# Transpose and MIDI Delay: one crate (midi-effects/rust), two plugins built with different features (#452).
set(midi_effects_dir "${CMAKE_BINARY_DIR}/midi-effects-cargo")
# Transpose (default features).
set(transpose_cmds)
set(transpose_libs)
foreach(triple IN LISTS _sp_triples)
    list(APPEND transpose_cmds COMMAND ${builtin_cargo} build --release --locked --offline
        --target ${triple} --target-dir "${midi_effects_dir}/transpose")
    list(APPEND transpose_libs "${midi_effects_dir}/transpose/${triple}/release/${CMAKE_SHARED_LIBRARY_PREFIX}oscairn_midi_effects${CMAKE_SHARED_LIBRARY_SUFFIX}")
endforeach()
set(transpose_clap "${CMAKE_CURRENT_BINARY_DIR}/oscairn-transpose.clap")
list(LENGTH transpose_libs transpose_architectures)
if(transpose_architectures GREATER 1)
    list(APPEND transpose_cmds COMMAND lipo -create ${transpose_libs} -output "${transpose_clap}")
else()
    list(APPEND transpose_cmds COMMAND ${CMAKE_COMMAND} -E copy_if_different ${transpose_libs} "${transpose_clap}")
endif()
add_custom_target(oscairn_transpose_build ALL ${transpose_cmds} BYPRODUCTS "${transpose_clap}"
    WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}/midi-effects/rust" COMMENT "cargo build Transpose (${_sp_triples})" VERBATIM)
add_library(oscairn_transpose MODULE IMPORTED GLOBAL)
set_target_properties(oscairn_transpose PROPERTIES IMPORTED_LOCATION "${transpose_clap}")
add_dependencies(oscairn_transpose oscairn_transpose_build)
install(PROGRAMS "${transpose_clap}" DESTINATION lib/clap)
# MIDI Delay (delay feature).
set(delay_cmds)
set(delay_libs)
foreach(triple IN LISTS _sp_triples)
    list(APPEND delay_cmds COMMAND ${builtin_cargo} build --release --locked --offline
        --features delay --target ${triple} --target-dir "${midi_effects_dir}/delay")
    list(APPEND delay_libs "${midi_effects_dir}/delay/${triple}/release/${CMAKE_SHARED_LIBRARY_PREFIX}oscairn_midi_effects${CMAKE_SHARED_LIBRARY_SUFFIX}")
endforeach()
set(delay_clap "${CMAKE_CURRENT_BINARY_DIR}/oscairn-midi-delay.clap")
list(LENGTH delay_libs delay_architectures)
if(delay_architectures GREATER 1)
    list(APPEND delay_cmds COMMAND lipo -create ${delay_libs} -output "${delay_clap}")
else()
    list(APPEND delay_cmds COMMAND ${CMAKE_COMMAND} -E copy_if_different ${delay_libs} "${delay_clap}")
endif()
add_custom_target(oscairn_midi_delay_build ALL ${delay_cmds} BYPRODUCTS "${delay_clap}"
    WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}/midi-effects/rust" COMMENT "cargo build MIDI Delay (${_sp_triples})" VERBATIM)
add_library(oscairn_midi_delay MODULE IMPORTED GLOBAL)
set_target_properties(oscairn_midi_delay PROPERTIES IMPORTED_LOCATION "${delay_clap}")
add_dependencies(oscairn_midi_delay oscairn_midi_delay_build)
install(PROGRAMS "${delay_clap}" DESTINATION lib/clap)
if(NOT CMAKE_CROSSCOMPILING)
    list(GET _sp_triples 0 midi_effects_triple)
    add_test(NAME midi-effects-cargo COMMAND ${builtin_cargo} test --release --locked --offline
        --target ${midi_effects_triple} --target-dir "${midi_effects_dir}/test"
        WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}/midi-effects/rust")
    add_test(NAME midi-effects-delay-cargo COMMAND ${builtin_cargo} test --release --locked --offline
        --features delay --target ${midi_effects_triple} --target-dir "${midi_effects_dir}/test-delay"
        WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}/midi-effects/rust")
    set_tests_properties(midi-effects-cargo midi-effects-delay-cargo PROPERTIES TIMEOUT 300)
endif()

# The sampler the host's tests use (a stand-in for org.oscairn.sampler, which has its own repository): a sound's SFZ-shaped
# patch names a WAV resolved through the asset store, held in memory and played by a note. Beside the other plugins so the
# app's plugin list finds it; not installed.
add_library(oscairn-test-sampler MODULE ../core/engine/tests/test_sampler.cpp)
target_link_libraries(oscairn-test-sampler PRIVATE oscairn_clap_headers)
set_target_properties(oscairn-test-sampler PROPERTIES PREFIX "" SUFFIX ".clap" CXX_VISIBILITY_PRESET hidden VISIBILITY_INLINES_HIDDEN ON)

# The effect the host's tests use, with native effect contexts, a tail and a state: a stand-in for org.oscairn.delay, which
# ships from oscairn/effects. It keeps the 0.1.0 ID and state; not installed.
add_library(oscairn-test-delay MODULE ../core/engine/tests/test_delay.cpp)
target_link_libraries(oscairn-test-delay PRIVATE oscairn_clap_headers)
set_target_properties(oscairn-test-delay PROPERTIES PREFIX "" SUFFIX ".clap" CXX_VISIBILITY_PRESET hidden VISIBILITY_INLINES_HIDDEN ON)
