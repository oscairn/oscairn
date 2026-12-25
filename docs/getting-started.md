# Getting started

How to run Oscairn on a computer, in a DAW and on a keyboard. Oscairn is alpha software with no public
release to download yet, so today every way starts with building it from source. The releases will come with
[installers](desktop-installer.md) for the app and the DAW plugin.

| Where | State today |
| --- | --- |
| [macOS](#macos) | The desktop app is tested here |
| [Linux](#linux) | Builds and passes its tests in CI; the app itself is untested |
| [Windows](#windows) | Partial: CI builds the app and runs the tests of the parts ported so far |
| [DAW plugin](#the-daw-plugin) | CLAP, VST3 and AU (macOS) build and pass their validators; no editor yet, not tried in a DAW |
| [Hardware](#on-a-device) | The Roland FANTOM-07, installed by hand |

Which devices those are, and how far each has been tried: [supported devices](supported-devices.md).

## Build the desktop app

Every platform needs CMake 3.21 or later, Ninja, a C++20 compiler and Rust through rustup.
`tools/install-rust.sh` installs the Rust release the build pins, and rustup when it is missing. The
first build downloads the UI's Rust crates and takes a few minutes.

### macOS

macOS 13.3 or later, with Xcode's command line tools:

```bash
brew install cmake ninja
tools/install-rust.sh
cmake -S . -B build-app -G Ninja -DCMAKE_BUILD_TYPE=RelWithDebInfo -DOSCAIRN_STANDALONE=ON -DOSCAIRN_UI=ON
ninja -C build-app oscairn_standalone
open build-app/hosts/standalone/app/Oscairn.app
```

### Linux

The packages, by their Debian and Ubuntu names; CI uses Ubuntu 24.04:

```bash
sudo apt-get install build-essential cmake ninja-build curl python3 libasound2-dev libcurl4-openssl-dev \
    libfreetype-dev libfontconfig1-dev libx11-dev libxext-dev libxinerama-dev libxrandr-dev libxcursor-dev \
    libxi-dev libxkbcommon-dev
tools/install-rust.sh
cmake -S . -B build-app -G Ninja -DCMAKE_BUILD_TYPE=RelWithDebInfo -DOSCAIRN_STANDALONE=ON -DOSCAIRN_UI=ON
ninja -C build-app oscairn_standalone
build-app/hosts/standalone/app/oscairn-ui
```

It needs a desktop with X11 or XWayland.

### Windows

The port is in progress ([RFC 0041](rfcs/0041-windows-desktop.md)), and there is no Windows release. From a
Visual Studio developer prompt, with Ninja and the pinned Rust release installed, CI builds it so:

```bat
cmake -S . -B build -G Ninja -DCMAKE_BUILD_TYPE=Release -DOSCAIRN_POSIX_HOST=OFF -DOSCAIRN_STANDALONE=ON -DOSCAIRN_ENGINE=ON -DOSCAIRN_UI=ON
cmake --build build
```

The app is left in `build/hosts/standalone/app`. `OSCAIRN_POSIX_HOST=OFF` leaves out what is not ported
yet, the isolated plugin scanner among it. CI starts the app only on a null audio device, so its sound and
MIDI on Windows are untested.

## First steps in the app

1. **Home** has a tile for each app: Performance, Library, Setlist, Recordings and Settings. On a computer
   each opens in a window of its own; `--single-window` keeps them in one.
2. **Sound.** The app plays through the default audio output. Choose another in **Settings › Audio**.
3. **Notes.** Every connected MIDI input plays it. With none, Play shows "No MIDI device" and a link that
   opens the on-screen keyboard.
4. **Instruments.** A build from source has only the reference plugins, such as the Basic Synth. In the
   **Library**, **Install... › Catalog** lists Oscairn's own instruments and effects: FM, VA, the Organ, the
   Sampler, Effects and the Arpeggiator. They come from [the package
   repository](../README.md#the-package-repository), signed, and need the network.
5. **Files.** **Install... › File** opens an `.olib` file: a library, an exported Performance or Sound, or
   a plugin package ([format 4](library-archive.md#version-4)). The Library exports your own the same way.

Useful options of `oscairn-ui` (inside the bundle on macOS, `Oscairn.app/Contents/MacOS/oscairn-ui`):

| Option | What it does |
| --- | --- |
| `--play` | Starts with the startup instrument and its sequencer playing |
| `--plugins DIR` | Finds plugins in this folder instead of the bundled one |
| `--audio null` | No sound and no MIDI device: for tests and scripted checks |
| `--socket PATH` | Uses an engine already running instead of starting one |

## The DAW plugin

The plugin plays one Performance from your Library ([RFC 0047](rfcs/0047-daw-plugin.md)). It is for
trying and testing, not yet for a project you depend on. What exists:

- notes and controllers in, by MIDI channel, and the main stereo output;
- 19 parameters to automate: eight knobs, eight sliders, the pitch and modulation wheels, and the scene;
- the Performance saved in the DAW's project, with packages and samples by reference.

Not built yet: the editor, learning more parameters, extra outputs, and following the DAW's tempo and
transport. It does not run on Windows.

Build it on macOS or Linux (leave out `oscairn_auv2` on Linux):

```bash
cmake -S . -B build-formats -G Ninja -DCMAKE_BUILD_TYPE=Release -DOSCAIRN_DAW_FORMATS=ON
cmake --build build-formats --target oscairn_clap oscairn_vst3 oscairn_auv2
```

This makes `Oscairn.clap`, `Oscairn.vst3` and `Oscairn.component` under `build-formats/`, unsigned. Copy the one your DAW
loads into its plugin folder:

| Format | macOS | Linux |
| --- | --- | --- |
| CLAP | `~/Library/Audio/Plug-Ins/CLAP` | `~/.clap` |
| VST3 | `~/Library/Audio/Plug-Ins/VST3` | `~/.vst3` |
| AU | `~/Library/Audio/Plug-Ins/Components` | none |

Until it has an editor, the plugin reads the Performance to play from the environment the DAW was started
with. Without it a new instance is silent:

- `OSCAIRN_CLAP_PERFORMANCE`: the Performance's ID, the `id` under `info` in its `performance.json`
  ([format](performance-format.md)) in the [data folder](developer-guide.md#environment-variables);
- `OSCAIRN_BUNDLED_PLUGINS`: the folder of Oscairn's bundled plugins, for a Performance that uses them.

## On a device

Oscairn runs on a Roland FANTOM-07, beside Roland's own system and without replacing its firmware. Read
[supported devices](supported-devices.md#roland-fantom-06--07-and--08) first. A
[USB installer](devices/roland-fantom-0/usb-install.md) is built but not yet run on a keyboard, and no release holds
it yet; until then it takes root access and steps done by hand ([bringing up a fresh
unit](fantom-0.md#bringing-up-a-fresh-unit)). Either way it is at your own risk.

To see Oscairn boot as a device does, without one, run the [Linux image](../os/README.md) in QEMU.

## Next

- Write a plugin: [developer guide](developer-guide.md).
- Drive Oscairn from a script or a controller: [control protocol](control-protocol.md).
- What is built and what comes next: [roadmap](roadmap.md).
- Something does not work: open an issue at [github.com/oscairn/oscairn](https://github.com/oscairn/oscairn/issues).
