# Supported devices

What Oscairn runs on today, and how far each has been tried. "Tried" means someone ran it there; a build or
a profile alone is not support.

| Device | State |
| --- | --- |
| Mac (Apple silicon) | The desktop app is tested here |
| Linux computer (x86_64, arm64) | Builds and passes its tests in CI; the app itself is untested |
| Windows computer (x86_64) | Partial build in CI; no release ([RFC 0041](rfcs/0041-windows-desktop.md)) |
| Roland FANTOM-07 | Runs, installed by hand; the only hardware tried |
| Roland FANTOM-06, FANTOM-08 | Not tried; each needs a profile and panel map of its own |
| QEMU, generic ARM64 | The [Linux image](../os/README.md) boots into Oscairn, for development |
| Android phone or tablet (arm64) | Groundwork only: the audio, MIDI and CLAP crates build for it, no app runs yet ([Android](devices/android.md)) |

To build and start it: [getting started](getting-started.md). The other profiles in
[`hosts/common/profiles`](../hosts/common/profiles) describe external MIDI controllers, test boards and
products Oscairn has not run on; their estimated values are marked so.

## Roland FANTOM-06, -07 and -08

The three share one main board and firmware. FANTOM is a trademark of Roland; Oscairn is not affiliated with or
endorsed by Roland, and this repository holds none of Roland's files.

**How it runs.** Oscairn is a bundle in a folder of its own, started in Roland's app's place. It brings its own
system libraries and does not replace Roland's kernel, boot loader or firmware. To start at power-on it needs one line
added to Roland's start script. A [USB installer](devices/roland-fantom-0/usb-install.md) puts both in place; it has not
been run on a keyboard yet. Pressing TEMPO while the FANTOM picture shows at power-on starts Roland's app
instead ([starting at power-on](fantom-0.md#starting-at-power-on)).

**What works on the FANTOM-07:** the keys, the touch screen, the panel's sliders, knobs, wheels and pads, the sustain
pedal, sound at PHONES, and a USB MIDI keyboard on USB MEMORY. The panel's buttons are read too, but many have no
function in Oscairn yet.

**What does not, or is not known:**

- no sound reaches SUB OUT, and the audio inputs are not mapped; MAIN OUT has not been measured;
- the MIDI sockets and USB COMPUTER have not been tried with Oscairn;
- the keys have velocity but no aftertouch, as the instrument itself.

The measurements behind this are in [running on a FANTOM-0](fantom-0.md).

### Roland System Program versions

| Version | State |
| --- | --- |
| 1.08 | What Oscairn was measured and run on |
| 1.50 | Not tried on a keyboard |

Check yours under MENU › SYSTEM › INFO before you begin. On 1.50:

- **Root access.** Installing Oscairn by hand needs root over SSH. The
  [published installer](https://github.com/oscairn/RolandRevEng/blob/main/packages/README.md) accepts 1.08 and,
  since [RolandRevEng#3](https://github.com/oscairn/RolandRevEng/pull/3), 1.50. On 1.50 it has run only in a
  container against the 1.50 files, not yet on a keyboard.
- **The keyboard's other processors.** 1.50 replaces the firmware that serves the panel, keys, lamps and audio
  link. Oscairn's support for those was measured against 1.08, so each needs checking again
  ([the checks](fantom-0.md#bringing-up-a-fresh-unit)).
- **Updating a keyboard that has Oscairn.** Expect a Roland update to put back Roland's own start script. The
  keyboard then starts Roland's app, and the line has to be added again.

**Installing Oscairn on a keyboard is at your own risk.** There is no warranty ([`LICENSE`](../LICENSE)).

## Adding a device

Open an issue first, saying what the device is and what you can run on it. The parts, in order:

1. **A way in.** Your own programs must run on it: Linux on a 64-bit ARM or x86 processor is what Oscairn has
   today, with an audio device ALSA can open.
2. **A device profile:** one JSON file saying what the product has (processor, memory, audio, controls, screens,
   MIDI). See [RFC 0024](rfcs/0024-device-profiles.md) and the [schema](profile.schema.json). List every section you have not
   measured under `estimated`. To build it in, put it in
   `hosts/common/profiles` and add its name to `OSCAIRN_PROFILE_FILES` in
   [`hosts/audio/CMakeLists.txt`](../hosts/audio/CMakeLists.txt).
3. **Its panel,** when the controls do not arrive as MIDI: a reader in a folder of its own under
   [`devices/`](../devices), behind a build option that is off by default, so no other product carries it. The FANTOM's
   is the example, with a [panel map](panel-map.schema.json) naming each control. Every action must work without touch.
4. **A system to run in:** a Buildroot image for the board, or a bundle beside the maker's own system
   ([OS images](../os/README.md)). The build checks the image against the profile.
5. **Proof on the unit.** Write a page like [the FANTOM's](fantom-0.md): what was tried, on what date, and what was
   not. Then add the device to the table above.

Findings go in your own words. A maker's firmware, binaries, samples and code never go in this repository.

An external MIDI controller is not a device in this sense. It needs only a
[controller profile](rfcs/0024-device-profiles.md#controllers).
