# RFC 0041 step 4: the control library, its JSON layer and the control socket build with MSVC too, with the tests below
# that need no plugin worker and nothing else still POSIX's; those that do stay behind OSCAIRN_POSIX_HOST.
set(oscairn_warnings "$<IF:$<CXX_COMPILER_ID:MSVC>,/W4,-Wall;-Wextra>")
add_library(oscairn_control STATIC src/session.cpp src/performance.cpp src/parts.cpp src/pads.cpp src/physical_controls.cpp src/controller_mapping.cpp src/controller_input.cpp src/control_surface.cpp src/undo.cpp src/item_choice.cpp src/library.cpp src/item_types.cpp src/setlist.cpp src/package.cpp src/package4.cpp src/libraries.cpp src/repository.cpp src/packages.cpp src/preinstall.cpp src/budget.cpp src/audition.cpp src/versions.cpp src/signing.cpp src/trust.cpp src/layout.cpp third_party/miniz/miniz.c third_party/monocypher/monocypher.c third_party/monocypher/monocypher-ed25519.c third_party/sqlite/sqlite3.c)
set_source_files_properties(third_party/miniz/miniz.c third_party/monocypher/monocypher.c third_party/monocypher/monocypher-ed25519.c third_party/sqlite/sqlite3.c PROPERTIES COMPILE_OPTIONS "-w") # vendored, unmodified
# The library's index (RFC 0023 step 5): no extensions loaded, double-quoted strings refused.
set_source_files_properties(third_party/sqlite/sqlite3.c PROPERTIES COMPILE_DEFINITIONS "SQLITE_OMIT_LOAD_EXTENSION;SQLITE_DQS=0")
# A scene glide's blend (parts.cpp blendScenes) is not fused into multiply-adds, so it is the same on every platform and the
# Rust Session, which never fuses unless it says mul_add, matches it bit for bit (RFC 0049 step 4).
set_source_files_properties(src/parts.cpp PROPERTIES COMPILE_OPTIONS $<$<NOT:$<CXX_COMPILER_ID:MSVC>>:-ffp-contract=off>)
target_include_directories(oscairn_control SYSTEM PRIVATE third_party)
target_include_directories(oscairn_control PUBLIC include)
target_compile_definitions(oscairn_control PRIVATE OSCAIRN_VERSION="${PROJECT_VERSION}") # what a package's requires.oscairn is checked against (RFC 0031)
# The release, with its pre-release label (the top-level CMakeLists.txt): what preinstalled.json records the packages that come with it under (RFC 0031).
target_compile_definitions(oscairn_control PRIVATE OSCAIRN_RELEASE="${OSCAIRN_RELEASE}")
# RFC 0043: the worker a version move opens plugins in when the placement policy names none and none is beside the program.
target_compile_definitions(oscairn_control PRIVATE OSCAIRN_VERSIONS_WORKER="$<$<TARGET_EXISTS:oscairn-plugin-worker>:$<TARGET_FILE:oscairn-plugin-worker>>")
target_link_libraries(oscairn_control PUBLIC oscairn_engine PRIVATE $<$<PLATFORM_ID:Linux>:m>)
if(WIN32) # a signing key's DACL (local_transport's), its randomness (bcrypt)
    target_link_libraries(oscairn_control PRIVATE oscairn_local_transport bcrypt)
endif()
target_compile_options(oscairn_control PRIVATE "${oscairn_warnings}")

# JSON stays off the render path and out of the typed Control interface.
add_library(oscairn_control_json STATIC src/json_rpc.cpp)
target_include_directories(oscairn_control_json SYSTEM PRIVATE third_party)
target_link_libraries(oscairn_control_json PUBLIC oscairn_control oscairn_hardware)
target_compile_options(oscairn_control_json PRIVATE "${oscairn_warnings}")

add_library(oscairn_control_socket STATIC src/local_socket.cpp src/remote_control.cpp)
target_include_directories(oscairn_control_socket SYSTEM PRIVATE third_party)
target_link_libraries(oscairn_control_socket PUBLIC oscairn_control_json PRIVATE oscairn_local_transport)
target_compile_options(oscairn_control_socket PRIVATE "${oscairn_warnings}")

add_executable(oscairn-package-test tests/package.cpp)
target_include_directories(oscairn-package-test SYSTEM PRIVATE third_party)
target_link_libraries(oscairn-package-test PRIVATE oscairn_control)
add_test(NAME control-package COMMAND oscairn-package-test)

add_executable(oscairn-item-types-test tests/item_types.cpp)
target_link_libraries(oscairn-item-types-test PRIVATE oscairn_control)
target_compile_options(oscairn-item-types-test PRIVATE "${oscairn_warnings}")
add_test(NAME control-item-types COMMAND oscairn-item-types-test)

add_executable(oscairn-setlists-test tests/setlists.cpp)
target_link_libraries(oscairn-setlists-test PRIVATE oscairn_control)
target_compile_options(oscairn-setlists-test PRIVATE "${oscairn_warnings}")
add_test(NAME control-setlists COMMAND oscairn-setlists-test $<TARGET_FILE:kick-clap-fixture-normal>)
set_tests_properties(control-setlists PROPERTIES TIMEOUT 60)

# RFC 0049 step 2: the file readers' recorded vectors, which the Rust port replays (rust/tests/files_vectors.rs).
add_executable(oscairn-files-vectors-test tests/files_vectors.cpp)
target_include_directories(oscairn-files-vectors-test SYSTEM PRIVATE third_party)
target_link_libraries(oscairn-files-vectors-test PRIVATE oscairn_control oscairn_local_transport) # writePrivateFile, on Windows
target_compile_options(oscairn-files-vectors-test PRIVATE "${oscairn_warnings}")
add_test(NAME control-files-vectors COMMAND oscairn-files-vectors-test "${CMAKE_CURRENT_SOURCE_DIR}/tests/vectors")

add_executable(oscairn-installed-types-test tests/installed_types.cpp)
target_link_libraries(oscairn-installed-types-test PRIVATE oscairn_control)
target_compile_options(oscairn-installed-types-test PRIVATE "${oscairn_warnings}")
add_test(NAME control-installed-types COMMAND oscairn-installed-types-test)
# RFC 0052 slice 2: oscairn.assets draft 5's list, in the engine and in a worker, against assets.items.
add_executable(oscairn-asset-items-plugin-test tests/asset_items_plugin.cpp)
target_link_libraries(oscairn-asset-items-plugin-test PRIVATE oscairn_control)
target_compile_options(oscairn-asset-items-plugin-test PRIVATE "${oscairn_warnings}")
add_test(NAME control-asset-items-plugin COMMAND oscairn-asset-items-plugin-test $<TARGET_FILE:kick-clap-fixture-normal> $<TARGET_FILE:oscairn-plugin-worker>
    "${CMAKE_CURRENT_SOURCE_DIR}/tests/fixtures/one.olib" "${CMAKE_CURRENT_SOURCE_DIR}/tests/fixtures/two.olib" "${CMAKE_CURRENT_SOURCE_DIR}/tests/fixtures/many.olib")
set_tests_properties(control-asset-items-plugin PROPERTIES TIMEOUT 120)

# Extractors run in a process of their own (RFC 0023 step 4).
add_executable(oscairn-extract-fixture tests/extract_fixture.cpp)
add_executable(oscairn-extractors-test tests/extractors.cpp)
target_link_libraries(oscairn-extractors-test PRIVATE oscairn_control)
target_compile_options(oscairn-extractors-test PRIVATE "${oscairn_warnings}")
add_test(NAME control-extractors COMMAND oscairn-extractors-test $<TARGET_FILE:oscairn-extract-fixture> $<TARGET_FILE:oscairn-plugin-scan>)
set_tests_properties(control-extractors PROPERTIES TIMEOUT 120)

if(OSCAIRN_POSIX_HOST) # RFC 0041: getrusage and file modes
# RFC 0023 step 5's gate: 50,000 items in place.
add_executable(oscairn-library-scale-test tests/library_scale.cpp)
target_link_libraries(oscairn-library-scale-test PRIVATE oscairn_control)
target_compile_options(oscairn-library-scale-test PRIVATE "${oscairn_warnings}")
# A sanitizer slows 50,000 items past the timeout and the 50 ms check means nothing there: fewer items, no timing.
if(CMAKE_CXX_FLAGS MATCHES "-fsanitize")
    set(library_scale_args --sanitized)
endif()
# A Debug build is several times slower on the 50,000 items: the full-size run with its timing gate is for
# optimized configurations (see docs/developer-guide.md); Debug gets the same 5,000-item --small run.
add_test(NAME control-library-scale COMMAND oscairn-library-scale-test ${library_scale_args} $<$<CONFIG:Debug>:--small>)
set_tests_properties(control-library-scale PROPERTIES TIMEOUT 300)
endif()

add_executable(oscairn-signing-test tests/signing.cpp)
target_link_libraries(oscairn-signing-test PRIVATE oscairn_control oscairn_local_transport) # the transport's private files, on Windows
add_test(NAME control-signing COMMAND oscairn-signing-test)

add_executable(oscairn-session-test tests/session.cpp)
target_include_directories(oscairn-session-test PRIVATE ../clap-host/tests)
target_link_libraries(oscairn-session-test PRIVATE oscairn_control)
target_compile_options(oscairn-session-test PRIVATE "${oscairn_warnings}")
add_test(NAME control-session COMMAND oscairn-session-test
    $<TARGET_FILE:oscairn-test-sequencer> $<TARGET_FILE:oscairn_basic_synth> $<TARGET_FILE:oscairn-test-delay>)
set_tests_properties(control-session PROPERTIES TIMEOUT 30)

# Issue #471: a scene's optional tempo, a tempo ramp request, and keep-tempo across a switch.
add_executable(oscairn-tempo-control-test tests/tempo_control.cpp)
target_include_directories(oscairn-tempo-control-test PRIVATE ../clap-host/tests ../plugin-host/src)
target_link_libraries(oscairn-tempo-control-test PRIVATE oscairn_control oscairn_control_json)
target_compile_options(oscairn-tempo-control-test PRIVATE "${oscairn_warnings}")
add_test(NAME control-tempo COMMAND oscairn-tempo-control-test)
set_tests_properties(control-tempo PROPERTIES TIMEOUT 60)

# RFC 0045's timing report: one stalled block in a worker, and each part of it apart.
if(CMAKE_SYSTEM_NAME STREQUAL "Linux")
    add_executable(oscairn-tick-signal-test tests/tick_signal.cpp)
    target_include_directories(oscairn-tick-signal-test PRIVATE ../plugin-host/include) # headers only
    target_link_libraries(oscairn-tick-signal-test PRIVATE kick_clap_host) # the include folders plugin_host.h needs
    add_test(NAME control-tick-signal COMMAND oscairn-tick-signal-test)
    set_tests_properties(control-tick-signal PROPERTIES TIMEOUT 30)
endif()
if(OSCAIRN_POSIX_HOST) # RFC 0041: mlock and /proc (Windows: VirtualLock, step 8)
add_executable(oscairn-memory-lock-test tests/memory_lock.cpp)
target_link_libraries(oscairn-memory-lock-test PRIVATE oscairn_control)
add_test(NAME control-memory-lock COMMAND oscairn-memory-lock-test $<TARGET_FILE:oscairn-plugin-worker> $<TARGET_FILE:kick-clap-fixture-normal> $<TARGET_FILE:oscairn_basic_synth>)
set_tests_properties(control-memory-lock PROPERTIES TIMEOUT 60)
endif()
add_executable(oscairn-worker-timing-test tests/worker_timing.cpp)
target_link_libraries(oscairn-worker-timing-test PRIVATE oscairn_control_json oscairn_control)
add_test(NAME control-worker-timing COMMAND oscairn-worker-timing-test $<TARGET_FILE:oscairn-plugin-worker> $<TARGET_FILE:kick-clap-fixture-normal> $<TARGET_FILE:oscairn_basic_synth> ${worker_timing})
set_tests_properties(control-worker-timing PROPERTIES TIMEOUT 60 RUN_SERIAL TRUE)
# The same with RFC 0045's spin: the engine spins for each result, the lone workers for their next blocks.
add_test(NAME control-worker-timing-spin COMMAND oscairn-worker-timing-test $<TARGET_FILE:oscairn-plugin-worker> $<TARGET_FILE:kick-clap-fixture-normal> $<TARGET_FILE:oscairn_basic_synth> ${worker_timing})
set_tests_properties(control-worker-timing-spin PROPERTIES TIMEOUT 60 RUN_SERIAL TRUE ENVIRONMENT OSCAIRN_WORKER_SPIN_US=300)
# A Performance of ST Final's shape in workers, timed (RFC 0045): a short run here; longer by hand to compare settings.
add_executable(oscairn-worker-bench tests/worker_bench.cpp)
target_link_libraries(oscairn-worker-bench PRIVATE oscairn_control)
add_test(NAME control-worker-bench COMMAND oscairn-worker-bench $<TARGET_FILE:oscairn-plugin-worker> $<TARGET_FILE:kick-clap-fixture-normal> 2)
set_tests_properties(control-worker-bench PROPERTIES TIMEOUT 60)
# RFC 0045: no wait on a worker past the callback's deadline; step 6's deadline in place of the allowance.
add_executable(oscairn-worker-deadline-test tests/worker_deadline.cpp)
target_link_libraries(oscairn-worker-deadline-test PRIVATE oscairn_control)
add_test(NAME control-worker-deadline COMMAND oscairn-worker-deadline-test $<TARGET_FILE:oscairn-plugin-worker> $<TARGET_FILE:kick-clap-fixture-normal> ${worker_timing})
set_tests_properties(control-worker-deadline PROPERTIES TIMEOUT 60 RUN_SERIAL TRUE)

add_executable(oscairn-json-rpc-test tests/json_rpc.cpp)
target_include_directories(oscairn-json-rpc-test PRIVATE ../clap-host/tests)
target_link_libraries(oscairn-json-rpc-test PRIVATE oscairn_control_json)
target_compile_options(oscairn-json-rpc-test PRIVATE "${oscairn_warnings}")
add_test(NAME control-json-audio COMMAND oscairn-json-rpc-test $<TARGET_FILE:oscairn_basic_synth>)
set_tests_properties(control-json-audio PROPERTIES TIMEOUT 30)
find_package(Python3 COMPONENTS Interpreter QUIET)

# RFC 0049 step 3: transcripts replayed through the control layer and compared (tests/replay.py).
# The protocol cases of json_rpc.py and json_rpc.cpp moved there (json_protocol, pads, budget, assignments, roland_next_boot).
add_executable(oscairn-replay tests/replay.cpp)
target_include_directories(oscairn-replay PRIVATE ../clap-host/tests)
target_link_libraries(oscairn-replay PRIVATE oscairn_control_socket oscairn_local_transport) # --socket's server and connections
target_compile_options(oscairn-replay PRIVATE "${oscairn_warnings}")
# RFC 0049 step 4: the control layer in Rust (rust/, the oscairn-control crate), grown section by section beside the C++.
# OSCAIRN_CONTROL picks the one the engine (hosts/engine), the DAW plugin (hosts/plugin-clap) and control-replay have: rust,
# the default, or cpp, until step 5 deletes the C++. In every build control-replay-rust, control-replay-socket and
# control-envelope-fuzz hold the Rust to what the C++ answered, kept in tests/transcripts and tests/vectors; the same names
# with -cpp ask the C++ now, and go with it (RFC 0049 step 5).
set(control_default rust)
if(CMAKE_CXX_FLAGS MATCHES "-fsanitize") # the Rust is not built with a sanitizer, so it cannot load the fixtures
    set(control_default cpp)
