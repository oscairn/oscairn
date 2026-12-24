if(OSCAIRN_AUDIO_O3)
    add_compile_options(-O3)
endif()
add_executable(oscairn_engine_host)
set_target_properties(oscairn_engine_host PROPERTIES OUTPUT_NAME "oscairn-engine")
target_sources(oscairn_engine_host PRIVATE main.cpp)
set(engine_scan "$<TARGET_FILE:oscairn-plugin-scan>")
target_compile_definitions(oscairn_engine_host PRIVATE
    OSCAIRN_PLUGIN_DIR="$<TARGET_FILE_DIR:oscairn_step_sequencer>"
    OSCAIRN_PLUGIN_WORKER_PATH="$<TARGET_FILE:oscairn-plugin-worker>"
    OSCAIRN_PLUGIN_SCAN_PATH="${engine_scan}")
# RFC 0049 step 4: built with OSCAIRN_CONTROL=rust, the engine's AudioEngine (compiled here, in a namespace of its own)
# plays the Rust Session (RustSession.h) and the Rust LocalServer serves its socket (RustEngine.h). Its staticlib (rust/src/lib.rs)
# comes first on the link line and is built with the engine core's features and flags (rust/Cargo.toml), so it holds every
# symbol of the engine core's staticlib, which the C++ libraries bring after it: the linker resolves them all from it and
# pulls no object of the other, so the binary has one engine core whatever the linker (GNU ld stops on a duplicate).
if(OSCAIRN_CONTROL STREQUAL "rust")
    set(host_lib_name ${CMAKE_STATIC_LIBRARY_PREFIX}oscairn_engine_host${CMAKE_STATIC_LIBRARY_SUFFIX})
    set(host_lib_cmds)
    set(host_libs)
    foreach(triple IN LISTS _sp_triples)
        list(APPEND host_lib_cmds COMMAND ${CMAKE_COMMAND} -E env ${OSCAIRN_CORE_CARGO_ENV} OSCAIRN_VERSION=${PROJECT_VERSION} ${SAMPLEPACK_CARGO} build --lib --release --locked ${OSCAIRN_CORE_CARGO_SOURCE}
            --target ${triple} --target-dir "${CMAKE_BINARY_DIR}/control-cargo" ${OSCAIRN_CORE_CARGO_FEATURES})
        list(APPEND host_libs "${CMAKE_BINARY_DIR}/control-cargo/${triple}/release/${host_lib_name}")
    endforeach()
    list(GET host_libs 0 host_lib)
    if(NOT host_libs STREQUAL host_lib) # several macOS architectures: one universal library
        set(host_lib "${CMAKE_BINARY_DIR}/control-cargo/${host_lib_name}")
        list(APPEND host_lib_cmds COMMAND lipo -create ${host_libs} -output "${host_lib}")
        list(APPEND host_libs "${host_lib}")
    endif()
    add_custom_target(oscairn_engine_host_rust_build ${host_lib_cmds} BYPRODUCTS ${host_libs}
        WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}/rust" COMMENT "cargo build the engine host's Rust (${_sp_triples})" VERBATIM)
    add_library(oscairn_engine_host_rust STATIC IMPORTED)
    set_target_properties(oscairn_engine_host_rust PROPERTIES IMPORTED_LOCATION "${host_lib}")
    add_dependencies(oscairn_engine_host_rust oscairn_engine_host_rust_build)
    target_sources(oscairn_engine_host PRIVATE ../audio/AudioEngine.cpp)
    target_include_directories(oscairn_engine_host PRIVATE ${CMAKE_CURRENT_SOURCE_DIR}/../audio-device/include)
    target_compile_definitions(oscairn_engine_host PRIVATE OSCAIRN_CONTROL_RUST OSCAIRN_AUDIO_BUFFER_FRAMES=${OSCAIRN_AUDIO_BUFFER_FRAMES}
        OSCAIRN_AUDIO_DEVICE_LIB_PATH="${OSCAIRN_AUDIO_DEVICE_LIBRARY}")
    target_link_libraries(oscairn_engine_host PRIVATE oscairn_engine_host_rust)

    if(OSCAIRN_POSIX_HOST)
        # The C++ engine beside it, so the profile budget test starts the same profile on both control layers.
        add_executable(oscairn_engine_cpp_host main.cpp)
        set_target_properties(oscairn_engine_cpp_host PROPERTIES OUTPUT_NAME "oscairn-engine-cpp")
        target_compile_definitions(oscairn_engine_cpp_host PRIVATE
            OSCAIRN_PLUGIN_DIR="$<TARGET_FILE_DIR:oscairn_step_sequencer>"
            OSCAIRN_PLUGIN_WORKER_PATH="$<TARGET_FILE:oscairn-plugin-worker>"
            OSCAIRN_PLUGIN_SCAN_PATH="${engine_scan}")
        target_link_libraries(oscairn_engine_cpp_host PRIVATE oscairn_audio_host oscairn_host_process oscairn_local_transport)
        add_dependencies(oscairn_engine_cpp_host oscairn_step_sequencer oscairn_basic_synth oscairn_delay oscairn-plugin-worker)
    endif()
