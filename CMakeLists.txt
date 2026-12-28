cmake_minimum_required(VERSION 3.28) # FetchContent_Declare EXCLUDE_FROM_ALL (plugins/), set_property(TEST ... DIRECTORY) below
project(oscairn VERSION 0.1.0 LANGUAGES C CXX)
# A release is named by this version and this label while there is one (docs/releasing.md):
# Oscairn-0.1.0-alpha.1-macos-arm64.dmg, tag v0.1.0-alpha.1. Empty for a final release.
set(OSCAIRN_PRERELEASE "alpha.1")
# The release, with its label: what the app, its apps, the CLAP host and the engine say they are
# (OSCAIRN_RELEASE in each). Info.plist keeps the numeric version, as macOS wants.
set(OSCAIRN_RELEASE ${PROJECT_VERSION})
if(OSCAIRN_PRERELEASE)
    string(APPEND OSCAIRN_RELEASE "-${OSCAIRN_PRERELEASE}")
endif()
# The commit a release is built from (tools/release-macos.sh sets it), for About; empty: a development build.
set(OSCAIRN_SOURCE_COMMIT "" CACHE STRING "The commit this build's source is, for a release; empty for a development build")

set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_CXX_EXTENSIONS OFF)
set(CMAKE_POSITION_INDEPENDENT_CODE ON)
set(CMAKE_EXPORT_COMPILE_COMMANDS ON)

# The desktop app's programs and the audio/MIDI engine. Off by default: they need platform device
# libraries.
option(OSCAIRN_STANDALONE "Build the desktop app's programs (the engine, with the Rust UI: OSCAIRN_UI)" OFF)
option(OSCAIRN_ENGINE "Build the separate audio/MIDI engine helper" OFF)
option(OSCAIRN_LV2 "Enable LV2 hosting (requires Lilv and LV2 development packages)" OFF)
# VST3 and, on macOS, AU through clap-wrapper (sdk/cmake/daw-formats.cmake): the DAW plugin's and the Rust SDK examples'.
option(OSCAIRN_DAW_FORMATS "Build the DAW plugin and the SDK's examples as VST3 and, on macOS, AU through clap-wrapper (downloads clap-wrapper and the SDKs)" OFF)
# Optional hardware is compiled out of products without it: on for an image whose profile has a
# panel of protocol roland-i2c-slave (the FANTOM-0), which the engine then reads; the reader is
# built for its test either way, but linked into nothing else.
option(OSCAIRN_ROLAND_FANTOM0 "Read a Roland FANTOM-0's panel and keys in the engine: the FANTOM-06, -07 and -08 (Linux)" OFF)
# On for an image whose profile has midi.usbDevice.
option(OSCAIRN_USB_GADGET "Take the sound a computer plays to this device over USB (#438), and send it this device's (#435)" OFF)
# Everything that still needs POSIX (RFC 0041): the control tests that use the plugin worker or POSIX processes, the CLAP
# tools, hosts/' POSIX tests, the Rust SDK's and devices/. Off, the build is what builds with MSVC so far, as the Windows CI
# job builds it (.github/workflows/ci.yml lists it). On by default; off only until RFC 0041 ports these.
option(OSCAIRN_POSIX_HOST "Build the parts not yet ported to Windows (RFC 0041): the CLAP tools, the POSIX tests and devices/" ON)
set(OSCAIRN_LV2_EXAMPLE_DIR "" CACHE PATH "Optional upstream LV2 example bundles for integration tests")
set(OSCAIRN_LV2_SOURCE_DIR "" CACHE PATH "Optional LV2 source checkout for unmodified eg-sampler Worker tests")

enable_testing()

include(FetchContent)

