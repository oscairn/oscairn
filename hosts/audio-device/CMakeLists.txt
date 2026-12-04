# The audio devices on cpal (hosts/README.md, `audio-device/`): a shared library the engine loads, built with cargo at the
# release rust-toolchain.toml pins, as the UI is (ui/CMakeLists.txt): from crates.io on the first build, or offline from a cargo
# directory source when OSCAIRN_UI_VENDOR names one (the device bundle's oscairn-ui-crates, which holds this lock's crates too).
set(audio_device_dir "${CMAKE_BINARY_DIR}/audio-device-cargo")
set(audio_device_options "")
set(audio_device_env RUSTUP_AUTO_INSTALL=0)
# rustup's and cargo's homes are under HOME, which Windows does not set: USERPROFILE there.
set(audio_device_home "$ENV{HOME}")
if(WIN32 AND audio_device_home STREQUAL "")
    file(TO_CMAKE_PATH "$ENV{USERPROFILE}" audio_device_home)
endif()
if(NOT "$ENV{CARGO_HOME}" STREQUAL "")
    list(APPEND audio_device_env "CARGO_HOME=$ENV{CARGO_HOME}")
else()
    list(APPEND audio_device_env "CARGO_HOME=${audio_device_home}/.cargo")
endif()
if(NOT "$ENV{RUSTUP_HOME}" STREQUAL "")
    list(APPEND audio_device_env "RUSTUP_HOME=$ENV{RUSTUP_HOME}")
else()
    list(APPEND audio_device_env "RUSTUP_HOME=${audio_device_home}/.rustup")
endif()
# Stripped where the toolchain's strip is sound (cargo's own strip leaves a library macOS's loader refuses: Cargo.toml).
if(NOT APPLE)
    list(APPEND audio_device_env CARGO_PROFILE_RELEASE_STRIP=symbols)
endif()
if(OSCAIRN_UI_VENDOR)
    list(APPEND audio_device_options --offline --config "source.crates-io.replace-with='oscairn-vendor'" --config "source.oscairn-vendor.directory='${OSCAIRN_UI_VENDOR}'")
endif()
if(APPLE)
    set(audio_device_name liboscairn_audio_device.dylib)
elseif(WIN32)
    set(audio_device_name oscairn_audio_device.dll)
else()
    set(audio_device_name liboscairn_audio_device.so)
endif()
set(audio_device_library "${audio_device_dir}/release/${audio_device_name}")
if(CMAKE_CROSSCOMPILING)
    # As the UI: for the target, linked by this build's C compiler, its libraries (libasound) found by this build's pkg-config.
    set(audio_device_triple "${CMAKE_SYSTEM_PROCESSOR}-unknown-linux-gnu")
    list(APPEND audio_device_options --target ${audio_device_triple})
    list(APPEND audio_device_env "CARGO_ENCODED_RUSTFLAGS=-Clinker=${CMAKE_C_COMPILER}" PKG_CONFIG_ALLOW_CROSS=1)
    set(audio_device_library "${audio_device_dir}/${audio_device_triple}/release/${audio_device_name}")
endif()
add_custom_target(oscairn_audio_device ALL
    COMMAND ${CMAKE_COMMAND} -E env ${audio_device_env} ${SAMPLEPACK_CARGO} build --release --locked ${audio_device_options} --target-dir "${audio_device_dir}"
    BYPRODUCTS "${audio_device_library}"
    WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}"
    COMMENT "cargo build oscairn-audio-device"
    VERBATIM COMMAND_EXPAND_LISTS)
set(OSCAIRN_AUDIO_DEVICE_LIBRARY "${audio_device_library}" PARENT_SCOPE)
set(OSCAIRN_AUDIO_DEVICE_LIBRARY "${audio_device_library}")
if(APPLE OR WIN32)
    install(PROGRAMS "${audio_device_library}" DESTINATION bin)
else()
    install(PROGRAMS "${audio_device_library}" DESTINATION lib)
endif()
# The device thread's work apart from cpal, and that a callback allocates nothing: no device is opened.
add_test(NAME audio-device-cargo COMMAND ${CMAKE_COMMAND} -E env ${audio_device_env} ${SAMPLEPACK_CARGO} test --release --locked ${audio_device_options} --target-dir "${audio_device_dir}"
    WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}")
set_tests_properties(audio-device-cargo PROPERTIES TIMEOUT 600)
