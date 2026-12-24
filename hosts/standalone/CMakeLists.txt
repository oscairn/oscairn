# The desktop app: oscairn-ui, the Rust UI (docs/rust-ui.md), is the program. It starts the engine found beside it
# (oscairn-engine, with the worker and scan helpers, the audio device library, plugins/ and themes/) and stops it on quit. This target puts them
# together in the build folder as an install puts them: macOS, app/Oscairn.app, whose main executable is oscairn-ui and
# whose engine has no Dock icon (hosts/engine/Info.plist, LSUIElement); elsewhere the folder app/. The icons are
# embedded by the UI (ui/slint); the data folders themes/ and profiles/ are in hosts/common.
if(APPLE)
    set(app_contents "${CMAKE_CURRENT_BINARY_DIR}/app/Oscairn.app/Contents")
    set(app_programs "${app_contents}/MacOS")
else()
    set(app_programs "${CMAKE_CURRENT_BINARY_DIR}/app")
endif()
set(bundled_plugins oscairn_step_sequencer oscairn_basic_synth oscairn_delay oscairn_lfo oscairn_motion_sequencer oscairn_transpose oscairn_midi_delay oscairn_splitters)
if(TARGET oscairn_modular)
    list(APPEND bundled_plugins oscairn_modular)
endif()
set(bundled_plugin_files "")
foreach(plugin IN LISTS bundled_plugins)
    list(APPEND bundled_plugin_files "$<TARGET_FILE:${plugin}>")
endforeach()
get_property(engine_program GLOBAL PROPERTY OSCAIRN_ENGINE_PROGRAM) # hosts/engine's: the shell installed
add_custom_target(oscairn_standalone ALL
    COMMAND ${CMAKE_COMMAND} -E make_directory "${app_programs}/plugins"
    COMMAND ${CMAKE_COMMAND} -E copy_if_different $<TARGET_FILE:oscairn-plugin-scan> "${app_programs}/oscairn-plugin-scan${CMAKE_EXECUTABLE_SUFFIX}"
    COMMAND ${CMAKE_COMMAND} -E copy_if_different $<TARGET_FILE:${engine_program}> "${app_programs}/oscairn-engine${CMAKE_EXECUTABLE_SUFFIX}"
    COMMAND ${CMAKE_COMMAND} -E copy_if_different $<TARGET_FILE:oscairn-plugin-worker> "${app_programs}/oscairn-plugin-worker${CMAKE_EXECUTABLE_SUFFIX}"
    COMMAND ${CMAKE_COMMAND} -E copy_if_different "${OSCAIRN_AUDIO_DEVICE_LIBRARY}" "${app_programs}/"
    COMMAND ${CMAKE_COMMAND} -E copy_directory "${CMAKE_CURRENT_SOURCE_DIR}/../common/themes" "${app_programs}/themes"
    COMMAND ${CMAKE_COMMAND} -E copy_if_different ${bundled_plugin_files} "${app_programs}/plugins"
    COMMENT "Oscairn: the desktop app's programs"
    VERBATIM)
add_dependencies(oscairn_standalone ${engine_program} oscairn-plugin-worker oscairn-plugin-scan oscairn_audio_device ${bundled_plugins})
# The Rust UI, which the top level orders to build first.
if(OSCAIRN_UI AND NOT CMAKE_CROSSCOMPILING)
    add_custom_command(TARGET oscairn_standalone POST_BUILD
        COMMAND ${CMAKE_COMMAND} -E copy_if_different "${CMAKE_BINARY_DIR}/ui-cargo/release/oscairn-ui${CMAKE_EXECUTABLE_SUFFIX}" "${app_programs}/oscairn-ui${CMAKE_EXECUTABLE_SUFFIX}"
        VERBATIM)
endif()
if(APPLE)
    set(OSCAIRN_BUNDLE_VERSION ${PROJECT_VERSION})
    configure_file(Info.plist.in "${app_contents}/Info.plist" @ONLY)
    add_custom_command(TARGET oscairn_standalone POST_BUILD
        COMMAND ${CMAKE_COMMAND} -E make_directory "${app_contents}/Resources"
        COMMAND sh "${CMAKE_CURRENT_SOURCE_DIR}/make-icns.sh" "${CMAKE_CURRENT_SOURCE_DIR}/../../branding/app-icon-1024.png" "${app_contents}/Resources/Oscairn.icns"
        VERBATIM)
endif()

# Built-in themes (with their fonts) are ordinary theme folders; Linux finds them under share/.
if(NOT APPLE)
    install(DIRECTORY ../common/themes/ DESTINATION share/oscairn/themes)
endif()

# oscairn-ui as the program, with the real engine, no window (--no-window) and no device (--audio null): it starts the
# engine, restarts it when it ends, gives up after three restarts in a minute, and stops it when it quits.
find_package(Python3 COMPONENTS Interpreter QUIET)
if(Python3_Interpreter_FOUND AND OSCAIRN_UI AND NOT CMAKE_CROSSCOMPILING)
    add_test(NAME desktop-rust-ui COMMAND "${Python3_EXECUTABLE}" "${CMAKE_CURRENT_SOURCE_DIR}/tests/desktop_rust_ui.py"
        "${app_programs}/oscairn-ui${CMAKE_EXECUTABLE_SUFFIX}" "${CMAKE_CURRENT_BINARY_DIR}/rust-ui")
    set_tests_properties(desktop-rust-ui PROPERTIES TIMEOUT 300)
    # The same with the Rust engine shell, where hosts/engine's own tests of it (engine-shell-*, POSIX's) do not run.
    if(WIN32 AND TARGET oscairn-engine-rust AND NOT engine_program STREQUAL "oscairn-engine-rust")
        set(rust_shell_app "${CMAKE_CURRENT_BINARY_DIR}/app-engine-rust")
        add_dependencies(oscairn_standalone oscairn-engine-rust)
        add_custom_command(TARGET oscairn_standalone POST_BUILD
            COMMAND ${CMAKE_COMMAND} -E copy_directory "${app_programs}" "${rust_shell_app}"
            COMMAND ${CMAKE_COMMAND} -E copy_if_different $<TARGET_FILE:oscairn-engine-rust> "${rust_shell_app}/oscairn-engine${CMAKE_EXECUTABLE_SUFFIX}"
            VERBATIM)
        add_test(NAME desktop-rust-ui-engine-shell COMMAND "${Python3_EXECUTABLE}" "${CMAKE_CURRENT_SOURCE_DIR}/tests/desktop_rust_ui.py"
            "${rust_shell_app}/oscairn-ui${CMAKE_EXECUTABLE_SUFFIX}" "${CMAKE_CURRENT_BINARY_DIR}/rust-ui-engine-shell")
        set_tests_properties(desktop-rust-ui-engine-shell PROPERTIES TIMEOUT 300)
    endif()
endif()
