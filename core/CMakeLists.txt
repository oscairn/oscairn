add_subdirectory(clap-host)

find_package(Threads REQUIRED)
# The C++ face of the Rust CLAP host (clap-host/rust, in the engine core's static library below) for C++ callers:
# kick_clap/Host.h and Discovery.h (plugin-host/include), over clap_host.h's rust_clap_* calls.
add_library(kick_clap_host STATIC plugin-host/src/kick_clap.cpp)
target_include_directories(kick_clap_host PUBLIC plugin-host/include clap-host/third_party/clap/include clap-ext/include)
target_compile_features(kick_clap_host PUBLIC cxx_std_17)
target_compile_options(kick_clap_host PRIVATE "$<IF:$<CXX_COMPILER_ID:MSVC>,/W4,-Wall;-Wextra>")
target_link_libraries(kick_clap_host PUBLIC oscairn_engine_core ${CMAKE_DL_LIBS} Threads::Threads)

# CLAP API headers for first-party plugins (vendored in clap-host).
add_library(oscairn_clap_headers INTERFACE)
target_include_directories(oscairn_clap_headers INTERFACE clap-host/third_party/clap/include clap-ext/include)

# RFC 0004: hardware services. The capability, clock and event contracts and the CPU-only service,
# in every build. Each accelerator's service is a Driver under an option of its own, on only for a
# product whose profile declares that accelerator (none yet; os/scripts/check-image-profile.py).
add_library(oscairn_hardware STATIC hardware/src/capabilities.cpp hardware/src/service.cpp)
target_include_directories(oscairn_hardware PUBLIC hardware/include)
target_include_directories(oscairn_hardware SYSTEM PRIVATE control/third_party)
target_link_libraries(oscairn_hardware PUBLIC kick_clap_host)
target_compile_options(oscairn_hardware PRIVATE "$<IF:$<CXX_COMPILER_ID:MSVC>,/W4,-Wall;-Wextra>")
# The simulated accelerator is for tests only: linked into the tests, nothing installed.
add_library(oscairn_hardware_sim STATIC hardware/tests/simulated.cpp)
target_link_libraries(oscairn_hardware_sim PUBLIC oscairn_hardware)
add_library(oscairn-hardware-fixture MODULE hardware/tests/hardware_fixture.cpp)
target_link_libraries(oscairn-hardware-fixture PRIVATE oscairn_clap_headers)
set_target_properties(oscairn-hardware-fixture PROPERTIES PREFIX "" SUFFIX ".clap")
# Hardware (hardware/rust) is Rust, #23 stage 9: the timeline, the capability reader and the hardware
# service. Its tests run by cargo as engine-core-cargo is: offline, at OSCAIRN_RUST_VERSION, with its
# target directory under the build tree. timeline_vectors.rs replays the C++ timeline's recorded output
# (timeline_vectors.txt) and differential.rs the deleted C++ test's checks; capabilities.rs and
# service.rs build the C++ oracle from hardware/src/capabilities.cpp and service.cpp and compare every
# field, status, failure, JSON document and output byte.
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

# #23 stage 9: LV2 host implementation. Defaults to the Rust port (core/lv2-host/rust, exported
# through oscairn_engine_core's static library); set to cpp to fall back to Host.cpp/Worker.cpp.
# Host.cpp stays until recorded vectors exist for all CI targets (only Darwin-arm64 is committed).
set(OSCAIRN_LV2_HOST "rust" CACHE STRING "LV2 host implementation (rust or cpp)")
set_property(CACHE OSCAIRN_LV2_HOST PROPERTY STRINGS rust cpp)
if(NOT OSCAIRN_LV2_HOST STREQUAL "rust" AND NOT OSCAIRN_LV2_HOST STREQUAL "cpp")
    message(FATAL_ERROR "OSCAIRN_LV2_HOST must be 'rust' or 'cpp', got '${OSCAIRN_LV2_HOST}'")
endif()
if(OSCAIRN_LV2)
    find_package(PkgConfig REQUIRED)
    pkg_check_modules(LILV REQUIRED IMPORTED_TARGET GLOBAL lilv-0>=0.24) # GLOBAL: the DAW plugin links it too (hosts/plugin-core)
endif()

# The engine thread's core (engine/src/engine_core.h): note routing and the voice budget, in Rust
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
if(CMAKE_CXX_FLAGS MATCHES "-fsanitize=thread")
    list(APPEND engine_core_env OSCAIRN_TSAN=1) # the Rust CLAP host tells ThreadSanitizer of its gate's handovers (clap-host/rust/build.rs)
endif()
# #23 stage 2: the engine side of plugin workers is Rust (engine/rust/src/worker_host), behind a C++ PluginHost face
# (plugin-host/src/rust_worker_host.cpp) while the Session is C++. WorkerHost.cpp, which it replaced, is kept as recorded
# vectors (engine/tests/worker-host-vectors, tools/worker-host-vectors.sh).
set(engine_core_features --features package) # the package reader's C call (engine/rust/src/package.rs), for the installer
# A sanitizer build: the Rust package check accepts the sanitizer's runtime, as the C++ one does (package/rust/src/libraries.rs).
set(package_sanitized)
if(CMAKE_CXX_FLAGS MATCHES "-fsanitize")
    set(package_sanitized --features sanitized)
    list(APPEND engine_core_features --features sanitized)
endif()
if(OSCAIRN_LV2)
    if(OSCAIRN_LV2_HOST STREQUAL "rust")
        list(APPEND engine_core_features --features lv2) # the Rust LV2 host's C ABI (lv2-host/rust/src/ffi.rs)
    endif()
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
# the plugins and every C++ program stay as they are): CI's rust-sanitizer jobs run engine-core-cargo, control-rust and the
# replays of the recorded answers. The pinned release takes -Z by RUSTC_BOOTSTRAP; it needs rustup's rust-src. Tests unwind
# whatever the profile says, and -Zbuild-std cannot build std both ways.
set(OSCAIRN_RUST_SANITIZER "" CACHE STRING "Build the Rust tests with a sanitizer: thread, address or empty (Linux)")
set_property(CACHE OSCAIRN_RUST_SANITIZER PROPERTY STRINGS "" thread address)
set(rust_sanitizer_env)
set(rust_sanitizer_build)
set(rust_sanitizer_tests)
set(rust_sanitizer_dir "") # cargo's folder for the target, in a target folder
if(OSCAIRN_RUST_SANITIZER)
    if(NOT OSCAIRN_RUST_SANITIZER MATCHES "^(thread|address)$" OR NOT CMAKE_SYSTEM_NAME STREQUAL "Linux" OR CMAKE_CROSSCOMPILING OR CMAKE_CXX_FLAGS MATCHES "-fsanitize")
        message(FATAL_ERROR "OSCAIRN_RUST_SANITIZER is thread or address, on Linux, in a build without -fsanitize")
    endif()
    list(GET _sp_triples 0 rust_sanitizer_triple)
    set(rust_sanitizer_env RUSTC_BOOTSTRAP=1 "RUSTFLAGS=-Zsanitizer=${OSCAIRN_RUST_SANITIZER} -Cforce-frame-pointers=yes" CARGO_PROFILE_RELEASE_PANIC=unwind
        CARGO_PROFILE_RELEASE_LTO=off CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16)
    set(rust_sanitizer_build -Zbuild-std --target ${rust_sanitizer_triple})
    set(rust_sanitizer_tests --lib --bins --tests) # rustdoc's tests do not take RUSTFLAGS
    set(rust_sanitizer_dir "${rust_sanitizer_triple}/")
    set(rust_sanitizer_report "SUMMARY: (Thread|Address)Sanitizer") # fails the tests: the engine does not mind how a worker with one exits
    set(rust_sanitizer_options "TSAN_OPTIONS=suppressions=${CMAKE_CURRENT_SOURCE_DIR}/tsan.supp;ASAN_OPTIONS=allow_addr2line=1;LSAN_OPTIONS=suppressions=${CMAKE_CURRENT_SOURCE_DIR}/lsan.supp:print_suppressions=0") # the tests' ENVIRONMENT
endif()
# For the Rust programs on the engine core (oscairn_core_program, below) and the engine host's staticlib (hosts/engine).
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
if(OSCAIRN_LV2 AND OSCAIRN_LV2_HOST STREQUAL "rust")
    # The staticlib holds rust_lv2_* when enabled, which reference lilv_*; staticlibs do not carry #[link].
    set_property(TARGET oscairn_engine_core APPEND PROPERTY INTERFACE_LINK_LIBRARIES PkgConfig::LILV)
endif()
if(MSVC)
    add_compile_definitions(_USE_MATH_DEFINES) # M_PI and the rest, which the tests use, as <cmath> gives them elsewhere
    add_link_options($<$<STREQUAL:$<TARGET_PROPERTY:TYPE>,EXECUTABLE>:/STACK:8388608>) # a main thread's 8 MiB, as Linux gives it: the tests keep routes and graphs on it
endif()

# The local transport under the control socket (RFC 0041 step 5): the endpoint, who may connect, the line framing.
# A Unix-domain socket, on Windows Winsock's AF_UNIX; control/src/local_transport.h.
add_library(oscairn_local_transport STATIC control/src/local_transport.cpp)
target_include_directories(oscairn_local_transport PUBLIC control/src)
target_compile_features(oscairn_local_transport PUBLIC cxx_std_17)
target_compile_options(oscairn_local_transport PRIVATE "$<IF:$<CXX_COMPILER_ID:MSVC>,/W4,-Wall;-Wextra>")
if(WIN32)
    target_link_libraries(oscairn_local_transport PUBLIC ws2_32 advapi32)
endif()
add_executable(oscairn-local-transport-test control/tests/local_transport.cpp)
target_link_libraries(oscairn-local-transport-test PRIVATE oscairn_local_transport)
target_compile_options(oscairn-local-transport-test PRIVATE "$<IF:$<CXX_COMPILER_ID:MSVC>,/W4,-Wall;-Wextra>")
add_test(NAME control-local-transport COMMAND oscairn-local-transport-test)
set_tests_properties(control-local-transport PROPERTIES TIMEOUT 30)

# The plugin host and the engine build with MSVC too (RFC 0041 steps 3, 5 and 7), the plugin worker and the scan helper with them.
find_package(Threads REQUIRED)
add_library(oscairn_plugin_host STATIC plugin-host/src/plugin_host.cpp plugin-host/src/unavailable_plugin.cpp plugin-host/src/discovery.cpp plugin-host/src/assets.cpp
    plugin-host/src/samples.cpp plugin-host/src/worker_common.cpp plugin-host/src/rust_worker_host.cpp)
target_include_directories(oscairn_plugin_host PUBLIC plugin-host/include)
target_link_libraries(oscairn_plugin_host PUBLIC kick_clap_host samplepack::samplepack oscairn_engine_core PRIVATE Threads::Threads) # oscairn_engine_core: the Rust CLAP host (clap-host/rust) too
target_compile_options(oscairn_plugin_host PRIVATE "$<IF:$<CXX_COMPILER_ID:MSVC>,/W4,-Wall;-Wextra>")
if(WIN32)
    # MMCSS for the audio threads (avrt), WaitOnAddress (synchronization), the process's memory (psapi's, in kernel32);
    # the worker's socket (local_transport).
    target_link_libraries(oscairn_plugin_host PRIVATE avrt synchronization PUBLIC oscairn_local_transport)
endif()
if(OSCAIRN_LV2)
    find_package(Threads REQUIRED)
    if(OSCAIRN_LV2_HOST STREQUAL "rust")
        target_sources(oscairn_plugin_host PRIVATE lv2-host/RustHost.cpp)
    else()
        target_sources(oscairn_plugin_host PRIVATE lv2-host/Host.cpp lv2-host/Worker.cpp)
    endif()
    target_link_libraries(oscairn_plugin_host PRIVATE PkgConfig::LILV Threads::Threads)
    target_compile_definitions(oscairn_plugin_host PRIVATE OSCAIRN_LV2=1)
    install(FILES lv2-host/third_party/jalv/ISC.txt DESTINATION share/licenses/oscairn RENAME jalv-worker-ISC.txt)
endif()

# The Rust port of pluginSearchPaths (core/clap-host/rust/src/plugin_discovery.rs, #23) against the C++
# (plugin-host/src/discovery.cpp), through plugin-host/tests/discovery_oracle.cpp: the oracle prints the
# search paths for the environment it is run with, and the crate's tests/plugin_discovery.rs runs it and
# the Rust side on the same environment and compares every path. Built like the other Rust-vs-C++ oracles
# (lv2-host-urids-rust), but as a target here because the oracle links the plugin host and the engine core.
add_executable(oscairn-discovery-oracle plugin-host/tests/discovery_oracle.cpp)
target_link_libraries(oscairn-discovery-oracle PRIVATE oscairn_plugin_host)
add_test(NAME plugin-host-discovery-rust COMMAND ${CMAKE_COMMAND} -E env RUSTUP_AUTO_INSTALL=0
    "OSCAIRN_DISCOVERY_ORACLE=$<TARGET_FILE:oscairn-discovery-oracle>" ${SAMPLEPACK_CARGO} test --offline
    --test plugin_discovery --target-dir "${CMAKE_CURRENT_BINARY_DIR}/plugin-discovery-cargo"
    WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}/clap-host/rust")
