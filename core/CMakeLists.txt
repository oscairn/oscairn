add_subdirectory(clap-host)

find_package(Threads REQUIRED)

# CLAP API headers for first-party plugins (vendored in clap-host).
add_library(oscairn_clap_headers INTERFACE)
target_include_directories(oscairn_clap_headers INTERFACE clap-host/third_party/clap/include clap-ext/include)

# A test plugin that asks for the hardware service.
add_library(oscairn-hardware-fixture MODULE hardware/tests/hardware_fixture.cpp)
target_link_libraries(oscairn-hardware-fixture PRIVATE oscairn_clap_headers)
set_target_properties(oscairn-hardware-fixture PROPERTIES PREFIX "" SUFFIX ".clap")
# Hardware (hardware/rust) is Rust, #23 stage 9: the timeline, the capability reader and the hardware
# service. Its tests run by cargo as engine-core-cargo is: offline, at OSCAIRN_RUST_VERSION, with its
# target directory under the build tree. They replay what the C++ they replaced answered.
add_test(NAME hardware-timeline-rust COMMAND ${CMAKE_COMMAND} -E env RUSTUP_TOOLCHAIN=${OSCAIRN_RUST_VERSION}
    ${SAMPLEPACK_CARGO} test --offline --target-dir "${CMAKE_BINARY_DIR}/hardware-timeline-cargo"
    --test differential --test timeline_vectors
    WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}/hardware/rust")
set_tests_properties(hardware-timeline-rust PROPERTIES TIMEOUT 300)
add_test(NAME hardware-capabilities-rust COMMAND ${CMAKE_COMMAND} -E env RUSTUP_TOOLCHAIN=${OSCAIRN_RUST_VERSION}
    ${SAMPLEPACK_CARGO} test --offline --target-dir "${CMAKE_BINARY_DIR}/hardware-timeline-cargo"
    --test capabilities
    WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}/hardware/rust")
set_tests_properties(hardware-capabilities-rust PROPERTIES TIMEOUT 300)
add_test(NAME hardware-service-rust COMMAND ${CMAKE_COMMAND} -E env RUSTUP_TOOLCHAIN=${OSCAIRN_RUST_VERSION}
    ${SAMPLEPACK_CARGO} test --offline --target-dir "${CMAKE_BINARY_DIR}/hardware-timeline-cargo"
    --test service
    WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}/hardware/rust")
set_tests_properties(hardware-service-rust PROPERTIES TIMEOUT 300)

if(OSCAIRN_LV2)
    find_package(PkgConfig REQUIRED)
    pkg_check_modules(LILV REQUIRED IMPORTED_TARGET GLOBAL lilv-0>=0.24) # GLOBAL: the DAW plugin links it too (hosts/plugin-core)
endif()

# The engine thread's core: note routing and the voice budget, in Rust
# (engine/rust), built as samplepack is: cargo (its workspace's crates.io crates as below), for the Rust targets samplepack's module
# chose, at OSCAIRN_RUST_VERSION.
set(engine_core_crate "${CMAKE_CURRENT_SOURCE_DIR}/engine/rust")
file(STRINGS "${engine_core_crate}/rust-toolchain.toml" engine_core_toolchain REGEX "^channel = \"${OSCAIRN_RUST_VERSION}\"$")
if(NOT engine_core_toolchain)
    message(FATAL_ERROR "engine/rust/rust-toolchain.toml must pin Rust ${OSCAIRN_RUST_VERSION}, as CMakeLists.txt does")
endif()
if(WIN32)
    set(engine_core_name oscairn_engine_core.lib)
else()
    set(engine_core_name liboscairn_engine_core.a)
endif()
string(ASCII 31 engine_core_us) # CARGO_ENCODED_RUSTFLAGS separates flags with 0x1f, so paths may hold spaces
set(engine_core_flags "--remap-path-prefix${engine_core_us}${engine_core_crate}=/engine-core")
foreach(flag IN LISTS SAMPLEPACK_RUSTFLAGS) # the target's CPU flags, as samplepack takes them
    string(APPEND engine_core_flags "${engine_core_us}${flag}")
endforeach()
set(engine_core_env CARGO_ENCODED_RUSTFLAGS=${engine_core_flags} RUSTUP_TOOLCHAIN=${OSCAIRN_RUST_VERSION} OSCAIRN_RELEASE=${OSCAIRN_RELEASE}) # the release the Rust CLAP host tells plugins
set(engine_core_features)
if(OSCAIRN_LV2)
    list(APPEND engine_core_features --features lv2)
    list(JOIN LILV_LINK_LIBRARIES "|" engine_core_lv2_libs)
    list(JOIN LILV_LIBRARY_DIRS "|" engine_core_lv2_lib_dirs)
    list(APPEND engine_core_env "OSCAIRN_LV2_LIBS=${engine_core_lv2_libs}" "OSCAIRN_LV2_LIB=${engine_core_lv2_lib_dirs}")
endif()
if(OSCAIRN_WORKER_TRANSCRIPT)
    list(APPEND engine_core_features --features transcript) # its transcript recorder, for the recording tests (below)
endif()
# The workspace's crates.io crates (package/rust's, in Cargo.lock, which cargo resolves for every member): from the registry,
# or offline from a cargo directory source when OSCAIRN_UI_VENDOR names one (the device bundle's oscairn-ui-crates, which holds
# core/Cargo.lock's crates too), as the UI's are (ui/CMakeLists.txt). Tests run cargo offline on what the build fetched.
set(core_cargo_source "")
if(OSCAIRN_UI_VENDOR)
    set(core_cargo_source --offline --config "source.crates-io.replace-with='oscairn-vendor'" --config "source.oscairn-vendor.directory='${OSCAIRN_UI_VENDOR}'")
