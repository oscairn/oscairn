# The Roland FANTOM-06, -07 and -08 (docs/fantom-0.md): its panel holder and reader
# (rust/, panel_reader.h), its message link's reader (BmcLink.h), its gpio keys' reader (InputKeys.h), the tool that maps the panel and the
# panel map. Built here for their tests; the engine links the readers (through hosts/audio's
# DeviceReaders.h), and the image installs the holder, the tool and the map, only with
# OSCAIRN_ROLAND_FANTOM0, so a product without this panel has none of it.
if(NOT UNIX)
    return()
endif()
find_package(Threads REQUIRED)

add_library(oscairn_panel STATIC src/panel_reader.cpp)
target_include_directories(oscairn_panel SYSTEM PRIVATE ${PROJECT_SOURCE_DIR}/core/control/third_party)
target_include_directories(oscairn_panel PRIVATE ${PROJECT_SOURCE_DIR}/core/control/src) # JsonInput.h
target_include_directories(oscairn_panel PUBLIC include)
target_link_libraries(oscairn_panel PUBLIC oscairn_control)
target_compile_options(oscairn_panel PRIVATE -Wall -Wextra)
# The panel's tools are Rust (rust/src/bin; the crate takes no others, so cargo runs offline), linked by this build's C
# compiler when cross-compiling, for the target's CPU as samplepack is.
set(panel_tools_flags ${SAMPLEPACK_RUSTFLAGS})
if(CMAKE_CROSSCOMPILING)
    list(APPEND panel_tools_flags "-Clinker=${CMAKE_C_COMPILER}")
endif()
string(ASCII 31 panel_tools_us) # CARGO_ENCODED_RUSTFLAGS separates flags with 0x1f, so paths may hold spaces
list(JOIN panel_tools_flags "${panel_tools_us}" panel_tools_flags)
list(GET _sp_triples 0 panel_tools_triple) # samplepack's; one of a universal macOS build's: nothing there installs them
set(panel_tools_dir "${CMAKE_CURRENT_BINARY_DIR}/panel-tools-cargo")
set(panel_tools "${panel_tools_dir}/${panel_tools_triple}/release/oscairn-panel-dump" "${panel_tools_dir}/${panel_tools_triple}/release/oscairn-panel-holder")
add_custom_target(oscairn_panel_tools ALL
    COMMAND ${CMAKE_COMMAND} -E env RUSTUP_AUTO_INSTALL=0 RUSTUP_TOOLCHAIN=${OSCAIRN_RUST_VERSION} "CARGO_ENCODED_RUSTFLAGS=${panel_tools_flags}"
        ${SAMPLEPACK_CARGO} build --bins --release --locked --offline --target ${panel_tools_triple} --target-dir "${panel_tools_dir}"
    BYPRODUCTS ${panel_tools} WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}/rust" COMMENT "cargo build the FANTOM-0's panel tools" VERBATIM)
add_executable(oscairn-panel-reader-test tests/panel_reader.cpp)
target_link_libraries(oscairn-panel-reader-test PRIVATE oscairn_panel)
target_compile_options(oscairn-panel-reader-test PRIVATE -Wall -Wextra)
add_test(NAME control-panel-reader COMMAND oscairn-panel-reader-test $<TARGET_FILE:kick-clap-fixture-normal>
    ${CMAKE_CURRENT_SOURCE_DIR}/panels/fantom-07.json ${panel_tools_dir}/${panel_tools_triple}/release/oscairn-panel-dump)
set_tests_properties(control-panel-reader PROPERTIES TIMEOUT 60)

# The message link: its frame parser and its reader on a pty, plain POSIX.
add_executable(oscairn-bmc-link-test tests/bmc_link_test.cpp src/BmcLink.cpp)
target_include_directories(oscairn-bmc-link-test PRIVATE src)
target_link_libraries(oscairn-bmc-link-test PRIVATE Threads::Threads)
target_compile_options(oscairn-bmc-link-test PRIVATE -Wall -Wextra)
add_test(NAME engine-bmc-link COMMAND oscairn-bmc-link-test)
set_tests_properties(engine-bmc-link PROPERTIES TIMEOUT 30)

# The message link's Rust port (issue #23): its framing, parsing and encoding, run against the C++ above
# (tests/bmc_link_oracle.cpp, which the test builds itself; nothing opens a device).
# CARGO_TARGET_DIR, here and below, not --target-dir: the tests build their oracles there too, and in one shared
# folder a test would overwrite the oracle another is running.
add_test(NAME devices-bmc-link-rust COMMAND ${CMAKE_COMMAND} -E env RUSTUP_AUTO_INSTALL=0 "CARGO_TARGET_DIR=${CMAKE_CURRENT_BINARY_DIR}/bmc-link-rust-target"
    ${SAMPLEPACK_CARGO} test --offline WORKING_DIRECTORY ${CMAKE_CURRENT_SOURCE_DIR}/rust)
