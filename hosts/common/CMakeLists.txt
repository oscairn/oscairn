# The code the engine and the app share (profiles, session setup, app manifests, the executable path) and its tests;
# the sources are built into oscairn_audio_host (hosts/audio). The data folders profiles/ and themes/ are embedded by
# hosts/audio and ui/build.rs and installed by hosts/standalone.
add_executable(oscairn_profile_test)
set_target_properties(oscairn_profile_test PROPERTIES OUTPUT_NAME "Oscairn Profile Test")
target_sources(oscairn_profile_test PRIVATE tests/profile.cpp)
target_link_libraries(oscairn_profile_test PRIVATE oscairn_audio_host)
add_test(NAME common-profile COMMAND oscairn_profile_test)
if(WIN32) # its getpid (core/control/tests/win32/unistd.h, found for <unistd.h>)
    target_include_directories(oscairn_profile_test BEFORE PRIVATE ${PROJECT_SOURCE_DIR}/core/control/tests/win32)
endif()
# The app's own file when it is started by its bare name through PATH (Executable.h; Linux).
if(CMAKE_SYSTEM_NAME STREQUAL "Linux")
    add_executable(oscairn_executable_file_test)
    set_target_properties(oscairn_executable_file_test PROPERTIES OUTPUT_NAME "oscairn-executable-file-test")
    target_sources(oscairn_executable_file_test PRIVATE tests/executable_file.cpp)
    add_test(NAME common-executable-file COMMAND oscairn_executable_file_test)
endif()
