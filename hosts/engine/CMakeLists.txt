# The engine: audio, MIDI and the control layer in one process (hosts/README.md), in Rust (rust/), for the desktop app and the device.
set(shell_features shell)
if(OSCAIRN_ROLAND_FANTOM0)
    list(APPEND shell_features roland-fantom0)
endif()
if(OSCAIRN_USB_GADGET)
    list(APPEND shell_features usb-gadget)
endif()
if(NOT CMAKE_CROSSCOMPILING)
    list(APPEND shell_features web-rpc) # a test driver, below
    list(GET _sp_triples 0 triple)
    set(web_rpc_rust "${CMAKE_BINARY_DIR}/hosts-cargo/${triple}/release/oscairn-web-rpc")
endif()
# ALSA by this build's pkg-config, as hosts/audio-device. Panics unwind, so that one in a block costs that block and not the
# engine; rust/src/main.rs refuses to build otherwise. The plugin workers abort: the engine starts them again.
oscairn_core_program(oscairn-engine oscairn-engine-host "${CMAKE_CURRENT_BINARY_DIR}/oscairn-engine${CMAKE_EXECUTABLE_SUFFIX}" NO_TESTS FEATURES ${shell_features} ENV
    PKG_CONFIG_ALLOW_CROSS=1
    CARGO_PROFILE_RELEASE_PANIC=unwind
    OSCAIRN_VERSION=${PROJECT_VERSION}
    OSCAIRN_PLUGIN_DIR=$<TARGET_FILE_DIR:oscairn_basic_synth>
    OSCAIRN_PLUGIN_WORKER_PATH=$<TARGET_FILE:oscairn-plugin-worker>
    OSCAIRN_VERSIONS_WORKER=$<TARGET_FILE:oscairn-plugin-worker>
    OSCAIRN_PLUGIN_SCAN_PATH=$<TARGET_FILE:oscairn-plugin-scan>)
add_dependencies(oscairn-engine oscairn_basic_synth oscairn-plugin-worker)
install(IMPORTED_RUNTIME_ARTIFACTS oscairn-engine RUNTIME DESTINATION bin)
if(NOT OSCAIRN_POSIX_HOST) # RFC 0041: the timing tool and the Python tests are POSIX's (sockets)
    return()
endif()