set_tests_properties(devices-bmc-link-rust PROPERTIES TIMEOUT 300)
# The device readers' Rust port (issue #23): keyboardInputs() and panelLamps()'s resolution, run against
# the C++ above (tests/device_readers_oracle.cpp, which the test builds itself; the oracle opens its
# keyboard reader on a pty, nothing touches a real device).
add_test(NAME devices-device-readers-rust COMMAND ${CMAKE_COMMAND} -E env RUSTUP_AUTO_INSTALL=0 "CARGO_TARGET_DIR=${CMAKE_CURRENT_BINARY_DIR}/device-readers-rust-target"
    ${SAMPLEPACK_CARGO} test --offline WORKING_DIRECTORY ${CMAKE_CURRENT_SOURCE_DIR}/rust)
set_tests_properties(devices-device-readers-rust PROPERTIES TIMEOUT 300)

# A control set's lamps at the device (issue 345, item 3): the engine's lamp host for the FANTOM
# (DeviceReaders.h's panelLamps) through a real keyboard reader on a pty in place of /dev/ttyGS0,
# by the panel map: on/off is the app's level 150 and 0, a level 0-255 lands unchanged, a control's
# color turns into its colored lamps' levels, and an unknown control sends nothing.
add_executable(oscairn-panel-lamp-test tests/panel_lamp_test.cpp src/DeviceReaders.cpp src/BmcLink.cpp)
target_include_directories(oscairn-panel-lamp-test PRIVATE src ${PROJECT_SOURCE_DIR}/hosts/audio ${PROJECT_SOURCE_DIR}/devices/roland-fantom0/include)
target_link_libraries(oscairn-panel-lamp-test PRIVATE oscairn_panel oscairn_control Threads::Threads)
target_compile_options(oscairn-panel-lamp-test PRIVATE -Wall -Wextra)
if(CMAKE_SYSTEM_NAME STREQUAL "Linux")
    target_sources(oscairn-panel-lamp-test PRIVATE src/InputKeys.cpp)
endif()
add_test(NAME control-panel-lamp COMMAND oscairn-panel-lamp-test ${CMAKE_CURRENT_SOURCE_DIR}/panels/fantom-07.json)
set_tests_properties(control-panel-lamp PROPERTIES TIMEOUT 30)

# oscairn-key-held's bit lookup, everywhere; the tool itself reads Linux input devices.
add_executable(oscairn-key-held-test tests/key_held_test.c)
add_test(NAME devices-key-held COMMAND oscairn-key-held-test)
# oscairn-tickgen-reset (signal 42, docs/fantom-0.md): plain POSIX, tested on a stand-in file.
add_executable(oscairn-tickgen-reset tools/tickgen_reset.c)
target_compile_options(oscairn-tickgen-reset PRIVATE -Wall -Wextra)
add_test(NAME devices-tickgen-reset COMMAND sh ${CMAKE_CURRENT_SOURCE_DIR}/tests/tickgen_reset.sh $<TARGET_FILE:oscairn-tickgen-reset>)
set_tests_properties(devices-tickgen-reset PROPERTIES TIMEOUT 30)
# The bundle's start, stop and boot scripts, dry, in a stand-in bundle (they read /proc).
if(CMAKE_SYSTEM_NAME STREQUAL "Linux")
    add_executable(oscairn-key-held tools/key_held.c)
    target_compile_options(oscairn-key-held PRIVATE -Wall -Wextra)
    # The scripts ask the engine for session.status with it (os/scripts/control-request.c).
    add_executable(oscairn-control-request ${PROJECT_SOURCE_DIR}/os/scripts/control-request.c)
    # Its slow sections (the boot decisions and the takeover, the crash restarts, the real start) are an entry each, so a
    # shared runner stays under the limit: all together took over 120 s there, 73 s here. "dry" is none of them.
    add_test(NAME devices-fantom-start COMMAND sh ${CMAKE_CURRENT_SOURCE_DIR}/tests/fantom_start.sh ${CMAKE_CURRENT_SOURCE_DIR}/bundle dry)
    foreach(part boot supervisor start)
        add_test(NAME devices-fantom-start-${part} COMMAND sh ${CMAKE_CURRENT_SOURCE_DIR}/tests/fantom_start.sh ${CMAKE_CURRENT_SOURCE_DIR}/bundle ${part})
    endforeach()
    set_tests_properties(devices-fantom-start devices-fantom-start-boot devices-fantom-start-supervisor devices-fantom-start-start PROPERTIES TIMEOUT 120)
    # The data folder outside the bundle, and an update tried at power-on, kept or given up (#218, #220).
    add_test(NAME devices-fantom-update COMMAND sh ${CMAKE_CURRENT_SOURCE_DIR}/tests/fantom_update.sh ${CMAKE_CURRENT_SOURCE_DIR}/bundle
        ${PROJECT_SOURCE_DIR}/os/buildroot/board/fantom-bundle/overlay)
    set_tests_properties(devices-fantom-update PROPERTIES TIMEOUT 120)
    # WRITE, MENU and TEMPO (gpio-keys, evdev): input_event records through a pipe.
    add_executable(oscairn-input-keys-test tests/input_keys_test.cpp src/InputKeys.cpp)
    target_include_directories(oscairn-input-keys-test PRIVATE src)
    target_link_libraries(oscairn-input-keys-test PRIVATE oscairn_control Threads::Threads)
    target_compile_options(oscairn-input-keys-test PRIVATE -Wall -Wextra)
    add_test(NAME devices-input-keys COMMAND oscairn-input-keys-test)
    set_tests_properties(devices-input-keys PROPERTIES TIMEOUT 30)
