# The Roland FANTOM-06, -07 and -08 (docs/fantom-0.md): its panel holder and reader, its message link's reader, its gpio keys'
# reader and the tool that maps the panel (rust/), and the panel map. Built here for their tests; the engine links the readers
# (hosts/audio/rust), and the image installs the holder, the tool and the map, only with OSCAIRN_ROLAND_FANTOM0, so a product
# without this panel has none of it.
if(NOT UNIX)
    return()
endif()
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

# All of the crate's tests: the readers, held to what the C++ they replaced answered (rust/tests/recorded), the holder's signals
# and takeover guard as a process, and the two tools as programs. Nothing opens a device.
add_test(NAME devices-bmc-link-rust COMMAND ${CMAKE_COMMAND} -E env RUSTUP_AUTO_INSTALL=0 "CARGO_TARGET_DIR=${CMAKE_CURRENT_BINARY_DIR}/bmc-link-rust-target"
    ${SAMPLEPACK_CARGO} test --offline WORKING_DIRECTORY ${CMAKE_CURRENT_SOURCE_DIR}/rust)
set_tests_properties(devices-bmc-link-rust PROPERTIES TIMEOUT 300)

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
    install(TARGETS oscairn-key-held RUNTIME DESTINATION bin) # every image's: oscairn-session reads the board's reset key with it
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
    # The system's USB drives in the bundle (#836).
    add_test(NAME devices-fantom-chroot COMMAND sh ${CMAKE_CURRENT_SOURCE_DIR}/tests/fantom_chroot.sh ${PROJECT_SOURCE_DIR}/os/buildroot/board/fantom-bundle/overlay)
    set_tests_properties(devices-fantom-chroot PROPERTIES TIMEOUT 30)
    # The USB installer (#847), made by usb-installer/build.py from an update signed with the package tests' oscairn-sign.
    find_package(Python3 COMPONENTS Interpreter QUIET)
    if(Python3_Interpreter_FOUND AND NOT CMAKE_CROSSCOMPILING)
        add_test(NAME devices-fantom-usb-install COMMAND sh ${CMAKE_CURRENT_SOURCE_DIR}/tests/fantom_usb_install.sh ${CMAKE_CURRENT_SOURCE_DIR}/usb-installer
            ${CMAKE_CURRENT_SOURCE_DIR}/bundle ${CMAKE_BINARY_DIR}/package-cargo/release/oscairn-sign ${Python3_EXECUTABLE})
        set_tests_properties(devices-fantom-usb-install PROPERTIES TIMEOUT 120)
    endif()
endif()

if(OSCAIRN_ROLAND_FANTOM0)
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
        install(TARGETS oscairn-control-request oscairn-tickgen-reset RUNTIME DESTINATION bin)
    endif()
    install(FILES panels/fantom-07.json DESTINATION share/oscairn/panels)
endif()
