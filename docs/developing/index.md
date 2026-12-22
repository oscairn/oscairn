# Developer documentation

Start with the [developer guide](developer-guide.md) to build a plugin, controller, host or
hardware integration. It describes the current contracts and runnable examples. The
[architecture](architecture.md) explains the overall design, and the [roadmap](roadmap.md) says
what is built and what comes next.

## Plugins

| Document | What it covers |
| --- | --- |
| [Writing and porting plugins](plugins/plugin-porting.md) | The [plugin architecture](plugins/plugin-porting.md#plugin-architecture) (ABI, package, item types, models, saved states, layouts), then porting, testing and publishing |
| [Layout files](plugins/layout-file.md) | A plugin's screen as data; [JSON Schema](plugins/layout-file.schema.json) |
| [Writing a widget](plugins/layout-widgets.md) | A control or view of the plugin's own inside a layout |
| [Sample players and formats](plugins/sample-players-and-formats.md) | Research behind the native sample engine |
| [Sequencer evaluation](plugins/sequencer-evaluation.md), [Modular engine evaluation](plugins/modular-engine-evaluation.md) | What was compared before building or porting each |

## Host and control

| Document | What it covers |
| --- | --- |
| [Control protocol](host/control-protocol.md) | The API every UI, editor, script and controller uses; [JSON Schema](host/control-protocol.schema.json) |
| [Rust UI](host/rust-ui.md) | The interface on a device and on a computer |
| [Design language](host/design-language.md) | Layout, controls and themes |
| [Releasing](host/releasing.md) | Cutting a release, and the build caches |
| [Changes the packages repository needs](host/packages-repository-changes.md) | A work order of November 2026 |

## Formats

| Format | Schema |
| --- | --- |
| [Library archives and packages](formats/library-archive.md) | [package](formats/package.schema.json), [package part](formats/package-part.schema.json) |
| [Performances](formats/performance-format.md) | [performance](formats/performance.schema.json) |
| [Setlists](formats/setlist-format.md) | described in the document |
| Device profiles ([RFC 0024](../rfcs/0024-device-profiles.md)) | [profile](formats/profile.schema.json) |
| Panel maps ([on a FANTOM-0](../fantom-0.md)) | [panel map](formats/panel-map.schema.json) |
| Themes ([design language](host/design-language.md)) | [theme](formats/theme.schema.json) |

## By task

| Task | Documentation |
| --- | --- |
| Build and run Oscairn | [Project README](../../README.md) |
| Write an instrument, effect or sequencer | [Developer guide](developer-guide.md), [reference plugins](../../plugins/README.md) |
| See the decisions every plugin follows: ABI, package, item types, models, saved states, layouts | [Plugin architecture](plugins/plugin-porting.md#plugin-architecture) |
| Bring an existing CLAP plugin to Oscairn | [Writing and porting plugins](plugins/plugin-porting.md) |
| Test a plugin as built, through the library, an archive and the plugin store | [Test before publishing a plugin](developer-guide.md#test-before-publishing-a-plugin) |
| Sign plugin builds and archives | [Signing keys and plugin builds](developer-guide.md#signing-keys-and-plugin-builds), [signatures in archives](formats/library-archive.md#signatures) |
| Run plugins in worker processes, or set their memory limits | [In a worker process](plugins/plugin-porting.md#in-a-worker-process), [environment variables](developer-guide.md#environment-variables), [RFC 0010](../rfcs/0010-plugin-worker-isolation.md) |
| Use the C++ graph or embed the engine | [Core](../../core/README.md), [Session and Control](../../core/control/README.md) |
| Write a UI, editor, script or controller | [Control protocol](host/control-protocol.md), [JSON Schema](host/control-protocol.schema.json) |
| Load CLAP plugins and measure them | [CLAP host](../../core/clap-host/README.md) |
| Port or load an LV2 plugin | [LV2 support and limits](../../core/lv2-host/README.md) |
| Preserve held notes across sound changes | [Native context contract](../rfcs/0005-sound-contexts.md), [prepared-sound control API](host/control-protocol.md#prepared-sounds) |
| Write a MIDI effect or route audio-generated notes | [MIDI references](../../plugins/midi-effects/README.md), [hybrid routing and feedback](architecture.md#midi-effects-hybrid-plugins-and-feedback) |
| Export plugin state or edit sample properties | [Sound-management controls](host/control-protocol.md#state-export-presets-and-patch-properties) |
| Choose or build the main sequencer | [Sequencer evaluation](plugins/sequencer-evaluation.md) |
| See why the Modular instrument was ported as it was | [Modular engine evaluation](plugins/modular-engine-evaluation.md), [the wrapper](../../plugins/modular/README.md) |
| Design parts, routing, mixer, plugin editors or control assignments | [Performance UI RFC](../rfcs/0011-performance-ui-and-editors.md) (in progress: steps 1 to 4 and undo built) |
| Drive external MIDI/CV gear, sync clocks or link several devices in one setlist | [Sync and multi-device RFC](../rfcs/0012-sync-external-midi-and-multi-device.md) (in progress: MIDI out and clock out built) |
| Build native sample support or choose a sample format | [SFZ-based native samples and conversion plan](../rfcs/0008-sfz-native-samples-and-conversion.md), [player/format research](plugins/sample-players-and-formats.md), [ESP notes](../devices/yamaha-montage-modx-m.md) (first one-region slice implemented; multisample planned) |
| Save, reopen, import or export a Performance | [Format and behavior](formats/performance-format.md), [JSON Schema](formats/performance.schema.json) |
| Install a library, or read and write export archives | [Library archive format](formats/library-archive.md) |
| Emit parameter-lock lanes from a sequencer | [Parameter-target extension](../rfcs/0002-param-target.md) |
| Configure audio, MIDI and helper processes | [Hosts](../../hosts/README.md) |
| Build or change the Rust UI | [Rust UI](host/rust-ui.md) |
| Build the Linux image | [OS instructions](../../os/README.md) |
| Cut a release (the macOS dmg) | [Releasing](host/releasing.md) |
| Prepare a Roland FANTOM-0, or map its panel | [Running on a FANTOM-0](../fantom-0.md), [panel map schema](formats/panel-map.schema.json) |
| Describe a device, or check whether a Performance fits its CPU and memory | [Device profiles](../rfcs/0024-device-profiles.md), [profile schema](formats/profile.schema.json), [resource budgets](../rfcs/0025-resource-budgets.md) (both in progress) |
| Understand Home, the top bar and how screens flow | [System shell RFC](../rfcs/0030-system-shell-launcher-and-navigation.md) (proposed; Home built) |
| Use native plugins in other DAWs or standalone | [Planned delivery contract](../rfcs/0006-packages-and-portability.md#native-plugins-in-daws-and-standalone-applications) |
| Plan installer-free transfers and shared plugin dependencies | [Packages and cross-device portability](../rfcs/0006-packages-and-portability.md) (in part: archives carry signed plugin builds into a plugin store), [package repository](../rfcs/0031-package-repository-and-distribution.md) (in progress; the official repository is live) |
| Plan an arpeggiator or a script block | [Arpeggiator](../rfcs/0032-arpeggiator.md), [script block](../rfcs/0033-script-block.md) (both proposed) |
| Understand hardware acceleration and timestamped I/O plans | [Hardware-services proposal](../rfcs/0004-hardware-services.md) |
| Understand the overall design and priorities | [Architecture](architecture.md), [roadmap](roadmap.md), [RFC index](../rfcs/README.md) |
