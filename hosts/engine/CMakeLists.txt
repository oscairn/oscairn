if(OSCAIRN_AUDIO_O3)
    add_compile_options(-O3)
endif()
add_executable(oscairn_engine_host)
set_target_properties(oscairn_engine_host PROPERTIES OUTPUT_NAME "oscairn-engine")
target_sources(oscairn_engine_host PRIVATE main.cpp)
# The scanner is POSIX's until RFC 0041 step 9: without it the engine lists no plugin's presets in a helper.
set(engine_scan "")
if(TARGET oscairn-plugin-scan)
    set(engine_scan "$<TARGET_FILE:oscairn-plugin-scan>")
endif()
target_compile_definitions(oscairn_engine_host PRIVATE
    OSCAIRN_PLUGIN_DIR="$<TARGET_FILE_DIR:oscairn_step_sequencer>"
    OSCAIRN_PLUGIN_WORKER_PATH="$<TARGET_FILE:oscairn-plugin-worker>"
    OSCAIRN_PLUGIN_SCAN_PATH="${engine_scan}")
# RFC 0049 step 4: built with OSCAIRN_CONTROL=rust, the engine's AudioEngine (compiled here, in a namespace of its own)
# plays the Rust Session (RustSession.h) and the Rust LocalServer serves its socket (RustEngine.h). Its staticlib comes first on
# the link line and is built with the engine core's features and flags (core/control/rust/Cargo.toml), so it holds every
# symbol of the engine core's staticlib, which the C++ libraries bring after it: the linker resolves them all from it and
# pulls no object of the other, so the binary has one engine core whatever the linker (GNU ld stops on a duplicate).
if(OSCAIRN_CONTROL STREQUAL "rust")
    if(WIN32)
        message(FATAL_ERROR "OSCAIRN_CONTROL=rust builds no engine on Windows yet (RustEngine.h adopts a POSIX socket)")
    endif()
    target_sources(oscairn_engine_host PRIVATE ../audio/AudioEngine.cpp)
    target_include_directories(oscairn_engine_host PRIVATE ${CMAKE_CURRENT_SOURCE_DIR}/../audio-device/include)
    target_compile_definitions(oscairn_engine_host PRIVATE OSCAIRN_CONTROL_RUST OSCAIRN_AUDIO_BUFFER_FRAMES=${OSCAIRN_AUDIO_BUFFER_FRAMES}
        OSCAIRN_AUDIO_DEVICE_LIB_PATH="${OSCAIRN_AUDIO_DEVICE_LIBRARY}")
    target_link_libraries(oscairn_engine_host PRIVATE oscairn_control_rust_lib)

    # The C++ engine beside it, so the profile budget test starts the same profile on both control layers.
    add_executable(oscairn_engine_cpp_host main.cpp)
    set_target_properties(oscairn_engine_cpp_host PROPERTIES OUTPUT_NAME "oscairn-engine-cpp")
    target_compile_definitions(oscairn_engine_cpp_host PRIVATE
        OSCAIRN_PLUGIN_DIR="$<TARGET_FILE_DIR:oscairn_step_sequencer>"
        OSCAIRN_PLUGIN_WORKER_PATH="$<TARGET_FILE:oscairn-plugin-worker>"
        OSCAIRN_PLUGIN_SCAN_PATH="${engine_scan}")
    target_link_libraries(oscairn_engine_cpp_host PRIVATE oscairn_audio_host oscairn_host_process)
    add_dependencies(oscairn_engine_cpp_host oscairn_step_sequencer oscairn_basic_synth oscairn_delay oscairn-plugin-worker)
endif()
if(WIN32)
    # The lease (hosts/process) is flock's; the stop event and the socket pair are the transport's and the system's.
    target_link_libraries(oscairn_engine_host PRIVATE oscairn_audio_host oscairn_control_socket oscairn_local_transport)
    target_link_options(oscairn_engine_host PRIVATE /STACK:8388608) # Linux's 8 MiB main stack, as core's executables
else()
    target_link_libraries(oscairn_engine_host PRIVATE oscairn_audio_host oscairn_host_process)
