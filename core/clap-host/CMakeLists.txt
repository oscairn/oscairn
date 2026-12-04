# The CLAP host is Rust (rust/, built into the engine core's static library by core/CMakeLists.txt, which also builds
# kick_clap_host, its C++ face for C++ callers, from plugin-host/src/kick_clap.cpp). Here: the test fixtures.
add_library(kick_clap_sanitizers INTERFACE)
option(KICK_CLAP_SANITIZE "Enable address and undefined-behavior sanitizers for the CLAP fixtures" OFF)
if(KICK_CLAP_SANITIZE AND NOT MSVC)
    target_compile_options(kick_clap_sanitizers INTERFACE -fsanitize=address,undefined -fno-omit-frame-pointer)
    target_link_options(kick_clap_sanitizers INTERFACE -fsanitize=address,undefined)
endif()
option(KICK_CLAP_BUILD_TESTS "Build the CLAP host's conformance fixtures and test" ON)
if(KICK_CLAP_BUILD_TESTS)
    enable_testing()
    add_subdirectory(tests)
endif()
