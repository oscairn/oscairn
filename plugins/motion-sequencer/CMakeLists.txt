# The motion sequencer (#564): the first of these plugins that is Rust alone, so built for every target the build has, the
# device's too: with cargo, for samplepack's triples and CPU flags, linked by this build's C compiler when cross-compiling.
# Beside the others, where the app and the tests find them. Its crates are in this repository, so cargo runs offline.
set(motion_dir "${CMAKE_BINARY_DIR}/motion-sequencer-cargo")
set(motion_flags ${SAMPLEPACK_RUSTFLAGS})
if(CMAKE_CROSSCOMPILING)
    list(APPEND motion_flags "-Clinker=${CMAKE_C_COMPILER}")
endif()
if(OSCAIRN_RUST_SANITIZER) # core/CMakeLists.txt: without frame pointers a leak's stack ends in the plugin on x86-64, short of the calls core/lsan.supp names
    list(APPEND motion_flags -Cforce-frame-pointers=yes)
endif()
string(ASCII 31 motion_us) # CARGO_ENCODED_RUSTFLAGS separates flags with 0x1f, so paths may hold spaces
list(JOIN motion_flags "${motion_us}" motion_flags)
set(motion_cargo ${CMAKE_COMMAND} -E env RUSTUP_AUTO_INSTALL=0 RUSTUP_TOOLCHAIN=${OSCAIRN_RUST_VERSION} "CARGO_ENCODED_RUSTFLAGS=${motion_flags}"
    ${SAMPLEPACK_CARGO})
set(motion_cmds)
set(motion_libs)
foreach(triple IN LISTS _sp_triples)
    list(APPEND motion_cmds COMMAND ${motion_cargo} build --release --locked --offline --target ${triple} --target-dir "${motion_dir}")
    list(APPEND motion_libs "${motion_dir}/${triple}/release/${CMAKE_SHARED_LIBRARY_PREFIX}oscairn_motion_sequencer${CMAKE_SHARED_LIBRARY_SUFFIX}")
endforeach()
set(motion_clap "${CMAKE_BINARY_DIR}/plugins/oscairn-motion-sequencer.clap")
list(LENGTH motion_libs motion_architectures)
if(motion_architectures GREATER 1) # several macOS architectures: one universal plugin
    list(APPEND motion_cmds COMMAND lipo -create ${motion_libs} -output "${motion_clap}")
else()
    list(APPEND motion_cmds COMMAND ${CMAKE_COMMAND} -E copy_if_different ${motion_libs} "${motion_clap}")
endif()
add_custom_target(oscairn_motion_sequencer_build ALL ${motion_cmds} BYPRODUCTS "${motion_clap}"
    WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}" COMMENT "cargo build the motion sequencer (${_sp_triples})" VERBATIM)
add_library(oscairn_motion_sequencer MODULE IMPORTED GLOBAL)
set_target_properties(oscairn_motion_sequencer PROPERTIES IMPORTED_LOCATION "${motion_clap}")
add_dependencies(oscairn_motion_sequencer oscairn_motion_sequencer_build)
install(PROGRAMS "${motion_clap}" DESTINATION lib/clap)

if(NOT CMAKE_CROSSCOMPILING)
    list(GET _sp_triples 0 motion_triple)
    add_test(NAME motion-sequencer-cargo COMMAND ${motion_cargo} test --release --locked --offline --target ${motion_triple} --target-dir "${motion_dir}"
        WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}")
    set_tests_properties(motion-sequencer-cargo PROPERTIES TIMEOUT 300)
endif()