endif()
set(OSCAIRN_CONTROL ${control_default} CACHE STRING "The control layer of the engine, the DAW plugin and control-replay: rust or cpp (RFC 0049 step 4)")
set_property(CACHE OSCAIRN_CONTROL PROPERTY STRINGS cpp rust)
if(NOT OSCAIRN_CONTROL MATCHES "^(cpp|rust)$")
    message(FATAL_ERROR "OSCAIRN_CONTROL is cpp or rust, not ${OSCAIRN_CONTROL}")
endif()
set(control_rust_transcripts "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/protocol_envelope.txt"
    "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/hardware_audio.txt"
    "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/capture_recording.txt"
    "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/trust_keys_setlists.txt"
    "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/library_browse.txt"
    "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/items.txt"
    "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/library_export.txt"
    "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/repos_assets.txt"
    "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/packages_uninstall.txt"
    "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/packages_install.txt"
    "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/find_item.txt"
    "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/versions.txt"
    "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/write_directives.txt")
# Not in a ThreadSanitizer build: there the fixture plugins need the TSan runtime, which the Rust driver does not link, so it cannot load them.
if(NOT CMAKE_CXX_FLAGS MATCHES "-fsanitize=thread")
    list(APPEND control_rust_transcripts "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/protocol_basics.txt"
        "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/pads.txt"
        "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/roland_next_boot.txt"
        "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/graph_edits.txt"
        "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/sharing.txt"
        "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/wires_edit.txt"
        "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/scene_sends.txt"
        "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/parts.txt"
        "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/parts_chain.txt"
        "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/undo.txt"
        "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/undo_order.txt"
        "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/undo_startup.txt"
        "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/scenes.txt"
        "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/tempo_ramps.txt"
        "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/controls.txt"
        "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/control_graph_paths.txt"
        "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/removed_service.txt"
        "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/assignments.txt"
        "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/physical_controls.txt"
        "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/scene_select.txt"
        "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/input.txt"
        "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/controllers.txt"
        "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/node_roles.txt"
        "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/key.txt"
        "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/performance_save.txt"
        "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/performance_save_sections.txt"
        "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/off_modes.txt"
        "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/scene_off.txt"
        "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/panic.txt"
        "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/stage.txt"
        "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/controller_channels.txt"
        "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/panel.txt"
        "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/record_button.txt"
        "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/performance_switch.txt"
        "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/performance_switch_state.txt"
        "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/performance_load_sections.txt"
        "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/performance_sounds.txt"
        "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/sounds_parts.txt"
        "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/control_edit_steps.txt"
        "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/control_edit_steps_scene_after_undo.txt"
        "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/import_whole.txt"
        "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/split_paths.txt"
        "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/bus_paths.txt"
        "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/bus_split_paths.txt"
        "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/parts_mix.txt"
        "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/parts_midi_out.txt"
        "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/parts_midi_out_play.txt"
        "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/standins.txt"
        "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/packages_read.txt"
        "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/budget.txt"
        "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/admission.txt"
        "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/json_protocol.txt"
        "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/flip_gaps.txt"
        "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/process_io.txt"
        "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/sick_tines_mix.txt"
        "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/load_rule.txt"
        "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/item-picker.txt"
        "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/version_move_choices.txt"
        "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/widget-data.txt"
        "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/apps_kept.txt"
        "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/import_parts.txt")
    # POSIX only: on Windows the fixture's slow load (KICK_FIXTURE_SLOW_LOAD_ONCE) does not take hold in this replay,
    # so the load ends before the requests it should refuse (#23).
    if(NOT WIN32)
        list(APPEND control_rust_transcripts
            "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/control_not_blocked.txt"
            "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/control_not_blocked_taken.txt"
            "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/control_not_blocked_failing.txt"
            "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/control_not_blocked_app.txt")
    endif()
endif()
# tests/transcripts/posix: transcripts with fixtures built only with OSCAIRN_POSIX_HOST (the sample and follower fixtures, core/CMakeLists.txt).
set(control_posix_transcripts "")
set(control_posix_fixtures "")
if(OSCAIRN_POSIX_HOST)
    set(control_posix_transcripts "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/posix/performance_save_assets.txt"
        "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/posix/dependencies.txt"
        "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/posix/dependencies_invalid.txt"
        "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/posix/dependencies_missing_nodes.txt"
        "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/posix/dependencies_library.txt"
        "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/posix/instrument_pool.txt"
        "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/posix/key_harmony.txt"
        "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/posix/chain_placement_chain.txt"
        "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/posix/chain_placement_plugin.txt")
    set(control_posix_fixtures --fixture sample=$<TARGET_FILE:oscairn-sample-fixture> --fixture follower=$<TARGET_FILE:oscairn-follower-fixture> --fixture worker=$<TARGET_FILE:oscairn-plugin-worker> --fixture scanner=$<TARGET_FILE:oscairn-plugin-scan>)
    if(NOT CMAKE_CXX_FLAGS MATCHES "-fsanitize=thread")
        list(APPEND control_rust_transcripts ${control_posix_transcripts})
    endif()
endif()
# tests/transcripts/lv2: LV2 plugins (core/lv2-host/tests' bundle), in the Rust layer too where the LV2 host is the Rust one.
set(control_lv2_transcripts "")
set(control_lv2_fixtures "")
set(control_lv2_features "")
set(control_lv2_env "")
if(OSCAIRN_LV2)
    set(control_lv2_transcripts "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/lv2/lv2_plugins.txt")
    set(control_lv2_fixtures --fixture "lv2=${PROJECT_BINARY_DIR}/core/lv2-host/tests/test fixture.lv2")
    if(OSCAIRN_LV2_HOST STREQUAL "rust")
        set(control_lv2_features --features oscairn-control/lv2)
        set(control_lv2_env "OSCAIRN_LV2_LIBS=${engine_core_lv2_libs}" "OSCAIRN_LV2_LIB=${engine_core_lv2_lib_dirs}")
        if(NOT CMAKE_CXX_FLAGS MATCHES "-fsanitize=thread")
            list(APPEND control_rust_transcripts ${control_lv2_transcripts})
        endif()
    endif()
endif()
set(control_replay_driver $<TARGET_FILE:oscairn-replay>)
# RFC 0052's item pickers (item-picker.txt): the stepped fixture in folders of its own, each beside a layout of its pickers
# (version 2's drops one), so no other test reads them.
set(item_picker_dir "${CMAKE_CURRENT_BINARY_DIR}/item-picker")
set(item_picker_source "${CMAKE_CURRENT_SOURCE_DIR}/tests/fixtures/item-picker")
add_custom_target(oscairn-item-picker-fixtures ALL
    COMMAND ${CMAKE_COMMAND} -E copy_directory "${item_picker_source}/v1/Layouts" "${item_picker_dir}/v1/Layouts"
    COMMAND ${CMAKE_COMMAND} -E copy_directory "${item_picker_source}/v2/Layouts" "${item_picker_dir}/v2/Layouts"
    COMMAND ${CMAKE_COMMAND} -E copy $<TARGET_FILE:kick-clap-fixture-normal> "${item_picker_dir}/v1/$<TARGET_FILE_NAME:kick-clap-fixture-normal>"
    COMMAND ${CMAKE_COMMAND} -E copy $<TARGET_FILE:kick-clap-fixture-v2> "${item_picker_dir}/v2/$<TARGET_FILE_NAME:kick-clap-fixture-v2>"
    VERBATIM)
add_dependencies(oscairn-item-picker-fixtures kick-clap-fixture-normal kick-clap-fixture-v2)
set(control_items_fixtures
    --fixture picker=${item_picker_dir}/v1/$<TARGET_FILE_NAME:kick-clap-fixture-normal>
    --fixture picker_v2=${item_picker_dir}/v2/$<TARGET_FILE_NAME:kick-clap-fixture-v2>
    --fixture models=${item_picker_source}/models.olib
    --fixture warm=${item_picker_source}/warm.olib
    --fixture empty=${CMAKE_CURRENT_SOURCE_DIR}/tests/fixtures/empty.olib
    --fixture one=${CMAKE_CURRENT_SOURCE_DIR}/tests/fixtures/one.olib
    --fixture two=${CMAKE_CURRENT_SOURCE_DIR}/tests/fixtures/two.olib
    --fixture many=${CMAKE_CURRENT_SOURCE_DIR}/tests/fixtures/many.olib
    --fixture catalog=${CMAKE_CURRENT_SOURCE_DIR}/tests/fixtures/catalog-repo)

# RFC 0049 slice 9: these transcripts load the voice fixture. They are POSIX-only,
# and the Rust replay excludes them under ThreadSanitizer (the fixture needs its runtime).
set(control_slice9_transcripts
    "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/estimates.txt"
    "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/estimates_untrusted.txt"
    "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/estimates_v5.txt"
    "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/group_guard.txt"
    "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/measured_costs.txt")
set(control_slice9_fixtures "")
if(OSCAIRN_POSIX_HOST)
    list(APPEND control_slice9_fixtures --fixture voices=$<TARGET_FILE:oscairn-voice-fixture>)
    list(APPEND control_slice9_fixtures --fixture measurements=${CMAKE_CURRENT_SOURCE_DIR}/tests/fixtures/measurements)
endif()
# apps_kept.txt's fixed MemAvailable, from apps_kept.cpp's available(500).
list(APPEND control_items_fixtures --fixture meminfo=${CMAKE_CURRENT_SOURCE_DIR}/tests/fixtures/meminfo)
file(GLOB control_replay_transcripts "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/*.txt")
list(REMOVE_ITEM control_replay_transcripts "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/apps_engine_socket.txt" "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/apps_kept_socket.txt") # socket-only
list(APPEND control_replay_transcripts ${control_posix_transcripts} ${control_lv2_transcripts})
if(OSCAIRN_POSIX_HOST)
    if(NOT CMAKE_CXX_FLAGS MATCHES "-fsanitize=thread")
        list(APPEND control_rust_transcripts ${control_slice9_transcripts})
    endif()
else()
    list(REMOVE_ITEM control_replay_transcripts ${control_slice9_transcripts})
endif()
list(REMOVE_ITEM control_replay_transcripts "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/control_not_blocked_app.txt")
if(NOT WIN32)
    list(APPEND control_replay_transcripts "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/control_not_blocked_app.txt")
endif()
# oscairn-sign (core/package/rust), which makes and checks packages (RFC 0050), built by cargo as the package tests are
# (core/CMakeLists.txt); the tests that make packages use it.
# Define it before control_rust_env expands ${package_sign} for the Rust version-move test.
set(package_sign "${CMAKE_BINARY_DIR}/package-cargo/release/oscairn-sign${CMAKE_EXECUTABLE_SUFFIX}")
# Set the app fixture paths and transcript lists before the replay tests are registered.
set(control_app_transcripts "")
set(control_app_fixtures "")
set(control_app_fixture_dir "${CMAKE_CURRENT_BINARY_DIR}/app-fixture")
set(control_app_fixture_names app-v1 app-v2 app-v1-other app-v2-wider app-v2-unknown app-v3 app-twin)
set(control_app_fixture_outputs "")
set(control_app_fixtures "")
foreach(name IN LISTS control_app_fixture_names)
    list(APPEND control_app_fixture_outputs "${control_app_fixture_dir}/${name}.olib")
    string(REPLACE "-" "_" key "${name}")
    list(APPEND control_app_fixtures --fixture "${key}=${control_app_fixture_dir}/${name}.olib")
endforeach()
if(Python3_Interpreter_FOUND AND NOT CMAKE_CROSSCOMPILING)
    set(control_app_transcripts "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/app_install.txt")
    list(APPEND control_items_fixtures ${control_app_fixtures})
    if(NOT CMAKE_CXX_FLAGS MATCHES "-fsanitize=thread")
        list(APPEND control_rust_transcripts ${control_app_transcripts})
    endif()
else()
    list(REMOVE_ITEM control_replay_transcripts "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/app_install.txt")
endif()

