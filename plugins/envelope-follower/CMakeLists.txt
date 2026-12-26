# The envelope follower (#16): Rust alone, built for every target as the motion sequencer is (its CMakeLists.txt says how).
set(follower_dir "${CMAKE_BINARY_DIR}/envelope-follower-cargo")
set(follower_flags ${SAMPLEPACK_RUSTFLAGS})
if(CMAKE_CROSSCOMPILING)
    list(APPEND follower_flags "-Clinker=${CMAKE_C_COMPILER}")
endif()
if(OSCAIRN_RUST_SANITIZER) # frame pointers, so a leak's stack does not end in the plugin
    list(APPEND follower_flags -Cforce-frame-pointers=yes)
endif()
string(ASCII 31 follower_us) # CARGO_ENCODED_RUSTFLAGS separates flags with 0x1f, so paths may hold spaces
list(JOIN follower_flags "${follower_us}" follower_flags)
set(follower_cargo ${CMAKE_COMMAND} -E env RUSTUP_AUTO_INSTALL=0 RUSTUP_TOOLCHAIN=${OSCAIRN_RUST_VERSION} "CARGO_ENCODED_RUSTFLAGS=${follower_flags}"
    ${SAMPLEPACK_CARGO})
set(follower_cmds)
set(follower_libs)
foreach(triple IN LISTS _sp_triples)
    list(APPEND follower_cmds COMMAND ${follower_cargo} build --release --locked --offline --target ${triple} --target-dir "${follower_dir}")
    list(APPEND follower_libs "${follower_dir}/${triple}/release/${CMAKE_SHARED_LIBRARY_PREFIX}oscairn_envelope_follower${CMAKE_SHARED_LIBRARY_SUFFIX}")
endforeach()
set(follower_clap "${CMAKE_BINARY_DIR}/plugins/oscairn-envelope-follower.clap")
list(LENGTH follower_libs follower_architectures)
if(follower_architectures GREATER 1) # several macOS architectures: one universal plugin
    list(APPEND follower_cmds COMMAND lipo -create ${follower_libs} -output "${follower_clap}")
else()
    list(APPEND follower_cmds COMMAND ${CMAKE_COMMAND} -E copy_if_different ${follower_libs} "${follower_clap}")
endif()
add_custom_target(oscairn_envelope_follower_build ALL ${follower_cmds} BYPRODUCTS "${follower_clap}"
    WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}" COMMENT "cargo build the envelope follower (${_sp_triples})" VERBATIM)
add_library(oscairn_envelope_follower MODULE IMPORTED GLOBAL)
set_target_properties(oscairn_envelope_follower PROPERTIES IMPORTED_LOCATION "${follower_clap}")
add_dependencies(oscairn_envelope_follower oscairn_envelope_follower_build)
install(PROGRAMS "${follower_clap}" DESTINATION lib/clap)

if(NOT CMAKE_CROSSCOMPILING)
    list(GET _sp_triples 0 follower_triple)
    add_test(NAME envelope-follower-cargo COMMAND ${follower_cargo} test --release --locked --offline --target ${follower_triple} --target-dir "${follower_dir}"
        WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}")
    set_tests_properties(envelope-follower-cargo PROPERTIES TIMEOUT 300)
endif()