endif()
# The Rust tests, the replay driver and the plugin worker they start, built with a sanitizer, std too (rustc's own runtime, so
# the plugins stay as they are): CI's rust-sanitizer jobs run engine-core-cargo, control-rust and the
# replays of the recorded answers. The pinned release takes -Z by RUSTC_BOOTSTRAP; it needs rustup's rust-src. Tests unwind
# whatever the profile says, and -Zbuild-std cannot build std both ways.
set(OSCAIRN_RUST_SANITIZER "" CACHE STRING "Build the Rust tests with a sanitizer: thread, address or empty (Linux)")
set_property(CACHE OSCAIRN_RUST_SANITIZER PROPERTY STRINGS "" thread address)
set(rust_sanitizer_env)
set(rust_sanitizer_build)
set(rust_sanitizer_tests)
set(rust_sanitizer_dir "") # cargo's folder for the target, in a target folder
if(OSCAIRN_RUST_SANITIZER)
    if(NOT OSCAIRN_RUST_SANITIZER MATCHES "^(thread|address)$" OR NOT CMAKE_SYSTEM_NAME STREQUAL "Linux" OR CMAKE_CROSSCOMPILING)
        message(FATAL_ERROR "OSCAIRN_RUST_SANITIZER is thread or address, on Linux")
    endif()
    list(GET _sp_triples 0 rust_sanitizer_triple)
    set(rust_sanitizer_env RUSTC_BOOTSTRAP=1 "RUSTFLAGS=-Zsanitizer=${OSCAIRN_RUST_SANITIZER} -Cforce-frame-pointers=yes" CARGO_PROFILE_RELEASE_PANIC=unwind
        CARGO_PROFILE_RELEASE_LTO=off CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16)
    set(rust_sanitizer_build -Zbuild-std --target ${rust_sanitizer_triple})
    set(rust_sanitizer_tests --lib --bins --tests) # rustdoc's tests do not take RUSTFLAGS
    set(rust_sanitizer_dir "${rust_sanitizer_triple}/")
    set(rust_sanitizer_report "SUMMARY: (Thread|Address)Sanitizer") # fails the tests: the engine does not mind how a worker with one exits
    # atexit_sleep_ms: a process that ends with a thread still waiting, as each plugin worker does (sys::end_with_engine), sleeps 1 s by
    # default for ThreadSanitizer to see late races; hundreds of workers took control-rust past its limit.
    set(rust_sanitizer_options "TSAN_OPTIONS=atexit_sleep_ms=50:suppressions=${CMAKE_CURRENT_SOURCE_DIR}/tsan.supp;ASAN_OPTIONS=allow_addr2line=1;LSAN_OPTIONS=suppressions=${CMAKE_CURRENT_SOURCE_DIR}/lsan.supp:print_suppressions=0") # the tests' ENVIRONMENT
endif()
# For the Rust programs on the engine core (oscairn_core_program, below).
set(OSCAIRN_CORE_CARGO_ENV ${engine_core_env})
set(OSCAIRN_CORE_CARGO_ENV ${engine_core_env} PARENT_SCOPE)
set(OSCAIRN_CORE_CARGO_FEATURES ${engine_core_features} PARENT_SCOPE)
set(OSCAIRN_CORE_CARGO_SOURCE ${core_cargo_source})
set(OSCAIRN_CORE_CARGO_SOURCE ${core_cargo_source} PARENT_SCOPE)
set(engine_core_cmds)
set(engine_core_libs)
foreach(triple IN LISTS _sp_triples)
    list(APPEND engine_core_cmds COMMAND ${CMAKE_COMMAND} -E env ${engine_core_env} ${SAMPLEPACK_CARGO} build --lib --release --locked ${core_cargo_source}
        --target ${triple} --target-dir "${CMAKE_BINARY_DIR}/engine-core-cargo" ${engine_core_features})
    list(APPEND engine_core_libs "${CMAKE_BINARY_DIR}/engine-core-cargo/${triple}/release/${engine_core_name}")
endforeach()
list(GET engine_core_libs 0 engine_core_lib)
if(NOT engine_core_libs STREQUAL engine_core_lib) # several macOS architectures: one universal library
    set(engine_core_lib "${CMAKE_BINARY_DIR}/engine-core-cargo/liboscairn_engine_core.a")
    list(APPEND engine_core_cmds COMMAND lipo -create ${engine_core_libs} -output "${engine_core_lib}")
endif()
list(APPEND engine_core_libs "${engine_core_lib}")
list(REMOVE_DUPLICATES engine_core_libs)
add_custom_target(oscairn_engine_core_build ${engine_core_cmds} BYPRODUCTS ${engine_core_libs}
    WORKING_DIRECTORY "${engine_core_crate}" COMMENT "cargo build engine core (${_sp_triples})" VERBATIM)
add_library(oscairn_engine_core STATIC IMPORTED GLOBAL)
set_target_properties(oscairn_engine_core PROPERTIES IMPORTED_LOCATION "${engine_core_lib}")
add_dependencies(oscairn_engine_core oscairn_engine_core_build)
# The staticlib holds the Rust CLAP host, whose windows for plugins' editors are Cocoa's on macOS (clap-host/rust/src/window.rs):
# a staticlib does not carry its #[link] attributes, so its consumers link AppKit and the Objective-C runtime.
if(APPLE)
    set_target_properties(oscairn_engine_core PROPERTIES INTERFACE_LINK_LIBRARIES "-framework AppKit;-framework Foundation;-framework CoreFoundation;-lobjc")
elseif(WIN32)
    # Rust's standard library on windows-msvc (rustc --print native-static-libs), the plugin worker's MMCSS and timer
    # resolution (avrt, winmm), and the CLAP host's windows for editors (user32): the library is one object, so every program
    # linking it resolves them.
    set_target_properties(oscairn_engine_core PROPERTIES INTERFACE_LINK_LIBRARIES "kernel32;advapi32;ntdll;userenv;ws2_32;dbghelp;avrt;winmm;user32")
