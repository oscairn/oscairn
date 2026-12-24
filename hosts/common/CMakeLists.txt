# The code the engine and the app share (profiles, session setup, app manifests, the executable path), in Rust (rust/), with its
# tests, some against what the C++ it replaced answered (rust/tests/recorded). It builds the control layer it sets up. The data
# folders profiles/ and themes/ are embedded by the crates and installed by hosts/standalone.
add_test(NAME common-rust-differential COMMAND ${CMAKE_COMMAND} -E env RUSTUP_TOOLCHAIN=${OSCAIRN_RUST_VERSION}
    ${SAMPLEPACK_CARGO} test --locked --offline $<$<BOOL:${OSCAIRN_ROLAND_FANTOM0}>:--features=roland-fantom0>
    --target-dir "${CMAKE_BINARY_DIR}/hosts-common-cargo"
    WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}/rust" COMMAND_EXPAND_LISTS)
set_tests_properties(common-rust-differential PROPERTIES TIMEOUT 1200)
