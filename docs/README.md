# Oscairn documentation

Start with [Developing for Oscairn](developer-guide.md) to build a plugin, controller,
host or hardware integration. It describes the current contracts and runnable examples.
This is an early project: APIs marked `draft` can change, and a design proposal is not
an implemented capability.

| Task | Documentation |
| --- | --- |
| Build and run Oscairn on a computer, in a DAW or on a device | [Getting started](getting-started.md) |
| See which devices Oscairn runs on, or add one | [Supported devices](supported-devices.md) |
| Write an instrument, effect or sequencer | [Developer guide](developer-guide.md), [reference plugins](../plugins/README.md) |
| See the decisions every plugin follows: ABI, package, item types, models, saved states, layouts | [Plugin architecture](plugin-porting.md#plugin-architecture) |
| Write an arranger, or another plugin that plays many parts, and its app | [Arrangers](developing/arrangers.md) |
| Bring an existing CLAP plugin to Oscairn | [Writing and porting plugins](plugin-porting.md) |
| Browse host layout control styles and `@oscairn/controls-1.slint` widget primitives | [Plugin UI Kitchen Sink](plugin-ui-kitchen-sink.md), [layout files](layout-file.md), [widgets](layout-widgets.md) |
| Test a plugin as built, through the library, an archive and the plugin store | [Test before publishing a plugin](developer-guide.md#test-before-publishing-a-plugin) |
| Sign plugin builds and archives | [Signing keys and plugin builds](developer-guide.md#signing-keys-and-plugin-builds), [signatures in archives](library-archive.md#signatures) |
| Run plugins in worker processes, or set their memory limits | [In a worker process](plugin-porting.md#in-a-worker-process), [environment variables](developer-guide.md#environment-variables), [RFC 0010](rfcs/0010-plugin-worker-isolation.md) |
| Use the graph or embed the engine | [Core](../core/README.md), [Session and Control](../core/control/README.md) |
| Write a UI, editor, script or controller | [Control protocol](control-protocol.md), [JSON Schema](control-protocol.schema.json) |
| Play the engine from OSC controllers and programs | [OSC](osc.md) |
| Load CLAP plugins and measure them | [CLAP host](../core/clap-host/README.md) |
| Port or load an LV2 plugin | [LV2 support and limits](../core/lv2-host/README.md) |
| Preserve held notes across sound changes | [Native context contract](rfcs/0005-sound-contexts.md), [prepared-sound control API](control-protocol.md#prepared-sounds) |
| Write a MIDI effect or route audio-generated notes | [MIDI references](../plugins/midi-effects/README.md), [hybrid routing and feedback](architecture.md#midi-effects-hybrid-plugins-and-feedback) |
| Export plugin state or edit sample properties | [Sound-management controls](control-protocol.md#state-export-presets-and-patch-properties) |
| Choose or build the main sequencer | [Sequencer evaluation](sequencer-evaluation.md) |
| See why the Modular instrument was ported as it was | [Modular engine evaluation](modular-engine-evaluation.md) |
| Design parts, routing, mixer, plugin editors or control assignments | [Performance UI RFC](rfcs/0011-performance-ui-and-editors.md) (in progress: steps 1 to 4 and undo built) |
| Drive external MIDI/CV gear, sync clocks or link several devices in one setlist | [Sync and multi-device RFC](rfcs/0012-sync-external-midi-and-multi-device.md) (in progress: MIDI out and clock out built) |
| Build native sample support or choose a sample format | [SFZ-based native samples and conversion plan](rfcs/0008-sfz-native-samples-and-conversion.md), [player/format research](sample-players-and-formats.md) (first one-region slice implemented; multisample planned) |
| Save, reopen, import or export a Performance | [Format and behavior](performance-format.md), [JSON Schema](performance.schema.json) |
| Install a library, or read and write export archives | [Library archive format](library-archive.md) |
| Emit parameter-lock lanes from a sequencer | [Parameter-target extension](rfcs/0002-param-target.md) |
| Configure audio, MIDI and helper processes | [Hosts](../hosts/README.md) |
| Build or change the Rust UI | [Rust UI](rust-ui.md) |
| Build the Linux image | [OS instructions](../os/README.md) |
| Cut a release (the macOS dmg) | [Releasing](releasing.md) |
| Install Oscairn and choose its DAW plugin formats, or change the installers | [Desktop installers](desktop-installer.md) |
| Try Oscairn on a KICK or a KICK emulator | [Running on a KICK](kick.md) |
| Build toward the iPhone and iPad app: linked-in engines, AUv3 plugins | [Oscairn on iPhone and iPad](ios.md) (foundation only) |
| Install Oscairn on a Roland FANTOM-07 from a USB drive | [USB installer](devices/roland-fantom-0/usb-install.md) (not yet run on a keyboard) |
| Prepare a Roland FANTOM-0, or map its panel | [Running on a FANTOM-0](fantom-0.md), [panel map schema](panel-map.schema.json) |
| Describe a device, or check whether a Performance fits its CPU and memory | [Device profiles](rfcs/0024-device-profiles.md), [profile schema](profile.schema.json), [resource budgets](rfcs/0025-resource-budgets.md) (both in progress) |
| Understand Home, the top bar and how screens flow | [System shell RFC](rfcs/0030-system-shell-launcher-and-navigation.md) (proposed; Home built) |
| Use Oscairn as a plugin in a DAW | [What works today](getting-started.md#the-daw-plugin), [DAW plugin RFC](rfcs/0047-daw-plugin.md) (in progress) |
| Use native plugins in other DAWs or standalone | [Planned delivery contract](rfcs/0006-packages-and-portability.md#native-plugins-in-daws-and-standalone-applications) |
| Plan installer-free transfers and shared plugin dependencies | [Packages and cross-device portability](rfcs/0006-packages-and-portability.md) (in part: archives carry signed plugin builds into a plugin store), [package repository](rfcs/0031-package-repository-and-distribution.md) (in progress; the official repository is live) |
| Plan an arpeggiator or a script block | [Arpeggiator](rfcs/0032-arpeggiator.md), [script block](rfcs/0033-script-block.md) (both proposed) |
| Understand hardware acceleration and timestamped I/O plans | [Hardware-services proposal](rfcs/0004-hardware-services.md) |
| Understand the overall design and priorities | [Architecture](architecture.md), [roadmap](roadmap.md), [RFC index](rfcs/README.md) |

When changing a public behavior, update its owning document, schema if applicable, and
an executable test in the same change. Keep implemented behavior here and proposals in
the RFCs; avoid instructions that depend on a chat transcript or an unmerged branch.