endif()
if(OSCAIRN_LV2)
    # The LV2 host in the staticlib calls lilv, and staticlibs do not carry #[link].
    set_property(TARGET oscairn_engine_core APPEND PROPERTY INTERFACE_LINK_LIBRARIES PkgConfig::LILV)
endif()
if(MSVC)
    add_compile_definitions(_USE_MATH_DEFINES) # M_PI and the rest, which the tests use, as <cmath> gives them elsewhere
    add_link_options($<$<STREQUAL:$<TARGET_PROPERTY:TYPE>,EXECUTABLE>:/STACK:8388608>) # a main thread's 8 MiB, as Linux gives it: the tests keep routes and graphs on it
endif()

if(OSCAIRN_LV2)
    install(FILES lv2-host/third_party/jalv/ISC.txt DESTINATION share/licenses/oscairn RENAME jalv-worker-ISC.txt)
endif()

# The plugin folders the Rust CLAP host searches (clap-host/rust/src/plugin_discovery.rs), held to what the C++ answered.
add_test(NAME plugin-host-discovery-rust COMMAND ${CMAKE_COMMAND} -E env RUSTUP_AUTO_INSTALL=0 ${SAMPLEPACK_CARGO} test --offline
    --test plugin_discovery --target-dir "${CMAKE_CURRENT_BINARY_DIR}/plugin-discovery-cargo"
    WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}/clap-host/rust")
set_tests_properties(plugin-host-discovery-rust PROPERTIES TIMEOUT 300)

# The Rust CLAP host with the fixture binary and the scan helper: the catalog, the isolated scan, the helper that ends
# itself, declared memory and the oscairn.ui hints of each draft (clap-host/rust/tests/host_fixtures.rs; the crash, hang and hog fixtures
# are found beside the normal one).
add_test(NAME clap-host-fixtures-rust COMMAND ${CMAKE_COMMAND} -E env RUSTUP_AUTO_INSTALL=0
    "OSCAIRN_TEST_MEMORY=$<TARGET_FILE:kick-clap-fixture-normal>" "OSCAIRN_TEST_SCAN=$<TARGET_FILE:oscairn-plugin-scan>"
    ${SAMPLEPACK_CARGO} test --offline --test host_fixtures --target-dir "${CMAKE_CURRENT_BINARY_DIR}/clap-host-fixtures-cargo"
    WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}/clap-host/rust")
set_tests_properties(clap-host-fixtures-rust PROPERTIES TIMEOUT 300 RUN_SERIAL TRUE)
# Its plugin windows (clap-host/rust/tests/window.rs).
add_test(NAME clap-host-window-rust COMMAND ${CMAKE_COMMAND} -E env RUSTUP_AUTO_INSTALL=0
    "OSCAIRN_TEST_MEMORY=$<TARGET_FILE:kick-clap-fixture-normal>"
    ${SAMPLEPACK_CARGO} test --offline --test window --target-dir "${CMAKE_CURRENT_BINARY_DIR}/clap-host-fixtures-cargo"
    WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}/clap-host/rust")
set_tests_properties(clap-host-window-rust PROPERTIES TIMEOUT 300 RUN_SERIAL TRUE)

# The hardware service behind the Rust CLAP host's table (clap-host/rust/src/hardware_service.rs).
add_test(NAME hardware-plugin-rust COMMAND ${CMAKE_COMMAND} -E env RUSTUP_AUTO_INSTALL=0
    "OSCAIRN_TEST_HARDWARE=$<TARGET_FILE:oscairn-hardware-fixture>" ${SAMPLEPACK_CARGO} test --offline --release
    --test hardware_plugin --target-dir "${CMAKE_CURRENT_BINARY_DIR}/hardware-plugin-cargo"
    WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}/clap-host/rust")
set_tests_properties(hardware-plugin-rust PROPERTIES TIMEOUT 300)

# RFC 0010: hosts plugins in their own processes for the engine, in Rust (engine/rust/src/worker; #23 stage 2). The C++
# worker it replaced is kept as recorded vectors (worker-vectors below).
# Every worker holds its binary resident and locked (RFC 0025): the code it never calls left out (the Rust staticlib,
# one LTO object, comes in whole once the Rust CLAP host is used). Only unreferenced sections go, so nothing is slower.
# MSVC's release link does so already (/OPT:REF).
function(oscairn_strip_unused target)
    if(NOT MSVC)
        target_link_options(${target} PRIVATE $<IF:$<PLATFORM_ID:Darwin>,-Wl$<COMMA>-dead_strip,-Wl$<COMMA>--gc-sections>)
    endif()
endfunction()
# On Windows, paths over MAX_PATH (260 characters) for the program's own file calls and its plugins' (#837), where the system
# allows them (LongPathsEnabled in the registry): MSVC's tools merge the manifest into the program, others leave it out.
# Rust's std needs neither.
function(oscairn_long_paths target)
    target_sources(${target} PRIVATE "${PROJECT_SOURCE_DIR}/core/plugin-host/src/long_paths.manifest")
    if(MSVC)
        add_test(NAME ${target}-long-paths COMMAND ${CMAKE_COMMAND} "-DPROGRAM=$<TARGET_FILE:${target}>" -P "${PROJECT_SOURCE_DIR}/core/plugin-host/tests/long_paths.cmake")
    endif()
endfunction()
# A program of the Rust worker: rust_worker_main.c calling `entry`, the plugin worker's or a test worker's (hostile.rs).
function(oscairn_rust_worker name entry)
    add_executable(${name} plugin-host/src/rust_worker_main.c)
    target_compile_definitions(${name} PRIVATE OSCAIRN_WORKER_ENTRY=${entry})
    target_link_libraries(${name} PRIVATE oscairn_engine_core Threads::Threads ${CMAKE_DL_LIBS})
    # Linked as every other program with the Rust static library is: libm and the unwinder come with the C++ runtime.
    set_target_properties(${name} PROPERTIES LINKER_LANGUAGE CXX)
    oscairn_strip_unused(${name})
