# The Rust UI (docs/rust-ui.md): built with cargo at the release rust-toolchain.toml pins, as
# samplepack is, into the build folder; installed as bin/oscairn-ui. A device's build
# (OSCAIRN_ROLAND_FANTOM0) or any other cross build (an OS image) is for the device's display (the
# cargo feature kms: a client of the compositor below, or straight on the display); a build for the computer it runs on, a window (desktop). Cargo downloads its crates on the first build,
# unless OSCAIRN_UI_VENDOR names a folder holding them (the device bundle's oscairn-ui-crates).
set(OSCAIRN_UI_VENDOR "" CACHE PATH "A cargo directory source with every crate ui/Cargo.lock names; cargo then runs offline")
set(ui_dir "${CMAKE_BINARY_DIR}/ui-cargo")
set(ui_features --no-default-features --features $<IF:$<OR:$<BOOL:${OSCAIRN_ROLAND_FANTOM0}>,$<BOOL:${CMAKE_CROSSCOMPILING}>>,kms,desktop>)
# Widgets compiled at run time (RFC 0051, the cargo feature widgets; the option is the top folder's).
if(OSCAIRN_UI_WIDGETS)
    list(APPEND ui_features --features widgets)
endif()
# Drawing on the GPU (#911, the cargo feature gpu), for an image whose profile says it has one; never the FANTOM-0.
if(OSCAIRN_UI_GPU)
    if(OSCAIRN_ROLAND_FANTOM0 OR NOT CMAKE_CROSSCOMPILING)
        message(FATAL_ERROR "OSCAIRN_UI_GPU is for a device's image whose GPU has a Mesa driver, not the FANTOM-0 or a computer's build")
    endif()
    list(APPEND ui_features --features gpu)
    # The compositor draws on the GPU too, and takes clients' GPU buffers (#915).
    set(compositor_features --features gpu)
endif()
# A measurement build (#734): the probe that opens screens for frame-time measurements on a device. Never a product's.
if(OSCAIRN_UI_PROBE)
    list(APPEND ui_features --features widget-probe)
endif()
set(ui_options "")
# The release and the commit the programs are built with, which the Settings app's About page says (src/settings_keys.rs).
set(ui_env RUSTUP_AUTO_INSTALL=0 "OSCAIRN_RELEASE=${OSCAIRN_RELEASE}" "OSCAIRN_SOURCE_COMMIT=${OSCAIRN_SOURCE_COMMIT}")
# A widget's fault is a panic the runtime catches (src/widgets.rs `guard`): a widgets build unwinds; one that aborts
# draws every widget's fallback.
if(OSCAIRN_UI_WIDGETS)
    list(APPEND ui_env CARGO_PROFILE_RELEASE_PANIC=unwind)
endif()
# cargo and rustup live under the invoking user's home by default; pass the real paths through
# explicitly (resolved at configure time) so the ui-rust test still finds the toolchain and its
# crates when a runner sets HOME to an empty or unrelated folder. Windows has no HOME: the user's profile there.
set(_ui_home "$ENV{HOME}")
if(WIN32 AND _ui_home STREQUAL "")
    file(TO_CMAKE_PATH "$ENV{USERPROFILE}" _ui_home)
endif()
if(NOT "$ENV{CARGO_HOME}" STREQUAL "")
    set(_ui_cargo_home "$ENV{CARGO_HOME}")
else()
    set(_ui_cargo_home "${_ui_home}/.cargo")
endif()
if(NOT "$ENV{RUSTUP_HOME}" STREQUAL "")
    set(_ui_rustup_home "$ENV{RUSTUP_HOME}")
else()
    set(_ui_rustup_home "${_ui_home}/.rustup")
endif()
list(APPEND ui_env "CARGO_HOME=${_ui_cargo_home}" "RUSTUP_HOME=${_ui_rustup_home}")
if(OSCAIRN_UI_VENDOR)
    list(APPEND ui_options --offline --config "source.crates-io.replace-with='oscairn-vendor'" --config "source.oscairn-vendor.directory='${OSCAIRN_UI_VENDOR}'")
endif()
set(ui_binary "${ui_dir}/release/oscairn-ui${CMAKE_EXECUTABLE_SUFFIX}")
if(CMAKE_CROSSCOMPILING)
    # For the target, linked by this build's C compiler (the toolchain's sysroot with it), its
    # system libraries found by this build's pkg-config (Buildroot's, at the target's staging).
    # The linker as a rustflag, not target.<triple>.linker: with --target, rustflags reach only
    # the target's code, so build scripts and macros still link for the build machine, whose
    # triple may be the same (an arm64 container).
    set(ui_triple "${CMAKE_SYSTEM_PROCESSOR}-unknown-linux-gnu")
    list(APPEND ui_options --target ${ui_triple})
    list(APPEND ui_env "CARGO_ENCODED_RUSTFLAGS=-Clinker=${CMAKE_C_COMPILER}" PKG_CONFIG_ALLOW_CROSS=1)
    set(ui_binary "${ui_dir}/${ui_triple}/release/oscairn-ui")
endif()
# Cargo decides what is stale; it leaves the binary alone when nothing changed.
add_custom_target(oscairn_ui ALL
    COMMAND ${CMAKE_COMMAND} -E env ${ui_env} ${SAMPLEPACK_CARGO} build --release --locked ${ui_options} ${ui_features} --target-dir "${ui_dir}"
    BYPRODUCTS "${ui_binary}"
    WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}"
    COMMENT "cargo build oscairn-ui"
    VERBATIM COMMAND_EXPAND_LISTS)
