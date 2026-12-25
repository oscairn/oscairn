# The desktop app: oscairn-ui, the Rust UI (docs/rust-ui.md), is the program. It starts the engine found beside it
# (oscairn-engine, with the worker and scan helpers, plugins/ and themes/) and stops it on quit. This target puts them
# together in the build folder as an install puts them: macOS, app/Oscairn.app, whose main executable is oscairn-ui and
# whose engine has no Dock icon (hosts/engine/Info.plist, LSUIElement); elsewhere the folder app/. The icons are
# embedded by the UI (ui/slint); the data folders themes/ and profiles/ are in hosts/common.
if(APPLE)
    set(app_contents "${CMAKE_CURRENT_BINARY_DIR}/app/Oscairn.app/Contents")
    set(app_programs "${app_contents}/MacOS")
else()
    set(app_programs "${CMAKE_CURRENT_BINARY_DIR}/app")
endif()
set(bundled_plugins oscairn_step_sequencer oscairn_basic_synth oscairn_lfo oscairn_motion_sequencer oscairn_envelope_follower oscairn_transpose oscairn_midi_delay oscairn_splitters)
set(bundled_plugin_files "")
foreach(plugin IN LISTS bundled_plugins)
    list(APPEND bundled_plugin_files "$<TARGET_FILE:${plugin}>")
endforeach()
add_custom_target(oscairn_standalone ALL
    COMMAND ${CMAKE_COMMAND} -E make_directory "${app_programs}/plugins"
    COMMAND ${CMAKE_COMMAND} -E copy_if_different $<TARGET_FILE:oscairn-plugin-scan> "${app_programs}/oscairn-plugin-scan${CMAKE_EXECUTABLE_SUFFIX}"
    COMMAND ${CMAKE_COMMAND} -E copy_if_different $<TARGET_FILE:oscairn-engine> "${app_programs}/oscairn-engine${CMAKE_EXECUTABLE_SUFFIX}"
    COMMAND ${CMAKE_COMMAND} -E copy_if_different $<TARGET_FILE:oscairn-plugin-worker> "${app_programs}/oscairn-plugin-worker${CMAKE_EXECUTABLE_SUFFIX}"
    COMMAND ${CMAKE_COMMAND} -E copy_directory "${CMAKE_CURRENT_SOURCE_DIR}/../common/themes" "${app_programs}/themes"
    COMMAND ${CMAKE_COMMAND} -E copy_if_different ${bundled_plugin_files} "${app_programs}/plugins"
    COMMENT "Oscairn: the desktop app's programs"
    VERBATIM)
add_dependencies(oscairn_standalone oscairn-engine oscairn-plugin-worker oscairn-plugin-scan ${bundled_plugins})
find_package(Python3 COMPONENTS Interpreter QUIET)
# The Rust UI, which the top level orders to build first.
if(OSCAIRN_UI AND NOT CMAKE_CROSSCOMPILING)
    add_custom_command(TARGET oscairn_standalone POST_BUILD
        COMMAND ${CMAKE_COMMAND} -E copy_if_different "${CMAKE_BINARY_DIR}/ui-cargo/release/oscairn-ui${CMAKE_EXECUTABLE_SUFFIX}" "${app_programs}/oscairn-ui${CMAKE_EXECUTABLE_SUFFIX}"
        VERBATIM)
    # The launcher, an app of the built-in apps' folder, Apps/ beside the program (ui/src/apps/mod.rs `folder`).
    if(NOT WIN32)
        add_custom_command(TARGET oscairn_standalone POST_BUILD
            COMMAND ${CMAKE_COMMAND} -E make_directory "${app_programs}/Apps/oscairn.launcher"
            COMMAND ${CMAKE_COMMAND} -E copy_if_different "${CMAKE_BINARY_DIR}/ui-cargo/release/oscairn-launcher"
                "${CMAKE_SOURCE_DIR}/ui/launcher/app.json" "${app_programs}/Apps/oscairn.launcher/"
            VERBATIM)
    endif()
endif()
# The licenses of the crates linked into the app, its plugins and the DAW plugin, which tools/release-licenses.sh ships; a
# crate with none stops the build (#885).
if(Python3_Interpreter_FOUND AND OSCAIRN_UI AND NOT CMAKE_CROSSCOMPILING)
    add_custom_target(oscairn_crate_licenses COMMAND ${CMAKE_COMMAND} -E env RUSTUP_AUTO_INSTALL=0 RUSTUP_TOOLCHAIN=${OSCAIRN_RUST_VERSION}
        "${Python3_EXECUTABLE}" "${PROJECT_SOURCE_DIR}/os/scripts/crate-licenses.py" --linked "${SAMPLEPACK_CARGO}" "${CMAKE_BINARY_DIR}/crate-licenses" ${_sp_triples}
        COMMENT "The licenses of the linked crates" VERBATIM)
    add_dependencies(oscairn_standalone oscairn_crate_licenses)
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
if(Python3_Interpreter_FOUND AND OSCAIRN_UI AND NOT CMAKE_CROSSCOMPILING)
    add_test(NAME desktop-rust-ui COMMAND "${Python3_EXECUTABLE}" "${CMAKE_CURRENT_SOURCE_DIR}/tests/desktop_rust_ui.py"
        "${app_programs}/oscairn-ui${CMAKE_EXECUTABLE_SUFFIX}" "${CMAKE_CURRENT_BINARY_DIR}/rust-ui")
    set_tests_properties(desktop-rust-ui PROPERTIES TIMEOUT 300)
endif()