if(NOT CMAKE_CROSSCOMPILING)
    # Compiled with the build, as the package reader's tests are, so ctest only runs them, offline.
    set(control_cargo_dir "${CMAKE_BINARY_DIR}/control-cargo")
    # With the layout reader it shares with the UI (core/layout/rust), and the JSON reader in it.
    # OSCAIRN_UI_BINARY as in the build below: without it a test run builds oscairn-plugin-check again, with no widget check.
    set(control_versions_worker "$<$<TARGET_EXISTS:oscairn-plugin-worker>:$<TARGET_FILE:oscairn-plugin-worker>>")
    set(control_sanitized)
    set(control_sanitized_worker)
    set(control_cargo_env RUSTUP_TOOLCHAIN=${OSCAIRN_RUST_VERSION} OSCAIRN_RELEASE=${OSCAIRN_RELEASE} OSCAIRN_VERSION=${PROJECT_VERSION}
        OSCAIRN_SAMPLE_TYPES_DIR=${CMAKE_CURRENT_SOURCE_DIR}/types/org.oscairn.sample-types OSCAIRN_UI_BINARY=${CMAKE_BINARY_DIR}/ui-cargo/release/oscairn-ui${CMAKE_EXECUTABLE_SUFFIX} ${control_lv2_env} ${rust_sanitizer_env})
    if(OSCAIRN_RUST_SANITIZER) # core/CMakeLists.txt: with the worker built so too, for the tests that start one
        set(control_sanitized --features oscairn-control/sanitized)
        set(control_versions_worker "${control_cargo_dir}/${rust_sanitizer_dir}release/examples/oscairn-plugin-worker")
        set(control_sanitized_worker COMMAND ${CMAKE_COMMAND} -E env ${control_cargo_env} ${SAMPLEPACK_CARGO} build --release --locked ${rust_sanitizer_build}
            -p oscairn-engine-core --example oscairn-plugin-worker --target-dir "${control_cargo_dir}" ${core_cargo_source})
    endif()
    set(control_cargo ${CMAKE_COMMAND} -E env ${control_cargo_env}
        OSCAIRN_VERSIONS_WORKER=${control_versions_worker} ${SAMPLEPACK_CARGO} test --release --locked ${rust_sanitizer_build} ${rust_sanitizer_tests}
        -p oscairn-control -p oscairn-layout -p oscairn-private-file ${control_lv2_features} ${control_sanitized} --target-dir "${control_cargo_dir}")
    set(oscairn_replay_rust "${control_cargo_dir}/${rust_sanitizer_dir}release/oscairn-replay-rust${CMAKE_EXECUTABLE_SUFFIX}")
    add_custom_target(oscairn_control_rust ALL COMMAND ${control_cargo} ${core_cargo_source} --no-run
        COMMAND ${CMAKE_COMMAND} -E env ${control_cargo_env}
            OSCAIRN_VERSIONS_WORKER=${control_versions_worker} ${SAMPLEPACK_CARGO} build --release --locked ${rust_sanitizer_build}
            -p oscairn-control --bins ${control_lv2_features} ${control_sanitized} --target-dir "${control_cargo_dir}" ${core_cargo_source}
        ${control_sanitized_worker}
        BYPRODUCTS "${oscairn_replay_rust}" WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}/rust"
        COMMENT "cargo build the Rust control layer and its tests" VERBATIM)
    # A fixture plugin for tests/held_removed.rs; not under ThreadSanitizer, where the Rust cannot load it (above).
    set(control_rust_env "")
    if(NOT CMAKE_CXX_FLAGS MATCHES "-fsanitize=thread")
        set(control_rust_env ${CMAKE_COMMAND} -E env OSCAIRN_TEST_PLUGIN=$<TARGET_FILE:oscairn_basic_synth> OSCAIRN_TEST_EFFECT=$<TARGET_FILE:oscairn-test-delay>)
        if(OSCAIRN_POSIX_HOST)
            list(APPEND control_rust_env OSCAIRN_TEST_INSTRUMENT=$<TARGET_FILE:oscairn-sample-fixture> OSCAIRN_TEST_VOICES=$<TARGET_FILE:oscairn-voice-fixture>
                OSCAIRN_TEST_GROWING=$<TARGET_FILE:oscairn-growing-synth>) # the first a plain instrument, for pool.rs
            list(APPEND control_rust_env OSCAIRN_TEST_EXTRACTOR=$<TARGET_FILE:oscairn-extract-fixture>) # extractors.rs
            list(APPEND control_rust_env OSCAIRN_TEST_SAMPLEPACK=${SAMPLEPACK_CLI} OSCAIRN_TEST_HOLDER=$<TARGET_FILE:oscairn-pack-holder>) # sample_packs.rs, multi_sampler_load.rs
        endif()
        list(APPEND control_rust_env OSCAIRN_TEST_MEMORY=$<TARGET_FILE:kick-clap-fixture-normal>)
        list(APPEND control_rust_env OSCAIRN_TEST_AUDIO_PORTS=$<$<TARGET_EXISTS:oscairn-audio-fixture>:$<TARGET_FILE:oscairn-audio-fixture>>) # for sidechain.rs
        list(APPEND control_rust_env OSCAIRN_TEST_HOSTILE_NOTES=$<$<TARGET_EXISTS:oscairn-hostile-notes-fixture>:$<TARGET_FILE:oscairn-hostile-notes-fixture>>) # for hostile_notes.rs
        list(APPEND control_rust_env OSCAIRN_TEST_FIXTURE_V1=$<TARGET_FILE:kick-clap-fixture-normal> OSCAIRN_TEST_FIXTURE_V2=$<TARGET_FILE:kick-clap-fixture-v2> OSCAIRN_TEST_SIGN=${package_sign})
        if(control_lv2_features)
            list(APPEND control_rust_env "OSCAIRN_TEST_LV2=${PROJECT_BINARY_DIR}/core/lv2-host/tests/test fixture.lv2") # for lv2.rs
            if(OSCAIRN_LV2_SOURCE_DIR)
                list(APPEND control_rust_env "OSCAIRN_TEST_LV2_SAMPLER=${PROJECT_BINARY_DIR}/core/lv2-host/tests/upstream sampler.lv2") # for sound_assets.rs
            endif()
        endif()
        # The workers that lie, stall or hold back voices and the SysEx echo, for worker_hostile.rs, graph_miss.rs and graph_voices.rs.
        list(APPEND control_rust_env OSCAIRN_TEST_HOSTILE_WORKER=$<TARGET_FILE:oscairn-protocol-hostile-worker> OSCAIRN_TEST_SYSEX=$<TARGET_FILE:oscairn-sysex-fixture>
            OSCAIRN_TEST_STALLING_WORKER=$<TARGET_FILE:oscairn-stalling-worker> OSCAIRN_TEST_VOICE_HOSTILE_WORKER=$<TARGET_FILE:oscairn-hostile-worker>)
        list(APPEND control_rust_env OSCAIRN_TEST_HANG=$<TARGET_FILE:kick-clap-fixture-process_hang> OSCAIRN_TEST_SLOW=$<TARGET_FILE:kick-clap-fixture-slow> OSCAIRN_TEST_NOISY=$<TARGET_FILE:kick-clap-fixture-noisy>
            OSCAIRN_TEST_LEAK=$<TARGET_FILE:kick-clap-fixture-leak> OSCAIRN_TEST_FOLLOWER=$<TARGET_FILE:oscairn-follower-fixture>
            OSCAIRN_TEST_SNAPSHOTS=$<TARGET_FILE:oscairn-sound-snapshots-fixture> OSCAIRN_TEST_RECORDER=$<TARGET_FILE:oscairn-recording-fixture>) # for worker_failures.rs, worker_timing_events.rs and worker_sleep*.rs
        list(APPEND control_rust_env OSCAIRN_TEST_CRASH=$<TARGET_FILE:kick-clap-fixture-process_crash> OSCAIRN_TEST_CONTROL=$<TARGET_FILE:oscairn-control-fixture> OSCAIRN_TEST_SCAN=$<$<TARGET_EXISTS:oscairn-plugin-scan>:$<TARGET_FILE:oscairn-plugin-scan>>
            OSCAIRN_TEST_SPLITTERS=$<TARGET_FILE:oscairn_splitters> OSCAIRN_TEST_TRANSPOSE=$<TARGET_FILE:oscairn_transpose> OSCAIRN_TEST_AUDIO=$<TARGET_FILE:oscairn-audio-fixture>
            OSCAIRN_TEST_SEQUENCER=$<TARGET_FILE:oscairn-test-sequencer> OSCAIRN_TEST_LFO=$<TARGET_FILE:oscairn_lfo> OSCAIRN_TEST_MOTION=$<TARGET_FILE:oscairn_motion_sequencer> OSCAIRN_TEST_NOTE_CRASH=$<TARGET_FILE:kick-clap-fixture-note_crash>)
        list(APPEND control_rust_env OSCAIRN_TEST_LIFECYCLE=$<TARGET_FILE:oscairn-lifecycle-fixture> OSCAIRN_TEST_MIDI_DELAY=$<TARGET_FILE:oscairn_midi_delay>
            OSCAIRN_TEST_AUDIO_MIDI=$<$<TARGET_EXISTS:oscairn-audio-midi-fixture>:$<TARGET_FILE:oscairn-audio-midi-fixture>>) # for graph_*.rs
        list(APPEND control_rust_env OSCAIRN_TEST_SIZE_HOSTILE=$<TARGET_FILE:oscairn-size-hostile-worker>) # for worker_host.rs
        list(APPEND control_rust_env OSCAIRN_TEST_SCAN_HANG=$<$<TARGET_EXISTS:kick-clap-fixture-hang>:$<TARGET_FILE:kick-clap-fixture-hang>>) # for worker_unprivileged.rs
    endif()
    # Every test program, past one that fails: one CI run shows them all. A worker's block may take 50 ms, as in the C++ tests' runs
    # in workers: they compare sound sample for sample on a loaded machine. A test of the allowance itself sets its own.
    set(control_rust_patient "")
    if(control_rust_env)
        set(control_rust_patient OSCAIRN_WORKER_BUDGET_US=50000)
    endif()
    set(control_rust_only)
    if(OSCAIRN_RUST_SANITIZER)
        # The socket tests in a process of their own: they expect a closed client gone at the next poll, and a child forked by
        # another test, or by ThreadSanitizer to name a report's functions, holds a copy of the client's socket until its exec.
        set(control_rust_only -- --skip local_socket::tests::)
        add_test(NAME control-rust-socket COMMAND ${control_rust_env} ${control_rust_patient} ${control_cargo} --offline --no-fail-fast -- local_socket::tests:: WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}/rust")
    endif()
    add_test(NAME control-rust COMMAND ${control_rust_env} ${control_rust_patient} ${control_cargo} --offline --no-fail-fast ${control_rust_only} WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}/rust")
    # When tree-handoff unpacks build/control-cargo on a test shard after actions/checkout, Cargo recompiles the
    # 8 workspace crates (now including oscairn-hardware-timeline) + integration tests with release LTO (codegen-units=1)
    # — ~1453s on macos-15.
    set_tests_properties(control-rust PROPERTIES TIMEOUT 2400)
    # The crate in rust/vendor is the samplepack the C++ links (rust/vendor/README.md).
    add_test(NAME control-samplepack-vendor COMMAND ${CMAKE_COMMAND} "-DA=${samplepack_SOURCE_DIR}/crates/samplepack/src"
        "-DB=${CMAKE_CURRENT_SOURCE_DIR}/rust/vendor/samplepack/src" -P "${CMAKE_CURRENT_SOURCE_DIR}/tests/same_folder.cmake")
    # RFC 0045's timed blocks alone on the machine, which control-rust leaves out; not timed under a sanitizer (worker_timing).
    if(control_rust_env AND NOT OSCAIRN_RUST_SANITIZER)
        set(control_timing_env ${control_rust_env})
        if(worker_timing)
            list(APPEND control_timing_env CI=1)
        endif()
        add_test(NAME control-rust-timing COMMAND ${control_timing_env} ${control_cargo} --offline --test worker_timing --test worker_deadline --test graph_guard --test graph_load_guard --test graph_voices --test graph_scenario --test worker_service --test worker_failures --test worker_wake --test extra_block_paced --test plugin_hosts --test plugin_groups_graph --test worker_host --test voice_budget --test worker_logs -- --include-ignored
            WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}/rust")
        set_tests_properties(control-rust-timing PROPERTIES TIMEOUT 2400 RUN_SERIAL TRUE)
        # The engine Graph's own tests and the Session's again, with every CLAP plugin in a worker of its own, then in three plugin hosts:
        # native sound and effect contexts, sound assets and tails across the boundary included (RFC 0010 step 5, RFC 0045); then the
        # steps of a Performance switch (#330) placed as on the FANTOM-07 (#340): a part's chain in one worker, its instrument an extra
        # block behind. As they render faster than real time on ordinary threads, a worker's block may take 50 ms before it counts as
        # missed. Tests that place their own plugins, or set what a fixture reads as its process starts, are not in the lists.
        set(placed_hosts graph_basics graph_synth graph_sound_contexts graph_effect_contexts clap_presets graph_audio_routing graph_lifecycle graph_routes prepared_instances
            graph_midi_effects graph_live_gain graph_notes graph_splitters graph_zones scene_save hostile_notes performance performance_switch switch_steps sounds native_effects worker_count)
        set(placed_workers ${placed_hosts} controller_input parts_wiring refused_state residents versions)
        set(placed_chain switch_steps)
        set(placed_env_hosts OSCAIRN_PLUGIN_HOSTS=3)
        set(placed_env_workers "")
        set(placed_env_chain OSCAIRN_WORKERS=chain OSCAIRN_WORKER_EXTRA_BLOCK=org.oscairn.basic-synth)
        foreach(name workers hosts chain)
            list(TRANSFORM placed_${name} PREPEND "--test=")
            add_test(NAME control-rust-in-${name} COMMAND ${control_rust_env} OSCAIRN_PLUGIN_WORKER=${control_versions_worker} OSCAIRN_PLUGIN_SCAN=$<TARGET_FILE:oscairn-plugin-scan>
                OSCAIRN_WORKER_BUDGET_US=50000 ${placed_env_${name}} ${control_cargo} --offline --no-fail-fast ${placed_${name}} WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}/rust")
            set_tests_properties(control-rust-in-${name} PROPERTIES TIMEOUT 1200)
        endforeach()
        # The engine side's per-block cost counters (the engine crate's cost-counters feature) are built into this test's engine alone.
        add_test(NAME control-rust-cost-budget COMMAND ${control_rust_env} ${control_cargo} --offline --features cost-counters --test cost_budget
            WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}/rust")
        set_tests_properties(control-rust-cost-budget PROPERTIES TIMEOUT 2400 RUN_SERIAL TRUE)
        # A root engine's plugins as users of their own (#648): the test does nothing unless root, so CI runs it again under sudo (Linux).
        if(CMAKE_SYSTEM_NAME STREQUAL "Linux")
            add_test(NAME control-rust-unprivileged COMMAND ${control_rust_env} ${control_cargo} --offline --test worker_unprivileged
                WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}/rust")
            set_tests_properties(control-rust-unprivileged PROPERTIES TIMEOUT 600 RUN_SERIAL TRUE)
        endif()
    endif()
    if(OSCAIRN_CONTROL STREQUAL "rust")
        set(control_replay_driver "${oscairn_replay_rust}")
        set(control_replay_transcripts ${control_rust_transcripts})
    endif()
endif()
if(Python3_Interpreter_FOUND)
    # Each transcript replayed twice: the first run against its recorded answers, the second against the first, audio too.
    add_test(NAME control-replay COMMAND "${Python3_EXECUTABLE}" "${CMAKE_CURRENT_SOURCE_DIR}/tests/replay.py" run
        --driver ${control_replay_driver} --driver ${control_replay_driver}
        --fixture basic_synth=$<TARGET_FILE:oscairn_basic_synth> --fixture delay=$<TARGET_FILE:oscairn-test-delay> --fixture lifecycle=$<TARGET_FILE:oscairn-lifecycle-fixture> --fixture seq=$<TARGET_FILE:oscairn-test-sequencer> --fixture transpose=$<TARGET_FILE:oscairn_transpose> --fixture synth_v1=$<TARGET_FILE:kick-clap-fixture-normal> --fixture synth_v2=$<TARGET_FILE:kick-clap-fixture-v2> ${control_posix_fixtures} ${control_lv2_fixtures} ${control_slice9_fixtures} ${control_items_fixtures} ${control_replay_transcripts})
    if(NOT CMAKE_CROSSCOMPILING)
        # --messages and --answers: the Rust answers with the C++'s error messages, word for word (#599).
        add_test(NAME control-replay-rust-cpp COMMAND "${Python3_EXECUTABLE}" "${CMAKE_CURRENT_SOURCE_DIR}/tests/replay.py" run --messages
            --driver $<TARGET_FILE:oscairn-replay> --driver "${oscairn_replay_rust}"
            --fixture basic_synth=$<TARGET_FILE:oscairn_basic_synth> --fixture delay=$<TARGET_FILE:oscairn-test-delay> --fixture lifecycle=$<TARGET_FILE:oscairn-lifecycle-fixture> --fixture seq=$<TARGET_FILE:oscairn-test-sequencer> --fixture transpose=$<TARGET_FILE:oscairn_transpose> --fixture synth_v1=$<TARGET_FILE:kick-clap-fixture-normal> --fixture synth_v2=$<TARGET_FILE:kick-clap-fixture-v2> ${control_posix_fixtures} ${control_lv2_fixtures} ${control_slice9_fixtures} ${control_items_fixtures} ${control_rust_transcripts})
        add_test(NAME control-envelope-fuzz-cpp COMMAND "${Python3_EXECUTABLE}" "${CMAKE_CURRENT_SOURCE_DIR}/tests/envelope_fuzz.py"
            --driver $<TARGET_FILE:oscairn-replay> --driver "${oscairn_replay_rust}" --count 20000)
        add_test(NAME control-envelope-fuzz COMMAND "${Python3_EXECUTABLE}" "${CMAKE_CURRENT_SOURCE_DIR}/tests/envelope_fuzz.py"
            --recorded "${CMAKE_CURRENT_SOURCE_DIR}/tests/vectors/envelope_fuzz.txt.xz" --driver "${oscairn_replay_rust}")
        # The same over sockets: each client a connection of its own to the server of each layer (replay.py run --socket).
        # json_protocol.txt sends a 65,537-byte line on client 1 (closing the socket on both layers) and keeps sending on client 1,
        # which cannot be replayed over a single socket without renumbering subsequent client lines.
        set(control_rust_socket_transcripts ${control_rust_transcripts})
        list(REMOVE_ITEM control_rust_socket_transcripts "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/json_protocol.txt")
        list(REMOVE_ITEM control_rust_socket_transcripts
            "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/control_not_blocked.txt"
            "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/control_not_blocked_taken.txt"
            "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/control_not_blocked_failing.txt"
            "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/control_not_blocked_app.txt")
        if(NOT WIN32) # apps.connect hands its connection over with SCM_RIGHTS, which both layers have only on POSIX so far
            list(APPEND control_rust_socket_transcripts "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/apps_engine_socket.txt")
            if(NOT CMAKE_CXX_FLAGS MATCHES "-fsanitize=thread") # it loads fixture plugins (above)
                list(APPEND control_rust_socket_transcripts "${CMAKE_CURRENT_SOURCE_DIR}/tests/transcripts/apps_kept_socket.txt")
            endif()
        endif()
        add_test(NAME control-replay-socket-cpp COMMAND "${Python3_EXECUTABLE}" "${CMAKE_CURRENT_SOURCE_DIR}/tests/replay.py" run --socket --messages
            --driver $<TARGET_FILE:oscairn-replay> --driver "${oscairn_replay_rust}"
            --fixture basic_synth=$<TARGET_FILE:oscairn_basic_synth> --fixture delay=$<TARGET_FILE:oscairn-test-delay> --fixture lifecycle=$<TARGET_FILE:oscairn-lifecycle-fixture> --fixture seq=$<TARGET_FILE:oscairn-test-sequencer> --fixture transpose=$<TARGET_FILE:oscairn_transpose> --fixture synth_v1=$<TARGET_FILE:kick-clap-fixture-normal> --fixture synth_v2=$<TARGET_FILE:kick-clap-fixture-v2> ${control_posix_fixtures} ${control_lv2_fixtures} ${control_slice9_fixtures} ${control_items_fixtures} ${control_rust_socket_transcripts})
        set_tests_properties(control-replay-rust-cpp control-envelope-fuzz control-envelope-fuzz-cpp control-replay-socket-cpp PROPERTIES TIMEOUT 120)
        if(NOT WIN32) # answers.txt is not recorded there yet (replay.py record --merge)
            foreach(over "rust" "socket")
                set(answered ${control_rust_transcripts})
                set(answered_over "")
                if(over STREQUAL "socket")
                    set(answered ${control_rust_socket_transcripts})
                    set(answered_over --socket)
                endif()
                add_test(NAME control-replay-${over} COMMAND "${Python3_EXECUTABLE}" "${CMAKE_CURRENT_SOURCE_DIR}/tests/replay.py" run ${answered_over}
                    --answers "${CMAKE_CURRENT_SOURCE_DIR}/tests/vectors/answers.txt" --driver "${oscairn_replay_rust}"
                    --fixture basic_synth=$<TARGET_FILE:oscairn_basic_synth> --fixture delay=$<TARGET_FILE:oscairn-test-delay> --fixture lifecycle=$<TARGET_FILE:oscairn-lifecycle-fixture> --fixture seq=$<TARGET_FILE:oscairn-test-sequencer> --fixture transpose=$<TARGET_FILE:oscairn_transpose> --fixture synth_v1=$<TARGET_FILE:kick-clap-fixture-normal> --fixture synth_v2=$<TARGET_FILE:kick-clap-fixture-v2> ${control_posix_fixtures} ${control_lv2_fixtures} ${control_slice9_fixtures} ${control_items_fixtures} ${answered})
                set_tests_properties(control-replay-${over} PROPERTIES TIMEOUT 120)
            endforeach()
        endif()
    endif()
    if(OSCAIRN_RUST_SANITIZER)
        set_tests_properties(control-rust control-rust-socket control-replay-rust control-replay-socket control-envelope-fuzz PROPERTIES TIMEOUT 2400
            ENVIRONMENT "${rust_sanitizer_options}" FAIL_REGULAR_EXPRESSION "${rust_sanitizer_report}")
    endif()
    add_test(NAME control-replay-self-test COMMAND "${Python3_EXECUTABLE}" "${CMAKE_CURRENT_SOURCE_DIR}/tests/replay.py" self-test)
    set_tests_properties(control-replay PROPERTIES TIMEOUT 900) # every transcript in one run: past 360 s under TSan on main (#33), and growing with them
