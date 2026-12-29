# The control layer in Rust (rust/, the oscairn-control crate; RFC 0049), its programs and its tests.

# Extractors run in a process of their own (RFC 0023 step 4).
add_executable(oscairn-extract-fixture tests/extract_fixture.cpp)

find_package(Python3 COMPONENTS Interpreter QUIET)

set(control_lv2_features "")
set(control_lv2_env "")
if(OSCAIRN_LV2)
    set(control_lv2_features --features oscairn-control/lv2)
    set(control_lv2_env "OSCAIRN_LV2_LIBS=${engine_core_lv2_libs}" "OSCAIRN_LV2_LIB=${engine_core_lv2_lib_dirs}")
endif()
# oscairn-sign (core/package/rust), which makes and checks packages (RFC 0050), built by cargo as the package tests are
# (core/CMakeLists.txt); the tests that make packages use it.
# Define it before control_rust_env expands ${package_sign} for the Rust version-move test.
set(package_sign "${CMAKE_BINARY_DIR}/package-cargo/release/oscairn-sign${CMAKE_EXECUTABLE_SUFFIX}")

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
        OSCAIRN_VERSIONS_WORKER=${control_versions_worker} ${SAMPLEPACK_CARGO} test --release --locked ${rust_sanitizer_build}
        -p oscairn-control -p oscairn-layout -p oscairn-private-file -p oscairn-ios ${control_lv2_features} ${control_sanitized} --target-dir "${control_cargo_dir}")
    set(control_rust_compiled COMMAND ${control_cargo} ${core_cargo_source} --no-run)
    if(OSCAIRN_RUST_SANITIZER) # each test compiles its own programs, so that a CI shard compiles only its slice (oscairn_sanitizer_tests, below)
        set(control_rust_compiled)
    endif()
    add_custom_target(oscairn_control_rust ALL ${control_rust_compiled}
        COMMAND ${CMAKE_COMMAND} -E env ${control_cargo_env}
            OSCAIRN_VERSIONS_WORKER=${control_versions_worker} ${SAMPLEPACK_CARGO} build --release --locked ${rust_sanitizer_build}
            -p oscairn-control --bins ${control_lv2_features} ${control_sanitized} --target-dir "${control_cargo_dir}" ${core_cargo_source}
        ${control_sanitized_worker}
        WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}/rust"
        COMMENT "cargo build the Rust control layer and its tests" VERBATIM)
    # The fixtures the tests load.
    set(control_rust_env ${CMAKE_COMMAND} -E env OSCAIRN_TEST_PLUGIN=$<TARGET_FILE:oscairn_basic_synth> OSCAIRN_TEST_EFFECT=$<TARGET_FILE:oscairn-test-delay>)
    if(OSCAIRN_POSIX_HOST)
        list(APPEND control_rust_env OSCAIRN_TEST_INSTRUMENT=$<TARGET_FILE:oscairn-sample-fixture> OSCAIRN_TEST_VOICES=$<TARGET_FILE:oscairn-voice-fixture>
            OSCAIRN_TEST_GROWING=$<TARGET_FILE:oscairn-growing-synth>) # the first a plain instrument, for pool.rs
        list(APPEND control_rust_env OSCAIRN_TEST_EXTRACTOR=$<TARGET_FILE:oscairn-extract-fixture>) # extractors.rs
        list(APPEND control_rust_env OSCAIRN_TEST_SAMPLEPACK=${SAMPLEPACK_CLI} OSCAIRN_TEST_HOLDER=$<TARGET_FILE:oscairn-pack-holder>) # sample_packs.rs, multi_sampler_load.rs
    endif()
    list(APPEND control_rust_env OSCAIRN_TEST_MEMORY=$<TARGET_FILE:kick-clap-fixture-normal>)
    list(APPEND control_rust_env OSCAIRN_TEST_AUDIO_PORTS=$<$<TARGET_EXISTS:oscairn-audio-fixture>:$<TARGET_FILE:oscairn-audio-fixture>>) # for sidechain.rs
    list(APPEND control_rust_env OSCAIRN_TEST_LEVEL=$<TARGET_FILE:oscairn-level-fixture>) # for control_source.rs
    list(APPEND control_rust_env OSCAIRN_TEST_HOSTILE_NOTES=$<$<TARGET_EXISTS:oscairn-hostile-notes-fixture>:$<TARGET_FILE:oscairn-hostile-notes-fixture>>) # for hostile_notes.rs
    list(APPEND control_rust_env OSCAIRN_TEST_ARRANGER=$<$<TARGET_EXISTS:oscairn-arranger-fixture>:$<TARGET_FILE:oscairn-arranger-fixture>>) # for arranger.rs
    list(APPEND control_rust_env OSCAIRN_TEST_FIXTURE_V1=$<TARGET_FILE:kick-clap-fixture-normal> OSCAIRN_TEST_FIXTURE_V2=$<TARGET_FILE:kick-clap-fixture-v2> OSCAIRN_TEST_SIGN=${package_sign})
    if(control_lv2_features)
        list(APPEND control_rust_env "OSCAIRN_TEST_LV2=${PROJECT_BINARY_DIR}/core/lv2-host/tests/test fixture.lv2") # for lv2.rs
        if(OSCAIRN_LV2_SOURCE_DIR)
            list(APPEND control_rust_env "OSCAIRN_TEST_LV2_SAMPLER=${PROJECT_BINARY_DIR}/core/lv2-host/tests/upstream sampler.lv2") # for sound_assets.rs
        endif()
    endif()
    if(OSCAIRN_POSIX_HOST) # these fixtures are past core's POSIX cutoff; a test whose fixture is not named is skipped
        # The workers that lie, stall or hold back voices and the SysEx echo, for worker_hostile.rs, graph_miss.rs and graph_voices.rs.
        list(APPEND control_rust_env OSCAIRN_TEST_HOSTILE_WORKER=$<TARGET_FILE:oscairn-protocol-hostile-worker> OSCAIRN_TEST_SYSEX=$<TARGET_FILE:oscairn-sysex-fixture>
            OSCAIRN_TEST_STALLING_WORKER=$<TARGET_FILE:oscairn-stalling-worker> OSCAIRN_TEST_VOICE_HOSTILE_WORKER=$<TARGET_FILE:oscairn-hostile-worker>)
        list(APPEND control_rust_env OSCAIRN_TEST_FOLLOWER=$<TARGET_FILE:oscairn-follower-fixture> OSCAIRN_TEST_SNAPSHOTS=$<TARGET_FILE:oscairn-sound-snapshots-fixture>
            OSCAIRN_TEST_RECORDER=$<TARGET_FILE:oscairn-recording-fixture>) # for worker_failures.rs, worker_timing_events.rs and worker_sleep*.rs
    endif()
    list(APPEND control_rust_env OSCAIRN_TEST_HANG=$<TARGET_FILE:kick-clap-fixture-process_hang> OSCAIRN_TEST_SLOW=$<TARGET_FILE:kick-clap-fixture-slow> OSCAIRN_TEST_NOISY=$<TARGET_FILE:kick-clap-fixture-noisy>
        OSCAIRN_TEST_LEAK=$<TARGET_FILE:kick-clap-fixture-leak>)
    list(APPEND control_rust_env OSCAIRN_TEST_CRASH=$<TARGET_FILE:kick-clap-fixture-process_crash> OSCAIRN_TEST_CONTROL=$<TARGET_FILE:oscairn-control-fixture> OSCAIRN_TEST_SCAN=$<$<TARGET_EXISTS:oscairn-plugin-scan>:$<TARGET_FILE:oscairn-plugin-scan>>
        OSCAIRN_TEST_SPLITTERS=$<TARGET_FILE:oscairn_splitters> OSCAIRN_TEST_TRANSPOSE=$<TARGET_FILE:oscairn_transpose> OSCAIRN_TEST_AUDIO=$<TARGET_FILE:oscairn-audio-fixture>
        OSCAIRN_TEST_SEQUENCER=$<TARGET_FILE:oscairn_step_sequencer> OSCAIRN_TEST_LFO=$<TARGET_FILE:oscairn_lfo> OSCAIRN_TEST_MOTION=$<TARGET_FILE:oscairn_motion_sequencer> OSCAIRN_TEST_ENVELOPE_FOLLOWER=$<TARGET_FILE:oscairn_envelope_follower> OSCAIRN_TEST_NOTE_CRASH=$<TARGET_FILE:kick-clap-fixture-note_crash>)
    list(APPEND control_rust_env OSCAIRN_TEST_LIFECYCLE=$<TARGET_FILE:oscairn-lifecycle-fixture> OSCAIRN_TEST_MIDI_DELAY=$<TARGET_FILE:oscairn_midi_delay>
        OSCAIRN_TEST_AUDIO_MIDI=$<$<TARGET_EXISTS:oscairn-audio-midi-fixture>:$<TARGET_FILE:oscairn-audio-midi-fixture>>) # for graph_*.rs
    list(APPEND control_rust_env OSCAIRN_TEST_SIZE_HOSTILE=$<TARGET_FILE:oscairn-size-hostile-worker>) # for worker_host.rs
    list(APPEND control_rust_env OSCAIRN_TEST_SCAN_HANG=$<$<TARGET_EXISTS:kick-clap-fixture-hang>:$<TARGET_FILE:kick-clap-fixture-hang>>) # for worker_unprivileged.rs
    # Every test program, past one that fails: one CI run shows them all. A worker's block may take 50 ms:
    # they compare sound sample for sample on a loaded machine. A test of the allowance itself sets its own.
    set(control_rust_patient OSCAIRN_WORKER_BUDGET_US=50000)
    set(control_rust_only)
    if(OSCAIRN_RUST_SANITIZER)
        # The socket tests in a process of their own: they expect a closed client gone at the next poll, and a child forked by
        # another test, or by ThreadSanitizer to name a report's functions, holds a copy of the client's socket until its exec.
        set(control_rust_only -- --skip local_socket::tests::)
        add_test(NAME control-rust-socket COMMAND ${control_rust_env} ${control_rust_patient} ${control_cargo} --offline --no-fail-fast --lib -- local_socket::tests:: WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}/rust")
    endif()
    # Split, or CI's test shards cannot balance (tools/ci-costs/): the longest test programs in groups, control-rust-long and with a
    # sanitizer two more, and in control-rust every other one, found here, so that a new one is never left out.
    set(control_rust_groups long)
    set(control_rust_long --test=shared_parts --test=switch_changes --test=switch_stress --test=versions)
    if(OSCAIRN_RUST_SANITIZER)
        list(APPEND control_rust_groups slow switch)
        set(control_rust_long --test=shared_parts --test=versions)
        set(control_rust_slow --test=control_source --test=heap_growth --test=plugin_groups_graph --test=residents)
        set(control_rust_switch --test=switch_changes --test=switch_stress)
    endif()
    file(GLOB control_rust_programs CONFIGURE_DEPENDS "${CMAKE_CURRENT_SOURCE_DIR}/rust/src/bin/*.rs" "${CMAKE_CURRENT_SOURCE_DIR}/rust/tests/*.rs"
        "${PROJECT_SOURCE_DIR}/core/layout/rust/tests/*.rs" "${PROJECT_SOURCE_DIR}/core/private-file/rust/tests/*.rs"
        "${PROJECT_SOURCE_DIR}/hosts/ios/rust/tests/*.rs") # the iOS app's Rust, which links the control layer (#965)
    list(TRANSFORM control_rust_programs REPLACE "^.*/(bin|test)s?/(.*)\\.rs$" "--\\1=\\2")
    list(REMOVE_ITEM control_rust_programs --bin=oscairn-graph-bench) # the bench has no tests (Cargo.toml)
    list(PREPEND control_rust_programs --lib)
    foreach(group IN LISTS control_rust_groups)
        list(REMOVE_ITEM control_rust_programs ${control_rust_${group}})
        add_test(NAME control-rust-${group} COMMAND ${control_rust_env} ${control_rust_patient} ${control_cargo} --offline --no-fail-fast ${control_rust_${group}} WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}/rust")
        set_tests_properties(control-rust-${group} PROPERTIES TIMEOUT 2400)
    endforeach()
    add_test(NAME control-rust COMMAND ${control_rust_env} ${control_rust_patient} ${control_cargo} --offline --no-fail-fast ${control_rust_programs} ${control_rust_only} WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}/rust")
    set_tests_properties(control-rust PROPERTIES TIMEOUT 2400)
    # The crate in rust/vendor is the samplepack the plugins link (rust/vendor/README.md).
    add_test(NAME control-samplepack-vendor COMMAND ${CMAKE_COMMAND} "-DA=${samplepack_SOURCE_DIR}/crates/samplepack/src"
        "-DB=${CMAKE_CURRENT_SOURCE_DIR}/rust/vendor/samplepack/src" -P "${CMAKE_CURRENT_SOURCE_DIR}/tests/same_folder.cmake")
    # RFC 0045's timed blocks alone on the machine, which control-rust leaves out.
    if(NOT OSCAIRN_RUST_SANITIZER)
        add_test(NAME control-rust-timing COMMAND ${control_rust_env} ${control_cargo} --offline --test worker_timing --test worker_deadline --test graph_guard --test graph_load_guard --test graph_voices --test graph_scenario --test worker_service --test worker_failures --test worker_wake --test extra_block_paced --test plugin_hosts --test plugin_groups_graph --test worker_host --test voice_budget --test worker_logs -- --include-ignored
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
    if(OSCAIRN_RUST_SANITIZER)
        # What CI's sanitizer jobs build: the worker and the fixtures the tests name (a TARGET_FILE is a dependency).
        add_custom_target(oscairn_sanitizer_tests COMMAND ${control_rust_env} ${CMAKE_COMMAND} -E true VERBATIM)
        # The last two are looked for beside a fixture (below); a test that does not find one skips itself and passes.
        add_dependencies(oscairn_sanitizer_tests oscairn_control_rust oscairn-sample-fixture-v2 oscairn-test-sampler)
        if(OSCAIRN_LV2)
            add_dependencies(oscairn_sanitizer_tests oscairn-lv2-fixture)
        endif()
        set_tests_properties(control-rust control-rust-long control-rust-slow control-rust-switch control-rust-socket PROPERTIES TIMEOUT 2400
            ENVIRONMENT "${rust_sanitizer_options}" FAIL_REGULAR_EXPRESSION "${rust_sanitizer_report}")
    endif()
endif()

add_library(oscairn-control-fixture MODULE tests/control_fixture.cpp)
target_include_directories(oscairn-control-fixture PRIVATE ../clap-host/third_party/clap/include)
set_target_properties(oscairn-control-fixture PROPERTIES PREFIX "" SUFFIX ".clap")

if(NOT CMAKE_CROSSCOMPILING)
    add_custom_target(oscairn_package_sign ALL COMMAND ${CMAKE_COMMAND} -E env RUSTUP_TOOLCHAIN=${OSCAIRN_RUST_VERSION}
        ${SAMPLEPACK_CARGO} build --release --locked ${core_cargo_source} -p oscairn-package --bin oscairn-sign --target-dir "${CMAKE_BINARY_DIR}/package-cargo"
        WORKING_DIRECTORY "${PROJECT_SOURCE_DIR}/core/package/rust" BYPRODUCTS "${package_sign}" COMMENT "cargo build oscairn-sign" VERBATIM)
endif()
# versions.rs, plugin_check.rs, archives.rs and sound_assets.rs look for these beside the fixtures they are given.
if(TARGET oscairn_control_rust)
    add_dependencies(oscairn_control_rust oscairn_package_sign) # OSCAIRN_TEST_SIGN is a path, which makes no dependency
    foreach(fixture kick-clap-fixture-at-0.1.4 kick-clap-fixture-at-0.1.5 kick-clap-fixture-at-0.1.6 kick-clap-fixture-at-0.2.0 kick-clap-fixture-at-1.0.0 kick-clap-fixture-at-1.2.0 kick-clap-fixture-at-2.0.0
            kick-clap-fixture-v2 kick-clap-fixture-v2_changed kick-clap-fixture-v2_ports kick-clap-fixture-v2_hang kick-clap-fixture-v2_hog oscairn-sample-fixture-v2 samplepack_cli oscairn_basic_synth oscairn_splitters oscairn-test-sampler)
        if(TARGET ${fixture})
            add_dependencies(oscairn_control_rust ${fixture})
        endif()
    endforeach()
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
    endif()
endif()
# For third-party plugins (tested here on two of ours): a plugin through the library, an archive and the store.
# The program is the Rust one (rust/src/bin), built with the control layer; its widget checker (RFC 0051, #625) is the UI this build
# makes, when it is built with widgets (ui/CMakeLists.txt).
set(OSCAIRN_PLUGIN_CHECK "${control_cargo_dir}/release/oscairn-plugin-check${CMAKE_EXECUTABLE_SUFFIX}" CACHE INTERNAL "")

# A note effect is checked for the notes it sends, an audio effect for sound.
add_test(NAME control-plugin-check-note-effect COMMAND "${OSCAIRN_PLUGIN_CHECK}" $<TARGET_FILE:oscairn_transpose> org.oscairn.transpose effect)
# A note effect's edit is checked by the notes it sends (here transposed a fourth), as it makes no sound.
add_test(NAME control-plugin-check-note-effect-edit COMMAND "${OSCAIRN_PLUGIN_CHECK}" $<TARGET_FILE:oscairn_transpose> org.oscairn.transpose effect --param 1=5)
# A sequencer makes its own notes from the transport (#827); one of its steps' notes edited changes them, and a step's lock,
# which is no note, does not: every render starts at the same beat.
add_test(NAME control-plugin-check-sequencer COMMAND "${OSCAIRN_PLUGIN_CHECK}" $<TARGET_FILE:oscairn_step_sequencer> org.oscairn.step-sequencer effect --param 200=50)
add_test(NAME control-plugin-check-sequencer-same COMMAND "${OSCAIRN_PLUGIN_CHECK}" $<TARGET_FILE:oscairn_step_sequencer> org.oscairn.step-sequencer effect --param 300=0.5)
set_tests_properties(control-plugin-check-sequencer-same PROPERTIES PASS_REGULAR_EXPRESSION "FAIL: the edit changes the notes it sends" FAIL_REGULAR_EXPRESSION ": 0 note ons out")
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
# The document's elements table and the schema name the same elements, and the schema takes a stepper
# and a range while refusing one without its parameter or high end (docs/layout-file.md).
if(Python3_Interpreter_FOUND)
    add_test(NAME control-layout-docs COMMAND "${Python3_EXECUTABLE}" "${CMAKE_CURRENT_SOURCE_DIR}/tests/layout_docs.py")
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
set_tests_properties(control-plugin-check-note-effect control-plugin-check-note-effect-edit control-plugin-check-sequencer control-plugin-check-sequencer-same
    control-plugin-check-audio-effect PROPERTIES TIMEOUT 60)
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

if(OSCAIRN_POSIX_HOST) # RFC 0041: its fixtures (core/CMakeLists.txt, past the POSIX cutoff)
# An effect with a side input, silent without a signal there (#830), and one with a mono side input beside its main one:
# the check feeds them, saved, exported, installed and with --state-from too.
add_test(NAME control-plugin-check-sidechain COMMAND "${OSCAIRN_PLUGIN_CHECK}" $<TARGET_FILE:oscairn-audio-fixture> org.oscairn.test.vocoder effect)
add_test(NAME control-plugin-check-sidechain-mono COMMAND "${OSCAIRN_PLUGIN_CHECK}" $<TARGET_FILE:oscairn-audio-fixture> org.oscairn.test.audio-ports effect)
set_tests_properties(control-plugin-check-sidechain control-plugin-check-sidechain-mono PROPERTIES TIMEOUT 60)

# The Basic Synth holding and declaring 16 MiB a sound, as the Oscairn Analog does (RFC 0025).
add_library(oscairn-growing-synth MODULE tests/growing_synth.cpp)
target_link_libraries(oscairn-growing-synth PRIVATE oscairn_clap_headers)
set_target_properties(oscairn-growing-synth PROPERTIES PREFIX "" SUFFIX ".clap" CXX_VISIBILITY_PRESET hidden VISIBILITY_INLINES_HIDDEN ON)
endif()

# Its RPC by oscairn-json-rpc, a line at a time (rust/src/bin). Not on Windows (#257): a repository's index
# key is refused as unsigned, repository.py imports pwd, and library.py checks the key file's mode.
if(Python3_Interpreter_FOUND AND OSCAIRN_POSIX_HOST AND NOT CMAKE_CROSSCOMPILING)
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

if(NOT OSCAIRN_POSIX_HOST)
    # RFC 0041: fails on Windows for a cause not yet looked into (#257); disabled, so it shows as such in the Windows job.
    set_tests_properties(control-plugin-check-state-from-state PROPERTIES DISABLED TRUE)
endif()
