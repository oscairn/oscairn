# oscairn-juce's tests, with stand-ins for JUCE's classes (tests/juce_stubs.h): no JUCE download.
add_executable(oscairn_juce_test tests/test.cpp src/entry.cpp)
target_include_directories(oscairn_juce_test PRIVATE include tests)
target_compile_definitions(oscairn_juce_test PRIVATE OSCAIRN_JUCE_STUBS="juce_stubs.h")
target_link_libraries(oscairn_juce_test PRIVATE oscairn_clap_headers)
add_test(NAME oscairn-juce COMMAND oscairn_juce_test)
