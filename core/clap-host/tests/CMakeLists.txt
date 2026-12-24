foreach(kind normal crash hang slow held_state process_crash process_hang note_crash hog leak v2 v2_changed v2_ports v2_sound v2_added v2_added_loud v2_hang v2_hog noisy)
    add_library(kick-clap-fixture-${kind} MODULE Fixture.cpp)
    target_include_directories(kick-clap-fixture-${kind} PRIVATE ../third_party/clap/include ../../clap-ext/include)
    target_compile_features(kick-clap-fixture-${kind} PRIVATE cxx_std_17)
    target_link_libraries(kick-clap-fixture-${kind} PRIVATE kick_clap_sanitizers)
    set_target_properties(kick-clap-fixture-${kind} PROPERTIES PREFIX "" SUFFIX ".clap")
    if(NOT kind STREQUAL "normal")
        target_compile_definitions(kick-clap-fixture-${kind} PRIVATE FIXTURE_${kind}=1)
    endif()
endforeach()
# The host's conformance with these fixtures: each plugin loaded as the engine loads one (the Rust host, through
# PluginHost), and discovery with its scan helper (kick-clap-scan, tools/clap-host; the CLAP tools are POSIX's so far, RFC 0041:
# without them oscairn-plugin-scan, the desktop app's, which answers the same).
set(kick_clap_scan_helper oscairn-plugin-scan)
if(OSCAIRN_POSIX_HOST)
    set(kick_clap_scan_helper kick-clap-scan)
endif()
add_executable(kick-clap-tests HostTests.cpp)
target_link_libraries(kick-clap-tests PRIVATE oscairn_plugin_host)
if(WIN32) # setenv and unsetenv, as the worker's tests have them (core/CMakeLists.txt)
    target_include_directories(kick-clap-tests BEFORE PRIVATE ../../control/tests/win32)
    set_property(SOURCE HostTests.cpp APPEND PROPERTY COMPILE_OPTIONS /FIunistd.h)
endif()
add_test(NAME kick-clap-host COMMAND kick-clap-tests
    $<TARGET_FILE:kick-clap-fixture-normal> $<TARGET_FILE:${kick_clap_scan_helper}>
    $<TARGET_FILE:kick-clap-fixture-crash> $<TARGET_FILE:kick-clap-fixture-hang> $<TARGET_FILE:kick-clap-fixture-hog>)
set_tests_properties(kick-clap-host PROPERTIES TIMEOUT 30)
