# The CLAP host is Rust (rust/, built into the engine core's static library by core/CMakeLists.txt). Here: the test fixtures.
option(KICK_CLAP_BUILD_TESTS "Build the CLAP host's conformance fixtures" ON)
if(KICK_CLAP_BUILD_TESTS)
    add_subdirectory(tests)
endif()
