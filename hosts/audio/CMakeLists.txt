# The engine's audio, MIDI and controllers in Rust (rust/, #23 stage 7): its tests, some against what the C++ it replaced
# answered (rust/tests/recorded). No sound card or MIDI port is opened: cpal_live plays to a file on Linux. Offline, on the
# crates audio-device's and the core's builds fetched: its Cargo.lock names no others. It builds the control crate with them.
# OSCAIRN_TEST_PLUGINS: the plugins folder of this build, the startup Performance's synth for the tests that listen
# (tests/audio_host_sound.rs, audio_host_rt.rs, usb_audio.rs); OSCAIRN_TEST_MEMORY: the fixture plugin of tests/panel_chain.rs (the FANTOM-0's
# panel reader into a Session); audio-rust-workers runs the listening ones again with every plugin in a worker.
# USB audio from a computer is tested whether or not OSCAIRN_USB_GADGET builds it into the engine.
if(NOT OSCAIRN_POSIX_HOST)
    return()
endif()
add_test(NAME audio-rust COMMAND ${CMAKE_COMMAND} -E env RUSTUP_AUTO_INSTALL=0 OSCAIRN_TEST_PLUGINS=$<TARGET_FILE_DIR:oscairn_step_sequencer>
    OSCAIRN_TEST_MEMORY=$<TARGET_FILE:kick-clap-fixture-normal> ${SAMPLEPACK_CARGO} test --locked --offline
    --features=usb-gadget$<$<BOOL:${OSCAIRN_ROLAND_FANTOM0}>:,roland-fantom0>
    --target-dir "${CMAKE_CURRENT_BINARY_DIR}/audio-rust-target" WORKING_DIRECTORY ${CMAKE_CURRENT_SOURCE_DIR}/rust COMMAND_EXPAND_LISTS)
set_tests_properties(audio-rust PROPERTIES TIMEOUT 900)
add_test(NAME audio-rust-workers COMMAND ${CMAKE_COMMAND} -E env RUSTUP_AUTO_INSTALL=0 OSCAIRN_TEST_PLUGINS=$<TARGET_FILE_DIR:oscairn_step_sequencer>
    OSCAIRN_PLUGIN_WORKER=$<TARGET_FILE:oscairn-plugin-worker> ${SAMPLEPACK_CARGO} test --locked --offline --test audio_host_sound
    --features=usb-gadget$<$<BOOL:${OSCAIRN_ROLAND_FANTOM0}>:,roland-fantom0>
    --target-dir "${CMAKE_CURRENT_BINARY_DIR}/audio-rust-target" WORKING_DIRECTORY ${CMAKE_CURRENT_SOURCE_DIR}/rust COMMAND_EXPAND_LISTS)
set_tests_properties(audio-rust-workers PROPERTIES TIMEOUT 900 RUN_SERIAL TRUE) # no deadline may be missed