endif()
add_dependencies(oscairn_engine_host oscairn_step_sequencer oscairn_basic_synth oscairn_delay oscairn-plugin-worker)
install(TARGETS oscairn_engine_host RUNTIME DESTINATION bin)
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
    target_link_libraries(oscairn_midi_engine_rust_test PRIVATE oscairn_control_rust_lib oscairn_audio_host oscairn_control_json)
    add_dependencies(oscairn_midi_engine_rust_test oscairn_step_sequencer oscairn_basic_synth oscairn_delay oscairn-plugin-worker)
    add_test(NAME engine-midi-rust COMMAND oscairn_midi_engine_rust_test $<TARGET_FILE_DIR:oscairn_step_sequencer>)
endif()

# The engine's audio timing over an interval, from its socket (tools/engine-timing): plain C++, no
# the audio libraries, installed with the engine.
add_executable(oscairn-engine-timing ${PROJECT_SOURCE_DIR}/tools/engine-timing/engine_timing.cpp)
target_include_directories(oscairn-engine-timing PRIVATE ${PROJECT_SOURCE_DIR}/core/plugin-host/include ${PROJECT_SOURCE_DIR}/core/control/src)
target_include_directories(oscairn-engine-timing SYSTEM PRIVATE ${PROJECT_SOURCE_DIR}/core/control/third_party)
target_compile_options(oscairn-engine-timing PRIVATE -Wall -Wextra)
install(TARGETS oscairn-engine-timing RUNTIME DESTINATION bin)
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
    if(OSCAIRN_CONTROL STREQUAL "rust")
        # The engine on the Rust Session: a Performance saved, loaded and played over its socket, the note heard in a take.
        add_test(NAME engine-rust-session COMMAND "${Python3_EXECUTABLE}" "${CMAKE_CURRENT_SOURCE_DIR}/tests/rust_session.py" $<TARGET_FILE:oscairn_engine_host>)
        set_tests_properties(engine-rust-session PROPERTIES TIMEOUT 120)
        # The same real profile started on both engines must report the same CPU budget.
        add_test(NAME engine-rust-profile-budget COMMAND "${Python3_EXECUTABLE}" "${CMAKE_CURRENT_SOURCE_DIR}/tests/profile_budget.py"
            $<TARGET_FILE:oscairn_engine_cpp_host> $<TARGET_FILE:oscairn_engine_host> "${PROJECT_SOURCE_DIR}/hosts/common/profiles/fantom-07.json")
        set_tests_properties(engine-rust-profile-budget PROPERTIES TIMEOUT 120)
        # Its plugins' sound assets resolved, in a worker and in the engine: a plugin heard only once its asset resolved.
        add_library(oscairn-asset-synth MODULE tests/asset_synth.cpp)
        target_link_libraries(oscairn-asset-synth PRIVATE oscairn_clap_headers)
        set_target_properties(oscairn-asset-synth PROPERTIES PREFIX "" SUFFIX ".clap" CXX_VISIBILITY_PRESET hidden VISIBILITY_INLINES_HIDDEN ON)
        add_test(NAME engine-rust-assets COMMAND "${Python3_EXECUTABLE}" "${CMAKE_CURRENT_SOURCE_DIR}/tests/rust_assets.py" $<TARGET_FILE:oscairn_engine_host> $<TARGET_FILE:oscairn-asset-synth>)
        set_tests_properties(engine-rust-assets PROPERTIES TIMEOUT 120)
        # A Performance shaped like a library's: a Sampler part from a Sound, its sample an asset, opened and heard.
        add_test(NAME engine-rust-sounds COMMAND "${Python3_EXECUTABLE}" "${CMAKE_CURRENT_SOURCE_DIR}/tests/rust_sounds.py" $<TARGET_FILE:oscairn_engine_host> $<TARGET_FILE:oscairn-test-sampler>)
        set_tests_properties(engine-rust-sounds PROPERTIES TIMEOUT 120)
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

if(APPLE)
    # Console helpers need an embedded usage description for explicitly enabled capture.
    target_link_options(oscairn_engine_host PRIVATE "LINKER:-sectcreate,__TEXT,__info_plist,${CMAKE_CURRENT_SOURCE_DIR}/Info.plist")
    set_property(TARGET oscairn_engine_host APPEND PROPERTY LINK_DEPENDS "${CMAKE_CURRENT_SOURCE_DIR}/Info.plist")
endif()