set_tests_properties(plugin-host-discovery-rust PROPERTIES TIMEOUT 300)

# The Rust CLAP host with the fixture binary and the scan helper HostTests.cpp is given: the catalog, the isolated scan, the helper that ends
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

# The hardware tests that load plugins and set the process's hardware, which reach the Rust CLAP host.
add_executable(oscairn-hardware-service-test hardware/tests/service.cpp)
target_link_libraries(oscairn-hardware-service-test PRIVATE oscairn_hardware_sim)
add_test(NAME hardware-service COMMAND oscairn-hardware-service-test "${CMAKE_CURRENT_SOURCE_DIR}/hardware/tests/simulated-profile.json"
    "${PROJECT_SOURCE_DIR}/hosts/common/profiles")
add_executable(oscairn-hardware-plugin-test hardware/tests/plugin.cpp)
target_link_libraries(oscairn-hardware-plugin-test PRIVATE oscairn_hardware_sim oscairn_plugin_host)
add_dependencies(oscairn-hardware-plugin-test oscairn-hardware-fixture)
add_test(NAME hardware-plugin COMMAND oscairn-hardware-plugin-test $<TARGET_FILE:oscairn-hardware-fixture>
    "${CMAKE_CURRENT_SOURCE_DIR}/hardware/tests/simulated-profile.json")
set_tests_properties(hardware-plugin PROPERTIES TIMEOUT 30)
# The same, in Rust: the Rust hardware service behind the Rust CLAP host's table (clap-host/rust/src/hardware_service.rs).
add_test(NAME hardware-plugin-rust COMMAND ${CMAKE_COMMAND} -E env RUSTUP_AUTO_INSTALL=0
    "OSCAIRN_TEST_HARDWARE=$<TARGET_FILE:oscairn-hardware-fixture>" ${SAMPLEPACK_CARGO} test --offline --release
    --test hardware_plugin --target-dir "${CMAKE_CURRENT_BINARY_DIR}/hardware-plugin-cargo"
    WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}/clap-host/rust")
set_tests_properties(hardware-plugin-rust PROPERTIES TIMEOUT 300 DEPENDS hardware-plugin)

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
# A program of the Rust worker: rust_worker_main.c calling `entry`, the plugin worker's or a test worker's (hostile.rs).
function(oscairn_rust_worker name entry)
    add_executable(${name} plugin-host/src/rust_worker_main.c)
    target_compile_definitions(${name} PRIVATE OSCAIRN_WORKER_ENTRY=${entry})
    # A sanitizer build passes its flag to the C++ compiler alone, and links its runtime here all the same (#816).
    if(CMAKE_CXX_FLAGS MATCHES "-fsanitize")
        target_compile_definitions(${name} PRIVATE OSCAIRN_SANITIZED=1)
    endif()
    target_link_libraries(${name} PRIVATE oscairn_engine_core Threads::Threads ${CMAKE_DL_LIBS})
    # Linked as every other program with the Rust static library is: libm and the unwinder come with the C++ runtime.
    set_target_properties(${name} PROPERTIES LINKER_LANGUAGE CXX)
    oscairn_strip_unused(${name})
endfunction()
oscairn_rust_worker(oscairn-plugin-worker oscairn_plugin_worker_main)
install(TARGETS oscairn-plugin-worker RUNTIME DESTINATION bin)

# #23 stage 2's recorded vectors (engine/rust/src/worker/replay.rs): worker-vectors replays this target's transcripts in
# engine/tests/worker-vectors to the plugin worker, each answer and each block's results against the C++ worker's (recorded
# before its deletion). With OSCAIRN_WORKER_TRANSCRIPT the tests below record what the engine hands each worker (the worker
# host's recorder, engine/rust/src/worker_host/transcript.rs, built only in this configuration; tools/worker-host-vectors.sh
# holds those transcripts to the C++ worker host's), and worker-vectors-record thins them into build/worker-vectors/<target> with
# what the plugin worker answers: new vectors, for a reviewed change of behavior. Called after the last recorded test is
# defined: at the end, or where a build without OSCAIRN_POSIX_HOST (Windows) stops.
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
    if(NOT OSCAIRN_WORKER_TRANSCRIPT)
        return()
    endif()
    set(transcripts "${CMAKE_BINARY_DIR}/worker-transcripts")
    add_test(NAME worker-transcripts-clear COMMAND ${CMAKE_COMMAND} -E rm -rf "${transcripts}")
    add_test(NAME worker-transcripts-made COMMAND ${CMAKE_COMMAND} -E make_directory "${transcripts}")
    set_tests_properties(worker-transcripts-clear PROPERTIES FIXTURES_SETUP worker-transcripts-cleared)
    set_tests_properties(worker-transcripts-made PROPERTIES FIXTURES_REQUIRED worker-transcripts-cleared FIXTURES_SETUP worker-transcripts-folder)
    set(recorded worker-host worker-service reset-notes sample-rate sysex free-beat harmony worker-recovery voice-budget-workers
        voice-importance-workers plugin-groups-rest-all plugin-groups-rest-0 midi-effects-workers midi-effects-hosts
        voice-extension-workers shared-engine-hosts)
    foreach(test IN LISTS recorded)
        if(TEST ${test}) # Windows builds two of them so far
            set_property(TEST ${test} APPEND PROPERTY ENVIRONMENT "OSCAIRN_WORKER_TRANSCRIPT=${transcripts}")
            set_property(TEST ${test} APPEND PROPERTY FIXTURES_REQUIRED worker-transcripts-folder)
            set_property(TEST ${test} APPEND PROPERTY FIXTURES_SETUP worker-transcripts)
        endif()
    endforeach()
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

add_library(oscairn_engine STATIC
    engine/src/chain.cpp
    engine/src/graph.cpp
    engine/src/sound_context.cpp
    engine/src/AudioHelpers.cpp
    engine/src/harmony.cpp
    engine/src/PreparedInstrument.cpp
    engine/src/midi_input.cpp
    engine/src/transport.cpp
    engine/src/wav_file.cpp
    engine/src/recorder.cpp)
target_include_directories(oscairn_engine PUBLIC engine/include)
target_link_libraries(oscairn_engine PUBLIC oscairn_plugin_host oscairn_engine_core)
target_compile_options(oscairn_engine PRIVATE "$<IF:$<CXX_COMPILER_ID:MSVC>,/W4,-Wall;-Wextra>")
# Rust never fuses a multiply and an add unless it says mul_add; nor does the recorder, whose taps redo the core's mix of a
# connection (live gains ramped) and must sum to what plays exactly; nor a worker, which mixes a plugin group's routes as the
# core does (RFC 0045).
set_source_files_properties(engine/src/recorder.cpp PROPERTIES COMPILE_OPTIONS $<$<NOT:$<CXX_COMPILER_ID:MSVC>>:-ffp-contract=off>) # MSVC contracts only under /fp:contract

# Sanitizers slow rendering several times over; there the paced tests check containment, not timing.
# CI's virtual machines cannot keep real time either (GitHub sets CI): the tests read that themselves when they run
# (test-support/relaxed.h), so the same build behaves the same wherever it is run.
if(KICK_CLAP_SANITIZE OR CMAKE_CXX_FLAGS MATCHES "-fsanitize")
    set(worker_timing --no-timing)
endif()

add_executable(oscairn-sequencer-timing-test engine/tests/sequencer_timing.cpp)
target_link_libraries(oscairn-sequencer-timing-test PRIVATE oscairn_engine)
add_test(NAME sequencer-timing COMMAND oscairn-sequencer-timing-test $<TARGET_FILE:oscairn-test-sequencer>)

add_executable(oscairn-sequencer-tracks-test engine/tests/sequencer_tracks.cpp)
target_link_libraries(oscairn-sequencer-tracks-test PRIVATE oscairn_engine)
add_test(NAME sequencer-tracks COMMAND oscairn-sequencer-tracks-test $<TARGET_FILE:oscairn-test-sequencer>)

add_executable(oscairn-host-policy-test engine/tests/host_policy.cpp)
target_link_libraries(oscairn-host-policy-test PRIVATE oscairn_plugin_host)
add_test(NAME host-policy COMMAND oscairn-host-policy-test $<TARGET_FILE:oscairn_basic_synth>)

add_executable(oscairn-chain-mono-test engine/tests/chain_mono.cpp)
target_link_libraries(oscairn-chain-mono-test PRIVATE oscairn_engine)
add_test(NAME chain-mono COMMAND oscairn-chain-mono-test $<TARGET_FILE:kick-clap-fixture-normal>)

add_executable(oscairn-midi-clock-test engine/tests/midi_clock.cpp)
target_link_libraries(oscairn-midi-clock-test PRIVATE oscairn_engine)
add_test(NAME midi-clock COMMAND oscairn-midi-clock-test $<TARGET_FILE:oscairn-test-sequencer>)

add_executable(oscairn-graph-test engine/tests/graph_test.cpp)
target_link_libraries(oscairn-graph-test PRIVATE oscairn_engine)
add_test(NAME graph COMMAND oscairn-graph-test $<TARGET_FILE:oscairn-test-sequencer> $<TARGET_FILE:oscairn_basic_synth>
    $<TARGET_FILE:oscairn-test-delay> $<TARGET_FILE:kick-clap-fixture-normal>)

add_executable(oscairn-param-target-test engine/tests/param_target.cpp)
target_link_libraries(oscairn-param-target-test PRIVATE oscairn_engine)
add_test(NAME param-target COMMAND oscairn-param-target-test $<TARGET_FILE:oscairn-test-sequencer> $<TARGET_FILE:kick-clap-fixture-normal>)

add_executable(oscairn-sequencer-params-test engine/tests/sequencer_params.cpp)
target_link_libraries(oscairn-sequencer-params-test PRIVATE oscairn_engine)
add_test(NAME sequencer-params COMMAND oscairn-sequencer-params-test $<TARGET_FILE:oscairn-test-sequencer>)

add_executable(oscairn-basic-synth-value-text-test engine/tests/basic_synth_value_text.cpp)
target_link_libraries(oscairn-basic-synth-value-text-test PRIVATE oscairn_engine ${CMAKE_DL_LIBS})
add_test(NAME basic-synth-value-text COMMAND oscairn-basic-synth-value-text-test $<TARGET_FILE:oscairn_basic_synth>)

add_executable(oscairn-transport-tempo-test engine/tests/transport_tempo.cpp)
target_link_libraries(oscairn-transport-tempo-test PRIVATE oscairn_engine)
add_test(NAME transport-tempo COMMAND oscairn-transport-tempo-test)

add_executable(oscairn-transport-tempo-ramp-test engine/tests/transport_tempo_ramp.cpp)
target_link_libraries(oscairn-transport-tempo-ramp-test PRIVATE oscairn_engine)
add_test(NAME transport-tempo-ramp COMMAND oscairn-transport-tempo-ramp-test)

add_executable(oscairn-live-gain-ramp-test engine/tests/live_gain_ramp.cpp)
target_link_libraries(oscairn-live-gain-ramp-test PRIVATE oscairn_engine)
target_include_directories(oscairn-live-gain-ramp-test PRIVATE clap-host/tests)
add_test(NAME live-gain-ramp COMMAND oscairn-live-gain-ramp-test)

add_executable(oscairn-choke-fade-test engine/tests/choke_fade.cpp)
target_link_libraries(oscairn-choke-fade-test PRIVATE oscairn_engine)
target_include_directories(oscairn-choke-fade-test PRIVATE clap-host/tests)
add_test(NAME choke-fade COMMAND oscairn-choke-fade-test $<TARGET_FILE:oscairn_basic_synth>)

add_executable(oscairn-splitters-test engine/tests/splitters.cpp)
target_link_libraries(oscairn-splitters-test PRIVATE oscairn_engine)
add_test(NAME splitters COMMAND oscairn-splitters-test $<TARGET_FILE:oscairn_splitters>)

add_executable(oscairn-delay-glide-test engine/tests/delay_glide.cpp)
target_link_libraries(oscairn-delay-glide-test PRIVATE oscairn_engine)
add_test(NAME delay-glide COMMAND oscairn-delay-glide-test $<TARGET_FILE:oscairn-test-delay>)

add_executable(oscairn-midi-input-test engine/tests/midi_input.cpp)
target_link_libraries(oscairn-midi-input-test PRIVATE oscairn_engine)
add_test(NAME midi-input COMMAND oscairn-midi-input-test)

add_executable(oscairn-note-zones-test engine/tests/note_zones.cpp)
target_link_libraries(oscairn-note-zones-test PRIVATE oscairn_engine)
target_include_directories(oscairn-note-zones-test PRIVATE clap-host/tests)
add_test(NAME note-zones COMMAND oscairn-note-zones-test $<TARGET_FILE:oscairn_transpose>)

add_executable(oscairn-pressure-test engine/tests/pressure.cpp)
target_link_libraries(oscairn-pressure-test PRIVATE oscairn_engine)
add_test(NAME pressure COMMAND oscairn-pressure-test $<TARGET_FILE:oscairn_basic_synth>)

