# A Rust program of the core's workspace (core/Cargo.toml): `package`'s binary of its name built by cargo with the engine core's
# flags and put at `output`; `name` is an imported executable, for tests and installs. ENV: more of cargo's environment. FEATURES: the package's.
# NO_TESTS: the caller has its unit tests run its own way.
function(oscairn_core_program name package output)
    cmake_parse_arguments(PARSE_ARGV 3 program "NO_TESTS" "" "ENV;FEATURES")
    set(env ${OSCAIRN_CORE_CARGO_ENV})
    string(ASCII 31 us) # CARGO_ENCODED_RUSTFLAGS separates flags with 0x1f
    set(flags "")
    if(CMAKE_CROSSCOMPILING)
        string(APPEND flags "${us}-Clinker=${CMAKE_C_COMPILER}")
    elseif(CMAKE_CXX_FLAGS MATCHES "-fsanitize=([a-z,]+)")
        # The plugins it loads are built with the sanitizer, whose runtime must be the program's: the C++ driver links it in.
        string(APPEND flags "${us}-Clinker=${CMAKE_CXX_COMPILER}${us}-Cdefault-linker-libraries=yes${us}-Clink-arg=-fsanitize=${CMAKE_MATCH_1}")
    elseif(MSVC)
        string(APPEND flags "${us}-Clink-arg=/STACK:8388608") # Linux's 8 MiB main stack, as the C++ programs
    endif()
    list(TRANSFORM env APPEND "${flags}" REGEX "^CARGO_ENCODED_RUSTFLAGS=")
    set(options "")
    if(OSCAIRN_LV2) # the Rust LV2 host, whichever the C++ graph has (OSCAIRN_LV2_HOST)
        set(options --features lv2)
    endif()
    foreach(feature IN LISTS program_FEATURES)
        list(APPEND options --features ${feature})
    endforeach()
    set(built "")
    set(commands "")
    foreach(triple IN LISTS _sp_triples)
        list(APPEND commands COMMAND ${CMAKE_COMMAND} -E env ${env} ${program_ENV} ${SAMPLEPACK_CARGO} build --release --locked ${OSCAIRN_CORE_CARGO_SOURCE}
            -p ${package} --bins ${options} --target ${triple} --target-dir "${CMAKE_BINARY_DIR}/hosts-cargo")
        list(APPEND built "${CMAKE_BINARY_DIR}/hosts-cargo/${triple}/release/${package}${CMAKE_EXECUTABLE_SUFFIX}")
    endforeach()
    list(LENGTH built architectures)
    if(architectures GREATER 1) # several macOS architectures: one universal program
        list(APPEND commands COMMAND lipo -create ${built} -output "${output}")
    else()
        list(APPEND commands COMMAND ${CMAKE_COMMAND} -E copy_if_different ${built} "${output}")
    endif()
    if(NOT program_NO_TESTS AND NOT CMAKE_CROSSCOMPILING AND NOT CMAKE_CXX_FLAGS MATCHES "-fsanitize")
        # Its unit tests, compiled with the build so that ctest only runs them, offline.
        list(GET _sp_triples 0 triple)
        set(test ${CMAKE_COMMAND} -E env ${env} ${program_ENV} ${SAMPLEPACK_CARGO} test --release --locked -p ${package} ${options}
            --target ${triple} --target-dir "${CMAKE_BINARY_DIR}/hosts-cargo")
        list(APPEND commands COMMAND ${test} ${OSCAIRN_CORE_CARGO_SOURCE} --no-run)
        add_test(NAME ${name}-cargo COMMAND ${test} --offline WORKING_DIRECTORY "${PROJECT_SOURCE_DIR}/core/engine/rust")
        set_tests_properties(${name}-cargo PROPERTIES TIMEOUT 300)
    endif()
    add_custom_target(${name}_build ALL ${commands} BYPRODUCTS "${output}" WORKING_DIRECTORY "${PROJECT_SOURCE_DIR}/core/engine/rust"
        COMMENT "cargo build ${name} (${_sp_triples})" VERBATIM COMMAND_EXPAND_LISTS)
    add_executable(${name} IMPORTED GLOBAL)
    set_target_properties(${name} PROPERTIES IMPORTED_LOCATION "${output}")
    add_dependencies(${name} ${name}_build)
endfunction()

oscairn_core_program(oscairn-render oscairn-render "${CMAKE_CURRENT_BINARY_DIR}/oscairn-render${CMAKE_EXECUTABLE_SUFFIX}")
install(IMPORTED_RUNTIME_ARTIFACTS oscairn-render RUNTIME DESTINATION bin)