endif()
if(WIN32)
    # The lease (hosts/process) is flock's; the stop event and the socket pair are the transport's and the system's.
    target_link_libraries(oscairn_engine_host PRIVATE oscairn_audio_host oscairn_control_socket oscairn_local_transport)
    target_link_options(oscairn_engine_host PRIVATE /STACK:8388608) # Linux's 8 MiB main stack, as core's executables
else()
    target_link_libraries(oscairn_engine_host PRIVATE oscairn_audio_host oscairn_host_process oscairn_local_transport)
endif()
add_dependencies(oscairn_engine_host oscairn_step_sequencer oscairn_basic_synth oscairn_delay oscairn-plugin-worker)
# RFC 0049: the engine's shell in Rust (rust/src/main.rs), oscairn-engine-rust, held to the C++ shell's own tests below. The one
# chosen here is installed, put in the desktop app and given to the UI's tests, as oscairn-engine: rust, the default wherever it is
# built, or cpp, the way back until step 5 deletes it. Not on Windows yet, nor under a sanitizer, whose runtime its workers'
# programs have, not it.
set(engine_shell_possible OFF)
if(OSCAIRN_CONTROL STREQUAL "rust" AND OSCAIRN_POSIX_HOST AND NOT CMAKE_CXX_FLAGS MATCHES "-fsanitize")
    set(engine_shell_possible ON)
endif()
set(engine_shell_default cpp)
if(engine_shell_possible)
    set(engine_shell_default rust)
endif()
set(OSCAIRN_ENGINE_SHELL ${engine_shell_default} CACHE STRING "The shell oscairn-engine is installed with: rust or cpp (RFC 0049)")
set_property(CACHE OSCAIRN_ENGINE_SHELL PROPERTY STRINGS cpp rust)
if(NOT OSCAIRN_ENGINE_SHELL MATCHES "^(cpp|rust)$")
    message(FATAL_ERROR "OSCAIRN_ENGINE_SHELL is cpp or rust, not ${OSCAIRN_ENGINE_SHELL}")
endif()
# A device's build has the Rust shell only where it is chosen.
set(engine_shell_rust OFF)
if(engine_shell_possible AND (NOT CMAKE_CROSSCOMPILING OR OSCAIRN_ENGINE_SHELL STREQUAL "rust"))
    set(engine_shell_rust ON)
    set(shell_features shell)
    if(OSCAIRN_ROLAND_FANTOM0)
        list(APPEND shell_features roland-fantom0)
    endif()
    if(NOT CMAKE_CROSSCOMPILING)
        list(APPEND shell_features web-rpc) # a test driver, below
        list(GET _sp_triples 0 triple)
        set(web_rpc_rust "${CMAKE_BINARY_DIR}/hosts-cargo/${triple}/release/oscairn-web-rpc")
    endif()
    # ALSA by this build's pkg-config, as hosts/audio-device.
    oscairn_core_program(oscairn-engine-rust oscairn-engine-host "${CMAKE_CURRENT_BINARY_DIR}/oscairn-engine-rust" NO_TESTS FEATURES ${shell_features} ENV
        PKG_CONFIG_ALLOW_CROSS=1
        OSCAIRN_VERSION=${PROJECT_VERSION}
        OSCAIRN_PLUGIN_DIR=$<TARGET_FILE_DIR:oscairn_step_sequencer>
        OSCAIRN_PLUGIN_WORKER_PATH=$<TARGET_FILE:oscairn-plugin-worker>
        OSCAIRN_VERSIONS_WORKER=$<TARGET_FILE:oscairn-plugin-worker>
        OSCAIRN_PLUGIN_SCAN_PATH=${engine_scan})
    add_dependencies(oscairn-engine-rust oscairn_step_sequencer oscairn_basic_synth oscairn_delay oscairn-plugin-worker)