endfunction()
oscairn_rust_worker(oscairn-plugin-worker oscairn_plugin_worker_main)
oscairn_long_paths(oscairn-plugin-worker)
install(TARGETS oscairn-plugin-worker RUNTIME DESTINATION bin)

# #23 stage 2's recorded vectors (engine/rust/src/worker/replay.rs): worker-vectors replays this target's transcripts in
# engine/tests/worker-vectors to the plugin worker, each answer and each block's results against the C++ worker's (recorded
# before its deletion). With OSCAIRN_WORKER_TRANSCRIPT the worker tests (control/CMakeLists.txt, control_recorded_test) record what
# the engine hands each worker (the worker host's recorder, engine/rust/src/worker_host/transcript.rs, built only in this
# configuration; tools/worker-host-vectors.sh holds those transcripts to the deleted C++ worker host's), and
# worker-vectors-record thins them into build/worker-vectors/<target> with what the plugin worker answers: new vectors, for a
# reviewed change of behavior.
option(OSCAIRN_WORKER_TRANSCRIPT "Record worker transcripts in the worker tests, and worker vectors from them" OFF)
function(oscairn_worker_transcripts)
    set(target ${CMAKE_SYSTEM_NAME}-${CMAKE_SYSTEM_PROCESSOR})
    set(cargo_test ${CMAKE_COMMAND} -E env RUSTUP_TOOLCHAIN=${OSCAIRN_RUST_VERSION}
        ${SAMPLEPACK_CARGO} test --release --locked --offline --lib --target-dir "${CMAKE_BINARY_DIR}/engine-core-cargo")
    set(vectors "${CMAKE_CURRENT_SOURCE_DIR}/engine/tests/worker-vectors/${target}")
    if(EXISTS "${vectors}") # none committed for this target: nothing to check
        add_test(NAME worker-vectors COMMAND ${cargo_test} worker::replay::worker_vectors -- --nocapture WORKING_DIRECTORY "${engine_core_crate}")
        set_tests_properties(worker-vectors PROPERTIES TIMEOUT 900
            ENVIRONMENT "OSCAIRN_WORKER_VECTORS=${vectors}|$<TARGET_FILE:oscairn-plugin-worker>|${CMAKE_BINARY_DIR}|${PROJECT_SOURCE_DIR}")
    endif()
    if(NOT OSCAIRN_WORKER_TRANSCRIPT OR NOT OSCAIRN_POSIX_HOST) # the recorded tests are for POSIX
        return()
    endif()
    set(transcripts "${CMAKE_BINARY_DIR}/worker-transcripts")
    add_test(NAME worker-transcripts-clear COMMAND ${CMAKE_COMMAND} -E rm -rf "${transcripts}")
    add_test(NAME worker-transcripts-made COMMAND ${CMAKE_COMMAND} -E make_directory "${transcripts}")
    set_tests_properties(worker-transcripts-clear PROPERTIES FIXTURES_SETUP worker-transcripts-cleared)
    set_tests_properties(worker-transcripts-made PROPERTIES FIXTURES_REQUIRED worker-transcripts-cleared FIXTURES_SETUP worker-transcripts-folder)
    add_test(NAME worker-vectors-record COMMAND ${cargo_test} worker::replay::worker_record -- --nocapture WORKING_DIRECTORY "${engine_core_crate}")
    set_tests_properties(worker-vectors-record PROPERTIES TIMEOUT 900 FIXTURES_REQUIRED worker-transcripts
        ENVIRONMENT "OSCAIRN_WORKER_RECORD=${transcripts}|${CMAKE_BINARY_DIR}/worker-vectors/${target}|$<TARGET_FILE:oscairn-plugin-worker>|${CMAKE_BINARY_DIR}|${PROJECT_SOURCE_DIR}")
endfunction()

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
    elseif(MSVC)
        string(APPEND flags "${us}-Clink-arg=/STACK:8388608") # Linux's 8 MiB main stack
    endif()
    list(TRANSFORM env APPEND "${flags}" REGEX "^CARGO_ENCODED_RUSTFLAGS=")
    set(options "")
    if(OSCAIRN_LV2)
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
    if(NOT program_NO_TESTS AND NOT CMAKE_CROSSCOMPILING)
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

# The scan helper (plugin-scan/rust).
oscairn_core_program(oscairn-plugin-scan oscairn-plugin-scan "${CMAKE_CURRENT_BINARY_DIR}/oscairn-plugin-scan${CMAKE_EXECUTABLE_SUFFIX}")
install(IMPORTED_RUNTIME_ARTIFACTS oscairn-plugin-scan RUNTIME DESTINATION bin)
if(TEST oscairn-plugin-scan-cargo)
    set(scan_fixtures "OSCAIRN_TEST_MEMORY=$<TARGET_FILE:kick-clap-fixture-normal>")
    if(OSCAIRN_LV2)
        list(APPEND scan_fixtures "OSCAIRN_TEST_LV2=${CMAKE_CURRENT_BINARY_DIR}/lv2-host/tests/test fixture.lv2")
    endif()
    set_tests_properties(oscairn-plugin-scan-cargo PROPERTIES ENVIRONMENT "${scan_fixtures}")
endif()

# The engine core against the outputs recorded in engine/tests/vectors and engine/tests/graph-vectors (docs/developer-guide.md),
# bit for bit, and the crates' own tests.
set(engine_core_tests_dir "${CMAKE_BINARY_DIR}/engine-core-cargo")
set(engine_core_excluded)
if(OSCAIRN_RUST_SANITIZER)
    set(engine_core_tests_dir "${CMAKE_BINARY_DIR}/control-cargo") # which has std and the crates built with it
    set(engine_core_excluded --exclude oscairn-plugin-scan) # the scan helper's memory limit is less than a sanitizer takes