endif()

add_library(oscairn-control-fixture MODULE tests/control_fixture.cpp)
target_include_directories(oscairn-control-fixture PRIVATE ../clap-host/third_party/clap/include)
set_target_properties(oscairn-control-fixture PROPERTIES PREFIX "" SUFFIX ".clap")
add_executable(oscairn-control-flow-test tests/control_flow.cpp)
target_include_directories(oscairn-control-flow-test PRIVATE ../clap-host/tests)
target_link_libraries(oscairn-control-flow-test PRIVATE oscairn_control_json)
target_compile_options(oscairn-control-flow-test PRIVATE "${oscairn_warnings}")
add_test(NAME control-flow COMMAND oscairn-control-flow-test $<TARGET_FILE:oscairn-control-fixture>)
set_tests_properties(control-flow PROPERTIES TIMEOUT 30)

add_executable(oscairn-local-socket-test tests/local_socket.cpp)
target_include_directories(oscairn-local-socket-test PRIVATE ../clap-host/tests)
target_link_libraries(oscairn-local-socket-test PRIVATE oscairn_control_socket oscairn_local_transport) # the transport's socket pair, on Windows
target_compile_options(oscairn-local-socket-test PRIVATE "${oscairn_warnings}")
add_test(NAME control-local-stream COMMAND oscairn-local-socket-test $<TARGET_FILE:oscairn-control-fixture>)
add_test(NAME control-local-path-policy COMMAND oscairn-local-socket-test $<TARGET_FILE:oscairn-control-fixture> --path-policy)
add_test(NAME control-local-path COMMAND oscairn-local-socket-test $<TARGET_FILE:oscairn-control-fixture> --named)
set_tests_properties(control-local-path-policy control-local-path PROPERTIES TIMEOUT 30)
set_tests_properties(control-local-stream PROPERTIES TIMEOUT 90) # the apps block waits out the let-go bounds (7 s)
set_tests_properties(control-local-path PROPERTIES SKIP_RETURN_CODE 77)

add_test(NAME control-prepared-instances COMMAND oscairn-local-socket-test $<TARGET_FILE:kick-clap-fixture-normal> --instances)
set_tests_properties(control-prepared-instances PROPERTIES TIMEOUT 30)
add_test(NAME control-not-blocked COMMAND oscairn-local-socket-test $<TARGET_FILE:kick-clap-fixture-normal> --busy)
add_test(NAME control-not-blocked-taken COMMAND oscairn-local-socket-test $<TARGET_FILE:kick-clap-fixture-normal> --busy-taken)
add_test(NAME control-not-blocked-failing COMMAND oscairn-local-socket-test $<TARGET_FILE:kick-clap-fixture-normal> --busy-failing)
add_test(NAME control-not-blocked-app COMMAND oscairn-local-socket-test $<TARGET_FILE:kick-clap-fixture-normal> --busy-app)
set_tests_properties(control-not-blocked control-not-blocked-taken control-not-blocked-failing control-not-blocked-app PROPERTIES TIMEOUT 60)
set_tests_properties(control-not-blocked-app PROPERTIES SKIP_RETURN_CODE 77) # Windows: no app connections yet
add_test(NAME control-native-sounds COMMAND oscairn-local-socket-test $<TARGET_FILE:oscairn_basic_synth> --sounds)
set_tests_properties(control-native-sounds PROPERTIES TIMEOUT 30)

add_executable(oscairn-sound-management-test tests/sound_management.cpp)
target_link_libraries(oscairn-sound-management-test PRIVATE oscairn_control_json)
target_include_directories(oscairn-sound-management-test SYSTEM PRIVATE third_party)
add_test(NAME control-sound-management COMMAND oscairn-sound-management-test)
if(OSCAIRN_LV2 AND OSCAIRN_LV2_SOURCE_DIR)
    add_test(NAME control-sound-management-lv2 COMMAND oscairn-sound-management-test
        "${PROJECT_BINARY_DIR}/core/lv2-host/tests/upstream sampler.lv2" "${PROJECT_BINARY_DIR}/core/lv2-host/tests/test fixture.lv2")
    set_tests_properties(control-sound-management-lv2 PROPERTIES TIMEOUT 30)
endif()

if(OSCAIRN_LV2 AND OSCAIRN_LV2_SOURCE_DIR)
    add_test(NAME control-remote-properties COMMAND oscairn-local-socket-test
        "${PROJECT_BINARY_DIR}/core/lv2-host/tests/upstream sampler.lv2" --properties)
    set_tests_properties(control-remote-properties PROPERTIES TIMEOUT 30)
endif()

add_test(NAME control-native-effects COMMAND oscairn-local-socket-test $<TARGET_FILE:oscairn_basic_synth> --effects $<TARGET_FILE:oscairn-test-delay>)
set_tests_properties(control-native-effects PROPERTIES TIMEOUT 30)
add_test(NAME control-remote-parts COMMAND oscairn-local-socket-test $<TARGET_FILE:oscairn_basic_synth> --parts $<TARGET_FILE:oscairn-test-delay>)
set_tests_properties(control-remote-parts PROPERTIES TIMEOUT 30)

if(NOT CMAKE_CROSSCOMPILING)
    add_custom_target(oscairn_package_sign ALL COMMAND ${CMAKE_COMMAND} -E env RUSTUP_TOOLCHAIN=${OSCAIRN_RUST_VERSION}
        ${SAMPLEPACK_CARGO} build --release --locked ${core_cargo_source} -p oscairn-package ${package_sanitized} --bin oscairn-sign --target-dir "${CMAKE_BINARY_DIR}/package-cargo"
        WORKING_DIRECTORY "${PROJECT_SOURCE_DIR}/core/package/rust" BYPRODUCTS "${package_sign}" COMMENT "cargo build oscairn-sign" VERBATIM)
endif()
if(Python3_Interpreter_FOUND AND NOT CMAKE_CROSSCOMPILING)
    add_custom_command(
        OUTPUT ${control_app_fixture_outputs}
        COMMAND ${Python3_EXECUTABLE} "${CMAKE_CURRENT_SOURCE_DIR}/tests/app_fixture.py" "${package_sign}" "${control_app_fixture_dir}"
        DEPENDS "${CMAKE_CURRENT_SOURCE_DIR}/tests/app_fixture.py" oscairn_package_sign
        COMMENT "make the signed app replay fixtures" VERBATIM)
    add_custom_target(oscairn-app-fixtures ALL DEPENDS ${control_app_fixture_outputs})
endif()
if(TARGET oscairn-app-fixtures)
    add_dependencies(oscairn-replay oscairn-app-fixtures)
    add_dependencies(oscairn_control_rust oscairn-app-fixtures)
endif()
# versions.rs, plugin_check.rs, archives.rs and sound_assets.rs look for these beside the fixtures they are given.
if(TARGET oscairn_control_rust)
    foreach(fixture kick-clap-fixture-v2 kick-clap-fixture-v2_changed kick-clap-fixture-v2_ports kick-clap-fixture-v2_hang kick-clap-fixture-v2_hog oscairn-sample-fixture-v2 samplepack_cli oscairn_basic_synth oscairn_splitters oscairn-test-sampler)
        if(TARGET ${fixture})
            add_dependencies(oscairn_control_rust ${fixture})
        endif()
    endforeach()
endif()

add_executable(oscairn-libraries-test tests/libraries.cpp)
target_link_libraries(oscairn-libraries-test PRIVATE oscairn_control)
add_test(NAME control-libraries COMMAND oscairn-libraries-test "${package_sign}"
    $<TARGET_FILE:oscairn_basic_synth> $<TARGET_FILE:oscairn-test-delay> $<TARGET_FILE:oscairn_splitters> $<TARGET_FILE:oscairn-test-sequencer>
    $<TARGET_FILE:oscairn_transpose> $<TARGET_FILE:oscairn_midi_delay> $<TARGET_FILE:kick-clap-fixture-normal>)
set_tests_properties(control-libraries PROPERTIES TIMEOUT 120)
if(OSCAIRN_POSIX_HOST) # RFC 0041: fork and file modes; then the plugin worker (step 7)
add_executable(oscairn-archives-test tests/archives.cpp)
target_include_directories(oscairn-archives-test SYSTEM PRIVATE third_party)
target_link_libraries(oscairn-archives-test PRIVATE oscairn_control)
add_test(NAME control-archives COMMAND oscairn-archives-test $<TARGET_FILE:kick-clap-fixture-normal> "${package_sign}" $<TARGET_FILE:oscairn_splitters> $<TARGET_FILE:oscairn-test-sampler>)
# The independent review's cases (RFC 0043): claims, a failed swap, crashes at each step, worker isolation.
add_executable(oscairn-moves-review-test tests/moves_review.cpp)
target_link_libraries(oscairn-moves-review-test PRIVATE oscairn_control)
if(TARGET oscairn_package_sign) # not made when cross compiling (above)
    add_dependencies(oscairn-moves-review-test oscairn_package_sign)
endif()
add_dependencies(oscairn-moves-review-test oscairn-plugin-worker kick-clap-fixture-v2 kick-clap-fixture-v2_hang kick-clap-fixture-v2_hog)
add_test(NAME control-moves-review COMMAND oscairn-moves-review-test $<TARGET_FILE:kick-clap-fixture-normal> $<TARGET_FILE:kick-clap-fixture-v2> "${package_sign}")
add_test(NAME control-moves-review-isolation COMMAND oscairn-moves-review-test $<TARGET_FILE:kick-clap-fixture-normal> $<TARGET_FILE:kick-clap-fixture-v2> "${package_sign}"
    isolation $<TARGET_FILE:kick-clap-fixture-v2_hang> $<TARGET_FILE:kick-clap-fixture-v2_hog>)
set_tests_properties(control-moves-review PROPERTIES TIMEOUT 300)
set_tests_properties(control-moves-review-isolation PROPERTIES TIMEOUT 300 ENVIRONMENT "OSCAIRN_WORKER_MEMORY_MB=256")
endif()
if(Python3_Interpreter_FOUND)
    # The package repository template's index builder (RFC 0031), signed with oscairn-sign.
    add_test(NAME package-repository-index COMMAND "${Python3_EXECUTABLE}" "${PROJECT_SOURCE_DIR}/tools/package-repository/test_build_index.py" "${package_sign}")
    set_tests_properties(package-repository-index PROPERTIES TIMEOUT 120)
    if(UNIX) # the publish job's own scripts, in bash with a stand-in gh
        add_test(NAME package-repository-publish COMMAND "${Python3_EXECUTABLE}" "${PROJECT_SOURCE_DIR}/tools/package-repository/test_publish.py")
        set_tests_properties(package-repository-publish PROPERTIES TIMEOUT 120)
    endif()
    # Its checks of revoked.json, at least as strict as a device's reading of the list.
    add_test(NAME package-repository-revocations COMMAND "${Python3_EXECUTABLE}" "${PROJECT_SOURCE_DIR}/tools/package-repository/template/scripts/test_revocations.py" "${package_sign}")
    set_tests_properties(package-repository-revocations PROPERTIES TIMEOUT 300)
    if(NOT CMAKE_CROSSCOMPILING)
        # What the index says of a package's parts (RFC 0050), and the rules across a repository's releases.
        add_test(NAME package-repository-index-4 COMMAND "${Python3_EXECUTABLE}" "${PROJECT_SOURCE_DIR}/tools/package-repository/test_build_index_v4.py" "${package_sign}")
        set_tests_properties(package-repository-index-4 PROPERTIES TIMEOUT 300)
        # Installing packages with parts (RFC 0050) from a file and from a repository, each install rule, through RPC.
        add_test(NAME control-package-parts COMMAND "${Python3_EXECUTABLE}" "${CMAKE_CURRENT_SOURCE_DIR}/tests/package_parts.py" $<TARGET_FILE:oscairn-json-rpc-test> $<TARGET_FILE:oscairn_basic_synth>
            "${package_sign}" "${PROJECT_SOURCE_DIR}/tools/package-repository/template/scripts/build-index.py" $<TARGET_FILE:kick-clap-fixture-normal>)
        set_tests_properties(control-package-parts PROPERTIES TIMEOUT 300)
        # Apps in packages (RFC 0022 step 5): installed, updated, rolled back and removed, each rule, through RPC.
        add_test(NAME control-app-install COMMAND "${Python3_EXECUTABLE}" "${CMAKE_CURRENT_SOURCE_DIR}/tests/app_install.py" $<TARGET_FILE:oscairn-json-rpc-test> $<TARGET_FILE:oscairn_basic_synth> "${package_sign}"
            "${PROJECT_SOURCE_DIR}/tools/package-repository/template/scripts/build-index.py")
        set_tests_properties(control-app-install PROPERTIES TIMEOUT 300)
    endif()
    # Installing from a repository that index builder made (RFC 0031 step 1), through RPC.
    add_test(NAME control-repository COMMAND "${Python3_EXECUTABLE}" "${CMAKE_CURRENT_SOURCE_DIR}/tests/repository.py" $<TARGET_FILE:oscairn-json-rpc-test> $<TARGET_FILE:oscairn_basic_synth>
        "${package_sign}" $<TARGET_FILE:kick-clap-fixture-normal> "${PROJECT_SOURCE_DIR}/tools/package-repository/template/scripts/build-index.py")
    set_tests_properties(control-repository PROPERTIES TIMEOUT 120)
    # Packages that need packages, of any kind, installed in order from a repository (dependencies.packages).
    add_test(NAME control-package-dependencies COMMAND "${Python3_EXECUTABLE}" "${CMAKE_CURRENT_SOURCE_DIR}/tests/package_dependencies.py" $<TARGET_FILE:oscairn-json-rpc-test> $<TARGET_FILE:oscairn_basic_synth>
        "${package_sign}" $<TARGET_FILE:kick-clap-fixture-normal> "${PROJECT_SOURCE_DIR}/tools/package-repository/template/scripts/build-index.py"
        "${CMAKE_CURRENT_SOURCE_DIR}/types/org.oscairn.sample-types/sample.json")
    set_tests_properties(control-package-dependencies PROPERTIES TIMEOUT 120)
    # Removing an installed package of any kind: what uses it, and what nothing else would use (packages.removal, packages.uninstall).
    add_test(NAME control-package-removal COMMAND "${Python3_EXECUTABLE}" "${CMAKE_CURRENT_SOURCE_DIR}/tests/package_removal.py" $<TARGET_FILE:oscairn-json-rpc-test> $<TARGET_FILE:oscairn_basic_synth>
        "${package_sign}" $<TARGET_FILE:kick-clap-fixture-normal>)
    set_tests_properties(control-package-removal PROPERTIES TIMEOUT 120)
    # The packages that come with a release, from a repository snapshot (RFC 0031).
    add_test(NAME control-preinstall COMMAND "${Python3_EXECUTABLE}" "${CMAKE_CURRENT_SOURCE_DIR}/tests/preinstall.py" "${package_sign}" $<TARGET_FILE:kick-clap-fixture-normal>
        "${PROJECT_SOURCE_DIR}/tools/package-repository/template/scripts/build-index.py" $<TARGET_FILE:oscairn-json-rpc-test> $<TARGET_FILE:oscairn_basic_synth>)
    set_tests_properties(control-preinstall PROPERTIES TIMEOUT 120)