add_executable(oscairn-wheels-test engine/tests/wheels.cpp)
target_link_libraries(oscairn-wheels-test PRIVATE oscairn_engine)
add_test(NAME wheels COMMAND oscairn-wheels-test $<TARGET_FILE:oscairn_basic_synth>)

# The engine core: bit for bit against the outputs recorded in engine/tests/vectors (vectors.h; its C++ reference's, until a
# reviewed change records new ones: docs/developer-guide.md); and the crate's own tests. The tests and vectors_math.c (the
# core's exp, log1p and pow there, so the vectors hold no libm's rounding) are built -ffp-contract=off.
# engine-core-diff: the notes core; engine-audio-diff: a plan's audio (buffers, mixing, output guard, meters; `bench` times
# it); engine-run-diff: a plan's block (the step loop, events merged and passed on, harmonies, taps, the plugins' calls).
set(engine_diff_size_core)
set(engine_diff_size_audio) # under a sanitizer the same 200 plans for 700 blocks, not 2000: the whole took 280 of its 300 s under ThreadSanitizer on CI
set(engine_diff_size_run) # under a sanitizer its 150 plans of 1500 blocks take longer than the limit; the same plans, a third of the blocks (the rest of the matrix runs in the builds without one)
if(KICK_CLAP_SANITIZE OR CMAKE_CXX_FLAGS MATCHES "-fsanitize")
    set(engine_diff_size_audio 200 700)
    set(engine_diff_size_run 150 500)
endif()
foreach(diff IN ITEMS core audio run)
    if(MSVC) # shortcut: the vectors' harness is GNU C (compound literals, __VERSION__, its own exp and pow); port it to MSVC with the vectors checked there
        break()
    endif()
    add_executable(oscairn-${diff}-diff-test engine/tests/${diff}_diff.cpp engine/tests/vectors_math.c)
    target_link_libraries(oscairn-${diff}-diff-test PRIVATE oscairn_engine)
    target_compile_options(oscairn-${diff}-diff-test PRIVATE $<$<NOT:$<CXX_COMPILER_ID:MSVC>>:-ffp-contract=off>)
    target_compile_definitions(oscairn-${diff}-diff-test PRIVATE OSCAIRN_VECTORS_BUILD="${CMAKE_BUILD_TYPE}")
    add_test(NAME engine-${diff}-diff COMMAND oscairn-${diff}-diff-test replay "${CMAKE_CURRENT_SOURCE_DIR}/engine/tests/vectors/engine-${diff}.vec" ${engine_diff_size_${diff}})
    set_tests_properties(engine-${diff}-diff PROPERTIES TIMEOUT 300)
endforeach()
# RFC 0049 step 1: the Rust plan compiler against the C++'s recorded plans (graph_cpp.cpp, since deleted), byte for byte,
# on random graphs (engine/tests/graph-vectors/*.digests: graph_digests.h) and on the plans the suite compiled
# (engine/tests/graph-vectors, recorded with OSCAIRN_GRAPH_RECORD: docs/developer-guide.md; 7 MB of plans, kept as xz,
# which is a twentieth of that).
set(graph_vectors "${CMAKE_CURRENT_SOURCE_DIR}/engine/tests/graph-vectors/suite.plans.tar.xz")
file(ARCHIVE_EXTRACT INPUT "${graph_vectors}" DESTINATION "${CMAKE_CURRENT_BINARY_DIR}/graph-vectors")
set_property(DIRECTORY APPEND PROPERTY CMAKE_CONFIGURE_DEPENDS "${graph_vectors}")
add_executable(oscairn-graph-diff-test engine/tests/graph_diff.cpp)
target_link_libraries(oscairn-graph-diff-test PRIVATE oscairn_engine)
add_test(NAME engine-graph-diff COMMAND oscairn-graph-diff-test "${CMAKE_CURRENT_SOURCE_DIR}/engine/tests/graph-vectors/engine-graph-diff.digests" "${CMAKE_CURRENT_BINARY_DIR}/graph-vectors/suite.plans")
set_tests_properties(engine-graph-diff PROPERTIES TIMEOUT 300)
# The graph's edits (graph_edit.h): the Rust against the C++'s recorded answers on the same random edit sequences.
add_executable(oscairn-graph-edit-diff-test engine/tests/graph_edit_diff.cpp)
target_link_libraries(oscairn-graph-edit-diff-test PRIVATE oscairn_engine)
add_test(NAME engine-graph-edit-diff COMMAND oscairn-graph-edit-diff-test "${CMAKE_CURRENT_SOURCE_DIR}/engine/tests/graph-vectors/engine-graph-edit-diff.digests")
set_tests_properties(engine-graph-edit-diff PROPERTIES TIMEOUT 300)
# The graph's note side (graph_edit.h's note edits): the Rust against the C++'s recorded answers on the same random edit sequences.
add_executable(oscairn-graph-notes-diff-test engine/tests/graph_notes_diff.cpp)
target_link_libraries(oscairn-graph-notes-diff-test PRIVATE oscairn_engine)
add_test(NAME engine-graph-notes-diff COMMAND oscairn-graph-notes-diff-test "${CMAKE_CURRENT_SOURCE_DIR}/engine/tests/graph-vectors/engine-graph-notes-diff.digests")
set_tests_properties(engine-graph-notes-diff PROPERTIES TIMEOUT 300)
# The graph's node table (graph_edit.h's node edits): the Rust against the C++'s recorded answers on the same random edit sequences.
add_executable(oscairn-graph-nodes-diff-test engine/tests/graph_nodes_diff.cpp)
target_link_libraries(oscairn-graph-nodes-diff-test PRIVATE oscairn_engine)
add_test(NAME engine-graph-nodes-diff COMMAND oscairn-graph-nodes-diff-test "${CMAKE_CURRENT_SOURCE_DIR}/engine/tests/graph-vectors/engine-graph-nodes-diff.digests")
set_tests_properties(engine-graph-nodes-diff PROPERTIES TIMEOUT 300)
add_executable(oscairn-helpers-environment-test engine/tests/helpers_environment.cpp)
target_link_libraries(oscairn-helpers-environment-test PRIVATE oscairn_engine)
add_test(NAME engine-helpers-environment COMMAND oscairn-helpers-environment-test)
set_tests_properties(engine-helpers-environment PROPERTIES TIMEOUT 300)
add_executable(oscairn-core-recovery-test engine/tests/core_recovery.cpp)
target_link_libraries(oscairn-core-recovery-test PRIVATE oscairn_engine)
add_test(NAME engine-core-recovery COMMAND oscairn-core-recovery-test)
# RFC 0046: voice importance across parts in every placement, the plugins modeled (no clock).
add_executable(oscairn-core-importance-test engine/tests/core_importance.cpp)
target_link_libraries(oscairn-core-importance-test PRIVATE oscairn_engine)
add_test(NAME engine-core-importance COMMAND oscairn-core-importance-test)
add_executable(oscairn-core-pool-test engine/tests/core_pool.cpp)
target_link_libraries(oscairn-core-pool-test PRIVATE oscairn_engine)
add_test(NAME engine-core-pool COMMAND oscairn-core-pool-test)
set(engine_core_tests_dir "${CMAKE_BINARY_DIR}/engine-core-cargo")
if(OSCAIRN_RUST_SANITIZER)
    set(engine_core_tests_dir "${CMAKE_BINARY_DIR}/control-cargo") # which has std and the crates built with it
endif()
add_test(NAME engine-core-cargo COMMAND ${CMAKE_COMMAND} -E env RUSTUP_TOOLCHAIN=${OSCAIRN_RUST_VERSION} ${rust_sanitizer_env}
    ${SAMPLEPACK_CARGO} test --release --locked --offline ${rust_sanitizer_build} ${rust_sanitizer_tests} --workspace --exclude oscairn-package --exclude oscairn-control --exclude oscairn-plugin-core --exclude oscairn-plugin-clap --exclude oscairn-hosts-common --exclude oscairn-render --exclude oscairn-engine-host --exclude oscairn-engine-timing --exclude oscairn-lv2-host --target-dir "${engine_core_tests_dir}" WORKING_DIRECTORY "${engine_core_crate}")
set_tests_properties(engine-core-cargo PROPERTIES TIMEOUT 300) # oscairn-lv2-host, which links lilv, has its own (lv2-host/tests)
if(OSCAIRN_RUST_SANITIZER)
    set_tests_properties(engine-core-cargo PROPERTIES TIMEOUT 1200 ENVIRONMENT "${rust_sanitizer_options}" FAIL_REGULAR_EXPRESSION "${rust_sanitizer_report}")
endif()
# The package reader (package/rust, RFC 0050), apart from the engine core: its tests are compiled with the build (fetching
# its crates), so that ctest only runs them, offline, and compiling its crates never competes with timing-sensitive tests.
if(NOT CMAKE_CROSSCOMPILING)
    set(package_cargo ${CMAKE_COMMAND} -E env RUSTUP_TOOLCHAIN=${OSCAIRN_RUST_VERSION} ${SAMPLEPACK_CARGO} test --release --locked -p oscairn-package ${package_sanitized}
        --target-dir "${CMAKE_BINARY_DIR}/package-cargo")
    add_custom_target(oscairn_package_tests ALL COMMAND ${package_cargo} ${core_cargo_source} --no-run WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}/package/rust"
        COMMENT "cargo build the package reader's tests" VERBATIM)
    add_test(NAME package-rust COMMAND ${package_cargo} --offline WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}/package/rust")
    set_tests_properties(package-rust PROPERTIES TIMEOUT 300)
endif()
# The per-block cost budgets (docs/developer-guide.md): work counted, not timed. The core's (run.rs, cost_budget: entries,
# slots, ranking, calls into the C++; counters compiled in cargo's test build only) and the worker round trips' engine side.
add_test(NAME engine-cost-budget-core COMMAND ${CMAKE_COMMAND} -E env RUSTUP_TOOLCHAIN=${OSCAIRN_RUST_VERSION}
    ${SAMPLEPACK_CARGO} test --release --locked --offline --lib --target-dir "${CMAKE_BINARY_DIR}/engine-core-cargo" cost_budget -- --nocapture
    WORKING_DIRECTORY "${engine_core_crate}")
set_tests_properties(engine-cost-budget-core PROPERTIES TIMEOUT 300)
add_library(oscairn-lifecycle-fixture MODULE engine/tests/lifecycle_fixture.cpp)
target_link_libraries(oscairn-lifecycle-fixture PRIVATE oscairn_clap_headers)
set_target_properties(oscairn-lifecycle-fixture PROPERTIES PREFIX "" SUFFIX ".clap")
add_executable(oscairn-sound-contexts-test engine/tests/sound_contexts.cpp)
target_link_libraries(oscairn-sound-contexts-test PRIVATE oscairn_engine)
target_include_directories(oscairn-sound-contexts-test PRIVATE clap-host/tests)
add_dependencies(oscairn-sound-contexts-test oscairn_basic_synth)
add_test(NAME sound-contexts COMMAND oscairn-sound-contexts-test $<TARGET_FILE:oscairn_basic_synth>)
set_tests_properties(sound-contexts PROPERTIES TIMEOUT 30)

add_executable(oscairn-assets-test engine/tests/assets.cpp)
target_link_libraries(oscairn-assets-test PRIVATE oscairn_plugin_host)
add_test(NAME assets COMMAND oscairn-assets-test)
add_executable(oscairn-samplepack-test engine/tests/samplepack.cpp)
target_link_libraries(oscairn-samplepack-test PRIVATE samplepack::samplepack)
add_test(NAME samplepack COMMAND oscairn-samplepack-test "${samplepack_SOURCE_DIR}/tests/data/colored-mono-b1024-l4-r44100")
# samplepack's command-line tool, for the tests to make sample packs from synthetic audio. It keeps its LTO in CI, as the
# library does (CMakeLists.txt): without it, it packs about nine times slower and control-install-memory runs out of time.
set(SAMPLEPACK_CLI "${CMAKE_BINARY_DIR}/samplepack-cargo/cli/release/samplepack")
add_custom_target(samplepack_cli ALL ${CMAKE_COMMAND} -E env --unset=CARGO_PROFILE_RELEASE_LTO --unset=CARGO_PROFILE_RELEASE_CODEGEN_UNITS
    "CARGO_TARGET_DIR=${CMAKE_BINARY_DIR}/samplepack-cargo/cli"
    ${SAMPLEPACK_CARGO} build --release --locked --offline -p samplepack-cli
    BYPRODUCTS "${SAMPLEPACK_CLI}" WORKING_DIRECTORY "${samplepack_SOURCE_DIR}" VERBATIM)
add_executable(oscairn-note-routing-test engine/tests/note_routing.cpp)
target_link_libraries(oscairn-note-routing-test PRIVATE oscairn_engine)
target_include_directories(oscairn-note-routing-test PRIVATE clap-host/tests)
add_test(NAME note-routing COMMAND oscairn-note-routing-test $<TARGET_FILE:oscairn_basic_synth> $<TARGET_FILE:oscairn-lifecycle-fixture> $<TARGET_FILE:kick-clap-fixture-normal>)
set_tests_properties(note-routing PROPERTIES TIMEOUT 30)
if(KICK_CLAP_SANITIZE OR CMAKE_CXX_FLAGS MATCHES "-fsanitize")
    set_tests_properties(note-routing PROPERTIES TIMEOUT 120) # its work is CPU, which a sanitizer multiplies (26 of 30 s under ThreadSanitizer on CI); the limit is for a hang