endif()

# The gpio keys' Rust port (issue #23): the same byte stream through both, every control played
# compared (tests/input_keys_oracle.cpp, which the test builds itself; nothing opens a device). Off
# Linux the oracle builds against tests/keys_shim/linux/input.h; on Linux the system header.
add_test(NAME devices-input-keys-rust COMMAND ${CMAKE_COMMAND} -E env RUSTUP_AUTO_INSTALL=0 "CARGO_TARGET_DIR=${CMAKE_CURRENT_BINARY_DIR}/input-keys-rust-target"
    ${SAMPLEPACK_CARGO} test --offline WORKING_DIRECTORY ${CMAKE_CURRENT_SOURCE_DIR}/rust)
set_tests_properties(devices-input-keys-rust PROPERTIES TIMEOUT 300)

# The panel reader and holder's Rust port (issue #23): the same messages, map changes, malformed
# streams, socket lifecycle and holder seam through both, every event, log line and count compared
# (tests/panel_reader_oracle.cpp, which the tests build themselves; the holder's device is a test
# seam, nothing touches a real device); the holder's signals and takeover guard as a process, and the
# two tools as programs.
add_test(NAME devices-panel-reader-rust COMMAND ${CMAKE_COMMAND} -E env RUSTUP_AUTO_INSTALL=0 "CARGO_TARGET_DIR=${CMAKE_CURRENT_BINARY_DIR}/panel-reader-rust-target"
    ${SAMPLEPACK_CARGO} test --offline --test panel_reader --test panel_holder --test panel_holder_process --test panel_tools
    WORKING_DIRECTORY ${CMAKE_CURRENT_SOURCE_DIR}/rust)
set_tests_properties(devices-panel-reader-rust PROPERTIES TIMEOUT 300)

if(OSCAIRN_ROLAND_FANTOM0)
    # The engine's panel and keys (hosts/audio's DeviceReaders.h).
    add_library(oscairn_roland_fantom0 STATIC src/DeviceReaders.cpp src/BmcLink.cpp)
    target_include_directories(oscairn_roland_fantom0 PRIVATE src ${PROJECT_SOURCE_DIR}/hosts/audio)
    target_link_libraries(oscairn_roland_fantom0 PUBLIC oscairn_panel Threads::Threads)
    target_compile_options(oscairn_roland_fantom0 PRIVATE -Wall -Wextra)
    if(CMAKE_SYSTEM_NAME STREQUAL "Linux")
        target_sources(oscairn_roland_fantom0 PRIVATE src/InputKeys.cpp)
    endif()
    install(PROGRAMS ${panel_tools} DESTINATION bin)
    # oscairn-update (core/package/rust, RFC 0028), which oscairn-fantom-update runs.
    set(update_env RUSTUP_AUTO_INSTALL=0 RUSTUP_TOOLCHAIN=${OSCAIRN_RUST_VERSION} "CARGO_ENCODED_RUSTFLAGS=${panel_tools_flags}")
    set(update_source "")
    if(OSCAIRN_UI_VENDOR) # a device build: offline, as core/CMakeLists.txt's
        set(update_source --offline --config "source.crates-io.replace-with='oscairn-vendor'" --config "source.oscairn-vendor.directory='${OSCAIRN_UI_VENDOR}'")
    endif()
    set(update_dir "${CMAKE_CURRENT_BINARY_DIR}/update-cargo")
    set(update_tool "${update_dir}/${panel_tools_triple}/release/oscairn-update")
    add_custom_target(oscairn_update ALL COMMAND ${CMAKE_COMMAND} -E env ${update_env} ${SAMPLEPACK_CARGO} build --release --locked ${update_source}
        -p oscairn-package --bin oscairn-update --target ${panel_tools_triple} --target-dir "${update_dir}"
        BYPRODUCTS "${update_tool}" WORKING_DIRECTORY "${PROJECT_SOURCE_DIR}/core/package/rust" COMMENT "cargo build oscairn-update" VERBATIM)
    install(PROGRAMS "${update_tool}" DESTINATION bin)
    if(CMAKE_SYSTEM_NAME STREQUAL "Linux")
        install(TARGETS oscairn-key-held oscairn-control-request oscairn-tickgen-reset RUNTIME DESTINATION bin)
    endif()
    install(FILES panels/fantom-07.json DESTINATION share/oscairn/panels)
endif()