endif()
# For third-party plugins (tested here on two of ours): a plugin through the library, an archive and the store.
add_executable(oscairn-plugin-check tests/plugin_check.cpp)
target_link_libraries(oscairn-plugin-check PRIVATE oscairn_control)
target_include_directories(oscairn-plugin-check SYSTEM PRIVATE third_party src)
target_compile_definitions(oscairn-plugin-check PRIVATE OSCAIRN_SAMPLE_TYPES_DIR="${CMAKE_CURRENT_SOURCE_DIR}/types/org.oscairn.sample-types")
# Its widget checker (RFC 0051, #625): the UI this build makes, when it is built with widgets (ui/CMakeLists.txt).
if(OSCAIRN_UI AND OSCAIRN_UI_WIDGETS AND NOT CMAKE_CROSSCOMPILING)
    target_compile_definitions(oscairn-plugin-check PRIVATE OSCAIRN_UI_BINARY="${CMAKE_BINARY_DIR}/ui-cargo/release/oscairn-ui${CMAKE_EXECUTABLE_SUFFIX}")
endif()
# The tests run the tool of the control layer that is built: the Rust one (rust/src/bin) unless this is a C++ or sanitizer build.
if(OSCAIRN_CONTROL STREQUAL "rust" AND NOT CMAKE_CROSSCOMPILING AND NOT CMAKE_CXX_FLAGS MATCHES "-fsanitize")
    set(OSCAIRN_PLUGIN_CHECK "${control_cargo_dir}/release/oscairn-plugin-check${CMAKE_EXECUTABLE_SUFFIX}" CACHE INTERNAL "")
else()
    set(OSCAIRN_PLUGIN_CHECK $<TARGET_FILE:oscairn-plugin-check> CACHE INTERNAL "")
endif()

# RFC 0052 slice 11b: refused packages for the package type, extension and set_item(NULL) rules.
add_executable(oscairn-plugin-check-package-test tests/plugin_check_package.cpp)
target_link_libraries(oscairn-plugin-check-package-test PRIVATE oscairn_control)
add_dependencies(oscairn-plugin-check-package-test oscairn-plugin-check kick-clap-fixture-normal)
add_test(NAME control-plugin-check COMMAND oscairn-plugin-check-package-test "${OSCAIRN_PLUGIN_CHECK}" $<TARGET_FILE:kick-clap-fixture-normal>)
set_tests_properties(control-plugin-check PROPERTIES TIMEOUT 120)
# Where a loaded build is (src/build_paths.h): Windows' \\?\ prefix, separators, a folder written another way.
add_executable(oscairn-build-paths-test tests/build_paths.cpp)
target_include_directories(oscairn-build-paths-test PRIVATE src)
add_test(NAME control-build-paths COMMAND oscairn-build-paths-test)
# A note effect is checked for the notes it sends, an audio effect for sound.
add_test(NAME control-plugin-check-note-effect COMMAND "${OSCAIRN_PLUGIN_CHECK}" $<TARGET_FILE:oscairn_transpose> org.oscairn.transpose effect)
# A note effect's edit is checked by the notes it sends (here transposed a fourth), as it makes no sound.
add_test(NAME control-plugin-check-note-effect-edit COMMAND "${OSCAIRN_PLUGIN_CHECK}" $<TARGET_FILE:oscairn_transpose> org.oscairn.transpose effect --param 1=5)
# clap.render: a plugin that renders differently unless told offline (KICK_FIXTURE_RENDER_DRIFT) passes because the check tells it
# offline, and says so; one with a hard real-time requirement is rendered in real time, and says so.
add_test(NAME control-plugin-check-render-offline COMMAND "${OSCAIRN_PLUGIN_CHECK}" $<TARGET_FILE:kick-clap-fixture-normal> org.kick.test.synth synth)
set_tests_properties(control-plugin-check-render-offline PROPERTIES TIMEOUT 120
    ENVIRONMENT "KICK_FIXTURE_RENDER_DRIFT=1" PASS_REGULAR_EXPRESSION "render mode: clap.render offline.*render there differs by rms 0 \\(0: identical\\).*PASSED")
add_test(NAME control-plugin-check-render-hard-realtime COMMAND "${OSCAIRN_PLUGIN_CHECK}" $<TARGET_FILE:kick-clap-fixture-normal> org.kick.test.synth synth)
set_tests_properties(control-plugin-check-render-hard-realtime PROPERTIES TIMEOUT 120
    ENVIRONMENT "KICK_FIXTURE_RENDER_DRIFT=1;KICK_FIXTURE_HARD_REALTIME=1" PASS_REGULAR_EXPRESSION "render mode: real time, as before \\(clap.render says it has a hard real-time requirement\\)")
# A read-only parameter is an output: one that changes between instances does not fail "every parameter as saved", and is listed.
add_test(NAME control-plugin-check-read-only COMMAND "${OSCAIRN_PLUGIN_CHECK}" $<TARGET_FILE:kick-clap-fixture-normal> org.kick.test.synth synth)
set_tests_properties(control-plugin-check-read-only PROPERTIES TIMEOUT 120
    ENVIRONMENT "KICK_FIXTURE_READONLY_DRIFT=1" PASS_REGULAR_EXPRESSION "read-only parameter 99 \\(Read only\\) opened again: .*PASSED")
# RFC 0048's layout files (docs/layout-file.md): a valid FM-like layout passes, and a schema,
# parameter-resolution, rich-view, screen-mode or element error is refused with its message.
add_executable(oscairn-layout-check tests/layout_check.cpp)
target_link_libraries(oscairn-layout-check PRIVATE oscairn_control)
# The host's own layout file, the PART page's (#531), checked as a plugin's is.
target_compile_definitions(oscairn-layout-check PRIVATE OSCAIRN_PART_LAYOUT="${PROJECT_SOURCE_DIR}/ui/layouts/part.json")
add_test(NAME control-layout-check COMMAND oscairn-layout-check)
set_tests_properties(control-layout-check PROPERTIES TIMEOUT 60)
# The document's elements table and the schema name the same elements, and the schema takes a stepper
# and a range while refusing one without its parameter or high end (docs/layout-file.md).
if(Python3_Interpreter_FOUND)
    add_test(NAME control-layout-docs COMMAND "${Python3_EXECUTABLE}" "${CMAKE_CURRENT_SOURCE_DIR}/tests/layout_docs.py")
endif()
# RFC 0025's CPU estimates: a stall or a burst does not spoil them, and a spoiled one can be forgotten.
# RFC 0025's admission per core: parallel parts spread over the cores, a chain within one block, uncertain figures allowed.
add_executable(oscairn-admission-test tests/admission.cpp)
target_link_libraries(oscairn-admission-test PRIVATE oscairn_control)
add_test(NAME control-admission COMMAND oscairn-admission-test $<TARGET_FILE:kick-clap-fixture-normal>)
# Issue 360: apps kept in memory (reserved, locked), let go before a Performance switch's steps, the refusal that names them.
add_executable(oscairn-apps-kept-test tests/apps_kept.cpp)
target_link_libraries(oscairn-apps-kept-test PRIVATE oscairn_control)
add_test(NAME control-apps-kept COMMAND oscairn-apps-kept-test $<TARGET_FILE:kick-clap-fixture-normal>)
set_tests_properties(control-apps-kept PROPERTIES TIMEOUT 60)
if(OSCAIRN_POSIX_HOST) # RFC 0041 step 7: the plugin worker
add_executable(oscairn-estimates-test tests/estimates.cpp)
target_link_libraries(oscairn-estimates-test PRIVATE oscairn_control_json oscairn_control)
add_test(NAME control-estimates COMMAND oscairn-estimates-test $<TARGET_FILE:oscairn-plugin-worker> $<TARGET_FILE:kick-clap-fixture-normal> $<TARGET_FILE:oscairn-voice-fixture>)
set_tests_properties(control-estimates PROPERTIES TIMEOUT 120)
if(CMAKE_CXX_FLAGS MATCHES "-fsanitize")
    target_compile_definitions(oscairn-estimates-test PRIVATE OSCAIRN_SANITIZED=1)
    set_tests_properties(control-estimates PROPERTIES TIMEOUT 600)
endif()
endif()

# Given relative to the working folder, as a packager types it.
# The widget check (RFC 0051, #625) run by the plugin check on every platform (sdk/rust/ has its other cases, POSIX only): one
# widget passes and one is refused, by its file and line.
if(OSCAIRN_UI AND OSCAIRN_UI_WIDGETS AND NOT CMAKE_CROSSCOMPILING)
    set(widget_bundle "${CMAKE_CURRENT_BINARY_DIR}/widget-check-bundle")
    set(widget_head "import { OscairnWidget } from \"@oscairn/widget-1.slint\";\nexport component W inherits OscairnWidget {\n")
    file(WRITE "${widget_bundle}/Layouts/widgets/plain.slint" "${widget_head}}\n")
    file(WRITE "${widget_bundle}/Layouts/widgets/ticks.slint" "${widget_head}    Timer { interval: 1s; }\n}\n")
    set(widget_rest "\"component\":\"W\",\"api\":1,\"parameters\":[{\"id\":7}],\"fallback\":{\"element\":\"knob\",\"parameter\":{\"id\":7}},\"place\":{\"w\":4,\"h\":2,\"y\":0,\"x\"")
    file(WRITE "${widget_bundle}/Layouts/w.json" "{\"format\":\"oscairn.layout\",\"version\":2,\"screen\":{\"mode\":\"compact\",\"min\":{\"width\":320,\"height\":240}},\"pages\":[{\"id\":\"main\",\"elements\":[{\"element\":\"widget\",\"source\":\"widgets/plain.slint\",${widget_rest}:0}},{\"element\":\"widget\",\"source\":\"widgets/ticks.slint\",${widget_rest}:4}}]}]}")
    add_test(NAME control-plugin-check-widgets-setup COMMAND ${CMAKE_COMMAND} -E copy $<TARGET_FILE:kick-clap-fixture-normal> "${widget_bundle}/fixture.clap")
    add_test(NAME control-plugin-check-widgets COMMAND "${OSCAIRN_PLUGIN_CHECK}" "${widget_bundle}/fixture.clap" org.kick.test.synth synth)
    set_tests_properties(control-plugin-check-widgets-setup PROPERTIES FIXTURES_SETUP widget_bundle)
    set_tests_properties(control-plugin-check-widgets PROPERTIES FIXTURES_REQUIRED widget_bundle TIMEOUT 120 PASS_REGULAR_EXPRESSION
        "ok: widget w.json/pages/0/elements/0 widgets/plain.slint \\(W\\) compiles.*FAIL: widget w.json/pages/0/elements/1 widgets/ticks.slint \\(W\\): ticks.slint:3: a widget may not run a timer")
endif()
add_test(NAME control-plugin-check-audio-effect COMMAND "${OSCAIRN_PLUGIN_CHECK}" ./$<TARGET_FILE_NAME:oscairn-test-delay> org.oscairn.delay effect
    WORKING_DIRECTORY $<TARGET_FILE_DIR:oscairn-test-delay>)
set_tests_properties(control-plugin-check-note-effect control-plugin-check-note-effect-edit control-plugin-check-audio-effect PROPERTIES TIMEOUT 60)
# RFC 0043 step 5: --state-from, the machine check of a publisher's claim, on the test synth at versions 1 and 2:
# a version 2 that reads 1's state passes; one that reads a parameter differently fails naming it; one that sounds
# different fails without --sound-changes and passes, reporting it, with; one with other ports fails naming them.
add_test(NAME control-plugin-check-state-from COMMAND "${OSCAIRN_PLUGIN_CHECK}" $<TARGET_FILE:kick-clap-fixture-v2> org.kick.test.synth synth
    --state-from $<TARGET_FILE:kick-clap-fixture-normal> 1 --param 7=0.8)
add_test(NAME control-plugin-check-state-from-changed COMMAND "${OSCAIRN_PLUGIN_CHECK}" $<TARGET_FILE:kick-clap-fixture-v2_changed> org.kick.test.synth synth
    --state-from $<TARGET_FILE:kick-clap-fixture-normal> 1 --param 7=0.8)
add_test(NAME control-plugin-check-state-from-sound COMMAND "${OSCAIRN_PLUGIN_CHECK}" $<TARGET_FILE:kick-clap-fixture-v2_sound> org.kick.test.synth synth
    --state-from $<TARGET_FILE:kick-clap-fixture-normal> 1 --param 7=0.8)
add_test(NAME control-plugin-check-state-from-sound-changes COMMAND "${OSCAIRN_PLUGIN_CHECK}" $<TARGET_FILE:kick-clap-fixture-v2_sound> org.kick.test.synth synth
    --state-from $<TARGET_FILE:kick-clap-fixture-normal> 1 --param 7=0.8 --sound-changes)
add_test(NAME control-plugin-check-state-from-ports COMMAND "${OSCAIRN_PLUGIN_CHECK}" $<TARGET_FILE:kick-clap-fixture-v2_ports> org.kick.test.synth synth
    --state-from $<TARGET_FILE:kick-clap-fixture-normal> 1)
