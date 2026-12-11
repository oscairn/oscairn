# A native LV2 bundle with metadata, audio/control/atom ports and deliberately bad variants.
set(bundle "${CMAKE_CURRENT_BINARY_DIR}/test fixture.lv2")
file(MAKE_DIRECTORY "${bundle}")
configure_file(manifest.ttl.in "${bundle}/manifest.ttl" @ONLY)
configure_file(fixture.ttl "${bundle}/fixture.ttl" COPYONLY)
file(WRITE "${bundle}/state-file.txt" "1.75\n") # the file preset's state file
add_library(oscairn-lv2-fixture MODULE fixture.cpp)
target_link_libraries(oscairn-lv2-fixture PRIVATE PkgConfig::LILV)
set_target_properties(oscairn-lv2-fixture PROPERTIES PREFIX "" OUTPUT_NAME fixture LIBRARY_OUTPUT_DIRECTORY "${bundle}")
add_executable(oscairn-lv2-test host.cpp)
target_include_directories(oscairn-lv2-test PRIVATE ../../clap-host/tests)
target_link_libraries(oscairn-lv2-test PRIVATE oscairn_control_json PkgConfig::LILV)
target_compile_options(oscairn-lv2-test PRIVATE -Wall -Wextra)
add_dependencies(oscairn-lv2-test oscairn-lv2-fixture oscairn_step_sequencer oscairn_basic_synth)
add_test(NAME lv2-host COMMAND oscairn-lv2-test "${bundle}" $<TARGET_FILE:oscairn_step_sequencer> $<TARGET_FILE:oscairn_basic_synth>)
set_tests_properties(lv2-host PROPERTIES TIMEOUT 30)

# The C++ LV2 host through a fixed script, recorded (core/lv2-host/tests/vectors, one file per target): the proof a later
# Rust port must pass. --record writes the host's transcript; --replay runs the script again and compares (skipped, 77,
# where no file is committed). This job records the C++ host only.
add_executable(oscairn-lv2-host-test record.cpp)
target_include_directories(oscairn-lv2-host-test PRIVATE ../../clap-host/tests)
target_link_libraries(oscairn-lv2-host-test PRIVATE oscairn_plugin_host oscairn_engine PkgConfig::LILV)
target_compile_options(oscairn-lv2-host-test PRIVATE -Wall -Wextra)
add_dependencies(oscairn-lv2-host-test oscairn-lv2-fixture)
set(lv2_host_vectors "${CMAKE_CURRENT_SOURCE_DIR}/vectors/${CMAKE_SYSTEM_NAME}-${CMAKE_SYSTEM_PROCESSOR}.vectors")
add_test(NAME lv2-host-replay COMMAND oscairn-lv2-host-test --replay "${lv2_host_vectors}" "${bundle}")
set_tests_properties(lv2-host-replay PROPERTIES TIMEOUT 30 SKIP_RETURN_CODE 77)
add_custom_target(lv2-host-vectors COMMAND oscairn-lv2-host-test --record "${lv2_host_vectors}" "${bundle}"
    DEPENDS oscairn-lv2-host-test VERBATIM)

# The URID map's and the Patch's Rust ports (issue #23): their maps and queues, run against the C++
# classes (../Urids.h, ../Patch.h, through tests/urid_oracle.cpp and tests/patch_oracle.cpp, which the
# tests build themselves with lilv's include directories, where <lv2/urid/urid.h> is, and lilv's
# library directory) and the recorded urid items. Nothing opens a device.
list(JOIN LILV_INCLUDE_DIRS "|" lv2_urids_include)
list(JOIN LILV_LINK_LIBRARIES "|" lv2_lilv_libs)
add_test(NAME lv2-host-urids-rust COMMAND ${CMAKE_COMMAND} -E env RUSTUP_AUTO_INSTALL=0 "OSCAIRN_LV2_INCLUDE=${lv2_urids_include}" "OSCAIRN_LV2_LIB=${LILV_LIBRARY_DIRS}" "OSCAIRN_LV2_LIBS=${lv2_lilv_libs}" ${SAMPLEPACK_CARGO} test --offline
    --target-dir "${CMAKE_CURRENT_BINARY_DIR}/lv2-urids-rust-target" WORKING_DIRECTORY ${CMAKE_CURRENT_SOURCE_DIR}/../rust)
set_tests_properties(lv2-host-urids-rust PROPERTIES TIMEOUT 300)

