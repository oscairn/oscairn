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
# A plugin's layout files go in Layouts/ beside its build (docs/layout-file.md); the check validates them.
add_custom_target(oscairn_rust_sdk_examples ALL
    ${sdk_env} ${SAMPLEPACK_CARGO} build --release --locked --offline -p oscairn-example-gain -p oscairn-example-sine --target-dir "${sdk_target}"
    ${sdk_commands}
    COMMAND ${CMAKE_COMMAND} -E copy_directory "${sdk_dir}/examples/gain/Layouts" "${CMAKE_CURRENT_BINARY_DIR}/gain/Layouts"
    BYPRODUCTS ${sdk_outputs} WORKING_DIRECTORY "${sdk_dir}" COMMENT "cargo build the Rust SDK's examples" VERBATIM)

add_test(NAME rust-sdk-cargo COMMAND ${sdk_env} ${SAMPLEPACK_CARGO} test --release --locked --offline --workspace --target-dir "${sdk_target}"
    WORKING_DIRECTORY "${sdk_dir}")
set_tests_properties(rust-sdk-cargo PROPERTIES TIMEOUT 300)
# RFC 0048 step 12's gate: the Rust plugins pass the same checks as a C++ one (plugins/'s Delay, control-plugin-check-audio-effect).
add_test(NAME control-plugin-check-rust-effect COMMAND oscairn-plugin-check "${sdk_example_gain}" org.oscairn.example.gain effect --param 1=-12)
add_test(NAME control-plugin-check-rust-instrument COMMAND oscairn-plugin-check "${sdk_example_sine}" org.oscairn.example.sine synth --param 1=-24)
set_tests_properties(control-plugin-check-rust-effect control-plugin-check-rust-instrument PROPERTIES TIMEOUT 60)
set_tests_properties(control-plugin-check-rust-effect PROPERTIES PASS_REGULAR_EXPRESSION "ok: layout .*gain.json is valid")
set_tests_properties(control-plugin-check-rust-effect control-plugin-check-rust-instrument PROPERTIES FAIL_REGULAR_EXPRESSION "FAIL")