# Sequencer playing the synth, through the delay. Rendering with very different block sizes must give
# byte-identical files: events land on their exact sample, not on block boundaries.
set(demo_chain $<TARGET_FILE:oscairn-test-sequencer> $<TARGET_FILE:oscairn_basic_synth> $<TARGET_FILE:oscairn-test-delay>)
foreach(block 512 37)
    add_test(NAME render-block-${block}
        COMMAND oscairn-render ${CMAKE_CURRENT_BINARY_DIR}/demo-${block}.wav --seconds 4 --block ${block} ${demo_chain})
    set_tests_properties(render-block-${block} PROPERTIES FIXTURES_SETUP render-${block})
endforeach()
add_test(NAME render-is-block-size-independent
    COMMAND ${CMAKE_COMMAND} -E compare_files ${CMAKE_CURRENT_BINARY_DIR}/demo-512.wav ${CMAKE_CURRENT_BINARY_DIR}/demo-37.wav)
set_tests_properties(render-is-block-size-independent PROPERTIES FIXTURES_REQUIRED "render-512;render-37")

# The plugins are told they render offline (clap.render): the fixture writes what it was told.
if(OSCAIRN_POSIX_HOST)
    add_test(NAME render-is-offline COMMAND ${CMAKE_COMMAND} -E env KICK_FIXTURE_RENDER_LOG=/dev/stderr
        $<TARGET_FILE:oscairn-render> ${CMAKE_CURRENT_BINARY_DIR}/offline.wav --seconds 0.1 $<TARGET_FILE:kick-clap-fixture-normal>)
    set_tests_properties(render-is-offline PROPERTIES PASS_REGULAR_EXPRESSION "offline\n" FAIL_REGULAR_EXPRESSION "realtime\n")
endif()

# Rendering twice gives the same file.
add_test(NAME render-repeat
    COMMAND oscairn-render ${CMAKE_CURRENT_BINARY_DIR}/demo-512-again.wav --seconds 4 --block 512 ${demo_chain})
set_tests_properties(render-repeat PROPERTIES FIXTURES_SETUP render-again)
add_test(NAME render-is-repeatable
    COMMAND ${CMAKE_COMMAND} -E compare_files ${CMAKE_CURRENT_BINARY_DIR}/demo-512.wav ${CMAKE_CURRENT_BINARY_DIR}/demo-512-again.wav)
set_tests_properties(render-is-repeatable PROPERTIES FIXTURES_REQUIRED "render-512;render-again")

# Following a (simulated) 140 BPM MIDI clock, rendering twice gives the same file.
foreach(run a b)
    add_test(NAME render-midi-clock-${run}
        COMMAND oscairn-render ${CMAKE_CURRENT_BINARY_DIR}/demo-clock-${run}.wav --seconds 4 --midi-clock 140 ${demo_chain})
    set_tests_properties(render-midi-clock-${run} PROPERTIES FIXTURES_SETUP render-clock-${run})
endforeach()
add_test(NAME render-midi-clock-is-repeatable
    COMMAND ${CMAKE_COMMAND} -E compare_files ${CMAKE_CURRENT_BINARY_DIR}/demo-clock-a.wav ${CMAKE_CURRENT_BINARY_DIR}/demo-clock-b.wav)
set_tests_properties(render-midi-clock-is-repeatable PROPERTIES FIXTURES_REQUIRED "render-clock-a;render-clock-b")
# And it is the clock's tempo that is heard, not the transport's own 120.
add_test(NAME render-midi-clock-is-followed
    COMMAND ${CMAKE_COMMAND} -E compare_files ${CMAKE_CURRENT_BINARY_DIR}/demo-clock-a.wav ${CMAKE_CURRENT_BINARY_DIR}/demo-512.wav)
set_tests_properties(render-midi-clock-is-followed PROPERTIES FIXTURES_REQUIRED "render-clock-a;render-512" WILL_FAIL TRUE)

# An LV2 bundle in the chain. Its audio ports are mono, so its bus is the pair: passed through it, the sound is the same.
if(OSCAIRN_LV2)
    add_test(NAME render-lv2-passthrough COMMAND oscairn-render ${CMAKE_CURRENT_BINARY_DIR}/demo-lv2.wav --seconds 4 --block 512 ${demo_chain}
        "${PROJECT_BINARY_DIR}/core/lv2-host/tests/test fixture.lv2#urn:oscairn:test:stereo")
    set_tests_properties(render-lv2-passthrough PROPERTIES FIXTURES_SETUP render-lv2)
    add_test(NAME render-lv2-is-stereo COMMAND ${CMAKE_COMMAND} -E compare_files
        ${CMAKE_CURRENT_BINARY_DIR}/demo-lv2.wav ${CMAKE_CURRENT_BINARY_DIR}/demo-512.wav)
    set_tests_properties(render-lv2-is-stereo PROPERTIES FIXTURES_REQUIRED "render-lv2;render-512")