# The engine's audio timing over an interval, from its socket (tools/engine-timing/rust), installed with the engine.
oscairn_core_program(oscairn-engine-timing oscairn-engine-timing "${CMAKE_CURRENT_BINARY_DIR}/oscairn-engine-timing")
install(IMPORTED_RUNTIME_ARTIFACTS oscairn-engine-timing RUNTIME DESTINATION bin)
find_package(Python3 COMPONENTS Interpreter QUIET)
if(Python3_Interpreter_FOUND)
    function(engine_shell_test name script)
        add_test(NAME engine-shell-${name} COMMAND "${Python3_EXECUTABLE}" "${CMAKE_CURRENT_SOURCE_DIR}/tests/${script}" $<TARGET_FILE:oscairn-engine> ${ARGN})
        set_tests_properties(engine-shell-${name} PROPERTIES TIMEOUT 120)
    endfunction()
    engine_shell_test(timing engine_timing.py $<TARGET_FILE:oscairn-engine-timing>)
    engine_shell_test(worker-given-up worker_given_up.py $<TARGET_FILE:oscairn_basic_synth>)
    engine_shell_test(reopen-last reopen_last.py)
    # RFC 0048 step 11 (#402): --standalone, one part playing Basic Synth, its Sounds saved and opened.
    engine_shell_test(standalone standalone.py $<TARGET_FILE:oscairn_basic_synth>)
    engine_shell_test(session rust_session.py)
    engine_shell_test(managed managed.py)
    if(CMAKE_SYSTEM_NAME STREQUAL "Linux")
        # A plugin's own window on X11 (RFC 0019 step 4), in a worker and in the engine: opened, clicked, resized and closed
        # while it plays, on an Xvfb of the test's own; without Xvfb it is skipped, but on CI fails.
        engine_shell_test(plugin-window plugin_window.py $<TARGET_FILE:kick-clap-fixture-normal>)
        set_tests_properties(engine-shell-plugin-window PROPERTIES SKIP_RETURN_CODE 77)
    endif()
    engine_shell_test(factory-reset factory_reset.py)
    if(TARGET oscairn-growing-synth)
        # RFC 0025 step 11. OSCAIRN_CGROUP, a delegated cgroup v2 subtree, adds the kernel's side (docs/developer-guide.md).
        engine_shell_test(memory-floor memory_floor.py $<TARGET_FILE:oscairn-growing-synth>)
        set_tests_properties(engine-shell-memory-floor PROPERTIES TIMEOUT 180 RUN_SERIAL TRUE)
    endif()
    # RFC 0038: a backup made by one engine restored by another's next start.
    engine_shell_test(backup-restore backup_restore.py)
    # Repositories over HTTP and preinstalled packages, by the engine's web transport.
    if(web_rpc_rust)
        set(package_tools "${CMAKE_BINARY_DIR}/package-cargo/release/oscairn-sign${CMAKE_EXECUTABLE_SUFFIX}" $<TARGET_FILE:kick-clap-fixture-normal>
            "${PROJECT_SOURCE_DIR}/tools/package-repository/template/scripts/build-index.py" "${web_rpc_rust}")
        add_test(NAME engine-shell-repository-web COMMAND "${Python3_EXECUTABLE}" "${PROJECT_SOURCE_DIR}/core/control/tests/repository.py"
            "${web_rpc_rust}" $<TARGET_FILE:oscairn_basic_synth> ${package_tools})
        set_tests_properties(engine-shell-repository-web PROPERTIES TIMEOUT 180)
        add_test(NAME engine-shell-preinstall COMMAND "${Python3_EXECUTABLE}" "${PROJECT_SOURCE_DIR}/core/control/tests/preinstall.py" ${package_tools})
        set_tests_properties(engine-shell-preinstall PROPERTIES TIMEOUT 120)
    endif()
    # Its plugins' sound assets resolved, in a worker and in the engine: a plugin heard only once its asset resolved.
    add_library(oscairn-asset-synth MODULE tests/asset_synth.cpp)
    target_link_libraries(oscairn-asset-synth PRIVATE oscairn_clap_headers)
    set_target_properties(oscairn-asset-synth PROPERTIES PREFIX "" SUFFIX ".clap" CXX_VISIBILITY_PRESET hidden VISIBILITY_INLINES_HIDDEN ON)
    engine_shell_test(assets rust_assets.py $<TARGET_FILE:oscairn-asset-synth>)
    # A Performance shaped like a library's: a Sampler part from a Sound, its sample an asset, opened and heard.
    engine_shell_test(sounds rust_sounds.py $<TARGET_FILE:oscairn-test-sampler>)
    # Every answer that is the host's, held to the C++ shell's: options, status, devices, controllers, the profile's setup.
    engine_shell_test(parity shell_parity.py "${PROJECT_SOURCE_DIR}/hosts/common/profiles/fantom-07.json")
    set_tests_properties(engine-shell-parity PROPERTIES TIMEOUT 180)
    engine_shell_test(profile-budget profile_budget.py "${PROJECT_SOURCE_DIR}/hosts/common/profiles/fantom-07.json")
endif()

# The engine's cargo tests, its unit tests too, and those of what it shares with the app (hosts/common/rust): offline, on the crates the
# control layer's build fetched. Panics unwind, as the test harness's do.
if(NOT CMAKE_CROSSCOMPILING)
    list(JOIN shell_features "," shell_test_features)
    add_test(NAME engine-shell-rust COMMAND ${CMAKE_COMMAND} -E env RUSTUP_TOOLCHAIN=${OSCAIRN_RUST_VERSION} CARGO_PROFILE_RELEASE_PANIC=unwind
        CARGO_PROFILE_RELEASE_LTO=off OSCAIRN_TEST_PLUGINS=$<TARGET_FILE_DIR:oscairn_step_sequencer> ${SAMPLEPACK_CARGO} test --release --locked --offline -p oscairn-engine-host -p oscairn-hosts-common --features "${shell_test_features}" --tests
        --target-dir "${CMAKE_BINARY_DIR}/engine-shell-cargo" WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}/rust")
    set_tests_properties(engine-shell-rust PROPERTIES TIMEOUT 900 RUN_SERIAL TRUE)
endif()
