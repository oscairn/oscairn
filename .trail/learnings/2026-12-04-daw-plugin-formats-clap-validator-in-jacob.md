---
title: "DAW plugin formats: clap-validator in Docker, VST3 and AU through clap-wrapper"
author: Jacob
date: 2026-12-04
branch: daw-formats
cost: { minutes: 6685, tokens: 43153897 }
id: l-6c3fdaab
scope: repo
status: active
src: agent
touches:
  - hosts/plugin-clap/CMakeLists.txt
  - hosts/plugin-clap/clap_plugin.cpp
  - ".github/workflows/ci.yml"
---

## Decided
- clap-validator runs in Docker (owner rule: no tools installed on the Mac): an image FROM oscairn-ci-rust:24.04 that builds clap-validator 0.4.1 from its source tarball (cargo build --release --locked); Oscairn.clap is built for Linux in the same image (do not override HOME there: rustup then tries to download the toolchain and fails). Its state-reproducibility tests need a values rescan: stateLoad calls clap_host_params::rescan(CLAP_PARAM_RESCAN_VALUES), since setState sets the parameter values at once. The host's params extension is fetched in init, not create (CLAP forbids host calls in create).
- VST3 and AU v2 (OSCAIRN_DAW_FORMATS) use clap-wrapper's target_add_vst3_wrapper / target_add_auv2_wrapper on MODULE targets that compile clap_plugin.cpp themselves, not make_clapfirst_plugins (it makes its own CLAP target, and the CLAP module already exists). A 'clap' INTERFACE target over oscairn_clap_headers stands in for the CLAP SDK. VST3 SDK and AudioUnitSDK are FetchContent'd with SOURCE_SUBDIR none and handed over as VST3_SDK_ROOT / AUDIOUNIT_SDK_ROOT. The VST3 test uses clap-wrapper's vst3_validator target (a Debug build of Steinberg's validator in build/validator-build).
- Exports: the wrapper finds the plugin by looking up clap_entry in its own module, so clap_entry stays exported beside the format's entries (macOS: _GetPluginFactory _bundleEntry _bundleExit; AU: _*Factory; Linux: a version script, because --exclude-libs ALL would hide ModuleEntry/ModuleExit, which live in the static base-sdk-vst3).
## Watch out
- clap-wrapper's CMakeLists caches CMAKE_OSX_DEPLOYMENT_TARGET=10.13 when it is undefined, which on the next configure applies to the whole build; plugin-clap sets it to empty (the toolchain default) before fetching the wrapper.
- The Linux VST3 validator names the module after the path's last folder: pass Oscairn.vst3 itself ($<PATH:GET_PARENT_PATH,...>), not Contents/<arch>-linux/../.. .
- auval sees only registered units: copying into ~/Library/Audio/Plug-Ins/Components (a folder that did not exist) was not picked up by the running AudioComponentRegistrar, and restarting it was refused on the Mac; CI restarts it on the throwaway runner.
- Windows VST3 is blocked: hosts/plugin-core and plugin-clap are built only with OSCAIRN_POSIX_HOST on UNIX (RFC 0041).