endif()

# Independently packaged upstream examples, when explicitly supplied by CI/developers.
if(OSCAIRN_LV2 AND OSCAIRN_LV2_EXAMPLE_DIR)
    foreach(example eg-amp eg-fifths)
        if(NOT EXISTS "${OSCAIRN_LV2_EXAMPLE_DIR}/${example}.lv2/manifest.ttl")
            message(FATAL_ERROR "Missing LV2 example ${example} in OSCAIRN_LV2_EXAMPLE_DIR")
        endif()
    endforeach()
endif()
if(OSCAIRN_LV2 AND EXISTS "${OSCAIRN_LV2_EXAMPLE_DIR}/eg-amp.lv2/manifest.ttl")
    # eg-amp is mono. Compare against a mono synth chain, before stereo delay.
    set(amp_chain $<TARGET_FILE:oscairn-test-sequencer> $<TARGET_FILE:oscairn_basic_synth>)
    add_test(NAME lv2-example-reference COMMAND oscairn-render ${CMAKE_CURRENT_BINARY_DIR}/lv2-reference.wav
        --seconds 4 --block 512 ${amp_chain})
    set_tests_properties(lv2-example-reference PROPERTIES FIXTURES_SETUP lv2-reference)
    add_test(NAME lv2-example-amp COMMAND oscairn-render ${CMAKE_CURRENT_BINARY_DIR}/lv2-amp.wav
        --seconds 4 --block 512 ${amp_chain} "${OSCAIRN_LV2_EXAMPLE_DIR}/eg-amp.lv2")
    set_tests_properties(lv2-example-amp PROPERTIES FIXTURES_SETUP lv2-amp)
    add_test(NAME lv2-example-amp-unity COMMAND ${CMAKE_COMMAND} -E compare_files
        ${CMAKE_CURRENT_BINARY_DIR}/lv2-reference.wav ${CMAKE_CURRENT_BINARY_DIR}/lv2-amp.wav)
    set_tests_properties(lv2-example-amp-unity PROPERTIES FIXTURES_REQUIRED "lv2-reference;lv2-amp")
endif()
if(OSCAIRN_LV2 AND EXISTS "${OSCAIRN_LV2_EXAMPLE_DIR}/eg-fifths.lv2/manifest.ttl")
    foreach(block 512 37)
        add_test(NAME lv2-example-fifths-${block} COMMAND oscairn-render
            ${CMAKE_CURRENT_BINARY_DIR}/lv2-fifths-${block}.wav --seconds 4 --block ${block}
            $<TARGET_FILE:oscairn-test-sequencer> "${OSCAIRN_LV2_EXAMPLE_DIR}/eg-fifths.lv2" $<TARGET_FILE:oscairn_basic_synth>)
        set_tests_properties(lv2-example-fifths-${block} PROPERTIES FIXTURES_SETUP lv2-fifths-${block})
    endforeach()
    add_test(NAME lv2-example-fifths-timing COMMAND ${CMAKE_COMMAND} -E compare_files
        ${CMAKE_CURRENT_BINARY_DIR}/lv2-fifths-512.wav ${CMAKE_CURRENT_BINARY_DIR}/lv2-fifths-37.wav)
    set_tests_properties(lv2-example-fifths-timing PROPERTIES FIXTURES_REQUIRED "lv2-fifths-512;lv2-fifths-37")
endif()

# The desktop installers' scripts, on stand-ins (docs/desktop-installer.md); Windows' setup is tried in ci.yml.
find_package(Python3 COMPONENTS Interpreter QUIET)
if(UNIX AND Python3_Interpreter_FOUND AND NOT CMAKE_CROSSCOMPILING)
    add_test(NAME desktop-installers COMMAND "${Python3_EXECUTABLE}" "${PROJECT_SOURCE_DIR}/tools/installer/test_installers.py")
    set_tests_properties(desktop-installers PROPERTIES TIMEOUT 120)
endif()

if(UNIX)
    add_subdirectory(plugin-core)
    add_subdirectory(plugin-clap)
    add_subdirectory(process)
endif()