endif()
# The control library builds with MSVC too (RFC 0041 step 4); its tests that still need POSIX or the plugin worker are
# behind OSCAIRN_POSIX_HOST there.
add_subdirectory(control)

# The plugin worker's own tests, which run on Windows too (RFC 0041 step 7).
add_library(oscairn-audio-fixture MODULE engine/tests/audio_fixture.cpp)
target_link_libraries(oscairn-audio-fixture PRIVATE oscairn_clap_headers)
set_target_properties(oscairn-audio-fixture PROPERTIES PREFIX "" SUFFIX ".clap")
add_executable(oscairn-worker-host-test engine/tests/worker_host.cpp)
target_link_libraries(oscairn-worker-host-test PRIVATE oscairn_plugin_host)
add_executable(oscairn-item-choice-test engine/tests/item_choice.cpp)
target_include_directories(oscairn-item-choice-test PRIVATE clap-host/tests)
target_link_libraries(oscairn-item-choice-test PRIVATE oscairn_plugin_host)
add_test(NAME item-choice COMMAND oscairn-item-choice-test $<TARGET_FILE:oscairn-plugin-worker> $<TARGET_FILE:kick-clap-fixture-normal>)
set_tests_properties(item-choice PROPERTIES TIMEOUT 30)
add_executable(oscairn-widget-data-test engine/tests/widget_data.cpp)
target_include_directories(oscairn-widget-data-test PRIVATE clap-host/tests)
target_link_libraries(oscairn-widget-data-test PRIVATE oscairn_plugin_host)
add_test(NAME widget-data COMMAND oscairn-widget-data-test $<TARGET_FILE:oscairn-plugin-worker> $<TARGET_FILE:kick-clap-fixture-normal>)
set_tests_properties(widget-data PROPERTIES TIMEOUT 30)
# A worker writing huge sizes into the shared block: the engine keeps its own.
oscairn_rust_worker(oscairn-size-hostile-worker oscairn_size_hostile_worker_main)
add_test(NAME worker-host COMMAND oscairn-worker-host-test $<TARGET_FILE:oscairn-plugin-worker>
    $<TARGET_FILE:kick-clap-fixture-normal> $<TARGET_FILE:oscairn-audio-fixture> $<TARGET_FILE:oscairn_transpose>
    $<TARGET_FILE:oscairn_midi_delay> $<TARGET_FILE:oscairn-test-sequencer> $<TARGET_FILE:oscairn_basic_synth>
    $<TARGET_FILE:oscairn-size-hostile-worker>)
set_tests_properties(worker-host PROPERTIES TIMEOUT 60)
# RFC 0019: a plugin's window opens, edits and closes while audio plays, also over a restart of its worker (#126).
add_test(NAME worker-window-editing COMMAND oscairn-worker-host-test $<TARGET_FILE:oscairn-plugin-worker> $<TARGET_FILE:kick-clap-fixture-normal> editing)
set_tests_properties(worker-window-editing PROPERTIES TIMEOUT 60)
add_executable(oscairn-worker-reader-test engine/tests/worker_reader.cpp)
target_include_directories(oscairn-worker-reader-test PRIVATE plugin-host/src)
target_link_libraries(oscairn-worker-reader-test PRIVATE oscairn_plugin_host)
add_test(NAME worker-reader COMMAND oscairn-worker-reader-test)
add_executable(oscairn-worker-memory-env-test engine/tests/worker_memory_env.cpp)
target_link_libraries(oscairn-worker-memory-env-test PRIVATE oscairn_plugin_host)
add_test(NAME worker-memory-env COMMAND oscairn-worker-memory-env-test 512 512)
add_test(NAME worker-memory-env-not-a-number COMMAND oscairn-worker-memory-env-test abc 4096)
add_test(NAME worker-memory-env-negative COMMAND oscairn-worker-memory-env-test -5 4096)
add_executable(oscairn-worker-own-memory-test engine/tests/worker_own_memory.cpp)
target_link_libraries(oscairn-worker-own-memory-test PRIVATE oscairn_plugin_host)
add_test(NAME worker-own-memory COMMAND oscairn-worker-own-memory-test)
add_executable(oscairn-worker-failures-test engine/tests/worker_failures.cpp)
target_link_libraries(oscairn-worker-failures-test PRIVATE oscairn_engine)
add_test(NAME worker-failures COMMAND oscairn-worker-failures-test $<TARGET_FILE:oscairn-plugin-worker> $<TARGET_FILE:kick-clap-fixture-normal>
    $<TARGET_FILE:kick-clap-fixture-process_crash> $<TARGET_FILE:kick-clap-fixture-process_hang> $<TARGET_FILE:kick-clap-fixture-slow>
    $<TARGET_FILE:kick-clap-fixture-leak> ${worker_timing})
set_tests_properties(worker-failures PROPERTIES TIMEOUT 60 RUN_SERIAL TRUE)
if(NOT WIN32) # a Windows worker's output stays the engine's (engine/rust/src/worker_host/os_windows.rs)
    add_executable(oscairn-worker-logs-test engine/tests/worker_logs.cpp)
    target_link_libraries(oscairn-worker-logs-test PRIVATE oscairn_engine)
    add_test(NAME worker-logs COMMAND oscairn-worker-logs-test $<TARGET_FILE:oscairn-plugin-worker> $<TARGET_FILE:kick-clap-fixture-normal>
        $<TARGET_FILE:kick-clap-fixture-noisy> $<TARGET_FILE:kick-clap-fixture-slow> $<TARGET_FILE:kick-clap-fixture-process_crash> ${worker_timing})
    set_tests_properties(worker-logs PROPERTIES TIMEOUT 60 RUN_SERIAL TRUE)
endif()
# The logs' crate (log/rust, RFC 0038): the rings, the line, what is kept on the disk.
add_test(NAME log-rust COMMAND ${CMAKE_COMMAND} -E env RUSTUP_TOOLCHAIN=${OSCAIRN_RUST_VERSION} ${SAMPLEPACK_CARGO} test --offline
    --target-dir "${CMAKE_BINARY_DIR}/hardware-timeline-cargo" WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}/log/rust")
set_tests_properties(log-rust PROPERTIES TIMEOUT 300)
# RFC 0045: a worker that answered nothing for a while is serviced less often.
add_executable(oscairn-worker-service-test engine/tests/worker_service.cpp)
target_link_libraries(oscairn-worker-service-test PRIVATE oscairn_engine)
add_test(NAME worker-service COMMAND oscairn-worker-service-test $<TARGET_FILE:oscairn-plugin-worker> $<TARGET_FILE:kick-clap-fixture-normal>)
set_tests_properties(worker-service PROPERTIES TIMEOUT 60 RUN_SERIAL TRUE)
if(WIN32) # the tests' setenv and unsetenv (control/tests/win32/unistd.h, found for <unistd.h> and included first)
    foreach(target IN ITEMS oscairn-worker-host-test oscairn-worker-memory-env-test oscairn-worker-failures-test)
        target_include_directories(${target} BEFORE PRIVATE control/tests/win32)
        get_target_property(sources ${target} SOURCES)
        set_property(SOURCE ${sources} APPEND PROPERTY COMPILE_OPTIONS /FIunistd.h)
    endforeach()
endif()

# What follows still needs POSIX (RFC 0041): the tests that use the control library with the plugin worker or the
# fixtures below, the CLAP tools. OSCAIRN_POSIX_HOST off (the Windows CI job) stops here.
if(NOT OSCAIRN_POSIX_HOST)
    oscairn_worker_transcripts()
    return()
endif()


# The Rust CLAP host (clap-host/rust) against its deleted C++ reference's recorded vectors for this target
# (clap-host/tests/vectors, recorded from kick::clap::Host before its deletion; skipped where none is committed), through
# clap_host.h, with the test's fixtures. Its recording fixture shows a host everything it was given. The clap-host-vectors
# target records the Rust host's, for a deliberate change in behavior.
add_library(oscairn-recording-fixture MODULE engine/tests/recording_fixture.cpp)
target_link_libraries(oscairn-recording-fixture PRIVATE oscairn_clap_headers)
set_target_properties(oscairn-recording-fixture PROPERTIES PREFIX "" SUFFIX ".clap")
add_executable(oscairn-clap-host-rust-test engine/tests/clap_host_rust.cpp)
target_link_libraries(oscairn-clap-host-rust-test PRIVATE oscairn_engine)
add_dependencies(oscairn-clap-host-rust-test oscairn-recording-fixture oscairn-voice-fixture kick-clap-fixture-normal)
set(clap_host_vectors ${CMAKE_CURRENT_SOURCE_DIR}/clap-host/tests/vectors/${CMAKE_SYSTEM_NAME}-${CMAKE_SYSTEM_PROCESSOR}.vectors)
set(clap_host_fixtures $<TARGET_FILE:oscairn-recording-fixture> $<TARGET_FILE:kick-clap-fixture-normal> $<TARGET_FILE:oscairn-voice-fixture>)
execute_process(COMMAND git log -1 --format=%h -- clap-host/rust WORKING_DIRECTORY ${CMAKE_CURRENT_SOURCE_DIR}
    OUTPUT_VARIABLE clap_host_revision OUTPUT_STRIP_TRAILING_WHITESPACE ERROR_QUIET)
target_compile_definitions(oscairn-clap-host-rust-test PRIVATE OSCAIRN_VECTORS_TARGET="${CMAKE_SYSTEM_NAME}-${CMAKE_SYSTEM_PROCESSOR}"
    OSCAIRN_HOST_REVISION="$<IF:$<BOOL:${clap_host_revision}>,${clap_host_revision},unknown>")
add_test(NAME clap-host-rust-replay COMMAND oscairn-clap-host-rust-test --replay ${clap_host_vectors} ${clap_host_fixtures})
set_tests_properties(clap-host-rust-replay PROPERTIES TIMEOUT 60 SKIP_RETURN_CODE 77 ENVIRONMENT "OSCAIRN_FIXTURE_VOICE_BUDGET=1") # the voice fixture offering oscairn.voice-budget
# The voice fixture's draft-2 table with a null importance, taken as draft 1: loaded, no report. Vectors of its own.
string(REPLACE ".vectors" "-null-importance.vectors" clap_host_null_vectors ${clap_host_vectors})
add_test(NAME clap-host-rust-null-importance-replay COMMAND oscairn-clap-host-rust-test --replay ${clap_host_null_vectors} ${clap_host_fixtures})
set_tests_properties(clap-host-rust-null-importance-replay PROPERTIES TIMEOUT 60 SKIP_RETURN_CODE 77 ENVIRONMENT "OSCAIRN_FIXTURE_VOICE_BUDGET=1;OSCAIRN_FIXTURE_NULL_IMPORTANCE=1")
# The same two recordings, replayed in Rust (clap-host/rust/tests/vectors_replay.rs): the fixtures' paths, and it skips where no
# recording exists for this target.
add_test(NAME clap-host-vectors-rust COMMAND ${CMAKE_COMMAND} -E env RUSTUP_AUTO_INSTALL=0
    "OSCAIRN_TEST_RECORDING=$<TARGET_FILE:oscairn-recording-fixture>" "OSCAIRN_TEST_MEMORY=$<TARGET_FILE:kick-clap-fixture-normal>"
    "OSCAIRN_TEST_VOICES=$<TARGET_FILE:oscairn-voice-fixture>" ${SAMPLEPACK_CARGO} test --offline --release --test vectors_replay
    --target-dir "${CMAKE_CURRENT_BINARY_DIR}/clap-host-vectors-cargo" WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}/clap-host/rust")
set_tests_properties(clap-host-vectors-rust PROPERTIES TIMEOUT 300)
add_custom_target(clap-host-vectors COMMAND ${CMAKE_COMMAND} -E env OSCAIRN_FIXTURE_VOICE_BUDGET=1 $<TARGET_FILE:oscairn-clap-host-rust-test> --record ${clap_host_vectors} ${clap_host_fixtures}
    COMMAND ${CMAKE_COMMAND} -E env OSCAIRN_FIXTURE_VOICE_BUDGET=1 OSCAIRN_FIXTURE_NULL_IMPORTANCE=1 $<TARGET_FILE:oscairn-clap-host-rust-test> --record ${clap_host_null_vectors} ${clap_host_fixtures}
    DEPENDS oscairn-clap-host-rust-test VERBATIM)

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
# The engine core's flags, and the C compiler as the linker: the target's when cross-compiling, and with its sanitizer,
# whose runtime a program loading sanitized plugins must hold.
set(clap_tools_dir "${CMAKE_BINARY_DIR}/clap-tools-cargo")
set(clap_tools_flags "${engine_core_flags}${engine_core_us}-Clinker=${CMAKE_C_COMPILER}")
set(clap_tools_features)
set(clap_tools_test_options)
string(REGEX MATCH "-fsanitize=[a-z,]+" clap_tools_sanitizer "${CMAKE_CXX_FLAGS}")
if(clap_tools_sanitizer)
    string(APPEND clap_tools_flags "${engine_core_us}-Cdefault-linker-libraries=yes${engine_core_us}-Clink-arg=${clap_tools_sanitizer}") # rustc's -nodefaultlibs drops the runtime
    set(clap_tools_features --features sanitized)
    set(clap_tools_test_options -- --test-threads=1) # std is not instrumented: with tsan.supp, no false races from the test harness