endif()
if(OSCAIRN_ENGINE_SHELL STREQUAL "rust")
    if(NOT engine_shell_rust)
        message(FATAL_ERROR "OSCAIRN_ENGINE_SHELL=rust needs OSCAIRN_CONTROL=rust, no sanitizer, and Linux or macOS")
    endif()
    if(NOT OSCAIRN_AUDIO_BUFFER_FRAMES EQUAL 128)
        message(FATAL_ERROR "The Rust engine shell's default buffer is 128 frames: OSCAIRN_AUDIO_BUFFER_FRAMES=${OSCAIRN_AUDIO_BUFFER_FRAMES} is the C++ one's (a device's image passes --buffer-frames)")
    endif()
    install(PROGRAMS $<TARGET_FILE:oscairn-engine-rust> DESTINATION bin RENAME oscairn-engine)
    set_property(GLOBAL PROPERTY OSCAIRN_ENGINE_PROGRAM oscairn-engine-rust)
else()
    install(TARGETS oscairn_engine_host RUNTIME DESTINATION bin)
    set_property(GLOBAL PROPERTY OSCAIRN_ENGINE_PROGRAM oscairn_engine_host)
endif()
if(NOT OSCAIRN_POSIX_HOST) # RFC 0041: the timing tool, the Python tests and the pump test are POSIX's (sockets, unistd.h)
    return()
endif()

# RFC 0049 step 4: the engine's MIDI through a backend (hosts/audio's engine-midi) on the Rust Session: a note from an input
# held on its source and heard, clock out to an output, ports coming and going.
if(OSCAIRN_CONTROL STREQUAL "rust")
    add_executable(oscairn_midi_engine_rust_test ../audio/midi_engine_test.cpp ../audio/AudioEngine.cpp)
    set_target_properties(oscairn_midi_engine_rust_test PROPERTIES OUTPUT_NAME "oscairn-midi-engine-rust-test")
    target_include_directories(oscairn_midi_engine_rust_test PRIVATE ../audio ../audio-device/include)
    target_compile_definitions(oscairn_midi_engine_rust_test PRIVATE OSCAIRN_CONTROL_RUST OSCAIRN_AUDIO_BUFFER_FRAMES=${OSCAIRN_AUDIO_BUFFER_FRAMES}
        OSCAIRN_AUDIO_DEVICE_LIB_PATH="${OSCAIRN_AUDIO_DEVICE_LIBRARY}")
    target_link_libraries(oscairn_midi_engine_rust_test PRIVATE oscairn_engine_host_rust oscairn_audio_host oscairn_control_json)
    add_dependencies(oscairn_midi_engine_rust_test oscairn_step_sequencer oscairn_basic_synth oscairn_delay oscairn-plugin-worker)
    add_test(NAME engine-midi-rust COMMAND oscairn_midi_engine_rust_test $<TARGET_FILE_DIR:oscairn_step_sequencer>)

    # hosts/audio's tests of what the engine does around its Session, built on the Rust one (RustSession.h): Mackie surfaces,
    # web repositories, preinstalled packages.
    foreach(test controller_surfaces web_rpc)
        add_executable(oscairn_${test}_rust_test ../audio/${test}_test.cpp)
        target_include_directories(oscairn_${test}_rust_test PRIVATE ../audio)
        target_compile_definitions(oscairn_${test}_rust_test PRIVATE OSCAIRN_CONTROL_RUST OSCAIRN_PLUGIN_DIR="$<TARGET_FILE_DIR:oscairn_step_sequencer>")
        target_link_libraries(oscairn_${test}_rust_test PRIVATE oscairn_engine_host_rust oscairn_audio_host oscairn_control_json)
        add_dependencies(oscairn_${test}_rust_test oscairn_step_sequencer oscairn_basic_synth oscairn_delay)
    endforeach()
    add_test(NAME engine-rust-surfaces COMMAND oscairn_controller_surfaces_rust_test)
    set_tests_properties(engine-rust-surfaces PROPERTIES TIMEOUT 60)
