# Oscairn OS images

Linux images that boot straight into Oscairn, built with
[Buildroot](https://buildroot.org) 2026.08.3 as an external tree (`os/buildroot`), so
Buildroot itself stays unmodified and easy to upgrade.

| Image | Defconfig | Status |
| --- | --- | --- |
| QEMU, generic ARM64 machine | `oscairn_qemu_aarch64_defconfig` | Builds and boots; Oscairn starts and plays |
| The same, real-time test variant | `oscairn_qemu_aarch64_rt_defconfig` | See [real-time kernel](#real-time-kernel) |
| NXP i.MX8M Mini EVK (`imx8mm-evk`), the KICK's SoC | `oscairn_imx8mm_evk_defconfig` | Builds; never booted (no board here). See [i.MX8M Mini EVK](#imx8m-mini-evk) |
| Roland FANTOM-0: not an image but a root filesystem for a chroot on its stock Linux (`os/fantom-bundle.sh`) | `oscairn_fantom_bundle_defconfig` | Builds; ran on a FANTOM-07 on November 12 and 13, 2026 (the Rust UI not yet run on the unit). See [running on a FANTOM-0](../docs/fantom-0.md#running-in-a-chroot-on-rolands-linux) |

The KICK, the Ignite and the MODX have [device profiles](../hosts/common/profiles) but no image yet.

QEMU has no model of the RK3588 or the KICK's i.MX8M Mini, so the QEMU image uses the
generic `virt` machine with a Cortex-A76 CPU (code is built for the RK3588's
Cortex-A76/A55). It tests the toolchain, packaging and startup, not board-specific parts
(display controller, audio codec, panel).

The QEMU image does not suit the KICK: Cortex-A76/A55 code is ARMv8.2, and the KICK's
Cortex-A53 is ARMv8.0, so its binaries may stop with an illegal instruction there. The EVK
image is built for the Cortex-A53. See [running on a KICK](../docs/kick.md).

## What is in the image

- GCC 15, glibc, Linux 6.18 (LTS) with a low-latency (`PREEMPT`) kernel, BusyBox init, eudev.
  Each image's kernel has only its own board's drivers: see [kernels](#kernels).
- Oscairn: the core, the CLAP plugins in `/usr/lib/clap`, `oscairn-render`, the engine as
  `/usr/bin/oscairn-engine` (`BR2_PACKAGE_OSCAIRN_ENGINE`: the audio device library (cpal, midir) on ALSA, no X11); the desktop app
  is `oscairn-ui` alone (it starts an engine only on a computer, never on an image), and
  `BR2_PACKAGE_OSCAIRN_STANDALONE` brings the engine and the themes. No image has X.org: the UI draws
  without it, and the keymaps it reads (`xkeyboard-config`'s, in `/usr/share/X11/xkb`) come with `BR2_PACKAGE_OSCAIRN_UI`.
- The session (`board/common/session`): at boot, `/etc/init.d/S95oscairn` starts
  `/usr/libexec/oscairn-session`, which raises the locked-memory limit (`RLIMIT_MEMLOCK`) to
  unlimited for the engine and its workers, starts the engine (restarted if it exits) and the
  Rust UI in [the device's Wayland compositor](../docs/rust-ui.md#the-devices-compositor), with no X
  server (restarted if it exits; straight on the display through KMS if the compositor can show nothing),
  with no handover as the FANTOM bundle has: a screen not yet ported to Rust (the
  Groovebox, Recordings) says in its tile that it is not here. The profile is named in
  `/etc/default/oscairn` (`--profile qemu-aarch64`: the image's
  [device profile](../docs/rfcs/0024-device-profiles.md), which fills the screen with the KICK's
  screen layout, starting at Home, and asks for 128-frame audio blocks). Logs: `/var/log/oscairn-engine.log` and
  `/var/log/oscairn-ui.log`, which lead to rings in RAM ([RFC 0038](../docs/rfcs/0038-diagnostics-backup-and-reset.md#built-logs-the-screen-and-the-support-file));
  warnings and errors are kept in `Logs/system.log` in the data folder. X.org is still built into the image, unused. Without a display it runs [headless](#headless).
  F10 held at power-on puts the settings back ([RFC 0038](../docs/rfcs/0038-diagnostics-backup-and-reset.md#as-built)); a board names its own
  key in `/etc/default/oscairn` (`OSCAIRN_RESET_KEY_DEVICE`, the input device's name, and `OSCAIRN_RESET_KEY`, the key's code) or has none.
  One on GPIO needs `CONFIG_INPUT_KEYBOARD`, which `board/common/linux.fragment` turns off, and the kernel's `gpio-keys` driver.
- HTTPS for package repositories: Mbed TLS, libcurl built against it, `ca-certificates`, and
  the `curl` tool for development ([RFC 0039](../docs/rfcs/0039-network-security.md#progress)).
- Sound through ALSA. The QEMU image uses the kernel's dummy sound card, which plays
  silently. Audio requests a 128-frame buffer, through the
  same engine as the desktop app; see [audio buffer configuration](../hosts/README.md#audio-buffer-size).
  The backend chooses a supported size if 128 is unavailable; check the startup log
  for the actual size. Reliability at 128 frames still needs validation on real hardware.
  `/etc/asound.conf` turns on ALSA's extended name hints, so a profile's `audio.device` can name
  a card by its address (`hw:1,0`); `os/scripts/alsa-slots-test.py` boots the QEMU image and
  checks that the engine writes a profile's map to a 16-channel ALSA device (a file, not a
  speaker) and opens `hw:0,0`.

## Headless

When the profile has no screen, or the board shows no display, the session runs the engine alone:
no UI. A display is a DRM output whose status is `connected` (an HDMI port with no
monitor is not one), or a framebuffer where there is no DRM; the session waits up to 10 s for
one, for its driver to load. It says why once on the
console (`oscairn-session: headless: ...`) and then runs `oscairn-engine` with its control
socket at `/run/oscairn/engine.sock`, restarting it if it exits; its log is
`/var/log/oscairn-engine.log`. The engine keeps the session's setup: the unlimited
locked-memory limit, the audio cores' partition, and the profile's reliability level
(`OSCAIRN_RELIABILITY`), so it locks its memory as under the app. It gets the options the app
would give it, from `/etc/default/oscairn-engine`, which `board/common/post-build.sh` writes from
the profile with `os/scripts/engine-args.py` (`OSCAIRN_HEADLESS`, `OSCAIRN_RELIABILITY` and
`OSCAIRN_ENGINE_ARGS`: the block, the [audio device and channel map](../hosts/README.md#audio-device-channels)
and the panel). MIDI inputs and the panel play it as they would under the app; nothing is
shown. A display that appears later is not picked up: the app starts only when the session does
(`/etc/init.d/S95oscairn restart`, or a reboot).

A profile with no screen leaves the app out of the image altogether
(`check-image-profile.py`), so `BR2_PACKAGE_OSCAIRN_ENGINE` without
`BR2_PACKAGE_OSCAIRN_STANDALONE` gives the engine on its own.

`os/build.sh test --no-display` boots the QEMU image with no display device and passes when the
session says once that it runs headless, the engine reports running and opens its audio device,
holds locked memory (`VmLck` above 0) under an unlimited limit, runs alone (no oscairn-ui, Oscairn or Xorg)
and has not restarted 30 s later, and the audio cores' checks pass without the app and X.
Passed on 2026-11-09: the session said `headless: no display (no connected DRM output or
framebuffer)` once, 22 s after power-on (10 of them waiting for a display); the engine opened
`Default ALSA Output` (the dummy card) and held 546180 kB locked (`VmLck`); one engine, never restarted, no
Oscairn or Xorg; its threads and workers alone on core 3, the audio thread at `SCHED_FIFO` 80;
`audioUnderruns` 0. `os/build.sh test` with the display still passes on the same image. No board
has run headless: whether the EVK's HDMI bridge reports no monitor as `disconnected` is untried.

## Changing the UI later

The images' UI is the Rust UI (`BR2_PACKAGE_OSCAIRN_UI`, started by the session in the
`board/common/session` overlay). No image has X11: the server, its drivers and its libraries are out of
every configuration, and the image check fails one that brings them back.

A device UI built another way (for example Qt or Slint drawing directly to the display
through DRM/KMS) is a new package and a new session overlay; the core, plugins, kernel and
the rest of the image do not change. Once the UI is its own process talking to the core
through the control API, the core will run as a separate service that does not depend on
any UI toolkit.

## Building

Needs Docker. Buildroot runs in a Debian container (`os/docker`), and its work (Buildroot
itself, downloads, compiler cache and output) lives in the Docker volume `oscairn-os`,
because Buildroot needs a case-sensitive Linux file system.

```sh
os/build.sh                       # build oscairn_qemu_aarch64_defconfig
os/build.sh test                  # boot it in QEMU and check that Oscairn starts
os/build.sh test-https            # boot it in QEMU and check fetching packages over HTTPS
```

A clean build took 12 minutes on a 16-core Mac (Docker with 8 GB of memory) with the
downloads and the compiler cache already in place; the first build, which also downloads
everything and fills the cache, takes longer (not timed). The image builds from
the working tree: committed files and new files git does not ignore.

`os/build.sh test` boots the image (4 cores, 2 GB, a 1024 x 600 display) and passes when
the session reports the Rust UI running, it is alone (no Oscairn app, no X server) and has
drawn its first frame (`oscairn-timing: shell first frame` in `/var/log/oscairn-ui.log`), the
engine reports the audio device it opened, a screenshot shows a picture (Home), and a second app
started in the guest shows its window below the top bar, with the UI back after it. Whether sound actually plays is what `os/build.sh record`
checks.
Results: `build-os/test` (console log and screenshots).

`os/build.sh test-https` boots the image with a network card and has its engine fetch from an HTTPS
server beside QEMU. It passes when a certificate from a test authority is refused until the image's CA
bundle has that authority and accepted after, one for another host name, expired or not yet valid is
refused, a server that never answers ends the fetch, and nothing is fetched while the clock is not set.
The console log is in `build-os/https`.

To hear what the image plays, `os/build.sh record [SECONDS]` boots it with a virtio sound
card and QEMU writes everything Oscairn plays to `build-os/record/oscairn.wav` (44.1 kHz,
the rate the app opens the card at). `os/scripts/compare-audio.py` checks the recording
against an offline render of the same pattern:

```sh
os/build.sh record 20
build/hosts/oscairn-render build-os/record/reference.wav --seconds 40 --rate 44100 \
    --map 0.0=1.Brightness build/plugins/oscairn-step-sequencer.clap \
    build/plugins/oscairn-basic-synth.clap
python3 os/scripts/compare-audio.py build-os/record/oscairn.wav build-os/record/reference.wav
```

QEMU records the stream the VM sends, so this checks the audio itself (every note in place,
nothing dropped or repeated), not whether the VM kept up in real time.

Other Buildroot targets go after the defconfig, for example
`os/build.sh oscairn_qemu_aarch64_defconfig oscairn-rebuild all`.

## Licenses

Every image holds, in `/usr/share/oscairn/licenses`, the license texts of everything in it, which
Settings > About > Licenses shows with the written offer of the source (`os/legal/written-offer.txt`).
Building a whole image collects them first with Buildroot's `legal-info`, in an output folder of its
own (`<defconfig>-legal`; about two minutes, again only when `os/` or a `Cargo.lock` changed), and
`os/scripts/device-licenses.py` makes the device's files from its manifest. The build stops when a
package's license file is missing, when one of the packages in `os/buildroot/package` is not in the
manifest, or when `legal-info` gives a warning that `os/legal/reviewed-warnings.txt` does not list:
look at what it says, then fix the package or add the line with the reason.

Code vendored into this repository belongs in `OSCAIRN_LICENSE` and `OSCAIRN_LICENSE_FILES`
(`os/buildroot/package/oscairn/oscairn.mk`); the crates' notices are collected from the crates.

Whoever hands out an image publishes its source beside it:

```sh
os/build.sh sources oscairn_fantom_bundle_defconfig    # build-os/<defconfig>-sources.tar
```

The archive has the source and patches of every package and build tool, Oscairn with these
scripts, Buildroot, and the configuration. The Rust compiler's source is not in it.

## Known vulnerabilities

```sh
os/build.sh cve oscairn_fantom_bundle_defconfig        # build-os/cve/<defconfig>.md and .cdx.json
```

It matches the image's packages, by version, with the NVD's database (4 GB, cloned on the first run)
through Buildroot's `cve-check`, and lists what affects them, the worst first. The Image CVEs workflow
runs it for the images every Monday. It cannot see inside the `oscairn` package: the vendored libraries
(each `upstream.json` names its version) are not checked. The crates are, by a job of their own in that
workflow: `cargo audit` holds each `Cargo.lock` against the RustSec database and fails on an advisory. One
that cannot reach us goes in `.cargo/audit.toml` with the reason. By hand: `cargo audit --file core/Cargo.lock`.

It also sees only what the NVD has analyzed, which can be weeks behind a library's own advisories: Mbed
TLS 3.6.8's 21 fixes of 2026-11-16 were not in it on 2026-12-24. The TLS library's releases and curl's
are read by hand (#820).

A CVE that a patch fixes, or that cannot apply, goes in the package's `<PKG>_IGNORE_CVES` in
`buildroot/external.mk` with the reason in a comment (a test holds that each has one). The NVD's version
ranges are often wrong for a fix carried back to an older branch, so check the package's own history
before believing a match or ruling it out. What counts is what is reachable: the kernel's USB, the
TLS library, and whatever parses files a player imports come first.

Versions ([RFC 0035](../docs/rfcs/0035-system-base.md#versions)): the kernel stays on a longterm series
and takes its newest point release in each security image; Buildroot follows its quarterly releases until
a product's first release, which moves to the newest long-term series. The FANTOM bundle has no kernel of
its own: Roland's 4.19 stays, and its vulnerabilities are not ours to fix or in this report.

A new kernel point release is its version in the three image defconfigs and its hash, from kernel.org's
`sha256sums.asc`, in `buildroot/board/common/patches`: once for `linux`, once for `linux-headers`.

## Kernels

Each board's kernel config lists only what that board's hardware needs, so an image carries no
drivers for hardware it does not have ([RFC 0035](../docs/rfcs/0035-system-base.md#optional-hardware-built-per-product)):

- `board/<board>/linux.config`: the board's drivers, as a defconfig over the kernel's defaults
  (options not named keep their default), so it lists only what differs. Buildroot uses it as
  the custom config (`BR2_LINUX_KERNEL_USE_CUSTOM_CONFIG`).
- `board/common/linux.fragment`, added to every board's: what the session and engine need anywhere
  (the low-latency kernel, `NO_HZ_FULL` and cpusets for the audio cores, ext4, devtmpfs, local
  and IP sockets, System V shared memory for X, evdev, ALSA and its sequencer), and a few defaults
  turned off that no board needs (PC keyboards and mice, USB HID, EFI boot).
- The `oscairn` package's options take out what the image's profile lacks: without
  `BR2_PACKAGE_OSCAIRN_STANDALONE` (the app, the only user of a screen) the kernel has no DRM or
  framebuffer, and without `BR2_PACKAGE_OSCAIRN_USB_GADGET` no USB gadget, whatever the board's
  config lists. Their drivers depend on those options, so none is left behind.

To change a board's kernel, edit its `linux.config` and rebuild with
`os/build.sh <defconfig> linux-dirclean all`; check a new option landed in the build's `.config`
(an option whose dependencies are missing is dropped without a word; `scripts/kconfig/merge_config.sh`
in the kernel tree names them). `linux-update-defconfig` would rewrite the file without its
comments.

Measured on 2026-11-08, before (the EVK on the arm64 `defconfig`, QEMU on Buildroot's
`aarch64-virt` config) and after:

| Image | Kernel options set | `Image` | Modules | Target folder |
| --- | --- | --- | --- | --- |
| EVK, before | 4,569 | 39.5 MiB | 1,424 (79 MiB) | 239.0 MB |
| EVK, after | 984 | 11.1 MiB | 30 (2.0 MiB) | 133.4 MB |
| QEMU, before | 1,103 | 12.6 MiB | 5 | 103.2 MB |
| QEMU, after | 869 | 9.7 MiB | 2 | 102.8 MB |

The real-time QEMU variant's `Image` went from 12.6 to 9.8 MiB (879 options). The target folder includes the EVK's copy of `Image` in `/boot`. The QEMU image still passes
`os/build.sh test`. Not in either kernel: Wi-Fi, Bluetooth, touch screens, cameras, batteries,
USB storage and FAT or exFAT (RFC 0037 adds them per product), netfilter (RFC 0039).

## The image and its profile

An image's defconfig, its `oscairn` package options and the [device profile](../docs/rfcs/0024-device-profiles.md)
its session starts the app with (`--profile` in the overlay's `/etc/default/oscairn`) must agree
on the optional hardware ([RFC 0035](../docs/rfcs/0035-system-base.md#optional-hardware-built-per-product)).
`os/scripts/check-image-profile.py` checks it, and `board/common/post-build.sh` runs it on every
build, so a mismatch fails the build. For each feature, from the profile:

| Feature | Declared by | Declared: the image must have | Not declared: the image must not have |
| --- | --- | --- | --- |
| Display | `screens` | `BR2_PACKAGE_OSCAIRN_STANDALONE`, the Rust UI (`BR2_PACKAGE_OSCAIRN_UI`); DRM, fbdev emulation, `/dev/fb`; the keymaps the UI reads (`/usr/share/X11/xkb`) | those options; DRM, framebuffers; the themes, `oscairn-ui`, `oscairn-compositor`, any file naming `libX11.so` |
| Touch | a screen's `touch` | `CONFIG_INPUT_TOUCHSCREEN` | the same |
| Bluetooth | `bluetooth` (RFC 0036) | `BR2_PACKAGE_OSCAIRN_BLUETOOTH` (not built yet), `CONFIG_BT` | BlueZ, BlueALSA; `CONFIG_BT`; `bluetoothd`, BlueALSA's files, `libbluetooth`, Bluetooth firmware, any file naming `libbluetooth.so` |
| Wi-Fi | `network.wifi` | `CONFIG_CFG80211` | `wpa_supplicant`, iwd, hostapd, iw, wireless tools, the regulatory database; `cfg80211`, `mac80211`; their files and Wi-Fi firmware |
| Ethernet | `network.ethernet` | `CONFIG_NETDEVICES` | `CONFIG_ETHERNET`, virtio-net |
| Battery | `power.battery` | `CONFIG_POWER_SUPPLY` | any `CONFIG_BATTERY_*` or `CONFIG_CHARGER_*` |
| USB device | `midi.usbDevice` | `BR2_PACKAGE_OSCAIRN_USB_GADGET`; the gadget with configfs MIDI and UAC2 | that option; `CONFIG_USB_GADGET` |
| USB host | `midi.usbHost` | `CONFIG_USB`, USB audio and MIDI | `CONFIG_USB` |
| Roland panel and keys | `panel.protocol` `roland-i2c-slave` or `keyboard.protocol` `roland-bmc-stock` (the FANTOM-07) | `BR2_PACKAGE_OSCAIRN_ROLAND_FANTOM0` (CMake's `OSCAIRN_ROLAND_FANTOM0`) | that option; `oscairn-panel-holder`, `oscairn-panel-dump`, `/usr/share/oscairn/panels`, `oscairn-control-request`, `oscairn-tickgen-reset`, `oscairn-update`, `oscairn-fantom-start`, `-stop`, `-boot`, `-restart` and `-update` (all but `oscairn-update` from `devices/roland-fantom0/`) |
| Camera | `camera` (none yet) | `CONFIG_MEDIA_SUPPORT` | the media subsystem, libcamera, libv4l |

No image, with a screen or without, may have X.org: `BR2_PACKAGE_XORG7` or an X server set, or `Xorg` or
`libX11` in the target, fails the check.

At build time it reads Buildroot's `.config`, the kernel's resolved `.config` and the target
folder. An image without a kernel of its own (a root filesystem for a chroot on another system's
kernel) has no kernel config to check: the kernel it runs on decides. It sets
`BR2_PACKAGE_OSCAIRN_USB_GADGET` all the same, for the engine's part (CMake's
`OSCAIRN_USB_GADGET`).

`os/scripts/test_image_profile.py` (the `image-profile-consistency` test in the CMake
build) checks every product defconfig against its profile from the Buildroot options alone, and
each rule on a made-up pedal with nothing optional: one thing of a missing feature left in (an
option, a package, a kernel option, a file, a program naming a library), or a declared feature
missing, fails it.

Checked on 2026-11-08: the QEMU image (display, Ethernet) and the EVK image (display, Ethernet,
USB device and host) pass. Each checked against the other's profile fails, naming the USB
gadget and host the QEMU image lacks or the EVK image has, and a QEMU build whose session was
made to name the EVK's profile stopped at `target-finalize` with the same mismatches.

## USB flash drives

**Every device with a USB port a flash drive fits must import and export `.olib` archives with one**
([#836](https://github.com/oscairn/oscairn/issues/836)). For a new device that means:

- The system mounts a drive by itself when it is plugged in, also while Oscairn runs, under
  `/media`, `/run/media` or `/mnt`, at least FAT32 and exFAT, writable, and unmounts it when it is pulled out.
- Oscairn sees those mounts. Where it runs in a chroot, the folder is mounted there as a slave of the
  system's, so that later mounts reach it; the FANTOM-0's bundle
  [does](../docs/fantom-0.md#usb-flash-drives). Nothing internal, a boot partition above all, is
  mounted there with them.
- The Library's file chooser (`ui/src/library/files.rs`) then shows a **USB Drive** row in every
  folder, for Install and Export, reached without touch. It takes from `/proc/mounts` the disks
  (`/dev/sd*`) mounted under those three folders. On a computer it is what is in macOS's
  `/Volumes`, and Windows's removable drive letters.

The images built here do not meet it yet: their kernels have no USB storage, FAT or exFAT and
nothing mounts a drive. That is [#133](https://github.com/oscairn/oscairn/issues/133)
([RFC 0037](../docs/rfcs/0037-storage-and-file-transfer.md), which mounts at `/media/<volume UUID>`).

## Real-time kernel

`BR2_PACKAGE_OSCAIRN_REALTIME_KERNEL` (in the `oscairn` package's options) builds the kernel with
`PREEMPT_RT`: it sets `CONFIG_EXPERT` and `CONFIG_PREEMPT_RT` through the package's kernel
config fixups, so any product defconfig turns it on with one line. Linux 6.18 has it in mainline
on ARM64; no patch is needed ([RFC 0035](../docs/rfcs/0035-system-base.md#the-kernel)).
`oscairn_qemu_aarch64_rt_defconfig` is the QEMU image with it and `rt-tests` (`cyclictest`,
`hackbench`), a test variant; the product image stays as it is until a board has been measured.

```sh
os/build.sh oscairn_qemu_aarch64_rt_defconfig
# in the build container, as os/build.sh runs it: boot it and run cyclictest for 60 s
python3 /src/os/scripts/cyclictest-qemu.py /work/output/oscairn_qemu_aarch64_rt_defconfig/images /out/cyclictest 60
```

Built and booted on 2026-11-07: the kernel reports `SMP PREEMPT_RT`, `boot-test.py` passes on
it (Oscairn running, audio opened, Home on screen), and a 60 s `cyclictest` run beside the
playing app reported maxima of 3.5 to 4.5 ms per core. QEMU's figures mean nothing for
hardware (its guest cores are host threads); `compare-audio.py` was not run on it. The
procedure for a device is in [running on a KICK](../docs/kick.md#measuring-latency).

## Audio cores

An image whose profile is at the `instrument` or `pass-through` level keeps its last
`compute.realtimeCores` cores for audio ([RFC 0035](../docs/rfcs/0035-system-base.md#cores-for-audio)),
as long as one core is left for everything else: core 3 of the four on the QEMU image and the
EVK, cores 0 to 2 for housekeeping. When the image is built, `board/common/post-build.sh` works
them out from the profile with `os/scripts/audio-cores.py` and

- adds `nohz_full=` (no scheduler tick on an audio core running one task) and `irqaffinity=` (new
  interrupts on the housekeeping cores) to the kernel's command line: in the EVK's
  `extlinux.conf`, and in `kernel-args` beside the images, which `os/build.sh test` and `run` and
  `cyclictest-qemu.py` pass to QEMU;
- writes `/etc/default/oscairn-cores` for the session.

At start, `oscairn-session` mounts cgroup v2, makes `/sys/fs/cgroup/oscairn-audio` an isolated
cpuset partition of the audio cores, moves every interrupt it can to the housekeeping cores, sets
the audio cores' frequency governor to `performance` and turns off their idle states slower to
leave than a tenth of the profile's block, and says on the console what it did. These hold for as
long as the session runs, not only while something sounds (there is no battery product yet). The
engine moves itself into the partition's `engine/` (`OSCAIRN_AUDIO_CGROUP`) before it starts a thread or a
worker, so all of its threads and its workers run only there and nothing else does; the app, X
and the rest run on the housekeeping cores. The priorities follow RFC 0035's table
(`core/engine/rust/src/worker/sys.rs`): the engine's audio thread (cpal's ALSA thread),
takes `SCHED_FIFO` 80 at its first callback, above the workers' and graph helpers' 70, and the
engine starts graph helpers only for the cores it may use (none with one audio core).

`os/build.sh test` checks it where `kernel-args` has `nohz_full=`: it logs in on the serial
console and reads, from `/proc` and `/sys`, the kernel's command line, the partition, which
processes are in it, every engine and worker thread's core, allowed cores, policy and priority,
the app's and X's allowed cores and every interrupt's effective affinity; it builds
`os/scripts/control-request.c` with the image's compiler, types it into the guest and reads
`session.status` there. Passed on 2026-11-08: partition `isolated` on core 3 holding the engine and
its three workers only; every one of their threads on core 3 and allowed only there; the engine's
audio thread `SCHED_FIFO` 80, one thread per worker at 70; the app and X on 0-2; every interrupt
with an effective affinity on core 0 (the per-core timer has none to set); `audioUnderruns` 0. QEMU has no
frequency scaling or idle states, so the session reported nothing to hold. What the results look
like is in `build-os/test/audio-cores.txt`.

**Memory cgroups** ([RFC 0025](../docs/rfcs/0025-resource-budgets.md#linux)): on every image, with audio
cores or not, the session enables the memory controller and makes two subtrees: `oscairn-audio`
(the partition above, where there is one) for `engine/` and `workers/<pid>`, and `oscairn` for `shell/`
(the UI) and `apps/<app>`. It then turns on compressed swap (zram, half the RAM's size) for the apps alone:
the engine, its workers, the UI and, in `oscairn-session`, the session's own processes may not swap.
`os/build.sh test` checks who is in them, what they are promised and that only a stand-in app's memory is swapped;
`os/scripts/memory-floor-qemu.py` runs `hosts/engine/tests/memory_floor.py` in the image at 4 GiB:
memory filled, apps launched up to the floor, no process killed.

Only a device can check the rest: that `nohz_full=` stops the tick on the audio core (the
`LOC` column of `/proc/interrupts` stays still there while it plays), the EVK's governor and idle
states (`/sys/devices/system/cpu/cpu3/cpufreq/scaling_governor` and `cpuidle/state*/disable`),
where the SAI and SDMA interrupts land, and whether any of it lowers `cyclictest`'s maximum and the
underrun count (the procedure in [running on a KICK](../docs/kick.md#measuring-latency)). Not
built: the audio interface's interrupt on an audio core at priority 90 (the profile does not name
it yet), releasing the frequency and idle states when nothing sounds, and `realtimeCores` as a
list of cores.

## i.MX8M Mini EVK

`oscairn_imx8mm_evk_defconfig` is the first image for real hardware: NXP's i.MX8M Mini EVK,
the reference board for the SoC of the KICK and the Ignite. **It has been built, not booted:**
there is no EVK here, and QEMU has no i.MX8M Mini model.

- **Boot chain:** Buildroot's own `imx8mm-evk_defconfig`, unchanged: TF-A v2.12, U-Boot 2025.01
  (`imx8mm_evk`) with SPL and the LPDDR4 training firmware from `firmware-imx`, packed into
  `flash.bin`; `board/freescale/imx8mm-evk/post-build.sh` writes `/boot/extlinux/extlinux.conf`
  and the `genimage` layout (GPT, `flash.bin` at 33 KiB outside the partition table, the root
  filesystem as the only partition at 8 MiB). U-Boot boots the kernel and
  `freescale/imx8mm-evk.dtb` from `/boot` on the root filesystem.
- **Kernel:** Linux 6.18.71, as in the QEMU image, from `board/imx8mm-evk/linux.config` (see
  [kernels](#kernels)): the SoC's clocks, pins, GPIO, power domains, thermal sensor, watchdog,
  frequency scaling and idle states, the BD71847 PMIC, the UART2 console, the microSD and eMMC;
  the EVK's WM8524 codec on SAI3 through `simple-audio-card` (the device tree's `wm8524-audio`
  card), SDMA as a module so its firmware (`imx/sdma/sdma-imx7d.bin`, from `firmware-imx`) loads
  from the root filesystem, the ALSA sequencer; the USB-C port (ChipIdea, with its PTN5110 port
  controller switching roles) as a host for USB MIDI and audio devices and as a device with
  configfs MIDI and UAC2 functions; Ethernet (FEC with its AR8031 PHY); the HDMI path (LCDIF, the
  Samsung DSIM MIPI-DSI host and the ADV7535 bridge, with a framebuffer for X); and
  `CONFIG_PREEMPT`. Audio and display drivers are modules, for eudev to load from the device
  tree. Left out, since the profile does not use them: PCIe, the camera, the PDM microphones,
  S/PDIF, the Bluetooth SCO link, the IR receiver, the SPI NOR flash and the power key.
- **Userspace:** the QEMU image's, unchanged: the same packages, the `board/common` session
  overlay and post-build script. `board/imx8mm-evk/overlay` replaces only
  `/etc/default/oscairn`, to pass `--profile imx8mm-evk --play` (the
  [profile](../hosts/common/profiles/imx8mm-evk.json): every guessed section listed in
  `estimated`). Built for the Cortex-A53 (`BR2_cortex_a53`; the compiler gets
  `-mcpu=cortex-a53`), so ARMv8.0, the [RFC 0035](../docs/rfcs/0035-system-base.md) SDK baseline.
- **Display:** mainline's device tree routes the EVK's MIPI-DSI output to HDMI through an
  ADV7535 bridge (an accessory card on some boards). The drivers are in the image;
  whether X gets a picture on a monitor is untried. With no monitor on the HDMI port, the
  session should find no connected output and run [headless](#headless); whether the ADV7535
  reports `disconnected` then is untried.
- **Audio:** ALSA's default device is the first card. The device tree also describes S/PDIF, a
  PDM microphone card and a Bluetooth SCO card, but their drivers are not in the kernel, so the
  WM8524 should be the only card unless a USB audio device is plugged in (untried; `aplay -l` on
  the board says). Whether the engine opens it at 128 frames is untried.
- **Real-time kernel:** `BR2_PACKAGE_OSCAIRN_REALTIME_KERNEL=y` applies here as on QEMU. With it,
  this kernel config resolves to `CONFIG_PREEMPT_RT=y` (checked with `olddefconfig`); the
  real-time kernel was not built for the EVK.

```sh
os/build.sh oscairn_imx8mm_evk_defconfig
```

Built on 2026-11-08 on a 16-core Mac (Docker with 8 GB of memory) in about 37 minutes of build
time over three runs (the first stopped at a Linux-only compile error in the app, since fixed),
with the QEMU builds' downloads and compiler cache already in the volume; the toolchain was
rebuilt for the Cortex-A53. Outputs, in `/work/output/oscairn_imx8mm_evk_defconfig/images` in
the volume: `sdcard.img` (520 MiB), `flash.bin` (1.1 MiB), `Image` (40 MiB), `freescale/imx8mm-evk.dtb`,
`rootfs.ext4` (512 MiB, 159 MiB used, 79 MiB of it kernel modules). With the board's own kernel
config (2026-11-08, [kernels](#kernels)): `Image` 11.1 MiB, 2.0 MiB of modules, and 147.7 MiB of
`rootfs.ext4` in use by `dumpe2fs`'s count (blocks less free blocks, the journal included; how
the 159 MiB was counted is not recorded, so the two are not compared).

Checked without hardware: `flash.bin` sits byte for byte at 33 KiB in `sdcard.img`, after the
GPT (which ends at 17 KiB), and the root filesystem at 8 MiB, with the partition UUID
`extlinux.conf` names as `root=`; the kernel config has the drivers above (checked again with the
board's own config); the Oscairn binaries
are aarch64 and, under `qemu-aarch64 -cpu cortex-a53` with the image's own libraries,
`oscairn-engine --help` runs and `oscairn-render` renders the step sequencer, Basic Synth and
Delay offline (4 s at 48 kHz, peak 0.45).

### Flashing and booting an EVK

1. Write the image to a microSD card (all its contents are lost; check the device name first):

   ```sh
   docker run --rm -v oscairn-os:/work -v "$PWD":/out debian:trixie-slim \
       cp /work/output/oscairn_imx8mm_evk_defconfig/images/sdcard.img /out/
   sudo dd if=sdcard.img of=/dev/<your-sd-device> bs=4M conv=fsync   # macOS: /dev/rdiskN
   ```

2. Set the boot switches to boot from the microSD card (Buildroot's
   `board/freescale/imx8mmevk/readme.txt`: SW1101 `0110110010`, SW1102 `0001101000`, D1 to D10;
   check them against NXP's quick start guide for your board revision).
3. Connect the micro-USB **debug** port to a computer. It shows two serial ports; the console
   (the SoC's UART2, `ttymxc1` in Linux) is the second, for example `/dev/ttyUSB1`. Open it at
   115200 baud, 8N1: `picocom -b 115200 /dev/ttyUSB1`.
4. Optionally connect an HDMI monitor and headphones to the audio jack, then power on.

**What to watch on the console:** U-Boot SPL and the DDR training, then U-Boot, which should
find `/boot/extlinux/extlinux.conf` on the card and load `Image` and the device tree; the kernel's
log; then the session's lines: `oscairn-session: locked memory: unlimited`,
`engine running (pid N)`, `Rust UI running (pid N)` and the engine's
`audio output` line naming the device it opened; and a login prompt (`root`, no password).
Report what stops where, and the output of `aplay -l`,
`dmesg | grep -i -E "sai|wm8524|sdma|dsim|adv7511|mxsfb"`, `/var/log/oscairn-engine.log` and
`/var/log/oscairn-ui.log`.

## Next

- A board image for an RK3588 development board (mainline kernel), with a real audio
  interface and a real-time kernel, and latency measurements.
- Booting the i.MX8M Mini EVK image on a board, then the KICK, once units exist: its kernel,
  display, audio codec, and a driver for the panel ([what exists today](../docs/kick.md)).
- Signed updates with A/B system images.

## Optional LV2 hosting

`BR2_PACKAGE_OSCAIRN_LV2` selects Lilv and enables the core's LV2 adapter. It requires a
dynamic-library toolchain. It is off in the existing QEMU defconfig; this change does not
add LV2 bundles to the image. Install native target builds of bundles separately. The
initial [host subset](../core/lv2-host/README.md) applies on devices too. The LV2-enabled
Buildroot image has not yet been rebuilt or boot-tested.