install(PROGRAMS "${ui_binary}" DESTINATION bin)
# The launcher (src/bin/oscairn-launcher.rs), which the same cargo build makes: an app of the built-in apps' folder
# (src/apps/mod.rs `folder`), its manifest beside it. Not on Windows, where no app runs as a program of its own yet.
if(NOT WIN32)
    get_filename_component(ui_programs "${ui_binary}" DIRECTORY)
    install(PROGRAMS "${ui_programs}/oscairn-launcher" DESTINATION share/oscairn/apps/oscairn.launcher)
    install(FILES launcher/app.json DESTINATION share/oscairn/apps/oscairn.launcher)
endif()
# The device's Wayland compositor (compositor/), which starts the UI on an image: Linux's display and input only.
if(CMAKE_SYSTEM_NAME STREQUAL "Linux" AND (OSCAIRN_ROLAND_FANTOM0 OR CMAKE_CROSSCOMPILING))
    get_filename_component(compositor_dir "${ui_binary}" DIRECTORY)
    add_custom_target(oscairn_compositor ALL
        COMMAND ${CMAKE_COMMAND} -E env ${ui_env} ${SAMPLEPACK_CARGO} build --release --locked ${ui_options} ${compositor_features} --target-dir "${ui_dir}"
        BYPRODUCTS "${compositor_dir}/oscairn-compositor"
        WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}/compositor"
        COMMENT "cargo build oscairn-compositor"
        VERBATIM COMMAND_EXPAND_LISTS)
    install(PROGRAMS "${compositor_dir}/oscairn-compositor" DESTINATION bin)
endif()
# Its tests: headless (the software renderer into a buffer, no window), a fake engine on a
# socket, and the real engine with no audio device when this build has it.
set(ui_test_env "")
if(TARGET oscairn-engine)
    list(APPEND ui_test_env "OSCAIRN_ENGINE=$<TARGET_FILE:oscairn-engine>")
endif()
if(TARGET oscairn_basic_synth) # a plugin the tests install in a store (src/tests/widget_check.rs)
    list(APPEND ui_test_env "OSCAIRN_TEST_PLUGIN=$<TARGET_FILE:oscairn_basic_synth>")
endif()
if(TARGET oscairn_package_sign) # oscairn-sign (core/control), which packs the app the apps' host installs
    list(APPEND ui_test_env "OSCAIRN_SIGN=${CMAKE_BINARY_DIR}/package-cargo/release/oscairn-sign${CMAKE_EXECUTABLE_SUFFIX}")
endif()
add_test(NAME ui-rust COMMAND ${CMAKE_COMMAND} -E env ${ui_env} ${ui_test_env}
    ${SAMPLEPACK_CARGO} test --release --locked ${ui_options} ${ui_features} --target-dir "${ui_dir}"
    WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}")
# On Windows the build of the tests (~450 crates, 13 to 16 minutes on a hosted runner) and the 1150 tests run in this one
# entry, 16 minutes in all in CI run 47459058219: more than the 900 s that is enough elsewhere.
if(WIN32)
    set_tests_properties(ui-rust PROPERTIES TIMEOUT 2400)
else()
    set_tests_properties(ui-rust PROPERTIES TIMEOUT 900)
endif()
# The Oscairn elements in Slint and the runner of a plugin's UI (sdk/elements, RFC 0048 step 5): a desktop program, for
# the computer the build runs on only. Its lock names only crates this one's does, so OSCAIRN_UI_VENDOR serves it; the
# shared target folder reuses what the two builds have in common.
if(NOT CMAKE_CROSSCOMPILING)
    add_test(NAME sdk-elements-rust COMMAND ${CMAKE_COMMAND} -E env ${ui_env}
        ${SAMPLEPACK_CARGO} test --release --locked ${ui_options} --workspace --target-dir "${ui_dir}"
        WORKING_DIRECTORY "${CMAKE_SOURCE_DIR}/sdk/elements")
    if(WIN32)
        set_tests_properties(sdk-elements-rust PROPERTIES TIMEOUT 2400)
    else()
        set_tests_properties(sdk-elements-rust PROPERTIES TIMEOUT 900)
    endif()
endif()
# The run-time widgets (src/widgets.rs, src/tests/widget_runtime.rs) rest on Slint's experimental ComponentContainer and
# hidden interpreter API: their tests run here at every Slint upgrade, also where the feature is off. Not on Windows,
# where a second build of the tests costs too long.
if(NOT OSCAIRN_UI_WIDGETS AND NOT WIN32 AND NOT CMAKE_CROSSCOMPILING)
    add_test(NAME ui-widgets COMMAND ${CMAKE_COMMAND} -E env ${ui_env}
        ${SAMPLEPACK_CARGO} test --release --locked ${ui_options} ${ui_features} --features widgets --target-dir "${ui_dir}" widget
        WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}")
    set_tests_properties(ui-widgets PROPERTIES TIMEOUT 900)
endif()
# The device bundle's list of the crates (os/buildroot/package/oscairn-ui-crates) matches Cargo.lock.
find_package(Python3 COMPONENTS Interpreter QUIET)
if(Python3_Interpreter_FOUND)
    add_test(NAME ui-crates COMMAND "${Python3_EXECUTABLE}" "${CMAKE_SOURCE_DIR}/os/scripts/ui-crates.py" --check)
endif()