endif()

# The engine's audio timing over an interval, from its socket (tools/engine-timing/rust), installed with the engine.
oscairn_core_program(oscairn-engine-timing oscairn-engine-timing "${CMAKE_CURRENT_BINARY_DIR}/oscairn-engine-timing")
install(IMPORTED_RUNTIME_ARTIFACTS oscairn-engine-timing RUNTIME DESTINATION bin)
find_package(Python3 COMPONENTS Interpreter QUIET)
if(Python3_Interpreter_FOUND)
    add_test(NAME engine-timing COMMAND "${Python3_EXECUTABLE}" "${CMAKE_CURRENT_SOURCE_DIR}/tests/engine_timing.py"
        $<TARGET_FILE:oscairn_engine_host> $<TARGET_FILE:oscairn-engine-timing>)
    set_tests_properties(engine-timing PROPERTIES TIMEOUT 90)
    add_test(NAME engine-worker-given-up COMMAND "${Python3_EXECUTABLE}" "${CMAKE_CURRENT_SOURCE_DIR}/tests/worker_given_up.py"
        $<TARGET_FILE:oscairn_engine_host> $<TARGET_FILE:oscairn_basic_synth>)
    set_tests_properties(engine-worker-given-up PROPERTIES TIMEOUT 90)
    add_test(NAME engine-reopen-last COMMAND "${Python3_EXECUTABLE}" "${CMAKE_CURRENT_SOURCE_DIR}/tests/reopen_last.py" $<TARGET_FILE:oscairn_engine_host>)
    set_tests_properties(engine-reopen-last PROPERTIES TIMEOUT 120)
    if(engine_shell_rust)
        function(engine_shell_test name script)
            add_test(NAME engine-shell-${name} COMMAND "${Python3_EXECUTABLE}" "${CMAKE_CURRENT_SOURCE_DIR}/tests/${script}" $<TARGET_FILE:oscairn-engine-rust> ${ARGN})
            set_tests_properties(engine-shell-${name} PROPERTIES TIMEOUT 120)
        endfunction()
        engine_shell_test(timing engine_timing.py $<TARGET_FILE:oscairn-engine-timing>)
        engine_shell_test(worker-given-up worker_given_up.py $<TARGET_FILE:oscairn_basic_synth>)
        engine_shell_test(reopen-last reopen_last.py)
        engine_shell_test(session rust_session.py)
        engine_shell_test(managed managed.py)
        if(CMAKE_SYSTEM_NAME STREQUAL "Linux")
            engine_shell_test(plugin-window plugin_window.py $<TARGET_FILE:kick-clap-fixture-normal>) # as engine-plugin-window below
            set_tests_properties(engine-shell-plugin-window PROPERTIES SKIP_RETURN_CODE 77)
        endif()
    endif()
    add_test(NAME engine-managed COMMAND "${Python3_EXECUTABLE}" "${CMAKE_CURRENT_SOURCE_DIR}/tests/managed.py" $<TARGET_FILE:oscairn_engine_host>)
    set_tests_properties(engine-managed PROPERTIES TIMEOUT 120)
    if(CMAKE_SYSTEM_NAME STREQUAL "Linux")
        # A plugin's own window on X11 (RFC 0019 step 4), in a worker and in the engine: opened, clicked, resized and closed
        # while it plays, on an Xvfb of the test's own; without Xvfb it is skipped, but on CI fails.
        add_test(NAME engine-plugin-window COMMAND "${Python3_EXECUTABLE}" "${CMAKE_CURRENT_SOURCE_DIR}/tests/plugin_window.py"
            $<TARGET_FILE:oscairn_engine_host> $<TARGET_FILE:kick-clap-fixture-normal>)
        set_tests_properties(engine-plugin-window PROPERTIES TIMEOUT 120 SKIP_RETURN_CODE 77)
    endif()
    if(OSCAIRN_CONTROL STREQUAL "rust")
        # The engine on the Rust Session: a Performance saved, loaded and played over its socket, the note heard in a take.
        add_test(NAME engine-rust-session COMMAND "${Python3_EXECUTABLE}" "${CMAKE_CURRENT_SOURCE_DIR}/tests/rust_session.py" $<TARGET_FILE:oscairn_engine_host>)
        set_tests_properties(engine-rust-session PROPERTIES TIMEOUT 120)
        # A real profile sets the session up as the C++ engine did: budget, memory classes, repositories, capture. That engine is
        # held to the record too, until step 5 deletes it.
        add_test(NAME engine-rust-profile-budget COMMAND "${Python3_EXECUTABLE}" "${CMAKE_CURRENT_SOURCE_DIR}/tests/profile_budget.py"
            $<TARGET_FILE:oscairn_engine_host> "${PROJECT_SOURCE_DIR}/hosts/common/profiles/fantom-07.json")
        add_test(NAME engine-cpp-profile-budget COMMAND "${Python3_EXECUTABLE}" "${CMAKE_CURRENT_SOURCE_DIR}/tests/profile_budget.py"
            $<TARGET_FILE:oscairn_engine_cpp_host> "${PROJECT_SOURCE_DIR}/hosts/common/profiles/fantom-07.json")
        add_test(NAME engine-cpp-parity COMMAND "${Python3_EXECUTABLE}" "${CMAKE_CURRENT_SOURCE_DIR}/tests/shell_parity.py"
            $<TARGET_FILE:oscairn_engine_cpp_host> "${PROJECT_SOURCE_DIR}/hosts/common/profiles/fantom-07.json")
        set_tests_properties(engine-rust-profile-budget engine-cpp-profile-budget PROPERTIES TIMEOUT 120)
        set_tests_properties(engine-cpp-parity PROPERTIES TIMEOUT 180)
        # As hosts/audio's control-repository-web and control-preinstall-web.
        set(package_tools "${CMAKE_BINARY_DIR}/package-cargo/release/oscairn-sign${CMAKE_EXECUTABLE_SUFFIX}" $<TARGET_FILE:kick-clap-fixture-normal>
            "${PROJECT_SOURCE_DIR}/tools/package-repository/template/scripts/build-index.py" $<TARGET_FILE:oscairn_web_rpc_rust_test>)
        add_test(NAME engine-rust-repository-web COMMAND "${Python3_EXECUTABLE}" "${PROJECT_SOURCE_DIR}/core/control/tests/repository.py"
            $<TARGET_FILE:oscairn-json-rpc-test> $<TARGET_FILE:oscairn_basic_synth> ${package_tools})
        set_tests_properties(engine-rust-repository-web PROPERTIES TIMEOUT 180)
        add_test(NAME engine-rust-preinstall COMMAND "${Python3_EXECUTABLE}" "${PROJECT_SOURCE_DIR}/core/control/tests/preinstall.py" ${package_tools})
        set_tests_properties(engine-rust-preinstall PROPERTIES TIMEOUT 120)
        # Its plugins' sound assets resolved, in a worker and in the engine: a plugin heard only once its asset resolved.
        add_library(oscairn-asset-synth MODULE tests/asset_synth.cpp)
        target_link_libraries(oscairn-asset-synth PRIVATE oscairn_clap_headers)
        set_target_properties(oscairn-asset-synth PROPERTIES PREFIX "" SUFFIX ".clap" CXX_VISIBILITY_PRESET hidden VISIBILITY_INLINES_HIDDEN ON)
        add_test(NAME engine-rust-assets COMMAND "${Python3_EXECUTABLE}" "${CMAKE_CURRENT_SOURCE_DIR}/tests/rust_assets.py" $<TARGET_FILE:oscairn_engine_host> $<TARGET_FILE:oscairn-asset-synth>)
        set_tests_properties(engine-rust-assets PROPERTIES TIMEOUT 120)
        # A Performance shaped like a library's: a Sampler part from a Sound, its sample an asset, opened and heard.
        add_test(NAME engine-rust-sounds COMMAND "${Python3_EXECUTABLE}" "${CMAKE_CURRENT_SOURCE_DIR}/tests/rust_sounds.py" $<TARGET_FILE:oscairn_engine_host> $<TARGET_FILE:oscairn-test-sampler>)
        set_tests_properties(engine-rust-sounds PROPERTIES TIMEOUT 120)
        if(engine_shell_rust)
            # The two above with the driver in Rust too.
            set(package_tools_rust ${package_tools})
            list(POP_BACK package_tools_rust)
            list(APPEND package_tools_rust "${web_rpc_rust}")
            add_test(NAME engine-shell-repository-web COMMAND "${Python3_EXECUTABLE}" "${PROJECT_SOURCE_DIR}/core/control/tests/repository.py"
                "${web_rpc_rust}" $<TARGET_FILE:oscairn_basic_synth> ${package_tools_rust})
            set_tests_properties(engine-shell-repository-web PROPERTIES TIMEOUT 180)
            add_test(NAME engine-shell-preinstall COMMAND "${Python3_EXECUTABLE}" "${PROJECT_SOURCE_DIR}/core/control/tests/preinstall.py" ${package_tools_rust})
            set_tests_properties(engine-shell-preinstall PROPERTIES TIMEOUT 120)
            engine_shell_test(assets rust_assets.py $<TARGET_FILE:oscairn-asset-synth>)
            engine_shell_test(sounds rust_sounds.py $<TARGET_FILE:oscairn-test-sampler>)
            # Every answer that is the host's, held to the C++ shell's: options, status, devices, controllers, the profile's setup.
            add_test(NAME engine-shell-parity COMMAND "${Python3_EXECUTABLE}" "${CMAKE_CURRENT_SOURCE_DIR}/tests/shell_parity.py"
                $<TARGET_FILE:oscairn-engine-rust> "${PROJECT_SOURCE_DIR}/hosts/common/profiles/fantom-07.json")
            set_tests_properties(engine-shell-parity PROPERTIES TIMEOUT 180)
            add_test(NAME engine-shell-profile-budget COMMAND "${Python3_EXECUTABLE}" "${CMAKE_CURRENT_SOURCE_DIR}/tests/profile_budget.py"
                $<TARGET_FILE:oscairn-engine-rust> "${PROJECT_SOURCE_DIR}/hosts/common/profiles/fantom-07.json")
            set_tests_properties(engine-shell-profile-budget PROPERTIES TIMEOUT 120)
        endif()
    endif()