if(OSCAIRN_STANDALONE OR OSCAIRN_ENGINE)
    # HTTPS on Linux is libcurl (RFC 0039); say what is missing here rather than failing later at curl/curl.h.
    if(CMAKE_SYSTEM_NAME STREQUAL "Linux")
        find_package(PkgConfig REQUIRED)
        pkg_check_modules(OSCAIRN_LIBCURL QUIET IMPORTED_TARGET libcurl)
        if(NOT OSCAIRN_LIBCURL_FOUND)
            message(FATAL_ERROR "The desktop app and engine need libcurl's development files on Linux, for HTTPS to package repositories (Debian and Ubuntu: sudo apt-get install libcurl4-openssl-dev)")
        endif()
    endif()
    add_subdirectory(audio-device)
    add_subdirectory(audio)
    add_subdirectory(engine)
    # A MIDI monitor, to read what a controller sends (RFC 0024's controller profiles).
    # The Rust CLI uses oscairn-audio-host directly and midir for device I/O.
    # Keep the original executable target for file API/install/test consumers.
    set(midi_monitor_crate "${PROJECT_SOURCE_DIR}/tools/midi-monitor/rust")
    set(midi_monitor_dir "${CMAKE_BINARY_DIR}/midi-monitor-cargo")
    set(midi_monitor_options --release --locked)
    set(midi_monitor_env RUSTUP_AUTO_INSTALL=0 RUSTUP_TOOLCHAIN=${OSCAIRN_RUST_VERSION})
    set(midi_monitor_home "$ENV{HOME}")
    if(WIN32 AND midi_monitor_home STREQUAL "")
        file(TO_CMAKE_PATH "$ENV{USERPROFILE}" midi_monitor_home)
    endif()
    if(NOT "$ENV{CARGO_HOME}" STREQUAL "")
        list(APPEND midi_monitor_env "CARGO_HOME=$ENV{CARGO_HOME}")
    else()
        list(APPEND midi_monitor_env "CARGO_HOME=${midi_monitor_home}/.cargo")
    endif()
    if(NOT "$ENV{RUSTUP_HOME}" STREQUAL "")
        list(APPEND midi_monitor_env "RUSTUP_HOME=$ENV{RUSTUP_HOME}")
    else()
        list(APPEND midi_monitor_env "RUSTUP_HOME=${midi_monitor_home}/.rustup")
    endif()
    if(OSCAIRN_UI_VENDOR)
        list(APPEND midi_monitor_options --offline --config "source.crates-io.replace-with='oscairn-vendor'" --config "source.oscairn-vendor.directory='${OSCAIRN_UI_VENDOR}'")
    endif()
    if(CMAKE_CROSSCOMPILING)
        # The only cross target is the aarch64 Buildroot device; other processors need their own Rust triple.
        if(NOT CMAKE_SYSTEM_PROCESSOR STREQUAL "aarch64")
            message(FATAL_ERROR "oscairn-midi-monitor: no Rust target triple for ${CMAKE_SYSTEM_PROCESSOR}")
        endif()
        set(midi_monitor_triple "aarch64-unknown-linux-gnu")
        list(APPEND midi_monitor_options --target "${midi_monitor_triple}")
        list(APPEND midi_monitor_env "CARGO_ENCODED_RUSTFLAGS=-Clinker=${CMAKE_C_COMPILER}" PKG_CONFIG_ALLOW_CROSS=1)
        set(midi_monitor_executable "${midi_monitor_dir}/${midi_monitor_triple}/release/oscairn-midi-monitor${CMAKE_EXECUTABLE_SUFFIX}")
    else()
        set(midi_monitor_executable "${midi_monitor_dir}/release/oscairn-midi-monitor${CMAKE_EXECUTABLE_SUFFIX}")
    endif()
    add_custom_target(oscairn_midi_monitor_rust ALL
        COMMAND ${CMAKE_COMMAND} -E env ${midi_monitor_env} ${SAMPLEPACK_CARGO} build ${midi_monitor_options}
            --bin oscairn-midi-monitor --target-dir "${midi_monitor_dir}"
        BYPRODUCTS "${midi_monitor_executable}"
        WORKING_DIRECTORY "${midi_monitor_crate}"
        COMMENT "cargo build oscairn-midi-monitor"
        VERBATIM COMMAND_EXPAND_LISTS)
    add_executable(oscairn_midi_monitor IMPORTED GLOBAL)
    set_target_properties(oscairn_midi_monitor PROPERTIES IMPORTED_LOCATION "${midi_monitor_executable}")
    add_dependencies(oscairn_midi_monitor oscairn_midi_monitor_rust)
    install(IMPORTED_RUNTIME_ARTIFACTS oscairn_midi_monitor RUNTIME DESTINATION bin)
    add_test(NAME midi-monitor COMMAND oscairn_midi_monitor --self-test)
    # Preserve the original executable target's file API during configure/generate.
    file(GENERATE
        OUTPUT "${CMAKE_BINARY_DIR}/midi-monitor-target-file.txt"
        CONTENT "executable=$<TARGET_FILE:oscairn_midi_monitor>\ndirectory=$<TARGET_FILE_DIR:oscairn_midi_monitor>\n")
endif()

if(OSCAIRN_STANDALONE)
    add_subdirectory(common)
    add_subdirectory(standalone)
endif()
