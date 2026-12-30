# The C++ plugin SDK (sdk/cpp/README.md, RFC 0048 step 2): its header as a library to link, its tests, and its example
# instrument checked with oscairn-plugin-check as any third-party plugin is. For the computer the build runs on only;
# a cross build (the device's image) leaves it out. Nothing here downloads anything.
add_library(oscairn_sdk INTERFACE)
target_include_directories(oscairn_sdk INTERFACE include)
target_link_libraries(oscairn_sdk INTERFACE oscairn_clap_headers)

add_library(oscairn-example-cpp-sine MODULE examples/sine/sine.cpp)
target_link_libraries(oscairn-example-cpp-sine PRIVATE oscairn_sdk)
set_target_properties(oscairn-example-cpp-sine PROPERTIES PREFIX "" SUFFIX ".clap" CXX_VISIBILITY_PRESET hidden VISIBILITY_INLINES_HIDDEN ON)

add_executable(oscairn-sdk-cpp-test tests/sdk_test.cpp)
target_link_libraries(oscairn-sdk-cpp-test PRIVATE oscairn_sdk)
add_test(NAME sdk-cpp COMMAND oscairn-sdk-cpp-test)
set_tests_properties(sdk-cpp PROPERTIES TIMEOUT 60 PASS_REGULAR_EXPRESSION "all checks passed")

# Issue 392's gate: a plugin on the SDK passes the same check as the Rust SDK's (sdk/rust/CMakeLists.txt) and C++ plugins.
if(OSCAIRN_PLUGIN_CHECK)
    add_test(NAME control-plugin-check-cpp-instrument COMMAND "${OSCAIRN_PLUGIN_CHECK}" $<TARGET_FILE:oscairn-example-cpp-sine>
        org.oscairn.example.cpp-sine synth --param 1=-24)
    set_tests_properties(control-plugin-check-cpp-instrument PROPERTIES TIMEOUT 60 FAIL_REGULAR_EXPRESSION "FAIL")
endif()

# Project scaffolder tests (tools/oscairn-new.py, #392 and #403): scaffolds and builds C++ and Rust plugins with CI.
find_package(Python3 COMPONENTS Interpreter QUIET)
if(Python3_Interpreter_FOUND)
    set(oscairn_new_env "CXX=${CMAKE_CXX_COMPILER}")
    if(DEFINED OSCAIRN_RUST_VERSION AND NOT "${OSCAIRN_RUST_VERSION}" STREQUAL "")
        list(APPEND oscairn_new_env "RUSTUP_TOOLCHAIN=${OSCAIRN_RUST_VERSION}")
    endif()
    add_test(NAME sdk-oscairn-new COMMAND "${Python3_EXECUTABLE}" -m unittest -v "${PROJECT_SOURCE_DIR}/tools/test_oscairn_new.py")
    set_tests_properties(sdk-oscairn-new PROPERTIES TIMEOUT 180 WORKING_DIRECTORY "${PROJECT_SOURCE_DIR}" ENVIRONMENT "${oscairn_new_env}")
endif()