# Oscairn Sample Packs and waveforms (github.com/oscairn/samplepack, MIT): the one reader of .osp
# and .owf files for the host and the Sampler, in Rust behind a C interface, at a pinned commit.
# Its CMake module builds the static library with cargo, offline, at the Rust release its
# rust-toolchain.toml pins; a local checkout can stand in with FETCHCONTENT_SOURCE_DIR_SAMPLEPACK.
set(OSCAIRN_SAMPLEPACK_COMMIT c87aa70d2aec4445e70140172e7dfad038ae31d0)
set(OSCAIRN_RUST_VERSION 1.95.0)
FetchContent_Declare(samplepack GIT_REPOSITORY https://github.com/oscairn/samplepack.git GIT_TAG ${OSCAIRN_SAMPLEPACK_COMMIT})
FetchContent_MakeAvailable(samplepack)
find_program(SAMPLEPACK_CARGO cargo HINTS "$ENV{CARGO_HOME}/bin" "$ENV{HOME}/.cargo/bin")
set(rust_help "install rustup (https://rustup.rs) and run: rustup toolchain install ${OSCAIRN_RUST_VERSION} --profile minimal --component clippy,rustfmt --target aarch64-unknown-linux-gnu (or pass -DSAMPLEPACK_CARGO=<cargo ${OSCAIRN_RUST_VERSION}>)")
if(NOT SAMPLEPACK_CARGO)
    message(FATAL_ERROR "Oscairn needs Rust ${OSCAIRN_RUST_VERSION} (cargo) to build samplepack: ${rust_help}")
endif()
# In samplepack's folder, so rustup takes its pinned release; never installing one at configure time.
execute_process(COMMAND ${CMAKE_COMMAND} -E env RUSTUP_AUTO_INSTALL=0 ${SAMPLEPACK_CARGO} --version
    WORKING_DIRECTORY "${samplepack_SOURCE_DIR}" RESULT_VARIABLE rust_result OUTPUT_VARIABLE rust_found ERROR_VARIABLE rust_error OUTPUT_STRIP_TRAILING_WHITESPACE)
if(NOT rust_result EQUAL 0 OR NOT rust_found MATCHES "^cargo ${OSCAIRN_RUST_VERSION}[ ]")
    message(FATAL_ERROR "Oscairn needs Rust ${OSCAIRN_RUST_VERSION} to build samplepack; ${SAMPLEPACK_CARGO} gives \"${rust_found}${rust_error}\": ${rust_help}")
endif()
list(APPEND CMAKE_MODULE_PATH "${samplepack_SOURCE_DIR}/cmake")
# CI turns LTO off for cargo's release builds (.github/workflows/ci.yml), but not for this library: without LTO its panic
# handler (rust_begin_unwind) stays visible and collides with the engine core's at the link. The variable shadows the cache's
# for the module's one cargo command only.
set(SAMPLEPACK_CARGO ${CMAKE_COMMAND} -E env --unset=CARGO_PROFILE_RELEASE_LTO --unset=CARGO_PROFILE_RELEASE_CODEGEN_UNITS ${SAMPLEPACK_CARGO})
include(SamplePack) # samplepack::samplepack
unset(SAMPLEPACK_CARGO)
if(NOT MSVC) # MSVC has no weak symbols, and a windows-msvc Rust library unwinds through its own handlers, not this one
    set_property(TARGET samplepack::samplepack APPEND PROPERTY INTERFACE_SOURCES "${CMAKE_CURRENT_SOURCE_DIR}/core/plugin-host/src/rust_eh_personality.c")
endif()

# The UI in Rust (docs/rust-ui.md), the desktop app and the device's screens. Off by default:
# cargo downloads its crates (Slint) on the first build.
option(OSCAIRN_UI "Build the Rust UI, oscairn-ui (downloads its crates)" OFF)
# Widgets compiled at run time (RFC 0051, the cargo feature widgets), and the widget check oscairn-plugin-check runs: on
# in the desktop builds and the device's (os/buildroot/package/oscairn); off, every widget draws its fallback.
option(OSCAIRN_UI_WIDGETS "Build the Rust UI with run-time widgets (slint-interpreter)" ON)
option(OSCAIRN_UI_GPU "Build a device's Rust UI with OpenGL ES through Mesa (#911), for a profile with screens[].gpu" OFF)
option(OSCAIRN_UI_PROBE "Measurement builds only, never a product: the Rust UI's widget-probe feature (ui/src/widgets.rs `probe`)" OFF)
add_subdirectory(core)
if(OSCAIRN_POSIX_HOST)
    add_subdirectory(devices/roland-fantom0)
endif()
add_subdirectory(plugins)
add_subdirectory(sdk/juce) # the JUCE adapter's tests, without JUCE
if(OSCAIRN_POSIX_HOST OR OSCAIRN_ENGINE OR OSCAIRN_STANDALONE) # the engine and the desktop app build on Windows (RFC 0041 step 6)
    add_subdirectory(hosts)
endif()
if(OSCAIRN_POSIX_HOST AND NOT CMAKE_CROSSCOMPILING)
    add_subdirectory(sdk/rust) # the Rust plugin SDK's tests and examples, for this computer (its check needs core/control)
endif()
if(NOT CMAKE_CROSSCOMPILING)
    add_subdirectory(sdk/cpp) # the C++ plugin SDK's tests and example, for this computer, on every desktop platform
endif()
# The UI in Rust (the options above, before core/, whose plugin check uses its widget checker).
if(OSCAIRN_UI)
    add_subdirectory(ui)
    if(TARGET oscairn_standalone)
        add_dependencies(oscairn_standalone oscairn_ui) # the app carries it (hosts/standalone/CMakeLists.txt)
    endif()
endif()

# Every test runs with a home, a data folder and a settings folder of its own under the build tree, so no
# test reads or writes the real ones (~/Library/Application Support/Oscairn): HOME (and so "~" and
# the engine's fallback) is one shared empty folder, build/test-home. The test-home-clear fixture empties
# it and build/test-data before the first test; test-home-empty runs after the last and fails when
# anything appeared in build/test-home. A test that names its own OSCAIRN_* folder keeps it.
set(oscairn_test_home "${CMAKE_BINARY_DIR}/test-home")
set(oscairn_test_data "${CMAKE_BINARY_DIR}/test-data")
# Rust's tools keep their toolchains and crate registry under HOME: point them at the real ones, resolved
# here (configure runs with the real HOME), offline and never installing a toolchain, so a test that
# runs cargo finds them and writes nothing into the fake home. Windows has no HOME: rustup's home is the user's profile there.
set(oscairn_user_home "$ENV{HOME}")
if(WIN32 AND oscairn_user_home STREQUAL "")
    file(TO_CMAKE_PATH "$ENV{USERPROFILE}" oscairn_user_home)
endif()
if(DEFINED ENV{CARGO_HOME} AND NOT "$ENV{CARGO_HOME}" STREQUAL "")
    set(oscairn_cargo_home "$ENV{CARGO_HOME}")
else()
    set(oscairn_cargo_home "${oscairn_user_home}/.cargo")
endif()
if(DEFINED ENV{RUSTUP_HOME} AND NOT "$ENV{RUSTUP_HOME}" STREQUAL "")
    set(oscairn_rustup_home "$ENV{RUSTUP_HOME}")
else()
    set(oscairn_rustup_home "${oscairn_user_home}/.rustup")
endif()
function(oscairn_isolate_tests dir)
    get_property(tests DIRECTORY "${dir}" PROPERTY TESTS)
    foreach(test IN LISTS tests)
        if(test MATCHES "^test-home-")
            continue()
        endif()
        get_property(environment TEST "${test}" DIRECTORY "${dir}" PROPERTY ENVIRONMENT)
        set(isolated "HOME=${oscairn_test_home}" "CARGO_HOME=${oscairn_cargo_home}" "RUSTUP_HOME=${oscairn_rustup_home}" "RUSTUP_AUTO_INSTALL=0" "CARGO_NET_OFFLINE=true")
        foreach(name IN ITEMS DATA CONFIG)
            if(NOT environment MATCHES "OSCAIRN_${name}_HOME=")
                string(TOLOWER "${name}" folder)
                list(APPEND isolated "OSCAIRN_${name}_HOME=${oscairn_test_data}/${test}/${folder}")
            endif()
        endforeach()
        set_property(TEST "${test}" DIRECTORY "${dir}" APPEND PROPERTY ENVIRONMENT ${isolated})
        set_property(TEST "${test}" DIRECTORY "${dir}" APPEND PROPERTY FIXTURES_REQUIRED test-home)
    endforeach()
    get_property(subdirectories DIRECTORY "${dir}" PROPERTY SUBDIRECTORIES)
    foreach(subdirectory IN LISTS subdirectories)
        oscairn_isolate_tests("${subdirectory}")
    endforeach()
endfunction()
add_test(NAME test-home-clear COMMAND ${CMAKE_COMMAND} -E rm -rf "${oscairn_test_home}" "${oscairn_test_data}")
add_test(NAME test-home-made COMMAND ${CMAKE_COMMAND} -E make_directory "${oscairn_test_home}")
set_tests_properties(test-home-clear PROPERTIES FIXTURES_SETUP test-home-cleared)
set_tests_properties(test-home-made PROPERTIES FIXTURES_REQUIRED test-home-cleared FIXTURES_SETUP test-home)
add_test(NAME test-home-empty COMMAND ${CMAKE_COMMAND} -DFOLDER=${oscairn_test_home} -P ${CMAKE_SOURCE_DIR}/tools/test-home-empty.cmake)
set_tests_properties(test-home-empty PROPERTIES FIXTURES_CLEANUP test-home)
oscairn_isolate_tests("${CMAKE_SOURCE_DIR}")