endif()
# The release as control-rust has it: with a sanitizer they share a folder, and cargo would compile the core again for the one after the other.
add_test(NAME engine-core-cargo COMMAND ${CMAKE_COMMAND} -E env RUSTUP_TOOLCHAIN=${OSCAIRN_RUST_VERSION} OSCAIRN_RELEASE=${OSCAIRN_RELEASE} ${rust_sanitizer_env}
    ${SAMPLEPACK_CARGO} test --release --locked --offline ${rust_sanitizer_build} ${rust_sanitizer_tests} --workspace ${engine_core_excluded} --exclude oscairn-package --exclude oscairn-control --exclude oscairn-plugin-core --exclude oscairn-plugin-clap --exclude oscairn-hosts-common --exclude oscairn-render --exclude oscairn-engine-host --exclude oscairn-engine-timing --exclude oscairn-lv2-host --target-dir "${engine_core_tests_dir}" WORKING_DIRECTORY "${engine_core_crate}")
set_tests_properties(engine-core-cargo PROPERTIES TIMEOUT 900) # cargo compiles the tests within it: near 5 minutes on Windows' runner. oscairn-lv2-host, which links lilv, has its own (lv2-host/tests)
if(OSCAIRN_RUST_SANITIZER)
    set_tests_properties(engine-core-cargo PROPERTIES TIMEOUT 1200 ENVIRONMENT "${rust_sanitizer_options}" FAIL_REGULAR_EXPRESSION "${rust_sanitizer_report}")
endif()
# The package reader (package/rust, RFC 0050), apart from the engine core: its tests are compiled with the build (fetching
# its crates), so that ctest only runs them, offline, and compiling its crates never competes with timing-sensitive tests.
if(NOT CMAKE_CROSSCOMPILING)
    set(package_cargo ${CMAKE_COMMAND} -E env RUSTUP_TOOLCHAIN=${OSCAIRN_RUST_VERSION} ${SAMPLEPACK_CARGO} test --release --locked -p oscairn-package
        --target-dir "${CMAKE_BINARY_DIR}/package-cargo")
    add_custom_target(oscairn_package_tests ALL COMMAND ${package_cargo} ${core_cargo_source} --no-run WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}/package/rust"
        COMMENT "cargo build the package reader's tests" VERBATIM)
    add_test(NAME package-rust COMMAND ${package_cargo} --offline WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}/package/rust")
    set_tests_properties(package-rust PROPERTIES TIMEOUT 300)
endif()
# The per-block cost budgets (docs/developer-guide.md): work counted, not timed. The core's (run.rs, cost_budget: entries,
# slots, ranking; counters compiled in cargo's test build only) and the worker round trips' engine side.
add_test(NAME engine-cost-budget-core COMMAND ${CMAKE_COMMAND} -E env RUSTUP_TOOLCHAIN=${OSCAIRN_RUST_VERSION}
    ${SAMPLEPACK_CARGO} test --release --locked --offline --lib --target-dir "${CMAKE_BINARY_DIR}/engine-core-cargo" cost_budget -- --nocapture
    WORKING_DIRECTORY "${engine_core_crate}")
set_tests_properties(engine-cost-budget-core PROPERTIES TIMEOUT 300)
add_library(oscairn-lifecycle-fixture MODULE engine/tests/lifecycle_fixture.cpp)
target_link_libraries(oscairn-lifecycle-fixture PRIVATE oscairn_clap_headers)
set_target_properties(oscairn-lifecycle-fixture PROPERTIES PREFIX "" SUFFIX ".clap")

# samplepack's command-line tool, for the tests to make sample packs from synthetic audio. It keeps its LTO in CI, as the
# library does (CMakeLists.txt): without it, it packs about nine times slower and control-install-memory runs out of time.
set(SAMPLEPACK_CLI "${CMAKE_BINARY_DIR}/samplepack-cargo/cli/release/samplepack")
add_custom_target(samplepack_cli ALL ${CMAKE_COMMAND} -E env --unset=CARGO_PROFILE_RELEASE_LTO --unset=CARGO_PROFILE_RELEASE_CODEGEN_UNITS
    "CARGO_TARGET_DIR=${CMAKE_BINARY_DIR}/samplepack-cargo/cli"
    ${SAMPLEPACK_CARGO} build --release --locked --offline -p samplepack-cli
    BYPRODUCTS "${SAMPLEPACK_CLI}" WORKING_DIRECTORY "${samplepack_SOURCE_DIR}" VERBATIM)
add_subdirectory(control)

# The plugin worker's own tests, which run on Windows too (RFC 0041 step 7).
add_library(oscairn-audio-fixture MODULE engine/tests/audio_fixture.cpp)
target_link_libraries(oscairn-audio-fixture PRIVATE oscairn_clap_headers)
set_target_properties(oscairn-audio-fixture PROPERTIES PREFIX "" SUFFIX ".clap")
# A worker writing huge sizes into the shared block: the engine keeps its own.
oscairn_rust_worker(oscairn-size-hostile-worker oscairn_size_hostile_worker_main)
# The logs' crate (log/rust, RFC 0038): the rings, the line, what is kept on the disk.
add_test(NAME log-rust COMMAND ${CMAKE_COMMAND} -E env RUSTUP_TOOLCHAIN=${OSCAIRN_RUST_VERSION} ${SAMPLEPACK_CARGO} test --offline
    --target-dir "${CMAKE_BINARY_DIR}/hardware-timeline-cargo" WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}/log/rust")
set_tests_properties(log-rust PROPERTIES TIMEOUT 300)
# What follows still needs POSIX (RFC 0041): the CLAP tools and more fixtures. OSCAIRN_POSIX_HOST off (the Windows CI job) stops here.
if(NOT OSCAIRN_POSIX_HOST)
    oscairn_worker_transcripts()
    return()