endif()
set(clap_tools_cargo ${CMAKE_COMMAND} -E env ${engine_core_env} CARGO_ENCODED_RUSTFLAGS=${clap_tools_flags}
    KICK_BENCH_REVISION=${KICK_BENCH_REVISION} "KICK_BENCH_COMPILER=rustc ${OSCAIRN_RUST_VERSION}" ${SAMPLEPACK_CARGO})
set(clap_tools_options --release --locked --offline ${clap_tools_features} --target-dir "${clap_tools_dir}")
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
    ${clap_tools_cargo} test ${clap_tools_options} --target ${clap_tools_triple} ${clap_tools_test_options} WORKING_DIRECTORY "${PROJECT_SOURCE_DIR}/tools/clap-host/rust")
set_tests_properties(kick-clap-benchmark PROPERTIES ENVIRONMENT "TSAN_OPTIONS=suppressions=${PROJECT_SOURCE_DIR}/tools/clap-host/rust/tsan.supp" TIMEOUT 300) # as the other cargo tests: a tree whose build is elsewhere compiles it here
find_package(Python3 COMPONENTS Interpreter QUIET)
if(Python3_Interpreter_FOUND)
    add_test(NAME kick-clap-benchmark-cli COMMAND "${Python3_EXECUTABLE}" "${CMAKE_CURRENT_SOURCE_DIR}/../tools/clap-host/tests/BenchmarkCliTests.py"
        $<TARGET_FILE:kick-clap-bench> $<TARGET_FILE:kick-clap-fixture-normal>
        $<TARGET_FILE:kick-clap-fixture-process_crash> $<TARGET_FILE:kick-clap-fixture-process_hang>
        "${CMAKE_CURRENT_SOURCE_DIR}/../tools/clap-host/benchmark_matrix.py")
    set_tests_properties(kick-clap-benchmark-cli PROPERTIES TIMEOUT 30)
endif()

add_executable(oscairn-clap-presets-test engine/tests/clap_presets.cpp)
target_link_libraries(oscairn-clap-presets-test PRIVATE oscairn_engine)
add_test(NAME clap-presets COMMAND oscairn-clap-presets-test $<TARGET_FILE:kick-clap-fixture-normal>)

if(OSCAIRN_LV2)
    add_subdirectory(lv2-host/tests)
endif()

add_executable(oscairn-audio-routing-test engine/tests/audio_routing.cpp)
target_link_libraries(oscairn-audio-routing-test PRIVATE oscairn_control_json)
target_include_directories(oscairn-audio-routing-test PRIVATE clap-host/tests)
add_dependencies(oscairn-audio-routing-test oscairn-audio-fixture)
add_test(NAME audio-routing COMMAND oscairn-audio-routing-test $<TARGET_FILE:oscairn-audio-fixture>)
set_tests_properties(audio-routing PROPERTIES TIMEOUT 30)
if(OSCAIRN_LV2)
    add_dependencies(oscairn-audio-routing-test oscairn-lv2-fixture)
    add_test(NAME audio-routing-lv2 COMMAND oscairn-audio-routing-test $<TARGET_FILE:oscairn-audio-fixture> "${CMAKE_CURRENT_BINARY_DIR}/lv2-host/tests/test fixture.lv2")
    set_tests_properties(audio-routing-lv2 PROPERTIES TIMEOUT 30)
endif()

add_executable(oscairn-channel-map-test ../hosts/audio/channel_map_test.cpp)
target_link_libraries(oscairn-channel-map-test PRIVATE oscairn_engine)
target_include_directories(oscairn-channel-map-test PRIVATE clap-host/tests)
add_test(NAME audio-device-channel-map COMMAND oscairn-channel-map-test)

# The engine's raw MIDI parser (Linux without an ALSA sequencer), plain C++, tested everywhere.
add_executable(oscairn-midi-stream-test ../hosts/audio/midi_stream_test.cpp)
target_compile_options(oscairn-midi-stream-test PRIVATE -Wall -Wextra)
add_test(NAME engine-midi-stream COMMAND oscairn-midi-stream-test)

add_executable(oscairn-graph-lifecycle-test engine/tests/graph_lifecycle.cpp)
target_link_libraries(oscairn-graph-lifecycle-test PRIVATE oscairn_control)
target_include_directories(oscairn-graph-lifecycle-test PRIVATE clap-host/tests)
add_dependencies(oscairn-graph-lifecycle-test oscairn-lifecycle-fixture)
add_test(NAME graph-lifecycle COMMAND oscairn-graph-lifecycle-test $<TARGET_FILE:oscairn-lifecycle-fixture>)
set_tests_properties(graph-lifecycle PROPERTIES TIMEOUT 30)

add_executable(oscairn-sample-store-test engine/tests/sample_store.cpp)
target_link_libraries(oscairn-sample-store-test PRIVATE oscairn_plugin_host)
add_dependencies(oscairn-sample-store-test samplepack_cli)
add_test(NAME sample-store COMMAND oscairn-sample-store-test "${SAMPLEPACK_CLI}")
# The deterministic core of samples.cpp (engine/rust/src/samples.rs) against the C++ file, through
# tests/samples_oracle.cpp (built by the test with the samplepack include and library below): the same
# script through both, every line compared. The C++ stays in use; this proves the Rust equal.
add_test(NAME samples-rust COMMAND ${CMAKE_COMMAND} -E env RUSTUP_TOOLCHAIN=${OSCAIRN_RUST_VERSION}
    "OSCAIRN_SAMPLEPACK_INCLUDE=$<TARGET_PROPERTY:samplepack::samplepack,INTERFACE_INCLUDE_DIRECTORIES>"
    "OSCAIRN_SAMPLEPACK_LIB=$<TARGET_FILE:samplepack::samplepack>"
    ${SAMPLEPACK_CARGO} test --offline --lib --target-dir "${CMAKE_BINARY_DIR}/engine-core-cargo" samples::tests::differential -- --nocapture
    WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}/engine/rust")
set_tests_properties(samples-rust PROPERTIES TIMEOUT 300)
# A test instrument that resolves samples with oscairn.assets' resolve_sample and decodes them.
add_library(oscairn-sample-fixture MODULE engine/tests/sample_fixture.cpp)
target_link_libraries(oscairn-sample-fixture PRIVATE oscairn_clap_headers samplepack::samplepack)
set_target_properties(oscairn-sample-fixture PROPERTIES PREFIX "" SUFFIX ".clap")
add_library(oscairn-sample-fixture-v2 MODULE engine/tests/sample_fixture.cpp)
target_link_libraries(oscairn-sample-fixture-v2 PRIVATE oscairn_clap_headers samplepack::samplepack)
target_compile_definitions(oscairn-sample-fixture-v2 PRIVATE SAMPLE_FIXTURE_VERSION="2")
set_target_properties(oscairn-sample-fixture-v2 PROPERTIES PREFIX "" SUFFIX ".clap")
# Samples and waveforms installed, resolved, decoded and exported across devices, the plugin in the
# engine's process and in a worker.
add_executable(oscairn-sample-packs-test control/tests/sample_packs.cpp)
target_link_libraries(oscairn-sample-packs-test PRIVATE oscairn_control)
add_dependencies(oscairn-sample-packs-test samplepack_cli oscairn-sample-fixture)
foreach(placement IN ITEMS engine worker)
    add_test(NAME control-sample-packs-${placement} COMMAND oscairn-sample-packs-test $<TARGET_FILE:oscairn-sample-fixture> "${SAMPLEPACK_CLI}" "${CMAKE_CURRENT_SOURCE_DIR}/control/types/org.oscairn.sample-types")
    set_tests_properties(control-sample-packs-${placement} PROPERTIES TIMEOUT 120)
endforeach()
set_tests_properties(control-sample-packs-worker PROPERTIES ENVIRONMENT "OSCAIRN_PLUGIN_WORKER=$<TARGET_FILE:oscairn-plugin-worker>;OSCAIRN_PLUGIN_SCAN=$<TARGET_FILE:oscairn-plugin-scan>;OSCAIRN_WORKER_BUDGET_US=50000")
# oscairn-plugin-check on an instrument silent until it has content: --state and --asset.
add_executable(oscairn-plugin-check-content-test control/tests/plugin_check_content.cpp)
target_link_libraries(oscairn-plugin-check-content-test PRIVATE oscairn_control)
target_compile_definitions(oscairn-plugin-check-content-test PRIVATE OSCAIRN_SAMPLE_TYPES_DIR="${CMAKE_CURRENT_SOURCE_DIR}/control/types/org.oscairn.sample-types")
add_dependencies(oscairn-plugin-check-content-test samplepack_cli oscairn-sample-fixture oscairn-sample-fixture-v2 oscairn-plugin-check)
add_test(NAME control-plugin-check-content COMMAND oscairn-plugin-check-content-test "${OSCAIRN_PLUGIN_CHECK}" $<TARGET_FILE:oscairn-sample-fixture> "${SAMPLEPACK_CLI}" $<TARGET_FILE:oscairn-sample-fixture-v2>)
set_tests_properties(control-plugin-check-content PROPERTIES TIMEOUT 180)
# Several sampler parts on one pack: the Performance opens in workers and its estimate counts each copy and is not below what the workers hold.
add_library(oscairn-pack-holder MODULE control/tests/pack_holder.cpp)
target_link_libraries(oscairn-pack-holder PRIVATE oscairn_clap_headers)
set_target_properties(oscairn-pack-holder PROPERTIES PREFIX "" SUFFIX ".clap" CXX_VISIBILITY_PRESET hidden VISIBILITY_INLINES_HIDDEN ON)
add_executable(oscairn-multi-sampler-load-test control/tests/multi_sampler_load.cpp)
target_link_libraries(oscairn-multi-sampler-load-test PRIVATE oscairn_control)
add_dependencies(oscairn-multi-sampler-load-test samplepack_cli oscairn-pack-holder oscairn_basic_synth kick-clap-fixture-normal oscairn-plugin-worker)
add_test(NAME control-multi-sampler-load COMMAND oscairn-multi-sampler-load-test $<TARGET_FILE:oscairn-plugin-worker> $<TARGET_FILE:oscairn-pack-holder> $<TARGET_FILE:oscairn_basic_synth> $<TARGET_FILE:kick-clap-fixture-normal> "${SAMPLEPACK_CLI}")
set_tests_properties(control-multi-sampler-load PROPERTIES TIMEOUT 120)
# An archive of samples far larger than the bound installs in bounded memory, locked and resident.
add_executable(oscairn-install-memory-test control/tests/install_memory.cpp)
target_link_libraries(oscairn-install-memory-test PRIVATE oscairn_control)
add_dependencies(oscairn-install-memory-test samplepack_cli)
add_test(NAME control-install-memory COMMAND oscairn-install-memory-test "${SAMPLEPACK_CLI}" "${CMAKE_CURRENT_SOURCE_DIR}/control/types/org.oscairn.sample-types")
set_tests_properties(control-install-memory PROPERTIES TIMEOUT 120)
# The list of packages a release ships is well-formed, and ships the Sample's types package with the
# included Sampler.
add_executable(oscairn-preinstall-list-test control/tests/preinstalled_list.cpp)
add_test(NAME control-preinstalled-list COMMAND oscairn-preinstall-list-test "${CMAKE_CURRENT_SOURCE_DIR}/../tools/preinstalled.txt")

add_executable(oscairn-note-end-legato-test engine/tests/note_end_legato.cpp)
target_link_libraries(oscairn-note-end-legato-test PRIVATE oscairn_engine)
target_include_directories(oscairn-note-end-legato-test PRIVATE clap-host/tests)
add_test(NAME note-end-legato COMMAND oscairn-note-end-legato-test $<TARGET_FILE:kick-clap-fixture-normal>)
# A host resetting its plugin on its own ends its notes in the graph, which no NOTE_END says.
add_executable(oscairn-reset-notes-test engine/tests/reset_notes.cpp)
target_link_libraries(oscairn-reset-notes-test PRIVATE oscairn_engine)
target_include_directories(oscairn-reset-notes-test PRIVATE clap-host/tests)
add_dependencies(oscairn-reset-notes-test oscairn-plugin-worker)
add_test(NAME reset-notes COMMAND oscairn-reset-notes-test $<TARGET_FILE:oscairn-plugin-worker> $<TARGET_FILE:kick-clap-fixture-normal> $<TARGET_FILE:oscairn_basic_synth>)
set_tests_properties(reset-notes PROPERTIES TIMEOUT 60 ENVIRONMENT OSCAIRN_WORKER_BUDGET_US=50000)
# The engine side's counters compiled into copies of the plugin host and the engine for that test alone
# (OSCAIRN_COST_COUNTERS): the engine and the worker carry none.
foreach(lib oscairn_plugin_host oscairn_engine)
    get_target_property(sources ${lib} SOURCES)
    get_target_property(links ${lib} LINK_LIBRARIES)
    get_target_property(includes ${lib} INCLUDE_DIRECTORIES)
    list(TRANSFORM links REPLACE "^oscairn_plugin_host$" oscairn_plugin_host_counted)
    add_library(${lib}_counted STATIC ${sources})
    target_include_directories(${lib}_counted PUBLIC ${includes})
    target_link_libraries(${lib}_counted PUBLIC ${links})
    target_compile_definitions(${lib}_counted PRIVATE $<TARGET_PROPERTY:${lib},COMPILE_DEFINITIONS> OSCAIRN_COST_COUNTERS=1)
    target_compile_options(${lib}_counted PRIVATE $<TARGET_PROPERTY:${lib},COMPILE_OPTIONS>)