# A silent test state proves nothing: the fixture's gain at 0 is silence, so that state fails instead of passing.
add_test(NAME control-plugin-check-state-from-silent COMMAND "${OSCAIRN_PLUGIN_CHECK}" $<TARGET_FILE:kick-clap-fixture-v2> org.kick.test.synth synth
    --state-from $<TARGET_FILE:kick-clap-fixture-normal> 1 --param 7=0)
# An added parameter: neutral at its default (45, sits at 0, the render the same) passes with a note; one that sits at .5 and halves the level fails on the render.
add_test(NAME control-plugin-check-state-from-added COMMAND "${OSCAIRN_PLUGIN_CHECK}" $<TARGET_FILE:kick-clap-fixture-v2_added> org.kick.test.synth synth
    --state-from $<TARGET_FILE:kick-clap-fixture-normal> 1 --param 7=0.8)
add_test(NAME control-plugin-check-state-from-added-loud COMMAND "${OSCAIRN_PLUGIN_CHECK}" $<TARGET_FILE:kick-clap-fixture-v2_added_loud> org.kick.test.synth synth
    --state-from $<TARGET_FILE:kick-clap-fixture-normal> 1 --param 7=0.8)
# A plugin whose notes are random from a seed set at state load: the moved state's first render after loading is compared
# with the old build's first render after loading, so it passes; a second render would play other levels and fail.
add_test(NAME control-plugin-check-state-from-note-random COMMAND "${OSCAIRN_PLUGIN_CHECK}" $<TARGET_FILE:kick-clap-fixture-v2> org.kick.test.synth synth
    --state-from $<TARGET_FILE:kick-clap-fixture-normal> 1 --param 7=0.8)
set_tests_properties(control-plugin-check-state-from-note-random PROPERTIES TIMEOUT 120 ENVIRONMENT KICK_FIXTURE_NOTE_RANDOM=1)
# A plugin that keeps ringing for seconds without reporting sleep (a long reverb): each render the check compares is a Session
# of its own, so the old render's retired instances do not play into the new one (#781).
add_test(NAME control-plugin-check-state-from-long-tail COMMAND "${OSCAIRN_PLUGIN_CHECK}" $<TARGET_FILE:kick-clap-fixture-v2> org.kick.test.synth synth
    --state-from $<TARGET_FILE:kick-clap-fixture-normal> 1 --param 7=0.8)
set_tests_properties(control-plugin-check-state-from-long-tail PROPERTIES TIMEOUT 120 ENVIRONMENT KICK_FIXTURE_LONG_TAIL=1)
set_tests_properties(control-plugin-check-state-from-added PROPERTIES PASS_REGULAR_EXPRESSION "note: the defaults: new parameter 45 \\(Added\\) at its default.*PASSED")
set_tests_properties(control-plugin-check-state-from-added-loud PROPERTIES PASS_REGULAR_EXPRESSION "FAIL: the defaults: renders the same as 1 within -60 dB")
# The version is the plugin's own, not a package's: a version it does not have in that build is refused, naming the right one.
add_test(NAME control-plugin-check-state-from-package-version COMMAND "${OSCAIRN_PLUGIN_CHECK}" $<TARGET_FILE:kick-clap-fixture-v2> org.kick.test.synth synth
    --state-from $<TARGET_FILE:kick-clap-fixture-normal> 0.3.8)
set_tests_properties(control-plugin-check-state-from-package-version PROPERTIES PASS_REGULAR_EXPRESSION "FAIL: give the plugin's own version, not the package's: org.kick.test.synth is 1 in that archive, not 0.3.8")
set_tests_properties(control-plugin-check-state-from-added control-plugin-check-state-from-added-loud control-plugin-check-state-from-package-version PROPERTIES TIMEOUT 120)
if(Python3_Interpreter_FOUND)
    # --state with --state-from: a fixture silent by default fails on its defaults and passes on a state that sounds.
    add_test(NAME control-plugin-check-state-from-state COMMAND "${Python3_EXECUTABLE}" "${CMAKE_CURRENT_SOURCE_DIR}/tests/plugin_check_state.py"
        "${OSCAIRN_PLUGIN_CHECK}" $<TARGET_FILE:kick-clap-fixture-normal> $<TARGET_FILE:kick-clap-fixture-v2>)
    set_tests_properties(control-plugin-check-state-from-state PROPERTIES TIMEOUT 300)
endif()
set_tests_properties(control-plugin-check-state-from-silent PROPERTIES PASS_REGULAR_EXPRESSION "FAIL: with every --param: the test state is silent in 1" TIMEOUT 120)
set_tests_properties(control-plugin-check-state-from-ports PROPERTIES PASS_REGULAR_EXPRESSION "FAIL: the defaults: moves to 2: refused .*ports are not the same in 2")
set_tests_properties(control-plugin-check-state-from-changed PROPERTIES PASS_REGULAR_EXPRESSION "FAIL: with every --param: parameter 7 \\(Gain\\) reads 0.400000 in 2, 0.800000 in 1")
set_tests_properties(control-plugin-check-state-from-sound PROPERTIES PASS_REGULAR_EXPRESSION "FAIL: the defaults: renders the same as 1 within -60 dB")
set_tests_properties(control-plugin-check-state-from control-plugin-check-state-from-changed control-plugin-check-state-from-sound control-plugin-check-state-from-sound-changes control-plugin-check-state-from-ports PROPERTIES TIMEOUT 120)

if(OSCAIRN_POSIX_HOST) # RFC 0041: its fixtures (core/CMakeLists.txt, past the POSIX cutoff), the plugin worker
# An effect with a side input, silent without a signal there (#830), and one with a mono side input beside its main one:
# the check feeds them, saved, exported, installed and with --state-from too.
add_test(NAME control-plugin-check-sidechain COMMAND "${OSCAIRN_PLUGIN_CHECK}" $<TARGET_FILE:oscairn-audio-fixture> org.oscairn.test.vocoder effect)
add_test(NAME control-plugin-check-sidechain-mono COMMAND "${OSCAIRN_PLUGIN_CHECK}" $<TARGET_FILE:oscairn-audio-fixture> org.oscairn.test.audio-ports effect)
set_tests_properties(control-plugin-check-sidechain control-plugin-check-sidechain-mono PROPERTIES TIMEOUT 60)
add_executable(oscairn-parts-test tests/parts.cpp)
target_include_directories(oscairn-parts-test PRIVATE ../clap-host/tests)
target_link_libraries(oscairn-parts-test PRIVATE oscairn_control)
add_test(NAME control-parts COMMAND oscairn-parts-test
    $<TARGET_FILE:kick-clap-fixture-normal> $<TARGET_FILE:oscairn-audio-fixture> $<TARGET_FILE:oscairn-test-delay> $<TARGET_FILE:oscairn_splitters> $<TARGET_FILE:oscairn_transpose> $<TARGET_FILE:oscairn-follower-fixture> $<TARGET_FILE:oscairn-voice-fixture>)
set_tests_properties(control-parts PROPERTIES TIMEOUT 60)
# How two devices' pedals reach parts (every pedal by default, "own", two pedals together, "none"), as the
# engine core's note router delivers them by each part's receive setting.
foreach(pending other-device own two-pedals none live)
    add_test(NAME control-parts-pedals-${pending} COMMAND oscairn-parts-test
        $<TARGET_FILE:kick-clap-fixture-normal> $<TARGET_FILE:oscairn-audio-fixture> $<TARGET_FILE:oscairn-test-delay> $<TARGET_FILE:oscairn_splitters> $<TARGET_FILE:oscairn_transpose> $<TARGET_FILE:oscairn-follower-fixture> $<TARGET_FILE:oscairn-voice-fixture> --pending-pedals ${pending})
    set_tests_properties(control-parts-pedals-${pending} PROPERTIES TIMEOUT 60)
endforeach()
if(UNIX) # a ports split's plugin in a worker, told its ports, and again after a restart
    add_test(NAME control-parts-ports-workers COMMAND oscairn-parts-test
        $<TARGET_FILE:kick-clap-fixture-normal> $<TARGET_FILE:oscairn-audio-fixture> $<TARGET_FILE:oscairn-test-delay> $<TARGET_FILE:oscairn_splitters> $<TARGET_FILE:oscairn_transpose> $<TARGET_FILE:oscairn-follower-fixture> $<TARGET_FILE:oscairn-voice-fixture> --ports-workers)
    set_tests_properties(control-parts-ports-workers PROPERTIES TIMEOUT 120 ENVIRONMENT "OSCAIRN_PLUGIN_WORKER=$<TARGET_FILE:oscairn-plugin-worker>;OSCAIRN_PLUGIN_SCAN=$<TARGET_FILE:oscairn-plugin-scan>;OSCAIRN_WORKER_BUDGET_US=50000")
endif()
if(CMAKE_CXX_FLAGS MATCHES "-fsanitize")
    set_tests_properties(control-parts PROPERTIES TIMEOUT 600) # 330 s under a local ThreadSanitizer build
endif()
endif()

# RFC 0011's controls driven by plugin lanes, flattened into the graph; again with every plugin in a worker.
add_executable(oscairn-control-source-test tests/control_source.cpp)
target_link_libraries(oscairn-control-source-test PRIVATE oscairn_control)
add_test(NAME control-source COMMAND oscairn-control-source-test $<TARGET_FILE:oscairn-test-sequencer> $<TARGET_FILE:kick-clap-fixture-normal> $<TARGET_FILE:oscairn_lfo> $<TARGET_FILE:oscairn_basic_synth>)
set_tests_properties(control-source PROPERTIES TIMEOUT 120)
if(OSCAIRN_POSIX_HOST) # RFC 0041 step 7: the plugin worker
add_test(NAME control-source-workers COMMAND oscairn-control-source-test $<TARGET_FILE:oscairn-test-sequencer> $<TARGET_FILE:kick-clap-fixture-normal> $<TARGET_FILE:oscairn_lfo> $<TARGET_FILE:oscairn_basic_synth>)
set_tests_properties(control-source-workers PROPERTIES TIMEOUT 120 ENVIRONMENT "OSCAIRN_PLUGIN_WORKER=$<TARGET_FILE:oscairn-plugin-worker>;OSCAIRN_PLUGIN_SCAN=$<TARGET_FILE:oscairn-plugin-scan>;OSCAIRN_WORKER_BUDGET_US=50000")
endif()

# Motion sequences (#564) in a Performance: the motion sequencer's lanes through controls; again in workers.
add_executable(oscairn-motion-test tests/motion.cpp)
target_link_libraries(oscairn-motion-test PRIVATE oscairn_control)
add_dependencies(oscairn-motion-test oscairn_motion_sequencer)
add_test(NAME control-motion COMMAND oscairn-motion-test $<TARGET_FILE:oscairn_motion_sequencer> $<TARGET_FILE:kick-clap-fixture-normal>)
set_tests_properties(control-motion PROPERTIES TIMEOUT 120)
if(OSCAIRN_POSIX_HOST)
add_test(NAME control-motion-workers COMMAND oscairn-motion-test $<TARGET_FILE:oscairn_motion_sequencer> $<TARGET_FILE:kick-clap-fixture-normal>)
set_tests_properties(control-motion-workers PROPERTIES TIMEOUT 120 ENVIRONMENT "OSCAIRN_PLUGIN_WORKER=$<TARGET_FILE:oscairn-plugin-worker>;OSCAIRN_PLUGIN_SCAN=$<TARGET_FILE:oscairn-plugin-scan>;OSCAIRN_WORKER_BUDGET_US=50000")
endif()

if(OSCAIRN_POSIX_HOST) # RFC 0041: socketpair and mkdtemp; the plugin worker (step 7)
add_executable(oscairn-controller-input-test tests/controller_input.cpp)
target_include_directories(oscairn-controller-input-test PRIVATE ../clap-host/tests)
target_link_libraries(oscairn-controller-input-test PRIVATE oscairn_control_socket)
add_test(NAME control-controller-input COMMAND oscairn-controller-input-test $<TARGET_FILE:kick-clap-fixture-normal>)
add_test(NAME control-wheels COMMAND oscairn-controller-input-test $<TARGET_FILE:kick-clap-fixture-normal> --wheels)
add_test(NAME control-wheels-workers COMMAND oscairn-controller-input-test $<TARGET_FILE:kick-clap-fixture-normal> --wheels)
add_test(NAME control-wheels-clap COMMAND oscairn-controller-input-test $<TARGET_FILE:kick-clap-fixture-normal> --wheels-clap) # a plugin that declares both dialects and prefers CLAP
add_test(NAME control-wheels-clap-workers COMMAND oscairn-controller-input-test $<TARGET_FILE:kick-clap-fixture-normal> --wheels-clap)
add_test(NAME control-table-curve COMMAND oscairn-controller-input-test $<TARGET_FILE:kick-clap-fixture-normal> --tables) # converted controller boxes: measured curves, polarity, summing, a stepped switch
add_test(NAME control-controller-ranges COMMAND oscairn-controller-input-test $<TARGET_FILE:kick-clap-fixture-normal> --ranges) # a screen knob on a range stops at its high end
set_tests_properties(control-wheels control-wheels-workers control-wheels-clap control-wheels-clap-workers control-table-curve PROPERTIES TIMEOUT 60)
set_tests_properties(control-wheels-workers control-wheels-clap-workers PROPERTIES ENVIRONMENT "OSCAIRN_PLUGIN_WORKER=$<TARGET_FILE:oscairn-plugin-worker>;OSCAIRN_PLUGIN_SCAN=$<TARGET_FILE:oscairn-plugin-scan>;OSCAIRN_WORKER_BUDGET_US=50000") # the device runs every plugin in a worker
set_tests_properties(control-controller-input PROPERTIES TIMEOUT 60 RUN_SERIAL TRUE) # measures latency: alone, and judged on the best of three runs (see the test)
endif()

add_executable(oscairn-physical-controls-test tests/physical_controls.cpp)
target_link_libraries(oscairn-physical-controls-test PRIVATE oscairn_control)
add_test(NAME control-physical-controls COMMAND oscairn-physical-controls-test $<TARGET_FILE:kick-clap-fixture-normal> $<TARGET_FILE:oscairn-test-delay> $<TARGET_FILE:oscairn_basic_synth>)
set_tests_properties(control-physical-controls PROPERTIES TIMEOUT 60)

add_executable(oscairn-control-surface-test tests/control_surface.cpp)
target_link_libraries(oscairn-control-surface-test PRIVATE oscairn_control)
add_test(NAME control-surface COMMAND oscairn-control-surface-test)

add_executable(oscairn-sounds-test tests/sounds.cpp)
target_include_directories(oscairn-sounds-test PRIVATE ../clap-host/tests)
target_link_libraries(oscairn-sounds-test PRIVATE oscairn_control)
add_test(NAME control-sounds COMMAND oscairn-sounds-test $<TARGET_FILE:kick-clap-fixture-normal> $<TARGET_FILE:oscairn-test-delay>)
set_tests_properties(control-sounds PROPERTIES TIMEOUT 60)

add_executable(oscairn-import-test tests/import.cpp)
target_include_directories(oscairn-import-test PRIVATE ../clap-host/tests)
target_link_libraries(oscairn-import-test PRIVATE oscairn_control)
add_test(NAME control-import COMMAND oscairn-import-test $<TARGET_FILE:kick-clap-fixture-normal> $<TARGET_FILE:oscairn-test-delay>)
set_tests_properties(control-import PROPERTIES TIMEOUT 60)

if(OSCAIRN_POSIX_HOST) # RFC 0041 step 7: the plugin worker
add_executable(oscairn-plugin-failures-test tests/plugin_failures.cpp)
target_link_libraries(oscairn-plugin-failures-test PRIVATE oscairn_control_json)
add_test(NAME control-plugin-failures COMMAND oscairn-plugin-failures-test $<TARGET_FILE:oscairn-plugin-worker> $<TARGET_FILE:kick-clap-fixture-process_crash> $<TARGET_FILE:kick-clap-fixture-normal> $<TARGET_FILE:oscairn-plugin-scan>)
set_tests_properties(control-plugin-failures PROPERTIES TIMEOUT 120) # a hung preset provider takes the scan helper's 15 s