endif()

# Shows a host everything it was given.
add_library(oscairn-recording-fixture MODULE engine/tests/recording_fixture.cpp)
target_link_libraries(oscairn-recording-fixture PRIVATE oscairn_clap_headers)
set_target_properties(oscairn-recording-fixture PROPERTIES PREFIX "" SUFFIX ".clap")
# The Rust CLAP host (clap-host/rust/tests/vectors_replay.rs) against its deleted C++ reference's recorded vectors
# (clap-host/tests/vectors); it skips where no recording exists for this target.
add_test(NAME clap-host-vectors-rust COMMAND ${CMAKE_COMMAND} -E env RUSTUP_AUTO_INSTALL=0
    "OSCAIRN_TEST_RECORDING=$<TARGET_FILE:oscairn-recording-fixture>" "OSCAIRN_TEST_MEMORY=$<TARGET_FILE:kick-clap-fixture-normal>"
    "OSCAIRN_TEST_VOICES=$<TARGET_FILE:oscairn-voice-fixture>" ${SAMPLEPACK_CARGO} test --offline --release --test vectors_replay
    --target-dir "${CMAKE_CURRENT_BINARY_DIR}/clap-host-vectors-cargo" WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}/clap-host/rust")
set_tests_properties(clap-host-vectors-rust PROPERTIES TIMEOUT 300)

# The CLAP tools that go into every image (RFC 0035), over the Rust host: the scanner and its isolated helper, and the
# benchmark (tools/clap-host/rust, a crate with no crates.io dependency, so cargo runs offline).
set(KICK_BENCH_REVISION "unknown")
find_package(Git QUIET)
if(GIT_FOUND)
    execute_process(COMMAND "${GIT_EXECUTABLE}" rev-parse --short=12 HEAD
        WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}" OUTPUT_VARIABLE KICK_BENCH_GIT_REVISION
        OUTPUT_STRIP_TRAILING_WHITESPACE RESULT_VARIABLE KICK_BENCH_GIT_RESULT ERROR_QUIET)
    if(KICK_BENCH_GIT_RESULT EQUAL 0)
        set(KICK_BENCH_REVISION "${KICK_BENCH_GIT_REVISION}")
        execute_process(COMMAND "${GIT_EXECUTABLE}" status --porcelain
            WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}" OUTPUT_VARIABLE KICK_BENCH_DIRTY ERROR_QUIET)
        if(KICK_BENCH_DIRTY)
            string(APPEND KICK_BENCH_REVISION "+dirty")
        endif()
    endif()
endif()
# The engine core's flags, and the C compiler as the linker: the target's when cross-compiling.
set(clap_tools_dir "${CMAKE_BINARY_DIR}/clap-tools-cargo")
set(clap_tools_flags "${engine_core_flags}${engine_core_us}-Clinker=${CMAKE_C_COMPILER}")
set(clap_tools_cargo ${CMAKE_COMMAND} -E env ${engine_core_env} CARGO_ENCODED_RUSTFLAGS=${clap_tools_flags}
    KICK_BENCH_REVISION=${KICK_BENCH_REVISION} "KICK_BENCH_COMPILER=rustc ${OSCAIRN_RUST_VERSION}" ${SAMPLEPACK_CARGO})
set(clap_tools_options --release --locked --offline --target-dir "${clap_tools_dir}")
set(clap_tools_cmds)
foreach(triple IN LISTS _sp_triples)
    list(APPEND clap_tools_cmds COMMAND ${clap_tools_cargo} build ${clap_tools_options} --target ${triple})
endforeach()
list(GET _sp_triples 0 clap_tools_triple)
set(clap_tools_bin "${clap_tools_dir}/${clap_tools_triple}/release")
list(LENGTH _sp_triples clap_tools_architectures)
if(clap_tools_architectures GREATER 1) # several macOS architectures: universal programs
    set(clap_tools_bin "${clap_tools_dir}/universal")
    list(APPEND clap_tools_cmds COMMAND ${CMAKE_COMMAND} -E make_directory "${clap_tools_bin}")
    foreach(tool kick-clap-scan kick-clap-bench)
        list(TRANSFORM _sp_triples REPLACE "(.+)" "${clap_tools_dir}/\\1/release/${tool}" OUTPUT_VARIABLE clap_tool_slices)
        list(APPEND clap_tools_cmds COMMAND lipo -create ${clap_tool_slices} -output "${clap_tools_bin}/${tool}")
    endforeach()
endif()
if(NOT CMAKE_CROSSCOMPILING) # its tests compiled with the build, so that ctest only runs them
    list(APPEND clap_tools_cmds COMMAND ${clap_tools_cargo} test --no-run ${clap_tools_options} --target ${clap_tools_triple})
endif()
add_custom_target(oscairn_clap_tools ALL ${clap_tools_cmds} BYPRODUCTS "${clap_tools_bin}/kick-clap-scan" "${clap_tools_bin}/kick-clap-bench"
    WORKING_DIRECTORY "${PROJECT_SOURCE_DIR}/tools/clap-host/rust" COMMENT "cargo build the CLAP tools (${_sp_triples})" VERBATIM)
foreach(tool kick-clap-scan kick-clap-bench)
    add_executable(${tool} IMPORTED GLOBAL)
    set_target_properties(${tool} PROPERTIES IMPORTED_LOCATION "${clap_tools_bin}/${tool}")
    add_dependencies(${tool} oscairn_clap_tools)
    install(PROGRAMS "${clap_tools_bin}/${tool}" DESTINATION bin)
