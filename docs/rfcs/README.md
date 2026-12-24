# RFCs

Each design decision gets a short document: what was decided, why, and what it rules out.
Number them in order (`0002-...md`) and keep the status line up to date
(proposed, in progress, accepted, replaced). Each RFC has a **Progress** checklist after its
status: one box per build step or deliverable, checked in the same change that builds and
tests it, with a note on what remains of a step that is partly done. The
[roadmap](../roadmap.md) keeps the same boxes at a coarser grain.

| RFC | Title | Status |
| --- | --- | --- |
| [0001](0001-license.md) | License | accepted; done, frozen |
| [0002](0002-param-target.md) | Parameter changes between plugins (oscairn.param-target) | done, frozen |
| [0003](0003-control-api.md) | Control API | partially implemented; local JSON-RPC transport and explicit engine/UI separation |
| [0004](0004-hardware-services.md) | Hardware services, event timing and engine backends | proposed; step 1 built |
| [0005](0005-sound-contexts.md) | Native prepared sound contexts | instrument contexts and full snapshots implemented; SFZ patches via the Legacy Sampler; effects covered by 0007 |
| [0006](0006-packages-and-portability.md) | Packages and cross-device portability | in progress: archives carry signed plugin builds into a plugin store; the rest proposed |
| [0007](0007-effect-contexts.md) | Independent effects on shared native engines | implemented Delay/bus foundation; automatic chain management planned |
| [0008](0008-sfz-native-samples-and-conversion.md) | SFZ-based native samples and Yamaha conversion | in progress: the one-region Legacy Sampler built; extension syntax and converters not defined |
| [0009](0009-sound-assets-and-dependencies.md) | Sound assets and dependencies | done, frozen; steps 1–4 implemented |
| [0010](0010-plugin-worker-isolation.md) | Plugin worker isolation | in progress: steps 1–5 implemented on macOS |
| [0011](0011-performance-ui-and-editors.md) | Performance UI, routing views and plugin editors | in progress: steps 1–4, undo and Play implemented |
| [0012](0012-sync-external-midi-and-multi-device.md) | Sync, external MIDI devices and multi-device setlists | in progress: input device selectors, MIDI out and clock out implemented |
| [0013](0013-awm2-class-sample-engine.md) | An AWM2-class sample engine | in progress, built in the sfizz fork |
| [0014](0014-fm-engine.md) | An 8-operator FM engine | proposed |
| [0015](0015-analog-modeling-engine.md) | An analog-modeling engine | proposed |
| [0016](0016-effects-suite.md) | An effects suite covering the MODX M platform | proposed |
| [0017](0017-host-tuning.md) | Host-level tuning | proposed |
| [0018](0018-voice-budget-and-stealing.md) | Voice budget and stealing | proposed; steps 1 to 4 implemented (step 3's device gate and step 4's AWM2-class gate unverified) |
| [0019](0019-adaptive-ui.md) | One UI across desktop, touch panel and small screens | in progress: steps 1 and 4 done, steps 2, 3 and 5 started |
| [0020](0020-recording.md) | Recording | proposed; steps 1 to 4 built in part |
| [0021](0021-sounds-performances-and-library.md) | Sounds, Performances and the library | in progress |
| [0022](0022-apps-and-requests.md) | Apps that open each other | in progress |
| [0023](0023-item-types.md) | Item types | proposed |
| [0024](0024-device-profiles.md) | Device profiles | in progress: step 1 built, steps 2 and 3 started |
| [0025](0025-resource-budgets.md) | Resource budgets: knowing before loading whether it fits | in progress: steps 1–8 built, 9 to 11 in part |
| [0026](0026-network-control-and-web-ui.md) | Network control and the web UI | proposed |
| [0027](0027-reliability-levels.md) | Reliability levels and the guaranteed audio path | proposed |
| [0028](0028-system-image-updates-boot-and-power.md) | The system image: updates, boot, storage and power | proposed |
| [0029](0029-internationalization.md) | Internationalization | proposed |
| [0030](0030-system-shell-launcher-and-navigation.md) | The system shell: launchers, the top bar and how screens flow | proposed; steps 1 and 2 started (Home, `home` and `back` buttons) |
| [0031](0031-package-repository-and-distribution.md) | The package repository and distribution | in progress: the official repository is live at packages.oscairn.org |
| [0032](0032-arpeggiator.md) | The arpeggiator | proposed; steps 1 and 3 built in the host, the plugin is in its own repository |
| [0033](0033-script-block.md) | The script block | proposed; not implemented, the host side of step 5 is built |
| [0034](0034-parallel-graph-rendering.md) | Parallel graph rendering | in progress: steps 1 and 2 built |
| [0035](0035-system-base.md) | The system base: real-time tuning, security, licenses, the SDK, time and services | proposed |
| [0036](0036-bluetooth.md) | Bluetooth MIDI and audio | proposed |
| [0037](0037-storage-and-file-transfer.md) | Storage and file transfer | proposed |
| [0038](0038-diagnostics-backup-and-reset.md) | Diagnostics, backup and reset | proposed |
| [0039](0039-network-security.md) | Network security | proposed |
| [0040](0040-ios-developer-builds.md) | iOS and iPadOS developer builds | proposed |
| [0041](0041-windows-desktop.md) | Windows desktop, process and IPC support | proposed |
| [0042](0042-sliders-and-drawbars.md) | Sliders that follow a part, and organ drawbars | proposed |
| [0043](0043-moving-sounds-to-newer-plugin-versions.md) | Moving sounds to newer plugin versions, and removing unused ones | proposed; being built |
| [0044](0044-panel-sections.md) | Panel sections: dedicated piano, organ and synth controls over flexible parts | proposed |
| [0045](0045-audio-scheduling-on-small-devices.md) | Audio scheduling and placement on small devices | accepted 2026-11-13 but for decision 6, held; steps 1 to 4 and 6 built |
| [0046](0046-voice-importance-across-parts.md) | Voice importance across parts | accepted 2026-11-17; steps 1 to 5 built |
| [0047](0047-daw-plugin.md) | The DAW plugin, one Performance in a wrapper | accepted 2026-11-26; not built |
| [0048](0048-plugin-sdk.md) | Plugin SDK: plugins with their own UI on every device, and export beyond Oscairn | proposed; not built |
| [0049](0049-control-layer-in-rust.md) | The control layer in Rust (#23 stage 4, with stage 3) | accepted 2026-12-06; the Rust control layer is the default (2026-12-23) and the C++ is deleted (step 5, 2026-12-24); step 4's box waits for the FANTOM timing and the owner playing it |
| [0050](0050-packages-with-multiple-part-types.md) | Repository packages with multiple part types | accepted 2026-12-06; built as RFC 0049 step 2 |
| [0051](0051-layout-widgets-and-tabs.md) | Custom widgets in layout files, and tabs the host places | proposed; steps 1 to 5 built |
| [0052](0052-models-as-library-items.md) | Models as library items: plugins list models by type | proposed; built but for slices 12 and 16 |