add_executable(oscairn-lv2-worker-test worker.cpp)
target_include_directories(oscairn-lv2-worker-test PRIVATE ../../clap-host/tests)
target_link_libraries(oscairn-lv2-worker-test PRIVATE oscairn_plugin_host PkgConfig::LILV)
target_compile_options(oscairn-lv2-worker-test PRIVATE -Wall -Wextra)
add_test(NAME lv2-worker COMMAND oscairn-lv2-worker-test)
set_tests_properties(lv2-worker PROPERTIES TIMEOUT 30)

add_executable(oscairn-lv2-state-contract-test state_contract.cpp)
target_include_directories(oscairn-lv2-state-contract-test PRIVATE ../../clap-host/tests)
target_link_libraries(oscairn-lv2-state-contract-test PRIVATE oscairn_plugin_host PkgConfig::LILV)
target_compile_options(oscairn-lv2-state-contract-test PRIVATE -Wall -Wextra)
add_dependencies(oscairn-lv2-state-contract-test oscairn-lv2-fixture)
add_test(NAME lv2-state-contract COMMAND oscairn-lv2-state-contract-test "${bundle}")
set_tests_properties(lv2-state-contract PROPERTIES TIMEOUT 30)

# Opt-in invocations against separately installed production bundles, never fixtures.
add_executable(oscairn-lv2-production-probe production/probe.cpp)
target_link_libraries(oscairn-lv2-production-probe PRIVATE oscairn_engine)
target_compile_options(oscairn-lv2-production-probe PRIVATE -Wall -Wextra)

add_executable(oscairn-lv2-sampler-state-test production/sampler_state.cpp)
target_link_libraries(oscairn-lv2-sampler-state-test PRIVATE oscairn_engine)
target_compile_options(oscairn-lv2-sampler-state-test PRIVATE -Wall -Wextra)

if(OSCAIRN_LV2_SOURCE_DIR)
    pkg_check_modules(SNDFILE REQUIRED IMPORTED_TARGET sndfile)
    pkg_check_modules(SAMPLERATE REQUIRED IMPORTED_TARGET samplerate)
    add_library(oscairn-upstream-sampler MODULE "${OSCAIRN_LV2_SOURCE_DIR}/plugins/eg-sampler.lv2/sampler.c")
    set(sampler_bundle "${CMAKE_CURRENT_BINARY_DIR}/upstream sampler.lv2")
    file(MAKE_DIRECTORY "${sampler_bundle}")
    set(LIB_EXT "${CMAKE_SHARED_MODULE_SUFFIX}")
    configure_file("${OSCAIRN_LV2_SOURCE_DIR}/plugins/eg-sampler.lv2/manifest.ttl.in" "${sampler_bundle}/manifest.ttl" @ONLY)
    configure_file("${OSCAIRN_LV2_SOURCE_DIR}/plugins/eg-sampler.lv2/sampler.ttl" "${sampler_bundle}/sampler.ttl" COPYONLY)
    configure_file("${OSCAIRN_LV2_SOURCE_DIR}/plugins/eg-sampler.lv2/click.wav" "${sampler_bundle}/click.wav" COPYONLY)
    set_target_properties(oscairn-upstream-sampler PROPERTIES PREFIX "" OUTPUT_NAME sampler LIBRARY_OUTPUT_DIRECTORY "${sampler_bundle}")
    target_link_libraries(oscairn-upstream-sampler PRIVATE PkgConfig::LILV PkgConfig::SNDFILE PkgConfig::SAMPLERATE)
    add_executable(oscairn-lv2-upstream-worker-test upstream_worker.cpp)
    target_link_libraries(oscairn-lv2-upstream-worker-test PRIVATE oscairn_engine PkgConfig::LILV ${CMAKE_DL_LIBS})
    add_dependencies(oscairn-lv2-upstream-worker-test oscairn-upstream-sampler)
    add_test(NAME lv2-worker-upstream COMMAND oscairn-lv2-upstream-worker-test $<TARGET_FILE:oscairn-upstream-sampler> "${CMAKE_CURRENT_BINARY_DIR}")
    set_tests_properties(lv2-worker-upstream PROPERTIES TIMEOUT 30)
    add_executable(oscairn-plugin-state-test state.cpp)
    target_include_directories(oscairn-plugin-state-test PRIVATE ../../clap-host/tests)
    target_link_libraries(oscairn-plugin-state-test PRIVATE oscairn_engine)
    target_compile_options(oscairn-plugin-state-test PRIVATE -Wall -Wextra)
    add_dependencies(oscairn-plugin-state-test oscairn-upstream-sampler kick-clap-fixture-normal)
    add_test(NAME plugin-state COMMAND oscairn-plugin-state-test "${sampler_bundle}" $<TARGET_FILE:kick-clap-fixture-normal>)
    set_tests_properties(plugin-state PROPERTIES TIMEOUT 45)
endif()