endforeach()
install(PROGRAMS ../tools/clap-host/benchmark_matrix.py DESTINATION bin RENAME kick-clap-benchmark-matrix)
add_test(NAME kick-clap-scanner-cli COMMAND ${CMAKE_COMMAND} -E env "PATH=${clap_tools_bin}:$ENV{PATH}"
    kick-clap-scan $<TARGET_FILE:kick-clap-fixture-normal>)
set_tests_properties(kick-clap-scanner-cli PROPERTIES TIMEOUT 10)
add_test(NAME kick-clap-benchmark COMMAND ${CMAKE_COMMAND} -E env "KICK_CLAP_FIXTURES=$<TARGET_FILE_DIR:kick-clap-fixture-normal>"
    ${clap_tools_cargo} test ${clap_tools_options} --target ${clap_tools_triple} WORKING_DIRECTORY "${PROJECT_SOURCE_DIR}/tools/clap-host/rust")
set_tests_properties(kick-clap-benchmark PROPERTIES TIMEOUT 300) # as the other cargo tests: a tree whose build is elsewhere compiles it here
find_package(Python3 COMPONENTS Interpreter QUIET)
if(Python3_Interpreter_FOUND)
    add_test(NAME kick-clap-benchmark-cli COMMAND "${Python3_EXECUTABLE}" "${CMAKE_CURRENT_SOURCE_DIR}/../tools/clap-host/tests/BenchmarkCliTests.py"
        $<TARGET_FILE:kick-clap-bench> $<TARGET_FILE:kick-clap-fixture-normal>
        $<TARGET_FILE:kick-clap-fixture-process_crash> $<TARGET_FILE:kick-clap-fixture-process_hang>
        "${CMAKE_CURRENT_SOURCE_DIR}/../tools/clap-host/benchmark_matrix.py")
    set_tests_properties(kick-clap-benchmark-cli PROPERTIES TIMEOUT 30)
endif()

if(OSCAIRN_LV2)
    add_subdirectory(lv2-host/tests)
endif()

# A test instrument that resolves samples with oscairn.assets' resolve_sample and decodes them.
add_library(oscairn-sample-fixture MODULE engine/tests/sample_fixture.cpp)
target_link_libraries(oscairn-sample-fixture PRIVATE oscairn_clap_headers samplepack::samplepack)
set_target_properties(oscairn-sample-fixture PROPERTIES PREFIX "" SUFFIX ".clap")
add_library(oscairn-sample-fixture-v2 MODULE engine/tests/sample_fixture.cpp)
target_link_libraries(oscairn-sample-fixture-v2 PRIVATE oscairn_clap_headers samplepack::samplepack)
target_compile_definitions(oscairn-sample-fixture-v2 PRIVATE SAMPLE_FIXTURE_VERSION="2")
set_target_properties(oscairn-sample-fixture-v2 PROPERTIES PREFIX "" SUFFIX ".clap")
# Several sampler parts on one pack: the Performance opens in workers and its estimate counts each copy and is not below what the workers hold.
add_library(oscairn-pack-holder MODULE control/tests/pack_holder.cpp)
target_link_libraries(oscairn-pack-holder PRIVATE oscairn_clap_headers)
set_target_properties(oscairn-pack-holder PROPERTIES PREFIX "" SUFFIX ".clap" CXX_VISIBILITY_PRESET hidden VISIBILITY_INLINES_HIDDEN ON)

if(UNIX)
    add_test(NAME os-build-worktree COMMAND sh "${PROJECT_SOURCE_DIR}/os/scripts/test_build_worktree.sh" "${PROJECT_SOURCE_DIR}/os")
endif()
find_package(Python3 COMPONENTS Interpreter QUIET)
if(Python3_Interpreter_FOUND)
    add_test(NAME session-service-stop COMMAND "${Python3_EXECUTABLE}" "${PROJECT_SOURCE_DIR}/os/scripts/test_session_stop.py")
    add_test(NAME session-display-fallback COMMAND "${Python3_EXECUTABLE}" "${PROJECT_SOURCE_DIR}/os/scripts/test_session_display.py")
    add_test(NAME session-compressed-swap COMMAND "${Python3_EXECUTABLE}" "${PROJECT_SOURCE_DIR}/os/scripts/test_session_swap.py")
    add_test(NAME engine-start-malloc COMMAND "${Python3_EXECUTABLE}" "${PROJECT_SOURCE_DIR}/os/scripts/test_engine_malloc.py")
    add_test(NAME session-reset-key COMMAND "${Python3_EXECUTABLE}" "${PROJECT_SOURCE_DIR}/os/scripts/test_session_reset.py")
    add_test(NAME image-profile-consistency COMMAND "${Python3_EXECUTABLE}" "${PROJECT_SOURCE_DIR}/os/scripts/test_image_profile.py")
    add_test(NAME session-headless-engine-args COMMAND "${Python3_EXECUTABLE}" "${PROJECT_SOURCE_DIR}/os/scripts/test_engine_args.py")
    add_test(NAME release-plan COMMAND "${Python3_EXECUTABLE}" "${PROJECT_SOURCE_DIR}/tools/test_release_plan.py")
    add_test(NAME image-licenses COMMAND "${Python3_EXECUTABLE}" "${PROJECT_SOURCE_DIR}/os/scripts/test_licenses.py")
    # core/clap-ext is oscairn-clap at the commit upstream.json pins; skipped without the network.
    add_test(NAME clap-ext-upstream COMMAND "${Python3_EXECUTABLE}" "${PROJECT_SOURCE_DIR}/tools/check-clap-ext.py")
    set_tests_properties(clap-ext-upstream PROPERTIES SKIP_RETURN_CODE 77 TIMEOUT 300)
endif()

add_library(oscairn-audio-midi-fixture MODULE engine/tests/audio_to_midi_fixture.cpp)
target_link_libraries(oscairn-audio-midi-fixture PRIVATE oscairn_clap_headers)
set_target_properties(oscairn-audio-midi-fixture PROPERTIES PREFIX "" SUFFIX ".clap")