# The Basic Synth holding and declaring 16 MiB a sound, as the Oscairn Analog does (RFC 0025).
add_library(oscairn-growing-synth MODULE tests/growing_synth.cpp)
target_link_libraries(oscairn-growing-synth PRIVATE oscairn_clap_headers)
set_target_properties(oscairn-growing-synth PROPERTIES PREFIX "" SUFFIX ".clap" CXX_VISIBILITY_PRESET hidden VISIBILITY_INLINES_HIDDEN ON)
add_executable(oscairn-worker-sound-memory-test tests/worker_sound_memory.cpp)
target_link_libraries(oscairn-worker-sound-memory-test PRIVATE oscairn_control)
add_test(NAME control-worker-sound-memory COMMAND oscairn-worker-sound-memory-test $<TARGET_FILE:oscairn-plugin-worker> $<TARGET_FILE:oscairn-growing-synth>)
set_tests_properties(control-worker-sound-memory PROPERTIES TIMEOUT 60)
endif()

add_executable(oscairn-undo-test tests/undo.cpp)
target_include_directories(oscairn-undo-test PRIVATE ../clap-host/tests)
target_link_libraries(oscairn-undo-test PRIVATE oscairn_control)
add_test(NAME control-undo COMMAND oscairn-undo-test $<TARGET_FILE:kick-clap-fixture-normal> $<TARGET_FILE:oscairn_splitters>)
set_tests_properties(control-undo PROPERTIES TIMEOUT 60)

add_executable(oscairn-pads-test tests/pads.cpp)
target_include_directories(oscairn-pads-test PRIVATE ../clap-host/tests)
target_link_libraries(oscairn-pads-test PRIVATE oscairn_control)
add_test(NAME control-pads COMMAND oscairn-pads-test $<TARGET_FILE:kick-clap-fixture-normal> $<TARGET_FILE:oscairn_basic_synth>)

add_executable(oscairn-performance-test tests/performance.cpp)
target_include_directories(oscairn-performance-test PRIVATE ../clap-host/tests)
target_link_libraries(oscairn-performance-test PRIVATE oscairn_control)
add_test(NAME control-performance COMMAND oscairn-performance-test
    $<TARGET_FILE:oscairn_basic_synth> $<TARGET_FILE:oscairn-test-delay> $<TARGET_FILE:oscairn-test-sequencer> $<TARGET_FILE:kick-clap-fixture-normal>)
set_tests_properties(control-performance PROPERTIES TIMEOUT 60)
if(CMAKE_CXX_FLAGS MATCHES "-fsanitize")
    set_tests_properties(control-performance PROPERTIES TIMEOUT 600) # 58 to 59 s in CI's ThreadSanitizer job
endif()

if(OSCAIRN_POSIX_HOST)
add_executable(oscairn-dependencies-test tests/dependencies.cpp)
target_link_libraries(oscairn-dependencies-test PRIVATE oscairn_control)
add_test(NAME control-dependencies COMMAND oscairn-dependencies-test $<TARGET_FILE:oscairn-sample-fixture>)
set_tests_properties(control-dependencies PROPERTIES TIMEOUT 120)
endif()
# Issue 475, engine part: Performances prepared ahead in a list, used by the open that matches them.
add_executable(oscairn-warmth-test tests/warmth.cpp)
target_include_directories(oscairn-warmth-test PRIVATE ../clap-host/tests)
target_link_libraries(oscairn-warmth-test PRIVATE oscairn_control_json)
add_test(NAME control-warmth COMMAND oscairn-warmth-test $<TARGET_FILE:oscairn_basic_synth> $<TARGET_FILE:kick-clap-fixture-normal>)
set_tests_properties(control-warmth PROPERTIES TIMEOUT 60)
# The Performance-switch tests load and render many instances; a sanitizer slows that several
# times over (control-performance-switch-workers took 183 s in a local ThreadSanitizer build).
set(switch_timeout 120)
if(CMAKE_CXX_FLAGS MATCHES "-fsanitize")
    set(switch_timeout 600)
endif()
add_executable(oscairn-setlist-change-test tests/setlist_change.cpp)
target_include_directories(oscairn-setlist-change-test PRIVATE ../clap-host/tests)
target_link_libraries(oscairn-setlist-change-test PRIVATE oscairn_control)
add_test(NAME control-setlist-change COMMAND oscairn-setlist-change-test
    $<TARGET_FILE:oscairn_basic_synth> $<TARGET_FILE:oscairn-test-sampler> $<TARGET_FILE:oscairn-test-delay>)
set_tests_properties(control-setlist-change PROPERTIES TIMEOUT ${switch_timeout})
if(OSCAIRN_POSIX_HOST) # RFC 0041: ps and /proc for the processes it counts; the plugin worker (step 7)
add_executable(oscairn-performance-switch-test tests/performance_switch.cpp)
target_include_directories(oscairn-performance-switch-test PRIVATE ../clap-host/tests)
target_link_libraries(oscairn-performance-switch-test PRIVATE oscairn_control)
add_test(NAME control-performance-switch COMMAND oscairn-performance-switch-test
    $<TARGET_FILE:oscairn_basic_synth> $<TARGET_FILE:oscairn-test-sampler> $<TARGET_FILE:oscairn-test-delay> $<TARGET_FILE:kick-clap-fixture-normal>)
set_tests_properties(control-performance-switch PROPERTIES TIMEOUT ${switch_timeout})
endif()
if(Python3_Interpreter_FOUND)
    add_test(NAME control-performance-format COMMAND "${Python3_EXECUTABLE}" "${CMAKE_CURRENT_SOURCE_DIR}/tests/performance.py"
        $<TARGET_FILE:oscairn-json-rpc-test> $<TARGET_FILE:oscairn_basic_synth>)
    set_tests_properties(control-performance-format PROPERTIES TIMEOUT 30)
    add_test(NAME control-library COMMAND "${Python3_EXECUTABLE}" "${CMAKE_CURRENT_SOURCE_DIR}/tests/library.py"
        $<TARGET_FILE:oscairn-json-rpc-test> $<TARGET_FILE:oscairn_basic_synth>)
    set_tests_properties(control-library PROPERTIES TIMEOUT 30)
endif()
# The same on the Rust Session: its line driver, oscairn-json-rpc (rust/src/bin), in the C++ one's place. They stay when the C++
# goes (RFC 0049 step 5). Not on Windows, for the causes at DISABLED below, nor where the driver cannot load the sanitizer's plugins.
if(Python3_Interpreter_FOUND AND OSCAIRN_POSIX_HOST AND NOT CMAKE_CROSSCOMPILING AND NOT CMAKE_CXX_FLAGS MATCHES "-fsanitize")
    set(json_rpc_rust "${control_cargo_dir}/release/oscairn-json-rpc")
    set(index_builder "${PROJECT_SOURCE_DIR}/tools/package-repository/template/scripts/build-index.py")
    set(rpc_synth $<TARGET_FILE:oscairn_basic_synth>)
    set(rpc_fixture $<TARGET_FILE:kick-clap-fixture-normal>)
    function(control_python_rust_test name script)
        add_test(NAME ${name}-rust COMMAND "${Python3_EXECUTABLE}" "${CMAKE_CURRENT_SOURCE_DIR}/tests/${script}" ${ARGN})
        set_tests_properties(${name}-rust PROPERTIES TIMEOUT 300)
    endfunction()
    control_python_rust_test(control-package-parts package_parts.py "${json_rpc_rust}" ${rpc_synth} "${package_sign}" "${index_builder}" ${rpc_fixture})
    control_python_rust_test(control-app-install app_install.py "${json_rpc_rust}" ${rpc_synth} "${package_sign}" "${index_builder}")
    control_python_rust_test(control-repository repository.py "${json_rpc_rust}" ${rpc_synth} "${package_sign}" ${rpc_fixture} "${index_builder}")
    control_python_rust_test(control-package-dependencies package_dependencies.py "${json_rpc_rust}" ${rpc_synth} "${package_sign}" ${rpc_fixture}
        "${index_builder}" "${CMAKE_CURRENT_SOURCE_DIR}/types/org.oscairn.sample-types/sample.json")
    control_python_rust_test(control-package-removal package_removal.py "${json_rpc_rust}" ${rpc_synth} "${package_sign}" ${rpc_fixture})
    control_python_rust_test(control-preinstall preinstall.py "${package_sign}" ${rpc_fixture} "${index_builder}" "${json_rpc_rust}" ${rpc_synth})
    control_python_rust_test(control-performance-format performance.py "${json_rpc_rust}" ${rpc_synth})
    control_python_rust_test(control-library library.py "${json_rpc_rust}" ${rpc_synth})
endif()

if(OSCAIRN_POSIX_HOST) # RFC 0041: process signals and counts; the fixtures past core's POSIX cutoff; the plugin worker (step 7)
add_executable(oscairn-performance-switch-stress-test tests/performance_switch_stress.cpp)
target_link_libraries(oscairn-performance-switch-stress-test PRIVATE oscairn_control)
target_compile_options(oscairn-performance-switch-stress-test PRIVATE "${oscairn_warnings}")
add_test(NAME control-performance-switch-stress COMMAND oscairn-performance-switch-stress-test
    $<TARGET_FILE:oscairn_basic_synth> $<TARGET_FILE:oscairn-test-delay> $<TARGET_FILE:kick-clap-fixture-normal>)
set_tests_properties(control-performance-switch-stress PROPERTIES TIMEOUT ${switch_timeout})
# The budget's measuring goes on past a shared instance's worker that stopped answering (the switch-stress test's "connection lost").
if(UNIX)
    add_executable(oscairn-measure-lost-worker-test tests/measure_lost_worker.cpp)
    target_link_libraries(oscairn-measure-lost-worker-test PRIVATE oscairn_control)
    target_compile_options(oscairn-measure-lost-worker-test PRIVATE "${oscairn_warnings}")
    add_test(NAME control-measure-lost-worker COMMAND oscairn-measure-lost-worker-test $<TARGET_FILE:oscairn_basic_synth>)
    set_tests_properties(control-measure-lost-worker PROPERTIES TIMEOUT 60
        ENVIRONMENT "OSCAIRN_PLUGIN_WORKER=$<TARGET_FILE:oscairn-plugin-worker>;OSCAIRN_PLUGIN_SCAN=$<TARGET_FILE:oscairn-plugin-scan>;OSCAIRN_WORKER_BUDGET_US=50000")
endif()

add_executable(oscairn-hostile-notes-test tests/hostile_notes.cpp)
target_link_libraries(oscairn-hostile-notes-test PRIVATE oscairn_control)
target_compile_options(oscairn-hostile-notes-test PRIVATE "${oscairn_warnings}")
add_test(NAME control-hostile-notes COMMAND oscairn-hostile-notes-test
    $<TARGET_FILE:oscairn-hostile-notes-fixture> $<TARGET_FILE:kick-clap-fixture-normal> $<TARGET_FILE:oscairn_basic_synth>)
set_tests_properties(control-hostile-notes PROPERTIES TIMEOUT ${switch_timeout})

add_executable(oscairn-shared-parts-test tests/shared_parts.cpp)
target_include_directories(oscairn-shared-parts-test PRIVATE ../clap-host/tests)
target_link_libraries(oscairn-shared-parts-test PRIVATE oscairn_control_json)
add_test(NAME control-shared-parts COMMAND oscairn-shared-parts-test $<TARGET_FILE:oscairn_basic_synth> $<TARGET_FILE:kick-clap-fixture-normal>)
set_tests_properties(control-shared-parts PROPERTIES TIMEOUT ${switch_timeout})
# RFC 0045's `chain` placement through a Session: a part's inserts in one worker process, as the engine opens a Performance.
add_executable(oscairn-chain-placement-test tests/chain_placement.cpp)
target_link_libraries(oscairn-chain-placement-test PRIVATE oscairn_control)
add_test(NAME control-chain-placement COMMAND oscairn-chain-placement-test $<TARGET_FILE:kick-clap-fixture-normal> $<TARGET_FILE:oscairn-test-delay> $<TARGET_FILE:oscairn_basic_synth>)
set_tests_properties(control-chain-placement PROPERTIES TIMEOUT 120 ENVIRONMENT "OSCAIRN_PLUGIN_WORKER=$<TARGET_FILE:oscairn-plugin-worker>;OSCAIRN_PLUGIN_SCAN=$<TARGET_FILE:oscairn-plugin-scan>;OSCAIRN_WORKER_BUDGET_US=50000;OSCAIRN_WORKERS=chain")
add_test(NAME control-chain-placement-plugin COMMAND oscairn-chain-placement-test $<TARGET_FILE:kick-clap-fixture-normal> $<TARGET_FILE:oscairn-test-delay> $<TARGET_FILE:oscairn_basic_synth>)
set_tests_properties(control-chain-placement-plugin PROPERTIES TIMEOUT 120 ENVIRONMENT "OSCAIRN_PLUGIN_WORKER=$<TARGET_FILE:oscairn-plugin-worker>;OSCAIRN_PLUGIN_SCAN=$<TARGET_FILE:oscairn-plugin-scan>;OSCAIRN_WORKER_BUDGET_US=50000;OSCAIRN_WORKERS=plugin")
# RFC 0045: a runaway mixed from one plugin into another in their worker is guarded there.
add_executable(oscairn-group-guard-test tests/group_guard.cpp)
target_link_libraries(oscairn-group-guard-test PRIVATE oscairn_control)
add_test(NAME control-group-guard COMMAND oscairn-group-guard-test $<TARGET_FILE:oscairn-voice-fixture> $<TARGET_FILE:kick-clap-fixture-normal>)
set_tests_properties(control-group-guard PROPERTIES TIMEOUT 60 ENVIRONMENT "OSCAIRN_PLUGIN_WORKER=$<TARGET_FILE:oscairn-plugin-worker>;OSCAIRN_PLUGIN_SCAN=$<TARGET_FILE:oscairn-plugin-scan>;OSCAIRN_WORKER_BUDGET_US=50000;OSCAIRN_PLUGIN_HOSTS=1")
endif()
if(OSCAIRN_POSIX_HOST) # RFC 0041: a thread's CPU clock (clock_gettime)
add_executable(oscairn-service-cost tests/service_cost.cpp)
target_link_libraries(oscairn-service-cost PRIVATE oscairn_control)
endif()
# Values changed with no event reach params.changed without comparing every parameter every tick; in a worker too.
add_executable(oscairn-value-reports-test tests/value_reports.cpp)
target_link_libraries(oscairn-value-reports-test PRIVATE oscairn_control)
add_test(NAME control-value-reports COMMAND oscairn-value-reports-test $<TARGET_FILE:oscairn-control-fixture> $<TARGET_FILE:oscairn_basic_synth>)
set_tests_properties(control-value-reports PROPERTIES TIMEOUT 60)
if(OSCAIRN_POSIX_HOST) # RFC 0041 step 7: the plugin worker
add_test(NAME control-value-reports-worker COMMAND oscairn-value-reports-test $<TARGET_FILE:oscairn-control-fixture> $<TARGET_FILE:oscairn_basic_synth>)
set_tests_properties(control-value-reports-worker PROPERTIES TIMEOUT 60 ENVIRONMENT "OSCAIRN_PLUGIN_WORKER=$<TARGET_FILE:oscairn-plugin-worker>;OSCAIRN_PLUGIN_SCAN=$<TARGET_FILE:oscairn-plugin-scan>;OSCAIRN_WORKER_SERVICE_MS=20")
endif()
# RFC 0045: a plugin's cost recorded per sound, whether its part shared the instance; admission's verdict whatever played before.
add_executable(oscairn-shared-costs-test tests/shared_costs.cpp)
target_link_libraries(oscairn-shared-costs-test PRIVATE oscairn_control)
add_test(NAME control-shared-costs COMMAND oscairn-shared-costs-test $<TARGET_FILE:oscairn_basic_synth>)
set_tests_properties(control-shared-costs PROPERTIES TIMEOUT 120 RUN_SERIAL TRUE)
if(UNIX) # In a worker, as the engine runs plugins: a block's cost is the worker thread's CPU time. In the test's own process it is wall time, and a busy machine doubled one of the two figures compared.
    set_tests_properties(control-shared-costs PROPERTIES ENVIRONMENT "OSCAIRN_PLUGIN_WORKER=$<TARGET_FILE:oscairn-plugin-worker>;OSCAIRN_PLUGIN_SCAN=$<TARGET_FILE:oscairn-plugin-scan>;OSCAIRN_WORKER_BUDGET_US=50000")