endif()

# The control socket served as the engine serves it, without an audio device.
add_executable(oscairn_engine_pump_test)
set_target_properties(oscairn_engine_pump_test PROPERTIES OUTPUT_NAME "Oscairn Engine Pump Test")
target_sources(oscairn_engine_pump_test PRIVATE tests/pump.cpp)
target_link_libraries(oscairn_engine_pump_test PRIVATE oscairn_audio_host oscairn_control_socket)
# As core/CMakeLists.txt: sanitizers and CI's virtual machines cannot keep real time, so the test checks behavior only.
if(KICK_CLAP_SANITIZE OR CMAKE_CXX_FLAGS MATCHES "-fsanitize")
    set(pump_timing --no-timing)
endif()
add_test(NAME engine-pump COMMAND oscairn_engine_pump_test ${pump_timing})
set_tests_properties(engine-pump PROPERTIES TIMEOUT 30 RUN_SERIAL TRUE)
# The Rust shell's tests, its unit tests too: offline, on the crates the control layer's build fetched. Panics unwind, as the test
# harness's do, in a target folder of its own: the audio device crate is a cdylib too, so its one file cannot hold both kinds of panic.
if(engine_shell_rust AND NOT CMAKE_CROSSCOMPILING)
    list(JOIN shell_features "," shell_test_features)
    add_test(NAME engine-shell-rust COMMAND ${CMAKE_COMMAND} -E env RUSTUP_TOOLCHAIN=${OSCAIRN_RUST_VERSION} CARGO_PROFILE_RELEASE_PANIC=unwind
        CARGO_PROFILE_RELEASE_LTO=off OSCAIRN_TEST_PLUGINS=$<TARGET_FILE_DIR:oscairn_step_sequencer> ${SAMPLEPACK_CARGO} test --release --locked --offline --features "${shell_test_features}" --tests
        --target-dir "${CMAKE_BINARY_DIR}/engine-shell-cargo" WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}/rust")
    set_tests_properties(engine-shell-rust PROPERTIES TIMEOUT 900 RUN_SERIAL TRUE)
endif()

if(APPLE)
    # Console helpers need an embedded usage description for explicitly enabled capture.
    target_link_options(oscairn_engine_host PRIVATE "LINKER:-sectcreate,__TEXT,__info_plist,${CMAKE_CURRENT_SOURCE_DIR}/Info.plist")
    set_property(TARGET oscairn_engine_host APPEND PROPERTY LINK_DEPENDS "${CMAKE_CURRENT_SOURCE_DIR}/Info.plist")
endif()
