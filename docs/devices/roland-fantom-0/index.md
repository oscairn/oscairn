# Roland FANTOM-0

The FANTOM-06, -07 and -08 share one main board and firmware. Oscairn runs beside Roland's own
system, in a chroot on the instrument's stock Linux. It replaces none of Roland's files, and
the instrument can still start Roland's app.

## Status & Support Matrix

| | Status |
| --- | --- |
| **Tier** | Supported |
| **Audio** | Works: 48 kHz, 128-frame blocks, main left and right. SUB OUT and the audio inputs are not mapped |
| **MIDI** | The instrument's keys and a USB MIDI keyboard work. The DIN sockets are not confirmed |
| **Display / UI** | Works: full screen at 1280 × 720, with touch |
| **Panel controls** | Knobs, sliders, wheels and buttons are read through a panel map; some fixed buttons do nothing yet |
| **Storage** | Performances and libraries are kept on the internal storage, inside the Oscairn bundle; an update copies them across |
| **Persistent install** | By hand, as root: a bundle and one line in the start script. There is no installer |
| **Physically tested** | Yes: FANTOM-07, System Program Ver. 1.08. Ver. 1.50 has not been run with Oscairn yet; the -06 and -08 have no profile and are untested |
| **Sound / Performance conversion** | 0%: planned, waiting on the Roland synth plugins and a converter |

## Hardware

Seen on a FANTOM-07, or from [Roland's specifications](https://www.roland.com/global/products/fantom-07/specifications/).
The three models have the same panel and connectors and differ in their keyboard.

| | FANTOM-0 |
| --- | --- |
| **SoC / CPU** | NXP i.MX8M Mini, four Cortex-A53 cores at 1.2 to 1.8 GHz |
| **RAM** | 992 MiB seen by the kernel, 320 MiB of it a pool the GPU and display draw from |
| **Storage** | Internal eMMC; about 25 GB was free on the unit surveyed |
| **DSP** | Roland's own BMC chips make the stock synth voices and the main mix. Oscairn's plugins run on the CPU and send their audio to these chips |
| **Audio I/O** | MAIN OUT (L/MONO, R), SUB OUT (L/MONO, R, and stereo mini), PHONES; mic input and line inputs (L/MONO, R) |
| **MIDI / USB** | MIDI IN and OUT, USB COMPUTER (audio and MIDI), USB MEMORY, External Device port |
| **Pedals** | HOLD, CTRL1, CTRL2 |
| **Display** | 5.5" color touchscreen, 1280 × 720 |
| **Keyboard** | 61 (-06), 76 (-07) or 88 keys (-08); velocity, no aftertouch on the -07 |
| **Controls** | 8 knobs, 8 sliders, 6 function knobs, CUTOFF and RESONANCE, VALUE dial, 16 pads, pitch/mod lever, 2 wheels, S1 and S2, buttons |

What of this Oscairn uses today is in the matrix above.

## Guide

[Running Oscairn on a Roland FANTOM-0](../../fantom-0.md) has the details: the hardware, building
and starting the bundle, updates, starting at power-on, the panel map and what is still to check.
Read it before trying anything on an instrument.

- [Running in a chroot](../../fantom-0.md#running-in-a-chroot-on-rolands-linux)
- [Starting Oscairn on the unit](../../fantom-0.md#starting-oscairn-on-the-unit)
- [Installing and updating](../../fantom-0.md#installing-and-updating-oscairn)
- [Checking the panel map on a unit](../../fantom-0.md#checking-the-panel-map-on-a-unit)
- [The first run on the unit](../../fantom-0.md#the-first-run-on-the-unit)