endforeach()
add_executable(oscairn-cost-budget-test engine/tests/cost_budget.cpp)
target_link_libraries(oscairn-cost-budget-test PRIVATE oscairn_engine_counted)
add_dependencies(oscairn-cost-budget-test oscairn-voice-fixture oscairn-plugin-worker)
add_test(NAME engine-cost-budget COMMAND oscairn-cost-budget-test $<TARGET_FILE:oscairn-plugin-worker> $<TARGET_FILE:oscairn-voice-fixture>)
set_tests_properties(engine-cost-budget PROPERTIES TIMEOUT 120)

add_executable(oscairn-write-failure-test engine/tests/write_failure.cpp)
target_link_libraries(oscairn-write-failure-test PRIVATE oscairn_engine)
add_test(NAME write-failure COMMAND oscairn-write-failure-test)

find_package(Python3 COMPONENTS Interpreter QUIET)
if(Python3_Interpreter_FOUND)
    add_test(NAME session-service-stop COMMAND "${Python3_EXECUTABLE}" "${PROJECT_SOURCE_DIR}/os/scripts/test_session_stop.py")
    add_test(NAME session-display-fallback COMMAND "${Python3_EXECUTABLE}" "${PROJECT_SOURCE_DIR}/os/scripts/test_session_display.py")
    add_test(NAME image-profile-consistency COMMAND "${Python3_EXECUTABLE}" "${PROJECT_SOURCE_DIR}/os/scripts/test_image_profile.py")
    add_test(NAME session-headless-engine-args COMMAND "${Python3_EXECUTABLE}" "${PROJECT_SOURCE_DIR}/os/scripts/test_engine_args.py")
    add_test(NAME release-plan COMMAND "${Python3_EXECUTABLE}" "${PROJECT_SOURCE_DIR}/tools/test_release_plan.py")
    add_test(NAME image-licenses COMMAND "${Python3_EXECUTABLE}" "${PROJECT_SOURCE_DIR}/os/scripts/test_licenses.py")
    # core/clap-ext is oscairn-clap at the commit upstream.json pins; skipped without the network.
    add_test(NAME clap-ext-upstream COMMAND "${Python3_EXECUTABLE}" "${PROJECT_SOURCE_DIR}/tools/check-clap-ext.py")
    set_tests_properties(clap-ext-upstream PROPERTIES SKIP_RETURN_CODE 77 TIMEOUT 300)
endif()

add_executable(oscairn-prepared-instances-test engine/tests/prepared_instances.cpp)
target_link_libraries(oscairn-prepared-instances-test PRIVATE oscairn_control_json)
target_include_directories(oscairn-prepared-instances-test PRIVATE clap-host/tests)
add_test(NAME prepared-instances COMMAND oscairn-prepared-instances-test $<TARGET_FILE:kick-clap-fixture-normal>)
set_tests_properties(prepared-instances PROPERTIES TIMEOUT 45)
if(OSCAIRN_LV2)
    add_test(NAME prepared-instances-lv2 COMMAND oscairn-prepared-instances-test $<TARGET_FILE:kick-clap-fixture-normal> "${CMAKE_CURRENT_BINARY_DIR}/lv2-host/tests/test fixture.lv2")
    set_tests_properties(prepared-instances-lv2 PROPERTIES TIMEOUT 45)
endif()

add_library(oscairn-audio-midi-fixture MODULE engine/tests/audio_to_midi_fixture.cpp)
target_link_libraries(oscairn-audio-midi-fixture PRIVATE oscairn_clap_headers)
set_target_properties(oscairn-audio-midi-fixture PROPERTIES PREFIX "" SUFFIX ".clap")
add_executable(oscairn-midi-effects-test engine/tests/midi_effects.cpp)
target_link_libraries(oscairn-midi-effects-test PRIVATE oscairn_engine)
target_include_directories(oscairn-midi-effects-test PRIVATE clap-host/tests)
add_test(NAME midi-effects COMMAND oscairn-midi-effects-test $<TARGET_FILE:oscairn_transpose> $<TARGET_FILE:oscairn_midi_delay> $<TARGET_FILE:oscairn_basic_synth> $<TARGET_FILE:oscairn-audio-midi-fixture>)
set_tests_properties(midi-effects PROPERTIES TIMEOUT 30)

add_executable(oscairn-plugin-selection-test engine/tests/plugin_selection.cpp)
target_link_libraries(oscairn-plugin-selection-test PRIVATE oscairn_control)
target_include_directories(oscairn-plugin-selection-test PRIVATE clap-host/tests)
add_test(NAME plugin-selection COMMAND oscairn-plugin-selection-test
    $<TARGET_FILE:oscairn_basic_synth> $<TARGET_FILE:oscairn-test-delay> $<TARGET_FILE:oscairn-test-sequencer>
    $<TARGET_FILE:oscairn-plugin-scan> $<TARGET_FILE:kick-clap-fixture-crash>)
set_tests_properties(plugin-selection PROPERTIES TIMEOUT 30)
if(OSCAIRN_LV2)
    add_test(NAME plugin-selection-lv2 COMMAND oscairn-plugin-selection-test
        $<TARGET_FILE:oscairn_basic_synth> $<TARGET_FILE:oscairn-test-delay> $<TARGET_FILE:oscairn-test-sequencer>
        $<TARGET_FILE:oscairn-plugin-scan> $<TARGET_FILE:kick-clap-fixture-crash>
        "${CMAKE_CURRENT_BINARY_DIR}/lv2-host/tests/test fixture.lv2")
    set_tests_properties(plugin-selection-lv2 PROPERTIES TIMEOUT 30)
endif()

add_executable(oscairn-effect-contexts-test engine/tests/effect_contexts.cpp)
target_link_libraries(oscairn-effect-contexts-test PRIVATE oscairn_control_json)
target_include_directories(oscairn-effect-contexts-test PRIVATE clap-host/tests)
add_test(NAME effect-contexts COMMAND oscairn-effect-contexts-test $<TARGET_FILE:oscairn-test-delay> $<TARGET_FILE:oscairn_basic_synth>)
set_tests_properties(effect-contexts PROPERTIES TIMEOUT 60)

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
        # Not in a sanitizer build, whose plugins an executable built without the sanitizer cannot load.
        if(NOT CMAKE_CXX_FLAGS MATCHES "-fsanitize")
            add_test(NAME handoff-bench-plugin COMMAND "${engine_bench_dir}/oscairn-handoff-bench" --check --plugin $<TARGET_FILE:oscairn_basic_synth> --id org.oscairn.basic-synth)
            # The session bench plays what it times: its blocks reach the workers and its notes are held to the end.
            add_test(NAME session-bench COMMAND "${engine_bench_dir}/oscairn-session-bench" $<TARGET_FILE:oscairn-plugin-worker> $<TARGET_FILE:oscairn-voice-fixture> 5 1)
            set_tests_properties(session-bench PROPERTIES TIMEOUT 60)
        endif()
    endif()
    # RFC 0046: the voice budget's cost per block with held notes, reporting or not (core/engine/rust/src/bench.rs).
    add_test(NAME engine-core-bench COMMAND ${engine_bench_cargo} run --release --locked --offline --bin core_bench
        --target-dir "${CMAKE_BINARY_DIR}/engine-core-cargo" -- --check
        WORKING_DIRECTORY "${engine_core_crate}")
    set_tests_properties(engine-core-bench PROPERTIES TIMEOUT 300)
endif()

# RFC 0034: parts rendered at the same time render exactly what they render one after another.
add_executable(oscairn-parallel-render-test engine/tests/parallel_render.cpp)
target_link_libraries(oscairn-parallel-render-test PRIVATE oscairn_engine)
target_include_directories(oscairn-parallel-render-test PRIVATE clap-host/tests)
add_test(NAME parallel-render COMMAND oscairn-parallel-render-test $<TARGET_FILE:oscairn_transpose> $<TARGET_FILE:oscairn_basic_synth> $<TARGET_FILE:oscairn-test-delay>)
set_tests_properties(parallel-render PROPERTIES TIMEOUT 60 ENVIRONMENT "OSCAIRN_AUDIO_HELPERS=3;OSCAIRN_HELPERS_WORTH_US=0") # every wave on the helpers

# Phase 4: a new sample rate activates every plugin again at it, in the engine and in workers.
add_executable(oscairn-sample-rate-test engine/tests/sample_rate.cpp)
target_link_libraries(oscairn-sample-rate-test PRIVATE oscairn_control ${CMAKE_DL_LIBS})
add_dependencies(oscairn-sample-rate-test oscairn-plugin-worker)
add_test(NAME sample-rate COMMAND oscairn-sample-rate-test $<TARGET_FILE:oscairn-plugin-worker> $<TARGET_FILE:oscairn_basic_synth> $<TARGET_FILE:kick-clap-fixture-normal>)
set_tests_properties(sample-rate PROPERTIES TIMEOUT 60)

# RFC 0032 step 1: SysEx between plugins, in the engine and in workers.
add_library(oscairn-sysex-fixture MODULE engine/tests/sysex_fixture.cpp)
target_link_libraries(oscairn-sysex-fixture PRIVATE oscairn_clap_headers)
set_target_properties(oscairn-sysex-fixture PROPERTIES PREFIX "" SUFFIX ".clap")
# A note effect sending what a careless arpeggiator can (core/control's hostile-notes test).
add_library(oscairn-hostile-notes-fixture MODULE engine/tests/hostile_notes_fixture.cpp)
target_link_libraries(oscairn-hostile-notes-fixture PRIVATE oscairn_clap_headers)
set_target_properties(oscairn-hostile-notes-fixture PROPERTIES PREFIX "" SUFFIX ".clap")
add_executable(oscairn-sysex-test engine/tests/sysex.cpp)
target_link_libraries(oscairn-sysex-test PRIVATE oscairn_engine)
target_include_directories(oscairn-sysex-test PRIVATE clap-host/tests)
add_dependencies(oscairn-sysex-test oscairn-sysex-fixture oscairn-plugin-worker)
add_test(NAME sysex COMMAND oscairn-sysex-test $<TARGET_FILE:oscairn-plugin-worker> $<TARGET_FILE:oscairn-sysex-fixture> $<TARGET_FILE:oscairn-test-delay> $<TARGET_FILE:kick-clap-fixture-normal>)
set_tests_properties(sysex PROPERTIES TIMEOUT 60 ENVIRONMENT OSCAIRN_WORKER_BUDGET_US=50000)
# A worker lying about its block, its file, its description and its replies: the engine contains each (hostile.rs).
oscairn_rust_worker(oscairn-protocol-hostile-worker oscairn_protocol_hostile_worker_main)
add_executable(oscairn-worker-hostile-test engine/tests/worker_hostile.cpp)
target_link_libraries(oscairn-worker-hostile-test PRIVATE oscairn_plugin_host)
add_dependencies(oscairn-worker-hostile-test oscairn-sysex-fixture oscairn-protocol-hostile-worker)
set(hostile_ways pools truncate channels parameters flood trickle drip deaf asset assetgrow)
if(NOT WIN32)
    list(APPEND hostile_ways assetfifo assetlink) # a FIFO and a symbolic link swapped in: POSIX
endif()
foreach(way ${hostile_ways})
    add_test(NAME worker-hostile-${way} COMMAND oscairn-worker-hostile-test $<TARGET_FILE:oscairn-protocol-hostile-worker> $<TARGET_FILE:oscairn-sysex-fixture> ${way})
    set_tests_properties(worker-hostile-${way} PROPERTIES TIMEOUT 60 ENVIRONMENT "OSCAIRN_WORKER_REPLY_SECONDS=1;OSCAIRN_WORKER_BUDGET_US=50000")
endforeach()
# A root engine's workers and scan helper as users of their own (#648). Skipped unless root: CI runs it again with sudo.
if(CMAKE_SYSTEM_NAME STREQUAL "Linux")
    add_executable(oscairn-worker-unprivileged-test engine/tests/worker_unprivileged.cpp)
    target_link_libraries(oscairn-worker-unprivileged-test PRIVATE oscairn_plugin_host)
    add_test(NAME worker-unprivileged COMMAND oscairn-worker-unprivileged-test $<TARGET_FILE:oscairn-plugin-worker>
        $<TARGET_FILE:oscairn-protocol-hostile-worker> $<TARGET_FILE:oscairn-plugin-scan> $<TARGET_FILE:kick-clap-fixture-normal>
        $<TARGET_FILE:oscairn-sysex-fixture> $<TARGET_FILE:kick-clap-fixture-hang>)
    set_tests_properties(worker-unprivileged PROPERTIES TIMEOUT 60 SKIP_RETURN_CODE 77 ENVIRONMENT OSCAIRN_WORKER_BUDGET_US=50000)