# The benches that play plugins at the real block rate, in Rust (core/engine/rust/src/bench; the graph's, RFC 0034, is
# oscairn-graph-bench in control/rust): RFC 0010 step 1's hand-off to plugin workers, RFC 0045's plugin groups, and the engine
# thread's cost for a session shaped like the unit's heavy take and at rest.
if(UNIX)
    set(engine_bench_cargo ${CMAKE_COMMAND} -E env RUSTUP_TOOLCHAIN=${OSCAIRN_RUST_VERSION} ${SAMPLEPACK_CARGO})
    set(engine_bench_dir "${CMAKE_BINARY_DIR}/engine-core-cargo/release")
    if(NOT CMAKE_CROSSCOMPILING)
        # Built with the build, so ctest only runs them.
        add_custom_target(oscairn_engine_benches ALL COMMAND ${engine_bench_cargo} build --release --locked ${core_cargo_source} --bins
            --target-dir "${CMAKE_BINARY_DIR}/engine-core-cargo"
            BYPRODUCTS "${engine_bench_dir}/oscairn-handoff-bench" "${engine_bench_dir}/oscairn-session-bench"
            WORKING_DIRECTORY "${engine_core_crate}" COMMENT "cargo build the engine's benches" VERBATIM)
        add_dependencies(oscairn_engine_benches oscairn_engine_core_build) # one cargo at a time in the target directory
        add_test(NAME handoff-bench COMMAND "${engine_bench_dir}/oscairn-handoff-bench" --check)
        add_test(NAME handoff-bench-plugin COMMAND "${engine_bench_dir}/oscairn-handoff-bench" --check --plugin $<TARGET_FILE:oscairn_basic_synth> --id org.oscairn.basic-synth)
        # The session bench plays what it times: its blocks reach the workers and its notes are held to the end.
        add_test(NAME session-bench COMMAND "${engine_bench_dir}/oscairn-session-bench" $<TARGET_FILE:oscairn-plugin-worker> $<TARGET_FILE:oscairn-voice-fixture> 5 1)
        set_tests_properties(session-bench PROPERTIES TIMEOUT 60)
    endif()
    # RFC 0046: the voice budget's cost per block with held notes, reporting or not (core/engine/rust/src/bench.rs).
    add_test(NAME engine-core-bench COMMAND ${engine_bench_cargo} run --release --locked --offline --bin core_bench
        --target-dir "${CMAKE_BINARY_DIR}/engine-core-cargo" -- --check
        WORKING_DIRECTORY "${engine_core_crate}")
    set_tests_properties(engine-core-bench PROPERTIES TIMEOUT 300)
endif()

# RFC 0032 step 1: SysEx between plugins, in the engine and in workers.
add_library(oscairn-sysex-fixture MODULE engine/tests/sysex_fixture.cpp)
target_link_libraries(oscairn-sysex-fixture PRIVATE oscairn_clap_headers)
set_target_properties(oscairn-sysex-fixture PROPERTIES PREFIX "" SUFFIX ".clap")
# A note effect sending what a careless arpeggiator can (core/control's hostile-notes test).
add_library(oscairn-hostile-notes-fixture MODULE engine/tests/hostile_notes_fixture.cpp)
target_link_libraries(oscairn-hostile-notes-fixture PRIVATE oscairn_clap_headers)
set_target_properties(oscairn-hostile-notes-fixture PROPERTIES PREFIX "" SUFFIX ".clap")
# A note effect with a note port for each accompaniment part, and what it plays now as read-only parameters (arranger.rs).
add_library(oscairn-arranger-fixture MODULE engine/tests/arranger_fixture.cpp)
target_link_libraries(oscairn-arranger-fixture PRIVATE oscairn_clap_headers)
set_target_properties(oscairn-arranger-fixture PROPERTIES PREFIX "" SUFFIX ".clap")
# A worker lying about its block, its file, its description and its replies: the engine contains each (hostile.rs).
oscairn_rust_worker(oscairn-protocol-hostile-worker oscairn_protocol_hostile_worker_main)

# RFC 0032 step 3 and RFC 0033 step 5: the free-running beat and the harmony, as a plugin sees them.
add_library(oscairn-follower-fixture MODULE engine/tests/follower_fixture.cpp)
target_link_libraries(oscairn-follower-fixture PRIVATE oscairn_clap_headers)
set_target_properties(oscairn-follower-fixture PROPERTIES PREFIX "" SUFFIX ".clap")

# RFC 0018 step 3: the shared budget keeps a chart that passes it under it, offline, rendering
# one node after another, on the audio helpers and in workers. Each voice of the fixture costs 60 us a
# 128-frame block.
add_library(oscairn-voice-fixture MODULE engine/tests/voice_fixture.cpp)
target_link_libraries(oscairn-voice-fixture PRIVATE oscairn_clap_headers)
set_target_properties(oscairn-voice-fixture PROPERTIES PREFIX "" SUFFIX ".clap")
# The worker is untrusted: one writing an out-of-range voice report is bounded by the engine.
oscairn_rust_worker(oscairn-hostile-worker oscairn_hostile_worker_main)

# RFC 0045's miss policy: a long block in a worker costs a faded dropout of that part, never its notes.
oscairn_rust_worker(oscairn-stalling-worker oscairn_stalling_worker_main)
# oscairn-clap's sound-snapshots example, copied: sound contexts, ring-out, and SLEEP when idle.
add_library(oscairn-sound-snapshots-fixture MODULE engine/tests/sound_snapshots_fixture.cpp)
target_link_libraries(oscairn-sound-snapshots-fixture PRIVATE oscairn_clap_headers)
set_target_properties(oscairn-sound-snapshots-fixture PROPERTIES PREFIX "" SUFFIX ".clap")

oscairn_worker_transcripts()
