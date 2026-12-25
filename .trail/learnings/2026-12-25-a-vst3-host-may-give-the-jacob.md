---
title: "A VST3 host may give the DAW plugin no tempo or transport unless it asks, and the wrapper never asked, so the build patches it"
author: Jacob
date: 2026-12-25
branch: opus-292-305-306-daw-release
cost: { minutes: 53, tokens: 289185 }
id: l-d4cd1297
scope: repo
status: active
src: agent
touches:
  - hosts/plugin-clap/CMakeLists.txt
---

## Decided
- The VST3 now says it needs the tempo, meter, position, loop and play state. A strict host sends only what a plugin asks for, and the SDK's default answer is "nothing", which the wrapper left as it was. With such a host, arpeggios and sequencers never started, though the CLAP tests all passed.
- The wrapper is patched at build time. Its newest release and main branch do not have the change.
- The transport is tested through VST3 and Audio Unit by a Rust host that calls each format's own functions, with no SDK. The VST3 host in it is a strict one.
- The release installs its own Linux tarball and looks for the VST3 with Steinberg's validator, which searches the plugin folders as a DAW does.
## Tried and ruled out
- Trusting the validator for this: it passes a VST3 that asks for nothing.
- Adding the transport to the C++ test host: no new C++.
## Watch out
- A host that ends without calling the module's exit function aborts on Linux, because the wrapper's timer thread is still running. The plugin is not at fault.
- When the wrapper's version moves, the patch may stop applying; configure then fails. Drop it if the new version asks for the transport itself.
- A build of the C++ test host also builds every integration test of the control crate, each a slow link. Build the format targets by name for quick runs.
In the code: hosts/plugin-clap/clap-wrapper-transport.patch, hosts/plugin-clap/CMakeLists.txt, hosts/plugin-clap/rust/tests/formats_transport.rs, tools/installer/check-linux-release.sh.