endif()

# RFC 0032 step 3 and RFC 0033 step 5: the free-running beat and the harmony, as a plugin sees them.
add_library(oscairn-follower-fixture MODULE engine/tests/follower_fixture.cpp)
target_link_libraries(oscairn-follower-fixture PRIVATE oscairn_clap_headers)
set_target_properties(oscairn-follower-fixture PROPERTIES PREFIX "" SUFFIX ".clap")
add_executable(oscairn-free-beat-test engine/tests/free_beat.cpp)
target_link_libraries(oscairn-free-beat-test PRIVATE oscairn_engine)
add_dependencies(oscairn-free-beat-test oscairn-follower-fixture oscairn-plugin-worker)
add_test(NAME free-beat COMMAND oscairn-free-beat-test $<TARGET_FILE:oscairn-plugin-worker> $<TARGET_FILE:oscairn-follower-fixture>)
set_tests_properties(free-beat PROPERTIES TIMEOUT 60 ENVIRONMENT OSCAIRN_WORKER_BUDGET_US=50000)
add_executable(oscairn-harmony-test engine/tests/harmony.cpp)
target_link_libraries(oscairn-harmony-test PRIVATE oscairn_engine)
add_dependencies(oscairn-harmony-test oscairn-follower-fixture oscairn-plugin-worker)
add_test(NAME harmony COMMAND oscairn-harmony-test $<TARGET_FILE:oscairn-plugin-worker> $<TARGET_FILE:oscairn-follower-fixture>)
set_tests_properties(harmony PROPERTIES TIMEOUT 60 ENVIRONMENT OSCAIRN_WORKER_BUDGET_US=50000)

# RFC 0018 step 3: the shared budget keeps a chart that passes it under it, offline, rendering
# one node after another, on the audio helpers and in workers. Each voice of the fixture costs 60 us a
# 128-frame block.
add_library(oscairn-voice-fixture MODULE engine/tests/voice_fixture.cpp)
target_link_libraries(oscairn-voice-fixture PRIVATE oscairn_clap_headers)
set_target_properties(oscairn-voice-fixture PROPERTIES PREFIX "" SUFFIX ".clap")
add_executable(oscairn-note-end-watchdog-test engine/tests/note_end_watchdog.cpp)
target_link_libraries(oscairn-note-end-watchdog-test PRIVATE oscairn_engine)
add_dependencies(oscairn-note-end-watchdog-test oscairn-voice-fixture)
add_test(NAME note-end-watchdog COMMAND oscairn-note-end-watchdog-test $<TARGET_FILE:oscairn-voice-fixture>)
set_tests_properties(note-end-watchdog PROPERTIES TIMEOUT 60)
add_executable(oscairn-voice-budget-test engine/tests/voice_budget.cpp)
target_link_libraries(oscairn-voice-budget-test PRIVATE oscairn_engine)
target_include_directories(oscairn-voice-budget-test PRIVATE clap-host/tests)
add_dependencies(oscairn-voice-budget-test oscairn-voice-fixture)
add_test(NAME voice-budget COMMAND oscairn-voice-budget-test $<TARGET_FILE:oscairn-voice-fixture>)
set_tests_properties(voice-budget PROPERTIES TIMEOUT 120 ENVIRONMENT "OSCAIRN_FIXTURE_VOICE_US=60;OSCAIRN_GRAPH_SERIAL=1")
add_test(NAME voice-budget-parallel COMMAND oscairn-voice-budget-test $<TARGET_FILE:oscairn-voice-fixture>)
set_tests_properties(voice-budget-parallel PROPERTIES TIMEOUT 120 ENVIRONMENT "OSCAIRN_FIXTURE_VOICE_US=60;OSCAIRN_AUDIO_HELPERS=3;OSCAIRN_HELPERS_WORTH_US=0")
add_executable(oscairn-load-guard-test engine/tests/load_guard.cpp)
target_link_libraries(oscairn-load-guard-test PRIVATE oscairn_engine)
add_dependencies(oscairn-load-guard-test oscairn-voice-fixture oscairn-plugin-worker)
# The output guard: a plugin's NaN, Inf or runaway block not heard, a loud one heard, in the engine and in a worker.
add_executable(oscairn-output-guard-test engine/tests/output_guard.cpp)
target_link_libraries(oscairn-output-guard-test PRIVATE oscairn_engine)
add_dependencies(oscairn-output-guard-test oscairn-voice-fixture oscairn-plugin-worker)
add_test(NAME output-guard COMMAND oscairn-output-guard-test $<TARGET_FILE:oscairn-voice-fixture> $<TARGET_FILE:oscairn-plugin-worker>)
set_tests_properties(output-guard PROPERTIES TIMEOUT 60 ENVIRONMENT "OSCAIRN_WORKER_BUDGET_US=50000")
add_test(NAME voice-budget-workers COMMAND oscairn-voice-budget-test $<TARGET_FILE:oscairn-voice-fixture>)
set_tests_properties(voice-budget-workers PROPERTIES TIMEOUT 120 ENVIRONMENT "OSCAIRN_FIXTURE_VOICE_US=60;OSCAIRN_PLUGIN_WORKER=$<TARGET_FILE:oscairn-plugin-worker>;OSCAIRN_WORKER_BUDGET_US=50000;OSCAIRN_PLUGIN_HOSTS=1") # one plugin host: the three parts one lane, as the budget's total takes them
# RFC 0018 step 4: oscairn.voice-budget, the Basic Synth's one pool across sounds and the
# fixture's layered elements (it sets its own environment).
add_executable(oscairn-shared-engine-test engine/tests/shared_engine.cpp)
target_link_libraries(oscairn-shared-engine-test PRIVATE oscairn_engine)
target_include_directories(oscairn-shared-engine-test PRIVATE clap-host/tests)
add_test(NAME shared-engine COMMAND oscairn-shared-engine-test $<TARGET_FILE:oscairn_basic_synth>)
set_tests_properties(shared-engine PROPERTIES TIMEOUT 60)
add_executable(oscairn-voice-extension-test engine/tests/voice_extension.cpp)
target_link_libraries(oscairn-voice-extension-test PRIVATE oscairn_engine)
target_include_directories(oscairn-voice-extension-test PRIVATE clap-host/tests)
add_dependencies(oscairn-voice-extension-test oscairn-voice-fixture)
add_test(NAME voice-extension COMMAND oscairn-voice-extension-test $<TARGET_FILE:oscairn_basic_synth> $<TARGET_FILE:oscairn-voice-fixture>)
set_tests_properties(voice-extension PROPERTIES TIMEOUT 120)
# RFC 0046: the importance report from the SDK helper, in process and through a worker.
add_executable(oscairn-voice-importance-test engine/tests/voice_importance.cpp)
target_link_libraries(oscairn-voice-importance-test PRIVATE oscairn_engine)
target_include_directories(oscairn-voice-importance-test PRIVATE clap-host/tests)
add_test(NAME voice-importance COMMAND oscairn-voice-importance-test $<TARGET_FILE:oscairn_basic_synth>)
add_test(NAME voice-importance-workers COMMAND oscairn-voice-importance-test $<TARGET_FILE:oscairn_basic_synth>)
set_tests_properties(voice-importance PROPERTIES TIMEOUT 60)
set_tests_properties(voice-importance-workers PROPERTIES TIMEOUT 60 ENVIRONMENT "OSCAIRN_PLUGIN_WORKER=$<TARGET_FILE:oscairn-plugin-worker>;OSCAIRN_WORKER_BUDGET_US=50000")
# RFC 0046's contract in the helper: lowered by n, an engine gives up the n it listed first, though the order moved since.
add_executable(oscairn-voice-listed-test engine/tests/voice_listed.cpp)
target_link_libraries(oscairn-voice-listed-test PRIVATE oscairn_engine)
add_test(NAME voice-importance-listed COMMAND oscairn-voice-listed-test)
# A draft-1 engine, and a draft-2 table with a null importance, keep their voice budget against the host.
add_executable(oscairn-voice-budget-draft1-test engine/tests/voice_budget_draft1.cpp)
target_link_libraries(oscairn-voice-budget-draft1-test PRIVATE oscairn_engine)
add_dependencies(oscairn-voice-budget-draft1-test oscairn-voice-fixture oscairn-plugin-worker)
add_test(NAME voice-budget-draft1 COMMAND oscairn-voice-budget-draft1-test $<TARGET_FILE:oscairn-voice-fixture>)
add_test(NAME voice-budget-draft1-workers COMMAND oscairn-voice-budget-draft1-test $<TARGET_FILE:oscairn-voice-fixture>)
set_tests_properties(voice-budget-draft1 PROPERTIES TIMEOUT 60)
set_tests_properties(voice-budget-draft1-workers PROPERTIES TIMEOUT 60 ENVIRONMENT "OSCAIRN_PLUGIN_WORKER=$<TARGET_FILE:oscairn-plugin-worker>;OSCAIRN_WORKER_BUDGET_US=50000")
# RFC 0046 step 5: the owner's scenario (a pedaled piano and an expensive lead) through real workers in every placement.
add_executable(oscairn-voice-scenario-test engine/tests/voice_scenario.cpp)
target_link_libraries(oscairn-voice-scenario-test PRIVATE oscairn_engine)
add_dependencies(oscairn-voice-scenario-test oscairn-voice-fixture oscairn-plugin-worker)
add_test(NAME voice-importance-scenario COMMAND oscairn-voice-scenario-test $<TARGET_FILE:oscairn-voice-fixture>)
set_tests_properties(voice-importance-scenario PROPERTIES TIMEOUT 300 RUN_SERIAL TRUE ENVIRONMENT "OSCAIRN_WORKER_BUDGET_US=1000;OSCAIRN_PLUGIN_WORKER=$<TARGET_FILE:oscairn-plugin-worker>")
# The worker is untrusted: one writing an out-of-range voice report is bounded by the engine.
oscairn_rust_worker(oscairn-hostile-worker oscairn_hostile_worker_main)
add_test(NAME voice-extension-hostile COMMAND oscairn-voice-extension-test $<TARGET_FILE:oscairn_basic_synth> $<TARGET_FILE:oscairn-voice-fixture> $<TARGET_FILE:oscairn-hostile-worker>)
set_tests_properties(voice-extension-hostile PROPERTIES TIMEOUT 60 ENVIRONMENT "OSCAIRN_WORKER_BUDGET_US=50000")

# RFC 0045's load guard in real time: notes give way before a worker's block is missed, with no budget and with the profiles' budget.
add_test(NAME load-guard COMMAND oscairn-load-guard-test $<TARGET_FILE:oscairn-voice-fixture> ${worker_timing})
set_tests_properties(load-guard PROPERTIES TIMEOUT 120 RUN_SERIAL TRUE ENVIRONMENT "OSCAIRN_FIXTURE_VOICE_US=100;OSCAIRN_WORKER_BUDGET_US=1000;OSCAIRN_PLUGIN_WORKER=$<TARGET_FILE:oscairn-plugin-worker>")
# RFC 0045's no-glitch guard: lost blocks, the chain after an instrument and the callback's slack.
add_executable(oscairn-guard-test engine/tests/guard.cpp)
target_link_libraries(oscairn-guard-test PRIVATE oscairn_engine)
add_dependencies(oscairn-guard-test oscairn-voice-fixture oscairn-plugin-worker)
foreach(case IN ITEMS losses chain asleep deadline burst limit-first starved pedalled)
    add_test(NAME guard-${case} COMMAND oscairn-guard-test $<TARGET_FILE:oscairn-voice-fixture> $<IF:$<BOOL:${worker_timing}>,--no-timing,--timing> ${case})
    set_tests_properties(guard-${case} PROPERTIES TIMEOUT 120 RUN_SERIAL TRUE ENVIRONMENT "OSCAIRN_PLUGIN_WORKER=$<TARGET_FILE:oscairn-plugin-worker>")
endforeach()
# RFC 0045's extra block: a listed plugin one block late, sample for sample, others on time.
add_executable(oscairn-worker-extra-block-test engine/tests/worker_extra_block.cpp)
target_link_libraries(oscairn-worker-extra-block-test PRIVATE oscairn_engine)
add_test(NAME worker-extra-block COMMAND oscairn-worker-extra-block-test $<TARGET_FILE:oscairn-plugin-worker> $<TARGET_FILE:kick-clap-fixture-normal>
    $<TARGET_FILE:kick-clap-fixture-note_crash> $<TARGET_FILE:oscairn_basic_synth> ${worker_timing})
