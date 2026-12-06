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
