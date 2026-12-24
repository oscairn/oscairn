# A native LV2 bundle with metadata, audio/control/atom ports and deliberately bad variants.
set(bundle "${CMAKE_CURRENT_BINARY_DIR}/test fixture.lv2")
file(MAKE_DIRECTORY "${bundle}")
configure_file(manifest.ttl.in "${bundle}/manifest.ttl" @ONLY)
configure_file(fixture.ttl "${bundle}/fixture.ttl" COPYONLY)
file(WRITE "${bundle}/state-file.txt" "1.75\n") # the file preset's state file
add_library(oscairn-lv2-fixture MODULE fixture.cpp)
target_link_libraries(oscairn-lv2-fixture PRIVATE PkgConfig::LILV)
set_target_properties(oscairn-lv2-fixture PROPERTIES PREFIX "" OUTPUT_NAME fixture LIBRARY_OUTPUT_DIRECTORY "${bundle}")

# The LV2 host's crate (../rust) held to what the C++ it replaced answered (../rust/tests/recorded). Nothing opens a device.
list(JOIN LILV_LINK_LIBRARIES "|" lv2_lilv_libs)
add_test(NAME lv2-host-urids-rust COMMAND ${CMAKE_COMMAND} -E env RUSTUP_AUTO_INSTALL=0 "OSCAIRN_LV2_LIB=${LILV_LIBRARY_DIRS}" "OSCAIRN_LV2_LIBS=${lv2_lilv_libs}" ${SAMPLEPACK_CARGO} test --offline
    --target-dir "${CMAKE_CURRENT_BINARY_DIR}/lv2-urids-rust-target" WORKING_DIRECTORY ${CMAKE_CURRENT_SOURCE_DIR}/../rust)
set_tests_properties(lv2-host-urids-rust PROPERTIES TIMEOUT 300)

add_test(NAME lv2-host-state-bridge-rust COMMAND ${CMAKE_COMMAND} -E env RUSTUP_AUTO_INSTALL=0 "OSCAIRN_LV2_LIB=${LILV_LIBRARY_DIRS}" "OSCAIRN_LV2_LIBS=${lv2_lilv_libs}" ${SAMPLEPACK_CARGO} test --offline --test state_bridge
    --target-dir "${CMAKE_CURRENT_BINARY_DIR}/lv2-state-bridge-rust-target" WORKING_DIRECTORY ${CMAKE_CURRENT_SOURCE_DIR}/../rust)
set_tests_properties(lv2-host-state-bridge-rust PROPERTIES TIMEOUT 300)

add_test(NAME lv2-host-rust COMMAND ${CMAKE_COMMAND} -E env RUSTUP_AUTO_INSTALL=0 "OSCAIRN_LV2_LIB=${LILV_LIBRARY_DIRS}" "OSCAIRN_LV2_LIBS=${lv2_lilv_libs}" "OSCAIRN_LV2_TEST_BUNDLE=${bundle}" ${SAMPLEPACK_CARGO} test --offline --test host_differential
    --target-dir "${CMAKE_CURRENT_BINARY_DIR}/lv2-host-rust-target" WORKING_DIRECTORY ${CMAKE_CURRENT_SOURCE_DIR}/../rust)
set_tests_properties(lv2-host-rust PROPERTIES TIMEOUT 300)

# production/run.py's player (hosts/render/rust/examples/production_probe.rs).
if(NOT CMAKE_CROSSCOMPILING)
    list(GET _sp_triples 0 triple)
    set(probe "${CMAKE_CURRENT_BINARY_DIR}/oscairn-lv2-production-probe")
    add_custom_target(oscairn-lv2-production-probe-build ALL COMMAND ${CMAKE_COMMAND} -E env ${OSCAIRN_CORE_CARGO_ENV} ${SAMPLEPACK_CARGO} build --release --locked
            ${OSCAIRN_CORE_CARGO_SOURCE} -p oscairn-render --example production_probe --features lv2 --target ${triple} --target-dir "${CMAKE_BINARY_DIR}/hosts-cargo"
        COMMAND ${CMAKE_COMMAND} -E copy_if_different "${CMAKE_BINARY_DIR}/hosts-cargo/${triple}/release/examples/production_probe" "${probe}"
        BYPRODUCTS "${probe}" WORKING_DIRECTORY "${PROJECT_SOURCE_DIR}/core/engine/rust" COMMENT "cargo build the LV2 production probe" VERBATIM)
endif()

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
endif()