set_tests_properties(worker-extra-block PROPERTIES TIMEOUT 60 RUN_SERIAL TRUE)
# RFC 0045's extra block in real time, in a graph of ST Final's shape: callbacks within the period, ordinary workers untouched, stereo intact, notes a block late.
add_executable(oscairn-extra-block-paced-test engine/tests/extra_block_paced.cpp)
target_link_libraries(oscairn-extra-block-paced-test PRIVATE oscairn_engine)
add_dependencies(oscairn-extra-block-paced-test oscairn-plugin-worker)
add_test(NAME extra-block-paced COMMAND oscairn-extra-block-paced-test $<TARGET_FILE:oscairn-plugin-worker> $<TARGET_FILE:kick-clap-fixture-normal> $<TARGET_FILE:oscairn_transpose> ${worker_timing})
set_tests_properties(extra-block-paced PROPERTIES TIMEOUT 120 RUN_SERIAL TRUE)
# RFC 0045's miss policy: a long block in a worker costs a faded dropout of that part, never its notes.
oscairn_rust_worker(oscairn-stalling-worker oscairn_stalling_worker_main)
add_executable(oscairn-worker-miss-test engine/tests/worker_miss.cpp)
target_link_libraries(oscairn-worker-miss-test PRIVATE oscairn_engine)
add_test(NAME worker-miss COMMAND oscairn-worker-miss-test $<TARGET_FILE:oscairn-plugin-worker> $<TARGET_FILE:oscairn-stalling-worker>
    $<TARGET_FILE:kick-clap-fixture-normal> $<TARGET_FILE:oscairn_basic_synth>)
set_tests_properties(worker-miss PROPERTIES TIMEOUT 60)
add_executable(oscairn-worker-sleep-test engine/tests/worker_sleep.cpp)
target_link_libraries(oscairn-worker-sleep-test PRIVATE oscairn_engine)
add_dependencies(oscairn-worker-sleep-test oscairn-follower-fixture oscairn-recording-fixture)
# oscairn-clap's sound-snapshots example, copied: sound contexts, ring-out, and SLEEP when idle.
add_library(oscairn-sound-snapshots-fixture MODULE engine/tests/sound_snapshots_fixture.cpp)
target_link_libraries(oscairn-sound-snapshots-fixture PRIVATE oscairn_clap_headers)
set_target_properties(oscairn-sound-snapshots-fixture PROPERTIES PREFIX "" SUFFIX ".clap")
add_test(NAME worker-sleep COMMAND oscairn-worker-sleep-test $<TARGET_FILE:oscairn-plugin-worker> $<TARGET_FILE:kick-clap-fixture-normal>
    $<TARGET_FILE:oscairn-sound-snapshots-fixture> $<TARGET_FILE:oscairn-follower-fixture> $<TARGET_FILE:oscairn-recording-fixture>)
set_tests_properties(worker-sleep PROPERTIES TIMEOUT 60) # unset: the default, all
add_test(NAME worker-sleep-disabled COMMAND oscairn-worker-sleep-test $<TARGET_FILE:oscairn-plugin-worker> $<TARGET_FILE:kick-clap-fixture-normal>
    $<TARGET_FILE:oscairn-sound-snapshots-fixture> $<TARGET_FILE:oscairn-follower-fixture> $<TARGET_FILE:oscairn-recording-fixture>)
set_tests_properties(worker-sleep-disabled PROPERTIES TIMEOUT 60 ENVIRONMENT "OSCAIRN_WORKER_REST=disabled")
add_test(NAME worker-sleep-off COMMAND oscairn-worker-sleep-test $<TARGET_FILE:oscairn-plugin-worker> $<TARGET_FILE:kick-clap-fixture-normal>
    $<TARGET_FILE:oscairn-sound-snapshots-fixture> $<TARGET_FILE:oscairn-follower-fixture> $<TARGET_FILE:oscairn-recording-fixture>)
set_tests_properties(worker-sleep-off PROPERTIES TIMEOUT 60 ENVIRONMENT "OSCAIRN_WORKER_REST=0")
# Resting changes no sample: one session run with every worker called, with all resting and with the default, compared.
add_executable(oscairn-worker-rest-diff-test engine/tests/worker_rest_diff.cpp)
target_link_libraries(oscairn-worker-rest-diff-test PRIVATE oscairn_engine)
add_dependencies(oscairn-worker-rest-diff-test oscairn-follower-fixture oscairn-sound-snapshots-fixture)
add_test(NAME worker-rest-diff COMMAND oscairn-worker-rest-diff-test $<TARGET_FILE:oscairn-plugin-worker> $<TARGET_FILE:kick-clap-fixture-normal>
    $<TARGET_FILE:oscairn-sound-snapshots-fixture> $<TARGET_FILE:oscairn-follower-fixture>)
set_tests_properties(worker-rest-diff PROPERTIES TIMEOUT 120)
# The cost of waking a rested chain of workers, in real time: the chain switched off while it rests and on with the note
# (a few cycles here; more by hand, and the modes by OSCAIRN_WORKER_REST).
add_executable(oscairn-worker-wake-test engine/tests/worker_wake.cpp)
target_link_libraries(oscairn-worker-wake-test PRIVATE oscairn_engine)
add_test(NAME worker-wake COMMAND oscairn-worker-wake-test $<TARGET_FILE:oscairn-plugin-worker> $<TARGET_FILE:kick-clap-fixture-normal> 10 260 128 5 off)
set_tests_properties(worker-wake PROPERTIES TIMEOUT 120)
add_executable(oscairn-peak-fmax-test engine/tests/peak_fmax.cpp)
add_test(NAME peak-fmax COMMAND oscairn-peak-fmax-test)
# RFC 0045's plugin hosts: placement by cost, the same sound as in the engine, a host killed while playing, a
# plugin crashing a shared host moved to a worker of its own, instances loaded and unloaded beside one playing.
# RFC 0045's plugin groups: every routing case grouped renders as ungrouped, under each rest mode.
add_executable(oscairn-plugin-groups-test engine/tests/plugin_groups.cpp)
target_link_libraries(oscairn-plugin-groups-test PRIVATE oscairn_engine)
foreach(rest IN ITEMS disabled all 0)
    set(groups_env "KICK_FIXTURE_EFFECT_SLEEP=1;OSCAIRN_WORKER_REST=${rest}")
    add_test(NAME plugin-groups-rest-${rest} COMMAND oscairn-plugin-groups-test $<TARGET_FILE:oscairn-plugin-worker> $<TARGET_FILE:kick-clap-fixture-normal> $<TARGET_FILE:oscairn_basic_synth>)
    set_tests_properties(plugin-groups-rest-${rest} PROPERTIES TIMEOUT 180 RUN_SERIAL TRUE ENVIRONMENT "${groups_env}")
endforeach()

# A sanitizer slows rendering several times over: a full 512-frame block of 128 Basic Synth voices
# in a worker passed 50 ms in a local ThreadSanitizer build.
set(worker_budget 50000)
if(CMAKE_CXX_FLAGS MATCHES "-fsanitize")
    set(worker_budget 500000)
endif()
# RFC 0045: the beat and the harmony go to the plugins that asked for them, in a worker.
add_executable(oscairn-worker-timing-events-test engine/tests/worker_timing_events.cpp)
target_link_libraries(oscairn-worker-timing-events-test PRIVATE oscairn_engine oscairn_clap_headers)
add_dependencies(oscairn-worker-timing-events-test oscairn-follower-fixture)
add_test(NAME worker-timing-events COMMAND oscairn-worker-timing-events-test $<TARGET_FILE:oscairn-plugin-worker> $<TARGET_FILE:kick-clap-fixture-normal> $<TARGET_FILE:oscairn-follower-fixture>)
set_tests_properties(worker-timing-events PROPERTIES TIMEOUT 60 ENVIRONMENT "OSCAIRN_WORKER_BUDGET_US=${worker_budget}") # it counts events, not time: a slow block is not a failure

add_executable(oscairn-plugin-hosts-test engine/tests/plugin_hosts.cpp)
target_link_libraries(oscairn-plugin-hosts-test PRIVATE oscairn_engine)
add_test(NAME plugin-hosts COMMAND oscairn-plugin-hosts-test $<TARGET_FILE:oscairn-plugin-worker> $<TARGET_FILE:kick-clap-fixture-normal>
    $<TARGET_FILE:kick-clap-fixture-note_crash> $<TARGET_FILE:kick-clap-fixture-slow> $<TARGET_FILE:kick-clap-fixture-leak> ${worker_timing})
set_tests_properties(plugin-hosts PROPERTIES TIMEOUT 120 RUN_SERIAL TRUE)
add_executable(oscairn-worker-recovery-test engine/tests/worker_recovery.cpp)
target_link_libraries(oscairn-worker-recovery-test PRIVATE oscairn_engine)
add_test(NAME worker-recovery COMMAND oscairn-worker-recovery-test $<TARGET_FILE:oscairn-plugin-worker>
    $<TARGET_FILE:kick-clap-fixture-note_crash> $<TARGET_FILE:kick-clap-fixture-process_crash>
    $<TARGET_FILE:oscairn_basic_synth> $<TARGET_FILE:oscairn-test-sampler> $<TARGET_FILE:oscairn-test-delay>)
set_tests_properties(worker-recovery PROPERTIES TIMEOUT 60 ENVIRONMENT OSCAIRN_WORKER_BUDGET_US=50000)

# The existing graph tests again, with every CLAP plugin in a worker: native sound and effect
# contexts, sound assets and tails across the boundary included (RFC 0010 step 5).
set(worker_tests
    "graph|oscairn-graph-test|$<TARGET_FILE:oscairn-test-sequencer>|$<TARGET_FILE:oscairn_basic_synth>|$<TARGET_FILE:oscairn-test-delay>|$<TARGET_FILE:kick-clap-fixture-normal>"
    "pressure|oscairn-pressure-test|$<TARGET_FILE:oscairn_basic_synth>"
    "sound-contexts|oscairn-sound-contexts-test|$<TARGET_FILE:oscairn_basic_synth>"
    "effect-contexts|oscairn-effect-contexts-test|$<TARGET_FILE:oscairn-test-delay>|$<TARGET_FILE:oscairn_basic_synth>"
    "clap-presets|oscairn-clap-presets-test|$<TARGET_FILE:kick-clap-fixture-normal>"
    "chain-mono|oscairn-chain-mono-test|$<TARGET_FILE:kick-clap-fixture-normal>"
    "param-target|oscairn-param-target-test|$<TARGET_FILE:oscairn-test-sequencer>|$<TARGET_FILE:kick-clap-fixture-normal>"
    "audio-routing|oscairn-audio-routing-test|$<TARGET_FILE:oscairn-audio-fixture>"
    "graph-lifecycle|oscairn-graph-lifecycle-test|$<TARGET_FILE:oscairn-lifecycle-fixture>"
    "note-routing|oscairn-note-routing-test|$<TARGET_FILE:oscairn_basic_synth>|$<TARGET_FILE:oscairn-lifecycle-fixture>|$<TARGET_FILE:kick-clap-fixture-normal>"
    "prepared-instances|oscairn-prepared-instances-test|$<TARGET_FILE:kick-clap-fixture-normal>"
    "midi-effects|oscairn-midi-effects-test|$<TARGET_FILE:oscairn_transpose>|$<TARGET_FILE:oscairn_midi_delay>|$<TARGET_FILE:oscairn_basic_synth>|$<TARGET_FILE:oscairn-audio-midi-fixture>"
    "parallel-render|oscairn-parallel-render-test|$<TARGET_FILE:oscairn_transpose>|$<TARGET_FILE:oscairn_basic_synth>|$<TARGET_FILE:oscairn-test-delay>"
    "voice-extension|oscairn-voice-extension-test|$<TARGET_FILE:oscairn_basic_synth>|$<TARGET_FILE:oscairn-voice-fixture>"
    "shared-engine|oscairn-shared-engine-test|$<TARGET_FILE:oscairn_basic_synth>")
foreach(entry IN LISTS worker_tests)
    string(REPLACE "|" ";" parts "${entry}")
    list(POP_FRONT parts name)
    add_test(NAME ${name}-workers COMMAND ${parts})
    # These check identical results, not timing; they render faster than real time on ordinary
    # threads, so each worker block may take up to worker_budget before it counts as missed.
    set_tests_properties(${name}-workers PROPERTIES TIMEOUT 120 ENVIRONMENT "OSCAIRN_PLUGIN_WORKER=$<TARGET_FILE:oscairn-plugin-worker>;OSCAIRN_PLUGIN_SCAN=$<TARGET_FILE:oscairn-plugin-scan>;OSCAIRN_WORKER_BUDGET_US=${worker_budget}")
    # RFC 0045: again with every plugin in three plugin hosts, several to a process.
    add_test(NAME ${name}-hosts COMMAND ${parts})
    set_tests_properties(${name}-hosts PROPERTIES TIMEOUT 120 ENVIRONMENT "OSCAIRN_PLUGIN_WORKER=$<TARGET_FILE:oscairn-plugin-worker>;OSCAIRN_PLUGIN_SCAN=$<TARGET_FILE:oscairn-plugin-scan>;OSCAIRN_WORKER_BUDGET_US=${worker_budget};OSCAIRN_PLUGIN_HOSTS=3")
endforeach()

oscairn_worker_transcripts()