endif()
if(OSCAIRN_POSIX_HOST) # RFC 0041 step 7: the plugin worker
# RFC 0025: a recorded cost is the plugin's own CPU time per block, alone, with the extra block and on a busy machine.
add_executable(oscairn-measured-costs-test tests/measured_costs.cpp)
target_link_libraries(oscairn-measured-costs-test PRIVATE oscairn_control)
add_dependencies(oscairn-measured-costs-test oscairn-voice-fixture oscairn-plugin-worker)
add_test(NAME control-measured-costs COMMAND oscairn-measured-costs-test $<TARGET_FILE:oscairn-plugin-worker> $<TARGET_FILE:oscairn-voice-fixture>)
set_tests_properties(control-measured-costs PROPERTIES TIMEOUT 180 RUN_SERIAL TRUE)
# A reload while playing whose new instances are slow at first restarts nothing, and the engine opens Performances after.
add_executable(oscairn-reload-recovery-test tests/reload_recovery.cpp)
target_link_libraries(oscairn-reload-recovery-test PRIVATE oscairn_control)
add_test(NAME control-reload-recovery COMMAND oscairn-reload-recovery-test $<TARGET_FILE:oscairn-plugin-worker> $<TARGET_FILE:oscairn-voice-fixture>)
set_tests_properties(control-reload-recovery PROPERTIES TIMEOUT 120 RUN_SERIAL TRUE)

add_executable(oscairn-refused-state-test tests/refused_state.cpp)
target_link_libraries(oscairn-refused-state-test PRIVATE oscairn_control)
add_test(NAME control-refused-state COMMAND oscairn-refused-state-test $<TARGET_FILE:kick-clap-fixture-normal>)
add_test(NAME control-refused-state-workers COMMAND oscairn-refused-state-test $<TARGET_FILE:kick-clap-fixture-normal> $<TARGET_FILE:oscairn-plugin-worker>)

add_executable(oscairn-refused-state-restart-test tests/refused_state_restart.cpp)
target_link_libraries(oscairn-refused-state-restart-test PRIVATE oscairn_control)
add_test(NAME control-refused-state-restart COMMAND oscairn-refused-state-restart-test $<TARGET_FILE:kick-clap-fixture-normal> $<TARGET_FILE:oscairn-plugin-worker>)
set_tests_properties(control-refused-state-restart PROPERTIES TIMEOUT 120 RUN_SERIAL TRUE)
endif()

add_executable(oscairn-sound-presets-test tests/sound_presets.cpp)
target_link_libraries(oscairn-sound-presets-test PRIVATE oscairn_control_json)
add_test(NAME control-sound-presets COMMAND oscairn-sound-presets-test $<TARGET_FILE:oscairn_basic_synth>)
# Plays an installed plugin offline, for tools/package-repository/live-check.py; no test, as that needs the network.
add_executable(oscairn-installed-play tests/installed_play.cpp)
target_link_libraries(oscairn-installed-play PRIVATE oscairn_control_json)
target_compile_options(oscairn-installed-play PRIVATE "${oscairn_warnings}")

if(OSCAIRN_POSIX_HOST) # RFC 0041 step 7: the plugin worker
# Sessions, native sounds and effects and Performances again with every CLAP plugin in a worker (RFC 0010 step 5).
set(control_worker_tests
    "control-sound-presets|oscairn-sound-presets-test|$<TARGET_FILE:oscairn_basic_synth>"
    "control-worker-count|oscairn-worker-count-test|$<TARGET_FILE:oscairn-test-delay>|$<TARGET_FILE:oscairn_basic_synth>"
    "control-scene-save|oscairn-scene-save-test|$<TARGET_FILE:oscairn-test-sequencer>|$<TARGET_FILE:oscairn_basic_synth>"
    "control-shared-parts|oscairn-shared-parts-test|$<TARGET_FILE:oscairn_basic_synth>|$<TARGET_FILE:kick-clap-fixture-normal>"
    "control-json-audio|oscairn-json-rpc-test|$<TARGET_FILE:oscairn_basic_synth>"
    "control-hostile-notes|oscairn-hostile-notes-test|$<TARGET_FILE:oscairn-hostile-notes-fixture>|$<TARGET_FILE:kick-clap-fixture-normal>|$<TARGET_FILE:oscairn_basic_synth>"
    "control-performance-switch-stress|oscairn-performance-switch-stress-test|$<TARGET_FILE:oscairn_basic_synth>|$<TARGET_FILE:oscairn-test-delay>|$<TARGET_FILE:kick-clap-fixture-normal>"
    "control-performance|oscairn-performance-test|$<TARGET_FILE:oscairn_basic_synth>|$<TARGET_FILE:oscairn-test-delay>|$<TARGET_FILE:oscairn-test-sequencer>|$<TARGET_FILE:kick-clap-fixture-normal>")
list(APPEND control_worker_tests
    "control-performance-switch|oscairn-performance-switch-test|$<TARGET_FILE:oscairn_basic_synth>|$<TARGET_FILE:oscairn-test-sampler>|$<TARGET_FILE:oscairn-test-delay>|$<TARGET_FILE:kick-clap-fixture-normal>")
if(UNIX)
    list(APPEND control_worker_tests
        "control-native-sounds|oscairn-local-socket-test|$<TARGET_FILE:oscairn_basic_synth>|--sounds"
        "control-native-effects|oscairn-local-socket-test|$<TARGET_FILE:oscairn_basic_synth>|--effects|$<TARGET_FILE:oscairn-test-delay>")
endif()
# Issue 330's steps of a Performance switch, on their own (OSCAIRN_SWITCH_STEPS): in the engine, in workers and in plugin hosts; and
# placed as on the FANTOM-07 (issue 340): a part's chain in one worker (compute.workers chain), its instrument one block late (the
# profile's workerExtraBlock, the Sampler there, the Basic Synth here).
foreach(variant IN ITEMS "" "-workers" "-hosts" "-chain")
    add_test(NAME control-performance-switch-steps${variant} COMMAND oscairn-performance-switch-test
        $<TARGET_FILE:oscairn_basic_synth> $<TARGET_FILE:oscairn-test-sampler> $<TARGET_FILE:oscairn-test-delay> $<TARGET_FILE:kick-clap-fixture-normal> $<TARGET_FILE:kick-clap-fixture-slow>)
    set(steps_env "OSCAIRN_SWITCH_STEPS=1")
    if(variant)
        string(APPEND steps_env ";OSCAIRN_PLUGIN_WORKER=$<TARGET_FILE:oscairn-plugin-worker>;OSCAIRN_PLUGIN_SCAN=$<TARGET_FILE:oscairn-plugin-scan>;OSCAIRN_WORKER_BUDGET_US=50000")
    endif()
    if(variant STREQUAL "-hosts")
        string(APPEND steps_env ";OSCAIRN_PLUGIN_HOSTS=3")
    endif()
    if(variant STREQUAL "-chain")
        string(APPEND steps_env ";OSCAIRN_WORKERS=chain;OSCAIRN_WORKER_EXTRA_BLOCK=org.oscairn.basic-synth")
    endif()
    set_tests_properties(control-performance-switch-steps${variant} PROPERTIES TIMEOUT ${switch_timeout} ENVIRONMENT "${steps_env}")
endforeach()
add_test(NAME control-residents-workers COMMAND oscairn-performance-switch-test
    $<TARGET_FILE:oscairn_basic_synth> $<TARGET_FILE:oscairn-test-sampler> $<TARGET_FILE:oscairn-test-delay> $<TARGET_FILE:kick-clap-fixture-normal>)
set_tests_properties(control-residents-workers PROPERTIES TIMEOUT ${switch_timeout}
    ENVIRONMENT "OSCAIRN_SWITCH_RESIDENTS=1;OSCAIRN_PLUGIN_WORKER=$<TARGET_FILE:oscairn-plugin-worker>;OSCAIRN_PLUGIN_SCAN=$<TARGET_FILE:oscairn-plugin-scan>;OSCAIRN_WORKER_BUDGET_US=50000")
foreach(entry IN LISTS control_worker_tests)
    string(REPLACE "|" ";" parts "${entry}")
    list(POP_FRONT parts name)
    add_test(NAME ${name}-workers COMMAND ${parts})
    set_tests_properties(${name}-workers PROPERTIES TIMEOUT ${switch_timeout} ENVIRONMENT "OSCAIRN_PLUGIN_WORKER=$<TARGET_FILE:oscairn-plugin-worker>;OSCAIRN_PLUGIN_SCAN=$<TARGET_FILE:oscairn-plugin-scan>;OSCAIRN_WORKER_BUDGET_US=50000")
    # RFC 0045: again with every plugin in three plugin hosts, several to a process.
    add_test(NAME ${name}-hosts COMMAND ${parts})
    set_tests_properties(${name}-hosts PROPERTIES TIMEOUT ${switch_timeout} ENVIRONMENT "OSCAIRN_PLUGIN_WORKER=$<TARGET_FILE:oscairn-plugin-worker>;OSCAIRN_PLUGIN_SCAN=$<TARGET_FILE:oscairn-plugin-scan>;OSCAIRN_WORKER_BUDGET_US=50000;OSCAIRN_PLUGIN_HOSTS=3")
endforeach()
endif()

add_executable(oscairn-scene-save-test tests/scene_save.cpp)
target_link_libraries(oscairn-scene-save-test PRIVATE oscairn_control)
add_test(NAME control-scene-save COMMAND oscairn-scene-save-test $<TARGET_FILE:oscairn-test-sequencer> $<TARGET_FILE:oscairn_basic_synth>)
set_tests_properties(control-scene-save PROPERTIES TIMEOUT 60)

add_executable(oscairn-edit-steps-test tests/edit_steps.cpp)
target_link_libraries(oscairn-edit-steps-test PRIVATE oscairn_control_json)
add_test(NAME control-edit-steps COMMAND oscairn-edit-steps-test $<TARGET_FILE:oscairn_basic_synth>)
set_tests_properties(control-edit-steps PROPERTIES TIMEOUT 60)

if(OSCAIRN_POSIX_HOST) # RFC 0041 step 7: the plugin worker
add_executable(oscairn-worker-count-test tests/worker_count.cpp)
target_link_libraries(oscairn-worker-count-test PRIVATE oscairn_control)
endif()

add_executable(oscairn-recording-test tests/recording.cpp)
target_include_directories(oscairn-recording-test PRIVATE ../clap-host/tests)
target_link_libraries(oscairn-recording-test PRIVATE oscairn_control_json)
target_compile_options(oscairn-recording-test PRIVATE "${oscairn_warnings}")
add_test(NAME control-recording COMMAND oscairn-recording-test $<TARGET_FILE:oscairn_basic_synth>)
set_tests_properties(control-recording PROPERTIES TIMEOUT 60)
add_executable(oscairn-capture-test tests/capture.cpp)
target_include_directories(oscairn-capture-test PRIVATE ../clap-host/tests)
target_link_libraries(oscairn-capture-test PRIVATE oscairn_control_json)
target_compile_options(oscairn-capture-test PRIVATE "${oscairn_warnings}")
add_test(NAME control-capture COMMAND oscairn-capture-test $<TARGET_FILE:oscairn_basic_synth>)
set_tests_properties(control-capture PROPERTIES TIMEOUT 60)
if(OSCAIRN_POSIX_HOST) # RFC 0041 step 7: the plugin worker
# Issue 9: an open starts the worker processes its loads need together, and leaves none spare.
add_executable(oscairn-worker-prestart-test tests/worker_prestart.cpp)
target_link_libraries(oscairn-worker-prestart-test PRIVATE oscairn_control)
add_test(NAME control-worker-prestart COMMAND oscairn-worker-prestart-test $<TARGET_FILE:oscairn-plugin-worker> $<TARGET_FILE:oscairn_basic_synth> $<TARGET_FILE:oscairn-test-delay>)
set_tests_properties(control-worker-prestart PROPERTIES TIMEOUT 120)

# RFC 0043: moving library items to a newer plugin version, in process and with plugins in workers.
add_executable(oscairn-version-moves-test tests/version_moves.cpp)
target_link_libraries(oscairn-version-moves-test PRIVATE oscairn_control)
if(TARGET oscairn_package_sign) # not made when cross compiling (above)
    add_dependencies(oscairn-version-moves-test oscairn_package_sign)
endif()
add_test(NAME control-version-moves COMMAND oscairn-version-moves-test $<TARGET_FILE:kick-clap-fixture-normal> $<TARGET_FILE:kick-clap-fixture-v2>
    $<TARGET_FILE:kick-clap-fixture-v2_changed> $<TARGET_FILE:kick-clap-fixture-v2_ports> "${package_sign}")
add_test(NAME control-version-moves-workers COMMAND oscairn-version-moves-test $<TARGET_FILE:kick-clap-fixture-normal> $<TARGET_FILE:kick-clap-fixture-v2>
    $<TARGET_FILE:kick-clap-fixture-v2_changed> $<TARGET_FILE:kick-clap-fixture-v2_ports> "${package_sign}" $<TARGET_FILE:oscairn-plugin-worker>)
set_tests_properties(control-version-moves control-version-moves-workers PROPERTIES TIMEOUT 120)
endif()

if(NOT OSCAIRN_POSIX_HOST)
    # RFC 0041: built on Windows but failing there, each for a cause of its own not yet looked into (#257); disabled, so
    # they show as such in the Windows job. plugin-check-state-from-state, not yet looked into; a repository's
    # index key is refused as unsigned (repository, package-dependencies, package-removal, preinstall), and repository.py
    # imports pwd; a 610-byte path past MAX_PATH (package); the last Performance's reopening, then an abort (session);
    # oscairn-sign quoted for sh, not cmd (libraries); backslashed paths in JSON strings (recording); the key file's mode
    # and the index left open when Python removes the folder (library); the mutation fixture (performance).
    set_tests_properties(control-package control-session control-libraries control-repository control-package-dependencies
        control-package-removal control-preinstall control-plugin-check-state-from-state
        control-performance control-library control-recording PROPERTIES DISABLED TRUE)
endif()

if(WIN32) # RFC 0041: the tests' setenv, unsetenv and popen (tests/win32/unistd.h, found for <unistd.h> and included first)
    get_property(targets DIRECTORY PROPERTY BUILDSYSTEM_TARGETS)
    foreach(target IN LISTS targets)
        get_target_property(type ${target} TYPE)
        if(type STREQUAL "EXECUTABLE")
            target_include_directories(${target} BEFORE PRIVATE tests/win32)
            get_target_property(sources ${target} SOURCES) # its own sources only, not the std module CMake builds for it
            set_property(SOURCE ${sources} APPEND PROPERTY COMPILE_OPTIONS /FIunistd.h)
        endif()
    endforeach()
endif()
