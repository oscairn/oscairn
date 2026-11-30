# Desktop app: no window. It starts the engine helper (--connect reaches a running one) and the Rust UI, and quits when the UI ends.
juce_add_gui_app(oscairn_standalone
    PRODUCT_NAME "Oscairn"
    COMPANY_NAME "Oscairn"
    BUNDLE_ID org.oscairn.standalone
    NEEDS_CURL TRUE
    ICON_BIG "${CMAKE_CURRENT_SOURCE_DIR}/../../branding/app-icon-1024.png"
    ICON_SMALL "${CMAKE_CURRENT_SOURCE_DIR}/../../branding/app-icon-1024.png"
    MICROPHONE_PERMISSION_ENABLED TRUE
    MICROPHONE_PERMISSION_TEXT "Oscairn uses selected audio inputs for live instruments, effects and routing.")

target_sources(oscairn_standalone PRIVATE Main.cpp Engine.cpp SoundPickerModel.cpp DesktopProfile.cpp)
target_compile_definitions(oscairn_standalone PRIVATE
    JUCE_WEB_BROWSER=0
    JUCE_APPLICATION_NAME_STRING="$<TARGET_PROPERTY:oscairn_standalone,JUCE_PRODUCT_NAME>"
    JUCE_APPLICATION_VERSION_STRING="$<TARGET_PROPERTY:oscairn_standalone,JUCE_VERSION>"
    OSCAIRN_RELEASE="${OSCAIRN_RELEASE}"
    # The demo loads the plugins from the build tree unless --plugins says otherwise.
    OSCAIRN_PLUGIN_DIR="$<TARGET_FILE_DIR:oscairn_step_sequencer>")
target_link_libraries(oscairn_standalone PRIVATE
    oscairn_audio_host
    oscairn_host_process
    oscairn_control_socket
    juce::juce_events
    juce::juce_recommended_config_flags
    juce::juce_recommended_warning_flags)
set(bundled_plugins oscairn_step_sequencer oscairn_basic_synth oscairn_delay oscairn_lfo oscairn_transpose oscairn_midi_delay oscairn_splitters)
if(TARGET oscairn_modular)
    list(APPEND bundled_plugins oscairn_modular)
endif()
set(bundled_plugin_files "")
foreach(plugin IN LISTS bundled_plugins)
    list(APPEND bundled_plugin_files "$<TARGET_FILE:${plugin}>")
endforeach()
add_dependencies(oscairn_standalone oscairn-plugin-scan oscairn_engine_host oscairn-plugin-worker ${bundled_plugins})
set_property(TARGET oscairn_standalone APPEND PROPERTY LINK_DEPENDS
    "$<TARGET_FILE:oscairn-plugin-scan>;$<TARGET_FILE:oscairn_engine_host>;$<TARGET_FILE:oscairn-plugin-worker>;${bundled_plugin_files}")
add_custom_command(TARGET oscairn_standalone POST_BUILD
    COMMAND ${CMAKE_COMMAND} -E copy_if_different $<TARGET_FILE:oscairn-plugin-scan> $<TARGET_FILE_DIR:oscairn_standalone>/oscairn-plugin-scan
    COMMAND ${CMAKE_COMMAND} -E copy_if_different $<TARGET_FILE:oscairn_engine_host> $<TARGET_FILE_DIR:oscairn_standalone>/oscairn-engine
    COMMAND ${CMAKE_COMMAND} -E copy_if_different $<TARGET_FILE:oscairn-plugin-worker> $<TARGET_FILE_DIR:oscairn_standalone>/oscairn-plugin-worker
    COMMAND ${CMAKE_COMMAND} -E make_directory $<TARGET_FILE_DIR:oscairn_standalone>/plugins
    COMMAND ${CMAKE_COMMAND} -E copy_directory ${CMAKE_CURRENT_SOURCE_DIR}/../common/themes $<TARGET_FILE_DIR:oscairn_standalone>/themes
    COMMAND ${CMAKE_COMMAND} -E copy_if_different
        ${bundled_plugin_files}
        $<TARGET_FILE_DIR:oscairn_standalone>/plugins
    VERBATIM)
# The Rust UI beside the app, which starts it as its interface on a computer (docs/rust-ui.md);
# the top level orders its build first. A device's build installs it to bin/ (ui/CMakeLists.txt).
if(OSCAIRN_UI AND NOT CMAKE_CROSSCOMPILING)
    set_property(TARGET oscairn_standalone APPEND PROPERTY LINK_DEPENDS "${CMAKE_BINARY_DIR}/ui-cargo/release/oscairn-ui")
    add_custom_command(TARGET oscairn_standalone POST_BUILD
        COMMAND ${CMAKE_COMMAND} -E copy_if_different "${CMAKE_BINARY_DIR}/ui-cargo/release/oscairn-ui" $<TARGET_FILE_DIR:oscairn_standalone>/oscairn-ui
        VERBATIM)
endif()

install(TARGETS oscairn_standalone RUNTIME DESTINATION bin BUNDLE DESTINATION Applications)
# Built-in themes (with their fonts) are ordinary theme folders; Linux finds them under share/.
if(NOT APPLE)
    install(DIRECTORY ../common/themes/ DESTINATION share/oscairn/themes)
endif()

# The real app executable, launched with a stub in place of oscairn-ui: starts the engine and the Rust UI, quits when it ends
# (no window, no audio or MIDI device).
find_package(Python3 COMPONENTS Interpreter QUIET)
if(Python3_Interpreter_FOUND)
    add_test(NAME desktop-rust-ui COMMAND "${Python3_EXECUTABLE}" "${CMAKE_CURRENT_SOURCE_DIR}/tests/desktop_rust_ui.py"
        $<TARGET_FILE:oscairn_standalone> "${CMAKE_CURRENT_BINARY_DIR}/rust-ui")
    set_tests_properties(desktop-rust-ui PROPERTIES TIMEOUT 300)
endif()
