# Running Oscairn on a Roland FANTOM-0

A FANTOM-07 is here, running Roland's stock Linux with root login over SSH, and Oscairn first
ran on it on November 12, 2026 ([The first run on the unit](#the-first-run-on-the-unit)). This
page says what is known about the hardware, what Oscairn has for it, what of that is estimated,
how to run Oscairn beside Roland's system in a chroot, and how to check the panel map, as of
November 12, 2026.
The repository holds Oscairn's own code and data only: no Roland files, binaries or firmware,
and nothing that changes Roland's firmware or update packages.

## What is known

From the owner's notes on the hardware (Roland's GPL release of the kernel, U-Boot and device
tree, and Roland's test tool), Roland's published specifications and owner's manual, and, on
November 12, 2026, a read-only survey of a running FANTOM-07 over SSH with Roland's app left
undisturbed and nobody at the panel: `/proc`, `/sys`, the live device tree, the kernel's own
configuration (`/proc/config.gz`), the boot log, the start-up scripts and the app's open
files, threads and memory maps. What that survey showed is in
[What the unit shows](#what-the-unit-shows) below. [What Roland's programs do](#what-rolands-programs-do) points to where the keys,
the audio link, the panel and the link to the BMCs are covered. Later that day the owner stopped Roland's
app and read the devices by hand: [With Roland's app stopped](#with-rolands-app-stopped). What
none of it settles is in
[What needs the owner at the instrument](#what-needs-the-owner-at-the-instrument).

- **SoC:** NXP i.MX8M Mini, four Cortex-A53 cores at 1.2 to 1.8 GHz: the KICK's SoC. The notes
  said 2 GB of RAM; the kernel sees **992 MiB** (1,015,808 KiB at boot, 320 MiB of it a
  CMA pool the GPU and display draw from), and `free -m` reports 952 MB, with a 256 MB swap
  file. The FANTOM-06, -07 and -08 share one main board and firmware; the -07 has 76 keys,
  velocity only, no aftertouch, and weighs 7.0 kg.
- **Screen:** 5.5", MIPI-DSI, a 720 × 1280 portrait panel (`tianma,tm055jvzg18` in the device
  tree, 68 × 121 mm) that Weston turns 90° to 1280 × 720. The touch controller is a Goodix
  (the device tree says GT1151; the chip reports ID 1158) at 0x14 on I2C2.
- **Audio:** the i.MX's SAI1 runs a TDM link of 16 slots of 32 bits at 48 kHz, left-justified,
  to Roland's BMC chips, which are the bit clock and frame master: the i.MX makes no audio
  clock of its own (SAI1's master clock is off). ALSA calls it `hw:1,0`; Roland's app opens 6
  channels each way, S32_LE. The app plays its sampler on channels 2 to 5,
  leaves 0 and 1 silent, and samples from its first two input channels. **Audio played into `hw:1,0`
  is heard without Roland's app**, on every pair tried, and Oscairn's engine has played
  through it ([With Roland's app stopped](#with-rolands-app-stopped)).
- **Panel:** Roland's driver (`i2c-slave-coms`, built into the kernel) makes the i.MX an I2C
  slave at 0x08 on I2C3 and gives `/dev/i2c-slave-2`. Messages are 4 bytes, with **bit 7 set on
  the first byte**. Roland's test tool names four kinds: `PMDWEncoder`, `PMDWADChange`,
  `PMDWSwitchOn` and `PMDWSwitchOff` (encoders, analog controls, switches pressed and released),
  and analog sources `HOLD`, `WHEEL1`, `WHEEL2`, `BENDER` and `SLIDER1` to `SLIDER8`. Where the
  kind, the ID, the value and the step sit in the bytes, and each control's ID, are in
  [the map](#the-map); every control the owner touched on the unit decoded to the map's
  names. The panel reports only while a program holds the device
  ([With Roland's app stopped](#with-rolands-app-stopped)). Three buttons are not on the panel bus at all: WRITE, MENU and TEMPO are GPIO keys
  (below).
- **Keys:** a separate keyboard CPU scans them. Seen on the unit with Roland's app stopped and
  nothing sent to the BMC side: key events arrive on the USB serial line `/dev/ttyGS0`, as MIDI
  note messages with velocity, to whatever program reads it
  ([With Roland's app stopped](#with-rolands-app-stopped)). Oscairn reads them
  ([The key reader](#the-key-reader)).
- **Panel controls** (Roland's spec sheet and owner's manual, "Panel Descriptions"): the pitch
  bend/modulation lever, WHEEL1 and WHEEL2, S1 and S2; control knobs 1 to 8 and sliders 1 to 8
  with the PAN/LEVEL, CTRL and ASSIGN buttons choosing what they play; MASTER VOLUME; the
  CUTOFF and RESONANCE knobs; FUNCTION knobs E1 to E6 under the screen, which also push; the
  VALUE dial, DEC and INC; ZONE INT/EXT 1 to 8 (whether each zone sounds), ZONE 9-16 and ZONE
  SELECT; SPLIT, CHORD MEMORY, ARPEGGIO, TRANSPOSE, OCTAVE DOWN and UP; WRITE, MASTER FX,
  MOTIONAL PAD, DAW CTRL, MENU, TEMPO, the four cursor buttons, SHIFT, EXIT and ENTER; SCENE
  SELECT, SCENE CHAIN, ZONE VIEW and SINGLE TONE; OSC, FILTER TYPE, PARAM, AMP, FX and LFO;
  PATTERN, GROUP, SONG, TR-REC, RHYTHM PTN, STOP, PLAY and REC; tone category buttons 1 to 16;
  SAMPLING, PAD MODE, CLIP BOARD, BANK and HOLD; 16 pads; HOLD, CTRL1 and CTRL2 pedal jacks; MIDI
  IN and OUT; USB COMPUTER, USB MEMORY and an external USB device port. Roland's spec counts
  **eight** control knobs and **eight** sliders on the FANTOM-0 (not four).
  **MASTER VOLUME is analog and never reaches the engine.** It has no number in Roland's
  panel tables, so it never appears on the panel bus and the engine never sees it; it
  attenuates the output in the analog path (or on the BMC side) [inferred]. The engine's
  software master level and the knob are therefore independent: moving the knob neither
  reads as a control in the engine nor changes its master level, and the knob does not move
  with the engine.

## What the unit shows

Read on the running unit, November 12, 2026, with Roland's app running and the panel
untouched. The raw outputs stay off the repository. "Inferred" marks a conclusion drawn from
what was read rather than read itself.

### How it starts

systemd starts `weston.service` (Weston 6.0.1, DRM backend, the G2D renderer, `--xwayland`),
then `weston-term.service`, which runs `/home/root/go.sh` as root. `go.sh`:

1. turns swap on (`/swapfile`);
2. reads GPIO 138 (GPIO5_10) once: high starts Roland's factory test tool (`qctest`) in an
   `xterm` instead of the app;
3. stops `systemd-timesyncd` and sets the clock from a saved date (the unit's clock starts at
   January 1, 2022);
4. writes one register through `/unit_tests/memtool`: `0x30360034`, which by the i.MX8M Mini's
   reference manual is the video PLL's spread-spectrum control (inferred: it is for the display,
   not audio; the audio link takes its clocks from the BMCs);
5. loads `libcomposite`, `g_serial` and `tickgen`;
6. runs `/home/root/mi078` with `DISPLAY=:0`, `WAYLAND_DISPLAY=wayland-0` and
   `XDG_RUNTIME_DIR=/run/user/0`.

`weston-term.service` has no `Restart=`, so `systemctl stop weston-term` stops Roland's app and
it stays stopped until `systemctl start weston-term` or a reboot. `g_serial` and `tickgen` stay
loaded after it stops. Nothing in `go.sh` sets up the audio link, the panel bus or the BMCs:
whatever the BMCs need from the i.MX, Roland's app sends it itself, over the USB serial line.

### Roland's app

`mi078`, a 61 MB JUCE program, runs as root with 35 threads. What it holds open:

| Device | What it is | How |
|---|---|---|
| `/dev/ttyGS0` (twice) | the USB serial gadget: the BMC control line | read and write |
| `/dev/i2c-slave-2` | the panel | read and write; one thread blocks in the driver's ioctl |
| `/dev/input/event1` | `gpio-keys`: WRITE, MENU, TEMPO | read only |
| `/dev/snd/pcmC1D0p`, `pcmC1D0c` | `hw:1,0`, playback and capture | memory-mapped |
| `/dev/snd/timer` (three) | ALSA timers | |
| `/proc/tickgen` | Roland's `tickgen` module | memory-mapped |
| `/dev/mem` | one page at `0x30210000`: GPIO2's registers | memory-mapped |

It is an X11 client of Xwayland (`libX11`, MIT-SHM): it holds no GPU or DRM device, so it draws
in software and Weston composites it. It sets the backlight through
`/sys/class/backlight/backlight/brightness`. It imports ALSA's sequencer functions (JUCE's MIDI),
which find no sequencer on this kernel.

Its real-time threads, all `SCHED_RR` but two, by priority: two unnamed at `SCHED_FIFO` 49 and
48 (one of them polls, inferred the USB serial line); "Tick Gen Task", "Cyclic
Thread" and three "JUCE ALSA" threads at 45; "Play Task", "RhyPtn Task", eight
"SmplPlayerTask" and one "SmplTask" at 40; a "SmplTask", "UserSmplTask" and "JUCE Timer" at 35;
"Kbd Task" and a "SmplTask" at 30; "Thread Sw Ad" and "JUCE OSC server" at 25; "Prm Task" at
20; "Seq Task" at 15. None is pinned to a core. RT throttling is the kernel default (950 ms of
every second). At the time of the survey most of the app was in swap (11 MB resident, 104 MB
swapped), with 100 KB locked.

### Audio

- **Two ALSA cards.** Card 0, `imx-audio-micfil`: the i.MX's PDM microphone interface, capture
  only, unused (closed, and no interrupt since boot); inferred, a leftover of NXP's evaluation
  board's device tree, as are its HDMI bridge and Wi-Fi entries. Card 1, `nocodec`: SAI1 through `simple-audio-card` with a dummy
  codec (`codec_bmc`), playback and capture on `hw:1,0`.
- **The link** (device tree `sound-bmc`): `left_j`, `dai-tdm-slot-num` 16,
  `dai-tdm-slot-width` 32, bit clock and frame master the codec side (the BMCs), RX synchronous
  to TX. SAI1's `fsl,dataline` enables eight data lines each way, but its pin group muxes only
  four pads, inferred bit clock, frame sync and one data line each way. Its root clock is off
  (`clk_summary`): the i.MX is a clock slave.
- **What Roland's app opens**, from `/proc/asound/card1/pcm0*/sub0/`:

  | | Playback | Capture |
  |---|---|---|
  | Access, format | MMAP_INTERLEAVED, S32_LE | MMAP_INTERLEAVED, S32_LE |
  | Channels, rate | 6, 48000 | 6, 48000 |
  | Period, buffer | 300, 1800 frames | 1200, 2400 frames |
  | `avail_min`, `start_threshold` | 300, 1 | 1200, 1 |
  | `stop_threshold` | the boundary (never stops) | the boundary |
  | `silence_size` | the boundary | 0 |

  Both run from boot without a stop; the DMA interrupt rate (200 a second) matches those
  periods. The application pointer of both stays at 0: the app never commits frames the
  ordinary way. Inferred: it writes and reads the memory-mapped ring directly at the hardware
  pointer, ALSA zeroing what has played. The stream's owner is a "SmplTask" thread, and the app
  holds its sample files open, so inferred: what the i.MX sends is **sample playback** (pads,
  the sampler) for the BMCs to mix, and what it receives is audio to **sample**; the synth
  voices and the main mix are the BMCs'. The app's use of the six channels agrees.
- **Slots:** NXP's SAI driver enables the first *n* slots for *n* channels, so Roland's six are
  inferred to be slots 0 to 5. Roland's `thru.sh` opens all 16 both ways
  (`arecord -D hw:1,0 -c 16 -f S32_LE --rate=48000 | aplay -D hw:1,0`), so 16 channels are
  accepted.
- **Mixer controls:** card 1 has only the SAI's timestamp and bit-counter controls; card 0 the
  micfil's gains and voice-detector settings. No volume or routing control exists on the i.MX
  side.

### USB

The i.MX has two USB 2.0 controllers (ChipIdea):

- **USB1 (`32e40000`), host:** EHCI, VBUS switched by GPIO1_12, bus 1. Roland's test tool
  drives this controller's port test mode as "USB-HOST (SOM)", beside a separate
  "USB-HOST (BMC)": this is **USB MEMORY**. The owner's USB Ethernet adapter was on it during
  the survey, and nothing else.
- **USB2 (`32e50000`), device only:** `g_serial`, one CDC ACM port, `/dev/ttyGS0`. It was
  configured by a host at high speed the moment `go.sh` loaded `g_serial` (the boot log's next
  line), and carries a steady 58 interrupts a second: inferred it is wired inside the
  instrument to a BMC, the host, and is the BMC control line, not the USB COMPUTER port.
- **USB COMPUTER and EXT DEVICE** are therefore not on the i.MX (inferred): the test tool's
  "USB-HOST (BMC)" and "BMC1 USB", Roland's update reading EXT DEVICE from the BMC side, and
  the owner's notes that custom BMC code answered over USB MIDI to a computer all put them on
  the BMCs. USB MIDI and audio to a computer are the BMC's, not Linux's.
- **Gadget functions in this kernel:** configfs is mounted at `/sys/kernel/config` with no
  gadget defined; MIDI (`f_midi`), UAC1, UAC2, HID, ACM, ECM, NCM, RNDIS, mass storage and
  FunctionFS are built in, and `g_audio` is a module. They only matter on a port a computer
  can reach, and the i.MX's device port is (inferred) taken by the BMC.

### MIDI

- **DIN MIDI IN and OUT are not Linux's** (inferred, strongly): the four i.MX UARTs are UART1
  and UART3 (with RTS/CTS), UART2 (the console, `ttymxc1`, 115,200) and UART4; no process holds
  UART1, 3 or 4, and none has sent or received a byte since boot. Roland's test tool names a
  raw MIDI device `hw:2,0,0`, a card that does not exist in normal use, in code it never calls.
- **ALSA:** raw MIDI is built in (`CONFIG_SND_RAWMIDI=y`); the **sequencer is not**
  (`# CONFIG_SND_SEQUENCER is not set`, hence no `/dev/snd/seq`), nor `snd-aloop`, nor
  `snd-dummy`. `snd-usb-audio` and `snd-usbmidi-lib` are on the unit as modules, not loaded.
  So a USB MIDI keyboard on USB MEMORY would appear, after `modprobe snd-usb-audio`, as a raw
  MIDI device (`/dev/snd/midiC2D0`). JUCE's MIDI input reads only the ALSA sequencer, so where
  the sequencer does not open the engine reads raw MIDI itself (`hosts/audio/rust/src/raw_midi.rs`),
  decided once at startup: every input subdevice of every card, named as the sequencer would
  name its port (a USB keyboard's "SMK-37 MIDI 1"), so the same controller choices apply as on
  a desktop. It lists the cards again once a second for a keyboard plugged in or pulled out.
  None of this has run on the unit or on any real ALSA card yet: only its reader, on pipes and
  a pty in a container.

### Panel, buttons and lights

- **`/dev/i2c-slave-2`:** character major 235 (`I2cSlaveDev2`), class `i2c-slave-dev2`; the
  device-tree node `i2c@30a40000/i2c_rx@08`, compatible `slave-rxtx`, on I2C3 at 100 kHz; the
  kernel device `2-1008` (address 0x08 with the slave flag). Roland's app opens it read and
  write, but neither it nor the test tool ever writes to it: the lamps go another way
  (Lamps). I2C3 had raised 142 interrupts since boot with nobody touching the panel.
- **Panel words travel the panel bus** (measured later that day, Roland's app running, one
  slider moved for 5 seconds and left for 5, in turn): I2C3 took about 200 interrupts a second
  while it moved and none at rest. Meanwhile the app's writes rose from about 1.6 to about
  4 kB a second and the message link's interrupts from 63 to about 180 a second: the app
  passing each word on to the sound engine, as the app does.
  The bus also takes a burst at start-up: 3,277 interrupts in the first two minutes after boot.
- **GPIO keys** (`gpio-keys`, `/dev/input/event1`): WRITE on GPIO5_11 (key code 157), MENU on
  GPIO5_12 (139) and TEMPO on GPIO5_13 (152). Roland's app and Weston both read it. Pressed on
  the unit, they sent nothing on the panel bus: this device is the only place they come from.
  Oscairn's engine reads it too ([WRITE, MENU and TEMPO](#write-menu-and-tempo)).
- **Other input devices:** `event0` and `event2` are the SoC's and the PMIC's power keys;
  `event3` the touch screen.
- **Lights:** one GPIO LED, `status` (GPIO3_16), on. The panel's lamps are not Linux LEDs.
  The backlight is `pwm-backlight` on PWM3 (1 kHz), brightness 0 to 255, at 255.
- **No ADC** (no IIO device), no other PWM, and no exported GPIO. GPIO5_10 picks the factory
  test at boot. Roland's app maps GPIO2's registers to make GPIO2_12 an output and set it
  high once it has started;
  GPIO2_6 is held high by the kernel (the device tree's `modem-reset`, a name left from NXP's
  board).
- **The wheels, lever, sliders and pedals** are panel analog sources by the test tool's
  names (above). Roland's app opens no other device for them; a slider's words were measured on
  the panel bus (above), and the rest are expected there too.

### Display and touch

- **DRM:** `imx-drm`, LCDIF to the Samsung MIPI-DSI bridge, connector `DSI-1`, one mode
  720 × 1280 at 60 Hz (76 MHz). `/dev/fb0` is DRM's emulated frame buffer, 720 × 1280, 32-bit.
  Weston owns `/dev/dri/card0` and composites with the Vivante GPU (`galcore` 6.4.0, `libGAL`,
  G2D).
- **Weston's configuration** (`/etc/xdg/weston/weston.ini`): output `DSI-1`, `mode=720x1280@60`,
  `transform=90`, idle timeout off, no panel, a black background; touch calibration on. Xwayland
  serves `:0`, on `/tmp/.X11-unix/X0` and also on the abstract socket of that name.
- **Touch:** the Goodix driver (module `goodix`), `/dev/input/event3`, multitouch (slots,
  tracking IDs, position, touch and width major). Its coordinate range is not readable without
  opening the device.
- **Backlight:** `/sys/class/backlight/backlight`, which Roland's app writes.

### Kernel

Linux 4.19.35, `CONFIG_PREEMPT` (not PREEMPT_RT), 250 Hz, high-resolution timers; cgroups v1
with cpusets, memory, cpu and hugetlb controllers mounted (no RT group scheduling, no CFS
bandwidth); CPU isolation available but no `isolcpus` on the command line; huge pages (2 MiB,
none reserved; transparent ones on `madvise`); **no PSI** (4.19 predates it); **no uinput**;
no hidraw. `cpufreq` governor `ondemand`. Modules can be loaded (177 on the unit).

### Signal 42

Roland's kernel module `tickgen` has a kernel thread that, every millisecond, sends signal 42
(SIGRTMIN + 8, "Real-time signal 8") to two pids that Roland's application registers through
ioctls on `/proc/tickgen` (the unit has no kernel tracing, so
the sending was not watched). Nothing clears them when that application ends, and Oscairn starts
after it has run, so the signal goes on to a pid number nothing of Roland's holds. Once the pid
space wraps, whatever process or thread gets that number is killed within a millisecond unless it
ignores, blocks or handles signal 42. The app once ended with status 170 (128 + 42), which fits.

**Stock:** the module loads with both pids at -1, which it skips. Roland's application, as it
opens `/proc/tickgen`, registers its own pid with ioctl `0x80044B0E` (`u_pid`); nothing in it
uses `0x80044B0F` (`u_dbg`). The module never clears either: not when the application closes the
file or ends. So after Roland's application has run, `u_pid` holds a pid nothing has.

**What Oscairn changes, at each start:** `oscairn-fantom-start`, once Roland's application has
gone and the panel holder holds the panel, runs `oscairn-tickgen-reset`, which opens
`/proc/tickgen` read-only and sets both pids back to -1: ioctl `0x80044B0E` (`u_pid`) and ioctl
`0x80044B0F` (`u_dbg`), each given a pointer to an int -1. Each
of the two only copies that int and stores it, nothing else, and -1 is the value the module
loads with. A failure is logged and the start goes on. It is a runtime change to the module's
memory, nothing on disk: **a reboot undoes it**, and so does Roland's application registering
itself again the next time it starts. The tool exits 0, doing nothing, where `/proc/tickgen` is
not there. It is not run at stop, nor by `oscairn-fantom-boot` when it starts Roland's
application. Run once by hand on the unit on November 14, 2026, with Oscairn playing: both ioctls
returned 0, the kernel logged nothing, and the app, engine, X server and panel holder ran on
with no new deadline misses or failures a minute later. Whether the signal stopped cannot be
watched (no kernel tracing).

Oscairn's own processes also ignore the signal, in case the reset fails or another program
registers a pid: `oscairn-fantom-start` runs `trap '' 42` before it starts anything (an ignored
signal stays ignored across fork and exec), and the engine, the plugin workers, the app and the
panel holder each call `ignoreTickSignal()` first thing.

### With Roland's app stopped

Seen on the unit on November 12, 2026, with Roland's app stopped (`systemctl stop
weston-term`), with nothing sent over the message link: the devices read by hand, and audio
played into `hw:1,0` while a program kept reading `/dev/ttyGS0`.

- **The keys arrive on `/dev/ttyGS0` with nothing sent first.** Opened raw with echo off and
  only read, it gives 18 seconds of playing as 26,096 bytes, every byte in a frame of the shape
  The message link gives. Each key event comes twice: a kind-3 frame from
  0x02 to **0x61** (not 0x63 or 0x64) holding a MIDI word (first byte 0x29
  on, 0x28 off: port 2; then 0x91 or 0x81, the note and the velocity; a note off carries a
  release velocity), and a kind-6 frame from 0x02 to 0x60 holding a panel word (0x88 on, 0x87
  off, then the note, 0 and the velocity). In that capture the two always agree, and the panel
  word's third byte is always 0: it adds no resolution. The MIDI word's frame has a stale byte
  past its count (the note again).
- **The MIDI words are Roland's zones' notes, the panel word is the key** (a trace later that
  evening, Roland's app running, while the owner switched Local Switch off and on). With Local
  Switch on, each key event came as three kind-3 MIDI words from 0x02 to 0x61, status 0x90, 0x91
  and 0x92 for the same note and velocity, one per active zone on its channel (the earlier
  capture had one, 0x91, because one zone was active then), and then the one kind-6 frame
  `0c 02 60 00 | 88 nn 00 vv ...` (0x87 for off). With Local Switch off, only the kind-6 frame
  came. So the kind-6 frame is the key itself, one per key event whatever the zones and Local
  Switch are, and the MIDI words echo what Roland's engine plays.
- **The sound engine reports regardless:** long frames of kind 9 from 0xE1 to 0x60, sub-type 9,
  112 bytes each, about ten a second, at rest too. Their contents were not read.
- **What is not read waits.** With a program reading the link, Roland's engine went on playing
  the keys; when the reading stopped the last notes stayed on, and when it started again the
  queued frames came out in a burst (15 kB in 6 seconds). Whoever opens the link has to read it
  without pause, and expect stale key events as it opens.
- **Roland's engine sounds the keys by itself, unless Local Switch is off.** With its app stopped
  the BMC plays its tone from the keys, so Oscairn playing from them sounds together with it.
  With Local Switch set to OFF in Roland's own menu (MENU > SYSTEM > MIDI) and then the app
  stopped, the instrument stayed silent while the owner played: Roland's engine keeps the
  setting after its app stops. It does not survive a power cycle (it was on again after one, and
  Roland's sound with it). On a fresh boot with Local Switch on, after Roland's app was stopped,
  writing the two Local Switch frames (The message link) to `/dev/ttyGS0`,
  raw with echo off, turned it off: in the 12 seconds of playing after, the link carried only the
  keys' own frames, and no zone's MIDI word. The engine now sends them when it starts
  ([The key reader](#the-key-reader)).
- **The panel reports only while a program holds its device** (measured that evening, and
  what Roland's driver does: The panel's driver). Taken over within about
  a second of Roland's app letting go of `/dev/i2c-slave-2`, the panel went on sending with
  nothing sent to the instrument at all: 2,736 slider messages in a minute, 863 of them in the
  first 20 seconds, before anything else was done. Left unheld for about a minute, it went silent
  (no interrupt at all on the panel bus) until the next power-on, and the start word Roland's
  app sends when it starts did not bring it back in several tries. A reader that was killed and
  opened again seconds to minutes later also got nothing until a reboot; whether opening again
  at once after a kill works was not tried. So the device is taken over at once and then held
  for as long as Oscairn runs ([The panel holder](#the-panel-holder)); no start word is needed
  after a prompt takeover. Earlier that day the panel had seemed silent to a plain read-only
  `read()`: by the driver, that read gives 0 whenever nothing is queued, and by the measurement
  the panel had by then been left unheld too long.
- **Reading it as Roland's programs do:** opened for reading and writing, `ioctl(fd, 0, 0)`
  waits until the panel has sent a message, then `read(fd, buf, 4)` gives one 4-byte message
  per call until it gives 0. No start words were sent. The first message read, `84 09 00 02`,
  as slider 1 had just been pulled down, decodes through the shipped map as analog ID 9,
  `fader:1`, value 2 ([The map](#the-map)). The wait seemed to give way to no ordinary signal
  (a SIGALRM with a handler did not end it); the driver's source says any signal not blocked
  for the waiting thread ends it, so the signal was most likely blocked there or delivered to
  another thread.
- **What the controls send** (the owner at the panel, read through the map): sliders 1 to 8
  are analog IDs 9 to 16 (`fader:1` to `fader:8`; slider 8 confirmed as 16) and control knobs
  1 to 8 analog IDs 17 to 24, all from 0 to 127; the lever (pitch bend and modulation, analog 7
  and 8) and WHEEL1 and WHEEL2 (5 and 6) run from 0 to 1023; E1 to E6 and the VALUE dial are
  encoders whose messages carry steps of up to ±6; the switches send on and off. Everything the
  owner touched decoded to the map's names. One slider chattered by one step at rest: 8,519
  messages from `fader:4` in 3.5 minutes. The 16 pads came as switches 88 to 103 and the four
  pedal-jack sense switches as 35 to 38, as Roland's tables number them; both are in the map now.
- **A tour of the panel** (later that evening, through `oscairn-panel-dump` attached to the panel
  holder beside the engine, about 1,600 bus interrupts in three minutes): CUTOFF and RESONANCE
  (analog 0 and 1) run from 0 to 1023, like the lever and the wheels; sliders and knobs from 0
  to 127, as before. SAMPLING, PAD MODE, CLIP BOARD, BANK and HOLD, top to bottom, sent switches
  23, 22, 21, 20 and 19: SAMPLING is 23 and PAD MODE 22, the other way round from the map until
  then. The pads, pressed from the bottom left, left to right and row by row upward, sent 101,
  103, 102, 100, then 98, 97, 96, 99, then 92, 94, 95, 93, then 91, 88, 89, 90: Roland's pad 1
  (as its panel is taken to be printed: the owner has not yet checked the
  printed labels) is the top left. S1 and S2 are switches 86 and 87. **WRITE, MENU and TEMPO sent
  nothing on the panel bus**: they are gpio-keys only ([Panel, buttons and lights](#panel-buttons-and-lights)).
  E1 to E6 were turned and not pushed, so their push switches (40, 41, 48, 49, 56 and 57) are still
  unseen; the pedal jacks (HOLD as analog 2, CTRL1 and CTRL2 as 3 and 4) were not tried.
- **The audio link runs without Roland's app.** `aplay -D hw:1,0` played a 6-channel, S32_LE,
  48 kHz file to its end, and the link's DMA interrupts kept their rate throughout: the BMCs
  clock the link by themselves.
- **Audio from Linux is heard by default, on every pair tried.** A quiet sine (about -30 dBFS)
  on channels 2 and 3, then 4 and 5, then 0 and 1, was heard in the headphones each time, with
  no routing or level command sent. Then a tone on each of the six channels in turn, heard on
  the PHONES jack: channels 0, 2 and 4 in the left ear and 1, 3 and 5 in the right, so each pair
  (0 and 1, 2 and 3, 4 and 5) is a stereo pair, even left and odd right, mixed to the headphones
  by default. The same tones, about 12 dB louder, were silent on SUB OUT: none of the six reaches
  SUB OUT by default. Not measured: MAIN OUT L/MONO and R (no cable), the pairs' levels against
  each other, capture, and opening all 16 channels.
- **Oscairn's engine played through it.** From the chroot bundle, `oscairn-engine
  --output-device hw:1,0 --device-channels 6 --sample-rate 48000 --audio-outputs 0,1
  --buffer-frames 128` opened the device (JUCE named it "nocodec ... Direct hardware device
  without any conversions") at 48,000 Hz with a 128-sample buffer; five notes sent with
  `notes.send` on its control socket were heard from the startup synth; `deadlineMisses` and
  `audioUnderruns` were 0 before and after, `cpuLoad` about 0.23 to 0.25 with the startup
  synth, sequencer and delay, and about 416 MB of memory was still available.
- **The engine's load** (later that evening, the same command at 128 and 256 frames, the default
  session: sequencer, synth and delay in their workers; `cpuLoad` from `session.status`, at rest
  and holding an eight-note chord on the built-in synth):

  | Governor | Buffer | At rest | 8 notes | `deadlineMisses` | `audioUnderruns` | Synth worker block, last / most (µs) |
  |---|---|---|---|---|---|---|
  | `ondemand` (1.6 GHz) | 128 | 0.23 | about 0.34 | 2 | 0 | 406 / 3,151 |
  | `performance` (1.8 GHz) | 128 | 0.20 | about 0.25 | 2 | 0 | 160 / 5,814 |
  | `performance` | 256 | 0.13 | about 0.21 | 0 | 0 | 733 / 822 |
  | `ondemand` | 256 | 0.17 | about 0.29 | 0 | 0 | 1,076 / 2,118 |

  The owner heard no click in any run. Read from it: most of the load is a fixed cost per block,
  there with nothing playing; the misses come from the worst worker block, 3 to 6 ms against a
  block of 2.67 ms at 128 frames. 256 frames removed the misses, at 2.7 ms more latency; the
  profile keeps 128 until the owner decides. `oscairn-fantom-start` sets the `performance`
  governor ([Starting Oscairn on the unit](#starting-oscairn-on-the-unit)). Not known: other
  plugins' load, and where the time at rest goes.
- **Roland's app does not come back without a power cycle.** Started again after being stopped,
  it showed "program version error" and did nothing, with nothing else holding the link. Treat
  stopping it as needing a power cycle to get it back.

## What Roland's programs do

How Roland's app and factory test tool use the message link, the audio link's channels,
the MIDI ports and the panel is kept outside this repository. What Oscairn itself relies on
from them is stated where it is used, in [The panel reader](#the-panel-reader),
[The key reader](#the-key-reader) and [What Oscairn has](#what-oscairn-has). Roland's files
stay off the repository.

## What Oscairn has

- **A device profile**, `--profile fantom-07`
  ([hosts/common/profiles/fantom-07.json](../hosts/common/profiles/fantom-07.json),
  [RFC 0024](rfcs/0024-device-profiles.md)). It declares the i.MX8M Mini (four cores, one for
  audio, 992 MiB, what the kernel sees), a 1280 × 720 touch screen, 48 kHz at 128-frame blocks, instrument
  reliability, the Performance, Groovebox, Library and Setlist apps, and its panel (below).
  Memory classes ([RFC 0025](rfcs/0025-resource-budgets.md)): `osMemory` 410 MiB and
  `performanceMemory` 300 MiB, so plugin instances kept loaded for the next change are let go by
  memory, not only past 32 (RFC 0045's resident instances). The UI's own apps reserve nothing: they
  run inside its process, whose memory it says itself (`memory.shell`, 19 MB). Until 2026-12-22
  Performance and Library held 270 MiB of placeholders here, which also covered for an `osMemory`
  (250) under what the system holds. `osMemory` is now worked out from the unit's figures of
  2026-11-16: with an empty Performance the kernel had 532 MiB available and three workers held 20,
  so plugins can have 552 of the 992 MiB. The other 440 are the system, the engine, the shell
  (18), the workers' code (1) and the 30-second capture buffer (11), and the last three are counted
  apart: 410. With the margin (5 %, 50 MiB), plugin instances, in use and kept warm, get about
  500 MiB, where they had about 390. Not yet run on the unit with this figure. Since 2026-11-14 the
  profile also names `availableMemory`, 100 MiB (200 until 2026-12-25): whatever the books say,
  instances kept warm are let go, oldest and largest first, while the system has less for plugins,
  and before a Performance loads, and nothing is prepared ahead into it (RFC 0045); an idle one's
  worker uses next to no CPU. What the system has is MemAvailable less `CmaFree`: the kernel sets
  320 MiB aside (CMA), and about 175 MiB of it was free, and counted in MemAvailable, each time it
  killed workers for want of memory (2026-12-25, #901). So the 200 kept only about 25 MiB. The 100
  is the deepest fall below the floor in that day's engine log (95 MiB), rounded up; not yet run on
  the unit. `osMemory` was worked out from a MemAvailable with the reserve in it, so it may be too
  low by as much; `CmaFree` with an empty Performance is to be read first. A plugin not yet measured is estimated at what it declared when it
  last played (`oscairn.memory`), its package's estimate, or 8 MiB and its binary, no longer at 32 MiB
  (RFC 0025's memory guess): the 13-plugin Performance estimated at 370 MB and refused would count
  each such plugin at about 8 MiB plus its code. The UI's
  room to grow past what it said when it connected is the margin: not measured on the unit,
  and only in effect when the app sets the budget (an engine started with `--engine-only` has none,
  so it keeps instances warm by count). To check on the unit: `free -m` and swap use with ST Final
  open and after switching to and from it, and `oscairn-engine-timing`'s instances.
  **Provisional: `availableMemory` 100 (2026-12-25) and `captureSeconds` 30 (2026-11-14).** What would settle
  them on the unit: for `availableMemory`, a session switching between Performances (ST Final among
  them) with the app drawing, logging MemAvailable and CmaFree (`/proc/meminfo`, each second), swap in use,
  `oom_kill` (`/proc/vmstat`) and the callback's lateness (`oscairn-engine-timing`); the floor is the
  least MemAvailable less CmaFree at which no stall, no swap growth and no kill is seen, with a
  margin, and it must leave room for the Performances it is meant to keep warm. For
  `captureSeconds`, the engine's PSS and Locked (`/proc/PID/smaps_rollup`) and `memory.state`'s
  committed figure with the app started, against the 45 MB of two minutes: 30 seconds should hold
  about 11.5 MB; whether 30 seconds is long enough is the musicians' call, as Capture saves 30.
  **Estimated** (`estimated`): `audio` (two inputs for MIC/LINE, four outputs for MAIN and SUB
  OUT, headphones; the audio device below is verified as far as it goes, its inputs and the
  outputs beyond main are not), `controls` (Roland's counts, but whether each reaches the i.MX,
  and the roles below, are Oscairn's guesses) and `midi`. The controls, in order, with what
  they are in Oscairn ([RFC 0024's identities](rfcs/0024-device-profiles.md#default-targets)):
  WHEEL1 and WHEEL2 as `wheel:1` (pitch bend) and `wheel:2` (modulation), and the lever's two
  axes as `lever:1` (side to side) and `lever:2` (pushed away), which drive them (below); S1 and S2 as switches `button:1` and `button:2`; control
  knobs 1 to 8 as `knob:1` to `knob:8`, paged by button; sliders 1 to 8 as `fader:1` to
  `fader:8` on part levels; CUTOFF and RESONANCE as `knob:9` and `knob:10`, a row playing the
  Filter bank (its first two roles are cutoff and resonance); E1 to E6 as screen knobs
  `screen:1` to `screen:6`; ZONE INT/EXT 1 to 8 as `button:101` to `button:108` on part mutes;
  the VALUE dial, MASTER VOLUME and every other button as fixed functions; the keys as notes and
  the pads through the Performance's pad map; the CTRL jacks' plug sensing as fixed functions
  nothing plays; the HOLD jack as sustain and CTRL1 and CTRL2 as expression pedals, unassigned.
  Each group's `sensing` says what was seen on a unit (the ranges, the pads on the panel bus).
  `controls` stays estimated: MASTER VOLUME is taken never to reach the i.MX (Roland's tables give
  it no panel number), so its `volume` function has nothing to drive it, and the pedal jacks and
  E1 to E6 pushed are not yet seen. `inputKeys` names WRITE, MENU and TEMPO on `gpio-keys`
  ([WRITE, MENU and TEMPO](#write-menu-and-tempo)).
- **The audio device** (the profile's `audio.device`, [RFC 0024](rfcs/0024-device-profiles.md#what-a-profile-holds)):
  `{ "name": "hw:1,0", "channels": 6, "rate": 48000, "outputs": { "main": [0, 1] }, "inputs": { "main": [0, 1] } }`,
  its outputs what played on the unit: the engine opens `hw:1,0` with six channels, as Roland's app does, at
  48 kHz (refusing to start at another rate), plays main left and right on channels 0 and 1 and
  keeps the other four silent. JUCE, which opens it, takes S32_LE when the device offers no
  float format. Heard on the unit: the device, the rate, the six channels and main on 0 and 1
  ([With Roland's app stopped](#with-rolands-app-stopped)), and 0 and 1 as left and right on
  PHONES, where all three pairs are mixed by default. No channel reaches SUB OUT by default, so
  `sub` stays unmapped until routing on Roland's side is found; MAIN OUT is not yet measured.
  **The A/D input** (MIC/LINE) is main in, left and right on capture channels 0 and 1, the two Roland's
  app samples from: the graph's input, so an effect's side input, the Vocoder or a part can take it (#883).
  Not yet tried on a unit: that the jacks arrive there, on which side and at what level. When
  capture does not open, the outputs play on and the input is silent, which `audio.devices` says. To try another pair, copy the
  profile, change `main` (for example to `[2, 3]`), start the app with `--profile` and the copy's
  path (the built-in one is compiled in), and listen at a low level; or run `oscairn-engine` with
  `--output-device hw:1,0 --device-channels 6 --sample-rate 48000 --audio-outputs 2,3`; the SUB
  OUT pair, once found, goes in as `"sub": [n, n + 1]`.
- **The screen:** the profile gives its diagonal (140 mm, 5.5"), so the UI scales by its density
  ([RFC 0019](rfcs/0019-adaptive-ui.md#screens-of-any-size)): 10.5 pixels per millimeter make a
  scale of 1.55, and `kick-screen` is laid out at the screen's own 826 × 465 design units and
  fills it, with no bars. A touch target is 68 pixels, 6.5 mm, as on the KICK. (The JUCE test `desktop-gaps`,
  which rendered Home, Play, the Parts views and an editor at
  1280 × 720 and checked every control fit, was that large and overlapped none, was deleted with the JUCE views, #285.) On the instrument
  (November 12): the app, started from the chroot with `DISPLAY=:0` (Xwayland's abstract socket
  is reachable from the chroot), drew, played its groovebox through the outputs, and took touch;
  the owner heard glitches while it was drawing, and about 310 MB of memory remained available
  with the app, the engine and three workers running.
- **Typing:** the unit has no typing keyboard, so its screen's profile says `textEntry: "onScreen"`
  and every text field (the Library's search, names, tags, repository addresses) brings up an
  on-screen keyboard along the bottom of the screen, taking under 55% of its height with 44-unit
  (6.5 mm) keys ([RFC 0019](rfcs/0019-adaptive-ui.md#text-entry)). Checked off screen by
  the JUCE app's `text-keyboard` test (deleted, #285; the Rust UI has its own keyboard); on the instrument, untried.
- **One window on the screen.** Under Roland's Weston 6.0.1 with Xwayland, the first run showed
  the window offset with a border at the top and left and its right and bottom edges off the
  screen: Weston's window manager put it in a frame with a 32-pixel shadow margin. The Plugins
  button and the Catalog also came up as windows of their own, with a close button too small to
  tap. With the FANTOM-07's profile the app now asks for full screen in the standard way
  (`_NET_WM_STATE_FULLSCREEN` before it is mapped, no decorations, at 0, 0 at the screen's size),
  and everything else opens inside that window
  ([RFC 0019](rfcs/0019-adaptive-ui.md#one-window-on-a-devices-screen)). The plugin browser and
  the Library's pick open under the top bar, dialogs and alerts open inside the window with
  44-unit (6.5 mm) controls, and Settings and the Setlist are child windows of the app's own.
  Checked under Weston 13 with Xwayland in the CI image (full screen at 1280 x 720, Settings a
  child at 0, 74); untried on the unit. File choosers still open a window of their own and are
  not for use on the instrument.
- **A panel holder and reader**, built only with `OSCAIRN_ROLAND_FANTOM0` (below). Their code,
  the key reader's, `oscairn-panel-dump`, the panel map and the start and stop scripts are in
  [devices/roland-fantom0/](../devices/roland-fantom0/); the profile stays with the other built-in
  profiles in `hosts/common/profiles`, and the bundle's files with the other boards' in
  `os/buildroot/board/fantom-bundle`.
- **A key reader** in the engine, built with it ([The key reader](#the-key-reader)).
- **A chroot bundle** (below): Oscairn with a userland of its own, to run on Roland's kernel
  and beside Roland's root filesystem without changing either. There is no image of Oscairn's
  own for the FANTOM: the i.MX8M Mini EVK image (`oscairn_imx8mm_evk_defconfig`,
  [kick.md](kick.md)) is the nearest; the FANTOM's own device tree, display, touch, audio and
  boot path are not there.

## Running in a chroot on Roland's Linux

What the unit's stock system is, read on it: Linux 4.19.35 (`PREEMPT`, aarch64), an NXP Yocto
userland (warrior) with glibc 2.29, too old for Oscairn's programs; the root filesystem on eMMC,
writable, with 25 GB free; ALSA card 1, `hw:1,0`, for SAI1; `/dev/i2c-slave-2`, `/dev/fb0`,
`/dev/dri/card0`, and the touch screen as `/dev/input/event3`. Roland's app (`mi078`) runs as an
X11 client of Xwayland under Weston ([How it starts](#how-it-starts)).

So Oscairn brings its own userland and leaves Roland's kernel, boot chain and root filesystem as
they are: no flashing and no boot change. The bundle is a root filesystem tree, with no kernel,
bootloader or device tree, unpacked in a directory on the unit (for example
`/home/root/oscairn`) and entered with `chroot`. It holds glibc, libstdc++, ALSA's library,
BusyBox and Oscairn: `oscairn-engine`, the Rust UI
(`oscairn-ui`) and the device's compositor (`oscairn-compositor`), the CLAP plugins in `/usr/lib/clap`, `oscairn-panel-holder`, `oscairn-panel-dump`
and the panel map in `/usr/share/oscairn/panels`, `oscairn-engine-timing` and `cyclictest`, with the `fantom-07` profile built in; and, in
its top folder beside `start-chroot.sh`, `oscairn-fantom-start` and `oscairn-fantom-stop`
([Starting Oscairn on the unit](#starting-oscairn-on-the-unit)).

Build it (Docker; the first build takes an hour or more):

```sh
os/fantom-bundle.sh       # build-os/oscairn-fantom-bundle.tar.gz
```

It builds `oscairn_fantom_bundle_defconfig`: the EVK image's userland for the Cortex-A53
(ARMv8.0), with `BR2_PACKAGE_OSCAIRN_ROLAND_FANTOM0`, and the toolchain's kernel headers from
Linux 4.19.35, the unit's kernel, since glibc refuses to start on a kernel older than its
headers ("FATAL: kernel too old"). `readelf -n` on the bundle's `libc.so.6` shows the oldest
kernel it accepts (`OS: Linux, ABI: 4.19.0`).

On the unit, as root, in the directory it was unpacked in:

```sh
./start-chroot.sh oscairn-engine --help
./start-chroot.sh             # a shell in the bundle
./stop-chroot.sh
```

`start-chroot.sh` mounts the system's `/proc`, `/sys`, `/dev`, `/dev/pts` and `/dev/shm` under
the bundle, and a tmpfs of its own on its `/run` and `/tmp`, and the system's USB drives ([USB flash drives](#usb-flash-drives)), then runs the command (a shell
without one) in the bundle with an environment of its own. Running it again keeps the mounts
already there. `stop-chroot.sh` unmounts them, once nothing in the bundle runs. Nothing outside
the bundle's directory changes but those mounts. Programs in the bundle use Roland's devices
directly: stop Roland's app before anything opens `hw:1,0` or the panel, and take the panel over
at once ([Starting Oscairn on the unit](#starting-oscairn-on-the-unit), which does all of it).
The engine alone, with no device:

```sh
./start-chroot.sh oscairn-engine-run --audio null --buffer-frames 128
```

`oscairn-engine-run` makes `/run/oscairn` private (mode 700), as the engine requires of the
folder holding its control socket, raises the locked-memory limit with `ulimit -l unlimited`
(the default of 16 MiB leaves memory unlocked), and runs `/usr/bin/oscairn-engine` by its full
path: by its bare name it does not find its plugin worker beside it. It passes
`--plugins /usr/lib/clap` itself, sets `OSCAIRN_RELIABILITY=instrument` unless the environment
has it, and hands its own arguments on to the engine, audio options among them.

Checked in Docker on a Mac (an ARM64 container, so on a far newer kernel than 4.19): the bundle
unpacks, `start-chroot.sh` enters it, the engine starts with `--audio null` and answers
`session.status` on its control socket, and `oscairn-panel-dump` decoded messages fed to it from
a FIFO (before the panel holder; it now reads from a holder only). That shows the userland is complete, not that it runs on the unit's kernel: nothing has
run on the unit yet. Idle there with `--audio null`, the engine held 125 MiB resident (its
memory locked, at the profile's `instrument` reliability) and its three plugin workers 52 MiB
together. On 4.19 the engine can have no memory pressure trigger (PSI is Linux 4.20 and later):
it then logs that it has none and goes on without. Until November 13 the app showed
on the FANTOM's screen as one more X11 client of Roland's Xwayland on `:0`, whose abstract socket
a chroot does not hide (seen on the unit on November 12: [The screen](#what-oscairn-has)); then
`oscairn-fantom-start` put it on the bundle's own X server ([The display](#the-display)), until the
Rust UI took the display with no X server at all.
`start-chroot.sh` also binds the system's `/run/udev` on the bundle's, where
libinput reads the touch screen's properties (without it libinput refused the device: "udev
device never initialized").

### USB flash drives

A flash drive in **USB MEMORY** is for importing and exporting `.olib` archives, as on
[every device with a USB port](../os/README.md#usb-flash-drives). Roland's system mounts one under
`/run/media`, by its device's name (`/run/media/sda1`, as an
update's log on the unit has it). `start-chroot.sh` mounts that folder on the bundle's `/run/media`
with `--rbind` and makes it a slave (`--make-rslave`): a drive plugged in or pulled out while
Oscairn runs comes and goes in the bundle too, and unmounting in the bundle never unmounts the
system's. Roland's system has the internal storage's partitions there as well
(`/run/media/mmcblk2p1`, the boot partition), so the script unmounts, in the bundle only,
everything there that is not a USB disk (`/dev/sd*`). `stop-chroot.sh` unmounts the drives, then
the folder. If the mount fails the script says so and Oscairn starts without the drives.

In the app the drive is the **USB Drive** row of the file chooser: Library, Install, File; or an
item's Export. The cursor buttons or the dial reach it like any other row, and ENTER goes into the
drive.

`devices/roland-fantom0/tests/fantom_chroot.sh` tests both scripts with stand-ins for `mount` and
`umount`. On December 23 they also ran in Docker (BusyBox, real mounts, tmpfs in place of the
drives): a mount made after the start showed in the bundle, one removed went from it, and after the
stop the system's own mounts were as before. **Not yet run on the unit:** whether Roland's
system mounts a drive by itself while its application is not running, and whether it mounts it
writable, are unknown. There is no Eject yet
([#133](https://github.com/oscairn/oscairn/issues/133)): wait for "Exported." and a few seconds
more before pulling a drive out.

## Starting Oscairn on the unit

`oscairn-fantom-start` ([source](../devices/roland-fantom0/bundle/oscairn-fantom-start)) is the
one way in: run as root from the bundle's folder, outside the chroot, by hand or at power-on by
the boot hook ([Starting at power-on](#starting-at-power-on)). Its log and the boot hook's `boot.log` are on the
flash: past 256 KiB each is cut to its newest 128 KiB at the next start. In order, each step printed and logged to
`var/oscairn/log/oscairn-fantom.log` in the bundle (the bundle's `var/log` is Buildroot's link to
its `/tmp`, which `stop-chroot.sh` unmounts):

0. Started from any systemd unit but the boot's own (`weston-term`, `oscairn-takeover`), it runs
   again in a transient scope of its own (`systemd-run --scope`, `oscairn-start-*.scope`). A
   start over SSH lives in `oscairn-ssh@eth1.service`, which is bound to the USB network
   adapter: pulling the adapter stops that unit, and systemd kills everything in its control
   group, `setsid` and `nohup` notwithstanding. Before this step, the engine, the UI and the
   panel holder went with it, and the splash stayed on the screen (#940).
1. It refuses to run while another start runs or Oscairn's app or engine already runs.
2. It mounts the chroot (`start-chroot.sh`), before anything else changes, so that the next two
   steps follow each other at once.
3. If Roland's app runs (`systemctl is-active weston-term`, or a process `mi078`), it stops it
   with `systemctl stop weston-term` and waits until `mi078` is gone (at most 15 seconds).
4. At once it takes the panel: it checks that no process has `/dev/i2c-slave-2` open, starts
   `oscairn-panel-holder`, and waits for its log (`var/oscairn/log/oscairn-panel-holder.log`) to
   say it holds the device. The holder checks again before each open and retries only a
   refused open, for two seconds ([The panel holder](#the-panel-holder)). A holder already
   running is never stopped: this bundle's own program is kept, and another build's is asked to
   hand the panel over ([the handover](#the-panel-holder)); one that cannot is kept, with a
   `WARNING` in the log. Then it runs `oscairn-tickgen-reset` in the chroot, which clears the stale
   pids Roland's `tickgen` module sends signal 42 to ([Signal 42](#signal-42)); a failure is
   logged and the start goes on.
5. It sets every CPU's `scaling_governor` to `performance`, recording what each had in
   `var/oscairn/run/governors` ([the engine's load](#with-rolands-app-stopped)).
6. It starts **the engine alone** through `oscairn-engine-run`, with the profile's options from
   `etc/default/oscairn-engine` (written from the profile when the bundle is built: `hw:1,0`, six
   channels, 48 kHz, main on 0 and 1, 128 frames, the keys on `/dev/ttyGS0`, the panel and its map,
   the profile's id for its control groups, WRITE, MENU and TEMPO on `gpio-keys`), its output in
   `var/oscairn/log/oscairn-engine.log`, after clearing `var/oscairn/run/stopped` (below). Its
   startup Performance (`--startup-performance`) is played by the keys and the panel. For a
   profile with a screen (`OSCAIRN_HEADLESS=0` and `OSCAIRN_PROFILE` in the same file), and not
   with `--engine-only`, it then starts **the Rust UI** on the display without X
   ([The Rust UI](rust-ui.md)): it stops Roland's Weston (`systemctl stop weston.service`, when it
   is active) and runs `/usr/bin/oscairn-ui --profile fantom-07 --socket /run/oscairn/engine.sock`
   in the chroot, straight on the display (Slint's KMS backend) or, with `OSCAIRN_COMPOSITOR=1`, in
   the device's compositor, its output in `var/oscairn/log/oscairn-ui.log`. A keeper in the
   background starts the UI again when it ends, and gives up after a fourth end within a minute;
   the engine plays on. The engine opens the Performance last open itself as it starts
   (`performance.reopen`, [control protocol](control-protocol.md)), its startup Performance playing
   until then and staying when that one does not open.
7. It waits for the engine's control socket (`run/oscairn/engine.sock`) and asks it for
   `session.status` (`oscairn-control-request`), within 20 seconds, and prints the answer, or the
   end of the log and an error.

Between Roland's app stopping and the engine opening `/dev/ttyGS0` nothing reads the keys' link,
and Roland's sound engine queues what is not read; after a long gap on the unit it was left with
notes stuck on. The few seconds the script takes were harmless. Roland's engine is
told Local Switch off by the engine as it opens the keys' link (the profile's
`keyboard.localOff`), after Roland's app has stopped; the script has a marked place for what is
not done yet: USB MIDI (`modprobe snd-usb-audio`, outside the chroot; on November 12 the kernel
loaded it by itself when a keyboard was plugged in). `--dry-run` checks what it can without
changing anything (another start, Roland's app, who holds the panel) and prints the rest.
`--cold` is for a start on a boot on which Roland's app never ran (the power-on's own, or by hand;
[The cold start's audio](#the-cold-starts-audio)): nothing to stop, Roland's app running is a
failure, the panel is taken at once, the audio port's receive side is set up, and the engine is
told to send Roland's start words: the panel's, then the sound engine's two. A takeover after
Roland's app had run needs none, and the panel's start word did not revive a panel that had gone
silent.

`oscairn-fantom-stop` stops the app (which stops its engine) and any engine left, puts the
governors back, starts Roland's Weston again (`systemctl start
weston.service`, when it is not active), and unmounts the chroot. Before stopping them it leaves `var/oscairn/run/stopped`, which says the stop was on purpose, for
`oscairn-fantom-boot` ([Starting at power-on](#starting-at-power-on)). It
does not turn Local Switch back on: a power cycle does. It
leaves the panel holder running, so the panel goes on reporting; `--panel` stops the holder too,
after which the panel stays silent until the next power-on. While the holder runs the bundle's
`/dev` stays mounted (the holder has the device open through it). It never starts Roland's app:
started again after a stop it shows "program version error". A power cycle returns the
instrument to Roland's system.

```sh
cd /home/root/oscairn
./oscairn-fantom-start --dry-run
./oscairn-fantom-start              # the app on the display, and its engine
./oscairn-fantom-start --engine-only    # or the engine alone
./oscairn-fantom-stop               # the holder keeps the panel
./oscairn-fantom-stop --panel       # the panel silent until power-on
./oscairn-fantom-restart            # stop and start again
```

### Restarting Oscairn

`oscairn-fantom-restart` stops this bundle's Oscairn (`oscairn-fantom-stop`, the panel holder
left running) and starts it again (`oscairn-fantom-start`, `--cold` if the last start was; the
start's tuning variables are the restart's environment). Use it, not a stop and start of your
own, on a unit that has been power-cycled: `oscairn-fantom-boot` is then watching, and it
treats the stop's mark and the start's lock as a deliberate restart, never as a crash, so it
neither starts Oscairn itself nor counts the restart toward its fallback to Roland's app. (A
stop followed by a start by hand in the same bundle is accepted the same way. The first restart
after a power-on once ended with the boot script starting Roland's app: the start removes the
stop's mark before its processes run, and the boot script, seeing neither, read it as a crash.)
Swapping to another bundle: `oscairn-fantom-stop` in the running one, then the other's
`oscairn-fantom-start`, as before; the mark holds the boot script until the new processes run
(not tried with the boot script alive).

## The display

The bundle has no X server now: the Rust UI draws straight on the display
([The Rust UI on the display without X](#the-rust-ui-on-the-display-without-x-not-yet-run-on-a-unit)), and the
server, its drivers, its `xorg.conf` and the X tools (`xwd`, `xwininfo`, `xprop`) were taken out of the bundle
in December 2026. What follows, down to that heading, is the record of the X server the bundle ran from
November 13 until then, kept for what was measured with it.

Oscairn owns the display while it runs (the owner's decision, November 13). Under Roland's
`weston.service` (`/usr/bin/weston --xwayland --use-g2d=1`, the GPU's 2D renderer through the
vendor driver `galcore`) the audio threads stalled whenever the app drew: ST Final's recorded
41 s take had 774 deadline misses with the app on Weston's Xwayland and 0 on the bundle's own X
server, and 10 s of scripted Library scrolling 509 against 339 (one run each, November 13).

What `oscairn-fantom-start` runs instead, for the app only (`--engine-only` leaves the display
alone): `systemctl stop weston.service`, then the bundle's `/usr/bin/Xorg :0 vt7 -novtswitch
-nolisten tcp -noreset -nocursor` with the bundle's `/etc/X11/xorg.conf`, logged to
`var/oscairn/log/Xorg.log`. Nothing of Roland's is changed: `oscairn-fantom-stop` stops this
X server and runs `systemctl start weston.service`, after which the screen is Weston's again
(checked on the unit: Weston active and `:0` served again after each stop). `weston-term.service`
is only ordered after Weston (`After=weston.service`; `systemctl show` lists no `Requires`,
`BindsTo` or `PartOf` on it), so stopping Weston leaves it, and `go.sh` in it, running: the
boot script's fallback, which runs `oscairn-fantom-stop --panel` before Roland's app, gets
Weston back first ([Starting at power-on](#starting-at-power-on)). What Weston did
that the configuration now does:

- **The screen:** `modesetting` on `/dev/dri/card0`, no acceleration (`AccelMethod none`), a
  shadow frame buffer, `Rotate right`: the 720 × 1280 panel as 1280 × 720, as Weston's
  `transform=90` (a quarter turn clockwise; `Rotate left` showed the picture upside down). No
  blanking (`BlankTime` and the DPMS times 0; Weston's idle time was 0 too). The backlight is
  untouched (Roland's app set it, not Weston).
- **The touch screen:** the X server takes input devices from the system's udev
  (`start-chroot.sh` binds `/run/udev`), ignores every device but the Goodix touch screen
  (WRITE, MENU and TEMPO are the engine's, and the app uses no key), and turns its axes (0 to
  719 across, 0 to 1279 down, read from the device's ranges) with the screen: the matrix
  `0 1 0 -1 0 1 0 0 1`, a touch at the panel's (x, y) landing at (y, 1 − x) of the screen
  (touches "seem to be correct" to the owner at the unit; not measured).
  `Xorg.log` shows the device added as a touch screen with that matrix. Under Weston the app
  also got the gpio keys and power keys as X key events, which it does not use.
- **No pointer shown** (`-nocursor`): Weston showed none for a touch-only seat; the panel has no
  cursor plane, so X would draw one in software over the app.
- **Windows:** no window manager is needed. The app makes its own windows fill the screen
  (`fillScreen`) and puts each app's process window inside the shell's window as a child
  window (`placeAppWindow`), with its menus and dialogs inside its window. Checked by XTest
  input and screenshots on the unit: Home, the Library, Settings (its own process) and back,
  each full screen at 1280 × 720 below the top bar; a Library menu, a Settings list and the
  Export library dialog above their window and taking taps; the on-screen keyboard over the
  Library with typed text reaching its search field.
- **Tearing:** the shadow frame buffer is copied to the one scan-out buffer as it is drawn
  (`Double-buffered shadow updates: off`); whether that tears visibly has not been looked at.

If the X server ends without `oscairn-fantom-stop` (killed with `kill -9` on the unit to try
it), the app ends with it and the engine plays on; the start script's keeper starts the X server
again at once and then the app, which reconnects to the running engine (on the unit: X back
within a second, the app within three, the same engine; tried twice). Three ends each within a
minute of its start, or an X server that does not serve a client within about 10 seconds of the
first start, give the display back to Weston (`systemctl start weston.service`) with the app on
its Xwayland, as before, said in `var/oscairn/log/oscairn-fantom.log` (tried with a
configuration naming a driver that does not exist: Weston back, one app on it). The start waits
for the X server to answer a client (`xwininfo`), not only for its socket, which the server
opens before its screen. A restart left waiting by an earlier keeper, or overtaken by
`oscairn-fantom-stop`, starts nothing (seen once before that check: a stop followed by an app
started again). Starting while Oscairn runs is refused, and a second stop finds nothing to stop
and leaves Weston running.

Measured on November 13 with ST Final (`OSCAIRN_WORKER_SPIN_US=0`, Analog's faster oscillator
and 6 voices a sound, Analog and the Sampler in the extra block, 40 Sampler voices, CPU budget
off): deadline misses from `oscairn-engine-timing` over each window; the app and X server's
CPU in ticks of 10 ms over 10 s.

| Configuration | Rest, 11 s | Take, 41 s | Scrolling, 10 s | App / X CPU scrolling |
|---|---|---|---|---|
| Roland's Weston (G2D), earlier | 66 (Library, untouched) | 774 | 509 | 41 % / Weston 21 % |
| Bundle's Xorg as shipped | 0, 0, 0 (Home) | 86, 120 (Home); 0 (screen not checked); 669 (Library) | 351, 339, 326 | 40 % / 14 % |
| Same, the app stopped (`SIGSTOP`) | | 34 | | |
| Audio threads on cores 1–3, app and X on core 0 | 13 (screen not checked) | 2 (screen not checked) | 516, 455 | 39 % / 14 % |
| No shadow frame buffer | 0 (screen not checked) | | 190, 139 | 25 % / 53 % |
| App and X at nice 19 | 0 (Home) | 120 (Home) | 330, 328 | 40 % / 15 % |

What the figures say: the takes vary from 0 to several hundred misses between runs of the same
configuration, and 34 with the app stopped, so ST Final is close to the edge on its own (its
Analog part's worst block took 2.3 to 3.4 ms of CPU in the takes, against a 2.67 ms period;
the extra block gives it two) and the take does not separate the display
well; the scrolling does. Scrolling costs about 340 misses in 10 s on the bundle's X server,
against 509 on Weston: the worst block of the Analog worker grows from about 0.8 ms to about
3.0 ms of CPU time, on whatever core it runs, while the app draws (about 40 % of a core) and the
X server copies (about 15 %). Moving the audio off the app's core made it worse, and lowering
the app's priority changed nothing, so it is not a share of CPU time or a core; without the
shadow frame buffer the X server draws slower, the app draws less, and the misses fall with it
while the X server takes half a core. The function-call interrupts follow the audio threads'
cores, as under Weston. The cause is the amount the app draws, not the compositor; what
remains is the app's own: fewer and smaller redraws while a list scrolls (RFC 0045).

Acceleration: none is available on Oscairn's own stack. The bundle has no OpenGL or EGL, so the
X server's `glamor` cannot run, and Roland's system has no X video driver for the GPU (no
`/usr/lib/xorg/modules/drivers`); its EGL and G2D libraries serve only Weston. Roland's own
`/usr/bin/weston` (6.0.1, NXP's build) run by hand with a copy of its `weston.ini` loaded its GL
renderer (Vivante GC7000NanoUltra) even when given `--use-pixman`; in that run, opening ST Final
had the kernel's out-of-memory killer end the Analog worker three times (swap full, 990 MB with
440 MB locked), so it gave no figures; whether Weston's GL memory caused it was not separated.
Weston is not in the bundle; building it (with wayland, wayland-protocols, pixman, libdrm,
libinput, seatd or logind) means a bundle rebuild. For one full-screen app it would add a
compositing copy and nothing the app needs: JUCE (9.0.4, the app's) has only an X11 window
system on Linux, so the app would still reach Weston through Xwayland. Roland's own app
(`mi078`) is an X11 client too: it links `libX11`, `libXext`, `libXinerama` and `libGL` and
carries JUCE 5.3.2's strings, which is why Roland's Weston runs with `--xwayland`.

Checked by the owner at the instrument: the picture is upright with `Rotate right` (it was upside
down with `Rotate left`), and a finger's touch "seems to be correct"; where touches land has not
been measured (XTest input goes in after the touch matrix, and screenshots read the X server's
picture before it is turned).

Shared memory: each app killed (SIGKILL or SIGTERM; a normal quit freed it) left its 3.7 MB X11
window image behind as a SysV segment, 90 of them (315 MiB, swap full) on November 13; JUCE was
patched to mark the segment for removal once the X server had attached it, and the JUCE window is gone (#285).
`oscairn-fantom-start` also removes segments ended processes left (key 0, attached nowhere, its
user's, creator gone) with `ipcrm`, so a crash loop cannot fill memory that way again.

### The Rust UI on the display without X (not yet run on a unit)

The UI moves to Rust screen by screen ([rust-ui.md](rust-ui.md)). A profile with a screen (the Rust UI is the only one, the FANTOM-07's included;
the screen's `"ui"` option and `OSCAIRN_UI` are gone) makes
`oscairn-fantom-start` start the engine alone (as `--engine-only`), then:

- `systemctl stop weston.service`, and no X server: `/usr/bin/oscairn-ui` draws through Slint's
  KMS backend (`SLINT_BACKEND=linuxkms-software`), its picture turned by the screen's `rotation`
  (90 on the FANTOM-07, `SLINT_KMS_ROTATION`), at most `frameRate` frames a second (30 by
  default on a device), as a trusted client of `/run/oscairn/engine.sock`; logged to
  `var/oscairn/log/oscairn-ui.log`, which, as the engine's `oscairn-engine.log`, leads to a ring in RAM
  (`run/oscairn/log`; [RFC 0038](rfcs/0038-diagnostics-backup-and-reset.md#built-logs-the-screen-and-the-support-file)), gone at a power-off; warnings and errors are kept in
  `Logs/system.log` in the data folder. The Setlist prototype drawn this way missed 0 audio blocks in
  a 10 s scroll where the same scroll under X missed about 650 (November 14).
- **Touch** turned with the picture: libinput reads `LIBINPUT_CALIBRATION_MATRIX` from udev, so
  the start script writes `/run/udev/rules.d/99-oscairn-touch.rules` (the matrix `0 1 0 -1 0 1` for
  90 degrees, the one the bundle's `xorg.conf` gave the X server) and runs `udevadm trigger`. It is
  in `/run`, gone at the next power-on; `oscairn-fantom-stop` removes it. Not checked: that
  Roland's udev reads `/run/udev/rules.d` and that a tap lands where it is drawn.
- The panel moves the Rust UI's cursors as it does the JUCE app's ([the panel in lists](#the-panel-in-lists)):
  the engine counts the map's `navigate` controls and the shell reads the totals.

With `OSCAIRN_COMPOSITOR=1` in `etc/default/oscairn-engine` the UI runs in
[the device's compositor](rust-ui.md#the-devices-compositor) instead, which can show other programs'
windows; off by default, not yet run on a unit. If it can show nothing the UI goes straight on the
display at once.

`oscairn-fantom-stop` ends the Rust UI and its keeper with the rest.

## Installing and updating Oscairn

Oscairn installs on the FANTOM as an app and a boot hook (RFC 0028's install method
`app-and-boot-hook`; the profile says so). The app is a bundle ([Running in a
chroot](#running-in-a-chroot-on-rolands-linux)): a folder tree in Roland's file system, started
with `oscairn-fantom-start` and entered with `start-chroot.sh`. The hook is the one line the
owner adds to Roland's start script, ahead of Roland's own ([Starting at
power-on](#starting-at-power-on)); it runs `oscairn-fantom-boot` through the link
`/home/root/oscairn-current`, which names the bundle in use. Nothing of Roland's is replaced,
flashed or removed, and the hook is the only change to a Roland file. The first
bundle is installed from a USB drive ([the USB installer](devices/roland-fantom-0/usb-install.md); tested off the unit,
not yet run on one) or by hand, as root ([Bringing up a fresh unit](#bringing-up-a-fresh-unit)).

**The signed update** (built, tested off the unit, not yet run on one;
[RFC 0028](rfcs/0028-system-image-updates-boot-and-power.md#installing-one-on-the-fantom)) needs the
[data folder outside the bundle](#the-data-folder-outside-the-bundle), and a key it trusts: no official
key exists yet, so put yours in `/home/root/oscairn-boot/update-keys/<name>.pub` (the public key
`oscairn-sign key` prints). Then, as root, outside the chroot:

```sh
cd /home/root/oscairn-current
./oscairn-fantom-update look                 # is there a newer update on a mounted USB drive?
./oscairn-fantom-update usb                  # the newest update on a mounted USB drive
./oscairn-fantom-update install FILE         # or this one; --older for one not newer than what runs
./oscairn-fantom-update check                # is there a newer release? download installs it
./oscairn-fantom-update status               # what runs, what is tried next, how the last one went
./oscairn-fantom-update previous             # back to the bundle before, at the next power-on
```

Settings › Update (#219; shown only on a profile whose `install.update` is `bundle-swap`, the FANTOM-07's) does the
same without a shell (all but `install` and `--older`). Its six rows are Version, Check online, Check USB drive,
Install update, Go back and Next power-on ([ui/SETTINGS-APP.md](../ui/SETTINGS-APP.md#u-update-kind-h-new-in-the-rust-app-rfc-0028-219));
it offers no restart, since the update is tried at the next power-on. The engine's chroot reaches
neither the other bundles nor the boot folder, so `oscairn-fantom-start` starts `oscairn-fantom-update serve`
outside it, which takes the page's words through the pipe `var/oscairn/run/update` at the lowest CPU and drive
priority, and `oscairn-fantom-stop` ends it. Its log is `var/oscairn/log/update.log`.

Oscairn plays on meanwhile, and nothing changes until the next power-on, which tries the new bundle and
goes back to the old one if it does not start or does not keep running for a minute. The old bundle
stays until the next update needs its room. Installing again right after an update may be refused
because the old bundle is still mounted: power-cycle first. Whether Roland's system mounts a drive on
USB MEMORY while Oscairn runs is not known; mount it by hand and give its folder to `usb` if not. To make an update from a bundle:

```sh
oscairn-sign update my.key fantom-07 0.1.0 oscairn-fantom-07.oupdate system=build-os/oscairn-fantom-bundle.tar.gz
```

**An update by hand is a bundle swap, as it is done today,** with scripts that are not in this repository:

1. The new bundle's tarball (`os/fantom-bundle.sh` builds it) is copied to the unit and its
   SHA-256 compared with the build's.
2. It is unpacked in a folder beside the running bundle, `/home/root/oscairn-<build>`. The
   running one is not touched, so the unit holds two bundles for a while: about 170 MB each,
   without the data folder.
3. The data folder is copied from the running bundle into the new one (`cp -a`, then `diff -rq`
   to see the two identical). It is inside the bundle: `root/.local/share/oscairn`, because the
   engine runs with `HOME=/root` in the chroot. The copy is the biggest part: 2.6 GB on the
   unit used for tests. The new bundle's
   `etc/default` is not copied from the old one; it is written from the profile when the
   bundle is built.
4. The running Oscairn is stopped (`oscairn-fantom-stop`) and the new bundle's
   `oscairn-fantom-start` started, under a timer that goes back to the old bundle unless the
   swap is confirmed. The engine opens the Performance last open, and the Performances in
   the library are checked by loading them.
5. Once it is confirmed, `oscairn-current` is pointed at the new bundle (a new link made
   beside it and renamed over it, then `sync`, so the power-on after never sees a missing
   link), and the old bundle is deleted. Until then the old one stays, and with it a way back.

What an update must not touch is the user's content, which is this bundle's data folder today:
the copy in step 3 carries it. What is outside every bundle already, and so survives any swap:
the boot folder `/home/root/oscairn-boot` (the boot log, and the files `roland-first`, `dry-run`
and `stock-next-boot` that choose how the next power-on starts) and Roland's own files. What is
inside the bundle and not content, so replaced with it: the programs, the plugins and the
profile built into them, `etc/default`, and `var/oscairn` (the logs and the running state).
Removing the old bundle removes the data folder in it: the delete comes only after the copy was
compared and the new bundle ran. The folder `/home/root/oscairn-data` on the unit is empty until
[the data folder is moved there](#the-data-folder-outside-the-bundle); why it should be is in
[RFC 0028](rfcs/0028-system-image-updates-boot-and-power.md#install-methods-and-user-content).
`devices/roland-fantom0/tests/fantom_start.sh` checks that the start, stop and restart scripts
leave the data folder as it was, and that the copy of step 3 gives a new bundle's start the same
content as the old one's.

### The folders on the unit

Everything of Oscairn's is under `/home/root`, beside Roland's files:

| Path | What | Kept across an update |
|---|---|---|
| `oscairn-<build>` | a bundle: the programs, plugins, profile, `etc/default` and `var/oscairn` (logs, running state) | no: replaced; the one before stays as the way back until the next update needs its room |
| `oscairn-current` | the link naming the bundle in use; the boot hook runs `oscairn-fantom-boot` through it | moved to the new bundle only once it has run for a minute |
| `oscairn-boot` | the boot folder: `boot.log`; the choices `roland-first`, `dry-run`, `stock-next-boot`; `attempt` (a takeover that never finished); `userdata`; `update-keys/`; and the update's own `update-next`, `update-trying`, `update-result` and `update-spare` | yes |
| `oscairn-boot/userdata` | one line naming the data folder outside the bundle, `/home/root/oscairn-data` | yes |
| `oscairn-data` | the user's content (Performances, Setlists, libraries, samples, recordings, settings) once it is [outside the bundle](#the-data-folder-outside-the-bundle) | yes: no update touches it |

### The data folder outside the bundle

`start-chroot.sh` mounts the folder that `/home/root/oscairn-boot/userdata` names as the bundle's
data folder, and `stop-chroot.sh` unmounts it first; then every bundle uses the one folder and an update
copies nothing. Not yet done on a unit. The [USB installer](devices/roland-fantom-0/usb-install.md) sets this up, on
a fresh unit and over an existing install. By hand, the move, once, with Oscairn stopped (`oscairn-fantom-stop --panel`,
which unmounts everything), on a bundle whose `start-chroot.sh` knows the file:

```sh
cd /home/root && in=oscairn-current/root/.local/share/oscairn
rmdir oscairn-data                      # fails, and stop there, if it is not empty
mv $in oscairn-data && mkdir $in        # a rename in one file system: no copy, no room needed
echo /home/root/oscairn-data > oscairn-boot/userdata && sync
```

Power-cycle and check that the Performances and libraries are there. To go back: stop Oscairn the same way,
remove `userdata`, `rmdir $in` and move `oscairn-data` back to `$in`. With the mount in place never
delete a bundle's folder by hand without `./stop-chroot.sh` first: the delete would go through the mount
into the content. A bundle whose own data folder holds content does not start while `userdata` is there.

### Bringing up a fresh unit

For a new or replacement FANTOM-07, in this order. Each step is done by hand as root over SSH; the
[USB installer](devices/roland-fantom-0/usb-install.md) does steps 5 and 6 without SSH.
Nothing of Roland's is changed except the one hook line in `go.sh`. The bundle-swap scripts
expect a running bundle, so the first install is done by hand.

1. **Read the unit.** The model must be a FANTOM-07: `fantom-07` is the only profile, and a
   FANTOM-06 or -08 needs its own profile and panel map. Read the System Program version under
   MENU › SYSTEM › INFO. The root-access installer accepts 1.08 and 1.50 only.
2. **Root SSH.** Use the SSH-only installer from
   [RolandRevEng](https://github.com/oscairn/RolandRevEng/blob/main/packages/README.md) (it
   accepts 1.08 and 1.50 since [RolandRevEng#3](https://github.com/oscairn/RolandRevEng/pull/3)). Put your
   Ed25519 public key on the drive, hold WRITE at power-on and wait for the board1 update
   screen. Only `OSCAIRN SSH INSTALL OK` counts as success; the screen's End alone does not.
   Then power off, remove the drive and start normally. The drive never goes into EXT DEVICE.
   On 1.50 the installer has run only in a container against the 1.50 files, not yet on a
   keyboard.
3. **Known hosts.** The installer generates a new host key on each unit, so the old unit's
   pinned key does not fit the new one. Find the unit's address in the router's DHCP leases;
   it may differ from the old unit's. Connect once on the local network, check the fingerprint
   (the installer's README shows how to read it on the unit), and pin it in the known-hosts file
   your scripts use. Give it its own entry and keep the old unit's.
4. **Record the unit.** Before installing anything, write down the kernel, the boot partition's
   files and their hashes, the device tree, `/etc/asound.conf`, and whether the per-unit
   `/home/ROLAND/FANTOM/ADJUST/KY019.ADJ` is present
   ([The cold start's audio](#the-cold-starts-audio)). Compare them with the old unit's record.
   A factory-new unit may ship a newer base system than the unit these notes were written on.
5. **The first bundle.** Build it (`os/fantom-bundle.sh`), copy the tarball and compare its
   SHA-256 with the build's. Unpack it to `/home/root/oscairn-<build>` and run
   `ln -s oscairn-<build> /home/root/oscairn-current` and `mkdir -p /home/root/oscairn-boot`.
   Start it once by hand while Roland's app runs (`./oscairn-fantom-start`, the warm path), and
   check that the engine answers, the keys play and the outputs sound. Then
   `./oscairn-fantom-stop`.
6. **The hook.** Copy the stock script first (`cp /home/root/go.sh /home/root/go.sh.stock`).
   Add the one line given in [Starting at power-on](#starting-at-power-on) just before
   `/home/root/mi078`, check the result with `sh -n /home/root/go.sh`, then `sync`. Make one
   power cycle with the file `dry-run` in the boot folder and read `boot.log` there. Remove
   `dry-run`, then make one power cycle without a TEMPO tap (Oscairn should start) and one with
   it (Roland's app should start).
7. **Content from the old unit.** Stop Oscairn on the old unit (`oscairn-fantom-stop`) and copy
   its whole data folder (`root/.local/share/oscairn` in its running bundle, 2.6 GB on the test
   unit) to a computer. Check the copy against the unit (`diff -r` or checksums). With the new
   unit's Oscairn stopped, put the copy into its bundle at the same place, compare again, and
   start. Roland's own data (Performances made in Roland's app, samples) moves with Roland's
   BACKUP and RESTORE, on Roland's side.
8. **Checks on a 1.50 unit.** The panel, keys, lamps and audio link were measured against 1.08's
   sub-CPU firmware, and 1.50 replaces that firmware. On 1.50, check a cold start (the panel
   comes alive, the keys play, the outputs sound, the lamps light), the warm takeover
   (`roland-first` in the boot folder), and the TEMPO tap back to Roland's app.

Expect a later Roland System Program update to put back Roland's own `go.sh`. The unit then
starts Roland's app, which is safe; add the line again (step 6).

### Roland System Program 1.50

Version 1.50 (November 2026) was compared with 1.08 file by file (#801). Nine of its 352 files
changed and none were added or removed; it installs the same way.

- **Unchanged:** the boot loader, partitions, recovery image, kernel and modules, device tree,
  Roland's start script `go.sh`, the command-line tools and the factory content. The boot hook
  line is the same on both, and the i.MX side Oscairn runs on is the same, so the bundle starts.
- **Changed:** Roland's app and factory test tool; all six sub-CPU firmware images; and the system
  ALSA configuration, whose default device is now a dmix/dsnoop pair on `hw:1,0`. The engine opens
  `hw:1,0` directly from the chroot, so the new default does not reach it; whether Roland's app
  leaves dmix state behind for a warm takeover is not tested.
- **Not yet checked on a 1.50 keyboard:** the panel, keys, lamps, the sub-CPU control link and
  the audio link were measured against 1.08's sub-CPU firmware, which 1.50 replaces. Step 8 of
  [Bringing up a fresh unit](#bringing-up-a-fresh-unit) lists the checks.
- **Installers:** the [USB installer](devices/roland-fantom-0/usb-install.md) and the SSH installer
  accept the 1.08 and 1.50 apps only and refuse any other before changing the keyboard. Installing a
  Roland System Program, 1.50 included, is expected to put back Roland's `go.sh` and so remove the hook.

## Starting at power-on

Roland's start script (`/home/root/go.sh`) gives Oscairn the instrument a little after every
power-on, with a way back to Roland's app at each one. `go.sh` does, in order: `swapon
/swapfile`; reads GPIO138 (1 starts the factory test tool instead of the app); stops
`systemd-timesyncd` and sets the date from `/home/root/date.txt`; one `memtool` register write;
`modprobe libcomposite`, `g_serial` and `tickgen`; `sleep 1`; then, with
`XDG_RUNTIME_DIR=/run/user/0 WAYLAND_DISPLAY=wayland-0 DISPLAY=:0`, runs `/home/root/mi078`.
`oscairn-fantom-boot` ([source](../devices/roland-fantom0/bundle/oscairn-fantom-boot)) runs just
before that last line.

**The cold start is the default path:** the boot script gives the instrument to Oscairn at once,
in Roland's app's place, running `oscairn-fantom-start --cold`, which does for itself what Roland's
app does at its start for the panel and the outputs
([The cold start's audio](#the-cold-starts-audio)). Roland's app first is the other path, asked
for either by the file `roland-first` in the boot folder, which keeps the takeover instead (items
2 and 3: Roland's app first, then Oscairn roughly the settle time (below) plus Oscairn's own
start later), or by the TEMPO tap of item 1, which leaves this boot to Roland's app alone.
Before November 25 a cold start gave no sound at the outputs, though the engine's ALSA output
(`hw:1,0`) ran.

1. **Roland's app alone when asked for:** TEMPO **pressed** while Roland's FANTOM picture shows,
   within `OSCAIRN_BOOT_TAP_SECS` seconds (2) of the script's start, about 1 s after power-on
   (`oscairn-key-held gpio-keys 152 2000`, which asks for key 152's state, then reads the
   device's key events until it goes down or the time is up, read-only; WRITE held at power-on
   is the bootloader's update mode). Holding TEMPO from power-on does not work: on the unit
   (November 25) the script saw it held, waited for its release at 7 s and Roland's app started at
   9 s, and Roland's system still opened its expansion screen, so Roland's side notices the hold
   before or outside the script. TEMPO already down when the script starts is therefore not
   taken as a press: it is logged, and Roland's app runs as it would with its expansion screen.
   Either way the script waits for the release, since Roland's app opens its expansion screen
   when it starts with TEMPO down. Also when TEMPO cannot be read within 10 seconds (or the wait
   for a press does not end within 5 seconds past its window), or: the script already ran this
   boot (`/run/oscairn-boot-tried`); the file `stock-next-boot` in the boot folder
   `/home/root/oscairn-boot`, or in the bundle's `var/oscairn` where the engine's
   `system.rolandNextBoot` writes it (Settings › About › "Roland's system", below; the engine's
   chroot cannot see the boot folder, and sees `var/oscairn` as `/var/oscairn`, which
   `oscairn-fantom-start` passes it as `OSCAIRN_ROLAND_NEXT_BOOT`), removed as it is honored:
   one boot of Roland's app; the file
   `attempt` there, left by a takeover that never finished (one that crashed or hung the unit:
   the next power-on is Roland's alone, the one after it the takeover's again); the file
   `dry-run` there (the decision is logged to `boot.log` there, nothing is started); a file that
   cannot be written; `systemd-run` failing. It exits 3 and `go.sh` runs Roland's app.
2. **Otherwise, with `roland-first`, the takeover is scheduled** (without it, Oscairn at once,
   watched as in item 3, with the same fallback): it writes `attempt` and runs `systemd-run
   --unit=oscairn-takeover --collect --no-block oscairn-fantom-boot --takeover`, then exits 3
   without `/run/oscairn-boot-started`, so `go.sh` runs Roland's app as on a stock boot. The
   takeover gets a transient unit of its own because `go.sh` is the main process of
   `weston-term.service` (`KillMode=control-group`): systemd kills the whole control group when
   that unit ends or is stopped, and `oscairn-fantom-start` stops it to stop Roland's app.
3. **The takeover** waits for `mi078` to run (60 s at most), then for it to hold
   `/dev/i2c-slave-2` (60 s at most) as the sign it has started its hardware, then
   `OSCAIRN_TAKEOVER_SETTLE` seconds (10: a first guess, to be measured on the unit). TEMPO held
   (or unreadable) then leaves Roland's app. Otherwise it runs `oscairn-fantom-start`, the warm
   path every start by hand has used, given 120 seconds. Once Oscairn runs it removes `attempt`,
   leaves `/run/oscairn-boot-started` (for information only now) and stays in the foreground:
   what the start started lives in the takeover's control group and would be killed if its main
   process ended. It looks each second for the app, the engine and the Rust UI. If
   `oscairn-fantom-stop` was run (it leaves `var/oscairn/run/stopped`), it stays while the panel
   holder runs (Oscairn started again by hand is watched the same way) and ends once nothing is
   left.
4. **A crash is restarted:** when the engine (or the app holding it) ends without `oscairn-fantom-stop`,
   even with the UI still running (its keeper keeps it up; the UI alone is not Oscairn), the
   boot script stops the UI left (`oscairn-fantom-stop`, as the restart command does) and runs `oscairn-fantom-start` again (with `--cold` if the last start was one, which
   the start records in `var/oscairn/run/cold`), and logs "starting Oscairn again (restart n of
   3 within 60 seconds)" to `boot.log`; the engine reopens the last Performance by itself.
   Only the process counts, never an answer: an engine busy with a long Performance load is not
   dead. The UI alone ending is its keeper's restart (up to 4 a minute), not the boot script's; a
   plugin worker's end is the engine's to handle; the panel holder alone is not watched while the
   engine runs. `OSCAIRN_BOOT_RESTARTS` (3) restarts within `OSCAIRN_BOOT_RESTART_WINDOW` seconds (60) are
   made; 0 turns restarting off. Not counted, and not a crash: `oscairn-fantom-stop`, and
   [`oscairn-fantom-restart`](#restarting-oscairn), whose stop and start the boot script waits
   through (a start in this bundle holds `var/oscairn/run/start.lock`; a lock older than the
   start's 120 seconds is ignored).
5. **The fallback:** when the start fails or runs out of time, or the restarts did not hold (the
   end after the last of them within the window), it runs `oscairn-fantom-stop --panel` and ends, logging that Roland's
   app cannot be started again this boot: started again after it had run earlier in the same
   boot it showed "program version error". A power cycle, pressing TEMPO at the FANTOM picture if needed, gives
   Roland's system. A start that fails before it stopped Roland's app leaves the app running.

**Roland's system from Settings:** About's row "Roland's system" (only on a profile with
`rolandNextBoot`, the FANTOM-07's alone, and only when the engine answers `system.rolandNextBoot`
as supported) asks first, "Roland's system will start at the next power-on. Turn the power off
and on to start it.", and only on "Start Roland next time" writes `stock-next-boot`; pressed again
it takes it back. There is no restart from the screen: the engine's chroot has a `/run` of its own, so it cannot reach systemd, nothing
outside the chroot takes a request to reboot, and whether a Linux restart without a power cycle
leaves Roland's sound engine as Roland's app expects (started again in one boot it shows
"program version error") is not known.

Every line the boot script and `oscairn-fantom-start` log is synced: a power cut seconds after a
boot once lost the last lines of `boot.log` and every bundle log. `oscairn-fantom-start --cold`
(Roland's app never ran) is the power-on's start, and serves starts by hand too.

### The cold start's audio

Roland's app does three things at its start without which a cold start's panel stays dead or
its outputs silent; a cold start does them itself (found November 25, the owner at the
instrument):

1. **The panel's start word**, Roland's app's first write at its start: `0c 00 75 00 80 30 00
   00 01 00 00 04` (kind 6 to the panel, 0x75), one 12-byte write, sent by the engine first as
   it opens the link, before Local Switch off. Without it the knobs, buttons, dial and sustain
   pedal stay dead; after it they work (proven on the unit the same day). What byte 8 means is
   not known. The engine sends the word again 1, 3 and 6 s after the open: after a power-on the
   panel may still be starting when the link opens, and misses the first (issue 841).
2. **The audio port's receive side.** The SoC's SAI sends in step with its receiver, whose frame
   the driver sets up only when capture opens (the BMCs are the clock master); left at reset
   values, nothing reaches the DACs. `oscairn-fantom-start` (step 5b) runs one short `arecord`
   in Roland's format (`hw:1,0`, 6 channels, S32_LE, 48 kHz) before the engine.
3. **Two messages on the link**, sent by the engine after Local Switch off ([The key
   reader](#the-key-reader)), each one 12-byte write, kind 9 to 0xE1 (the BMC's control task), as
   Roland's app sends them: selector 2, `12 00 e1 02 vv vv vv vv 6c 00 c1 04`, "the Linux side
   is up" (the BMC's status frames, 112 bytes 10 a second, start after it), then selector 3, `12
   00 e1 03 ff ff 00 00 e8 3c e9 00`. Selector 3 alone stayed silent; selector 2 then selector
   3 sounded. Selector 2's `vv` is what Roland's app reads: the little-endian 32-bit word at
   offset 16 of `/home/ROLAND/FANTOM/ADJUST/KY019.ADJ` (256 bytes, per unit: it carries a serial),
   2 without the file; the owner's unit has 1. `oscairn-fantom-start --cold` reads it and hands it
   to the engine as `OSCAIRN_BMC_COLD`. Bytes past each frame's count (byte 11) are stale bytes of
   Roland's app's memory, kept as traced.

Not known: which of the two does what for the audio, whether the value matters, whether
selector 2 alone would do, and what resending them after Roland's app has run would do:
a warm start (after Roland's app) sends none of the three frames.

The units' settings, read on November 23 and 24: `weston-term.service` has `User=root`,
`Type=simple`, `KillMode=control-group`, `RemainAfterExit=no` and `Restart=no`: `go.sh` runs
once per boot. `systemd-run` (systemd 239) is on the unit, and a probe unit run with `--collect
--no-block` ran and was collected. The SSH service is not tied to either
(`oscairn-ssh@eth1.service`, started by a udev rule when the USB network interface appears).

The change to `go.sh`: `/home/root/oscairn-current`, a link to the bundle in use (replaced by a
link, never a hash in `go.sh`), and in `/home/root/go.sh`, in its last branch, after its three
`export` lines, one line before `/home/root/mi078`:

```sh
[ -x /home/root/oscairn-current/oscairn-fantom-boot ] && /home/root/oscairn-current/oscairn-fantom-boot && [ -e /run/oscairn-boot-started ] && exit 0
```

A missing link, a broken script and every exit go on to `/home/root/mi078` (the boot script no
longer leaves the marker before exiting). To undo it, put back `go.sh.stock`; Roland's update
procedure also reinstalls `go.sh`. `./oscairn-fantom-boot --dry-run` reads TEMPO (mounting the
chroot to run `oscairn-key-held`) and the files, and prints what it would do, the `systemd-run`
line among it; `--takeover --dry-run` prints the waits and runs the warm start's `--dry-run`.
`--supervise` is the foreground watch alone, for an Oscairn already running.
`devices-fantom-start` checks off the unit, dry, the decision and the watch on a stand-in `/proc`;
and, not dry, in a stand-in bundle with a stand-in `systemd-run`: the takeover scheduled, a
failing `systemd-run`, the second run in a boot, the attempt left, the dry-run file, `go.sh`'s
line around them, and the takeover waiting for `mi078` and its hold on the panel, starting warm,
staying while the engine runs, and stopping what it started (never starting `mi078`) after a
failed or hung start or TEMPO held; and the crash restarts (the engine killed once, restarted
and logged; `--cold` when the last start was; the fallback after the restarts allowed within the
window; the two settings; a deliberate stop; `oscairn-fantom-restart` four times with a slow
start, not counted). None of the takeover has run on the unit, nor have the restarts.

## Switch and Setlist load times

Measured on December 22 for #565, on the test unit running main as of December 16 (`d4c2b380`), over
the control socket, with a 49-slot Setlist played in order. A time is a request to its reply; no key was
held. Every slot was opened once each way, from the slot before it.

| What | Median | 9 in 10 under | Slowest |
|---|---|---|---|
| Switch, nothing prepared (`library.load`) | 0.28 s | 0.64 s | 0.91 s |
| Switch to a slot prepared before (`performance.prepare`, then `library.load`) | 0.032 s | 0.045 s | 0.065 s |
| Preparing the slot, while the last one plays | 0.25 s | | 0.66 s |
| Opening a Setlist (`setlists.get`, 5 times) | 0.002 s | | 0.003 s |
| What the Setlist screen reads once, when the app connects: Setlists, then Performances (`library.query`, 5 times) | 0.90 s | | 0.94 s |

All 98 loads succeeded and every slot could be prepared. The Setlist screen prepares the next slot, so
stepping forward is the prepared row; a jump is the first. Nearly all of the reading at connect
(0.81 to 0.93 s) is the list of the device's 89 Performances; drawing is not in these times. On November
14 the unit's median switch was 0.18 s and its slowest 2.45 s, with older engines.
Making room for a switch while notes are held, and its times, are #330.

Against the MODX: **not timed.** No MODX was at hand, and Yamaha publishes no figures in seconds that we
found. What is described: the MODX keeps the last Performance's notes ringing over a switch only when
[each has at most four Parts](https://yamahasynth.com/community/modx-series-synthesizers/no-sss-when-changing-scenes-on-the-modx/paged/2);
Oscairn has no such limit but memory and CPU (#330).

## The panel reader

### The panel holder

`oscairn-panel-holder` (`hold_panel` in [panel_reader.rs](../devices/roland-fantom0/rust/src/panel_reader.rs))
is the only program that opens `/dev/i2c-slave-2`. One small process with one thread, started
once by `oscairn-fantom-start` and left running until the system goes down or it is sent
SIGTERM: it outlives the engine, so the engine can stop and start again without the panel being
left unheld ([With Roland's app stopped](#with-rolands-app-stopped)).

- **One only.** It first binds the abstract socket `@oscairn-panel`; a second holder finds it
  taken and ends without touching the device. The kernel frees the name when the holder ends.
- **The takeover guard.** It opens the device only while no other process has it open (it reads
  `/proc/*/fd`, comparing the files themselves, so a path through the chroot's `/dev` counts);
  while one does, it waits, and after two seconds gives up. A refused open (`EFAULT`, the last
  holder not gone yet) is tried again within the same two seconds. It opens it once, for reading
  and writing as Roland's programs do, and never writes, polls or opens it again.
- **The loop:** `ioctl(fd, 0, 0)`, then 4-byte reads until one gives less, each message sent to
  every reader attached; with none attached, messages are dropped. A wait that fails (a device
  that is not Roland's driver) ends the holder; there is no other way of reading it.
- **Readers** attach to `@oscairn-panel` (abstract sockets are not hidden by the chroot). A reader
  attaching raises SIGIO, which ends the wait so the holder takes it in at once; failing that,
  the next message does. A reader going raises SIGIO too (each reader's socket is set to signal
  on its hang-up), and the holder drops it then and logs `a reader detached`; one that goes
  just before a wait begins is dropped at the next message, when sending to it fails, and costs
  nothing meanwhile. Eight are kept at once. Before a ninth is turned away, those that have gone
  are dropped, so an engine started again is never refused for the ones before it; a refusal is
  logged once, until a reader next attaches. After any wake the holder reads every message queued, so a wake for a
  reader loses none of the device's. What a reader that falls
  behind has no room for waits for it in order; past 256 KiB (65,536 messages) it is detached, which makes the engine's
  reader let go of every switch and attach again. A handover ends the connection of one still behind the same way.
  `oscairn-panel-dump` is one reader: its first connection, which checks that a holder runs, is
  the one it reads from (on November 12 it showed as two, a check and then a reader).
- **The handover.** A new build's holder takes the panel from the running one without the device
  being closed, since closed it goes silent until the next power-on. Started with `--take-over`,
  it asks over the socket (`OSCAIRN-PANEL-HANDOVER`) and gets the open device, the listening
  socket and every reader's connection in one message (`SCM_RIGHTS`); it says `TAKEN`, the old
  one says `DONE` and ends. Until `DONE` the old one goes on holding, so a new one that fails or
  takes over five seconds changes nothing. Only a process of the same user is answered. A holder
  from before the handover never answers: after three seconds the new one says so and ends with
  1, and the old one keeps the panel until the next power-on. Not yet run on the unit: that
  Roland's driver goes on delivering to the second process is expected, not seen.
- **Stopping:** SIGTERM or SIGINT, handled with every signal unblocked, end the wait (it returns
  0) and the holder closes the device and ends. A signal that comes just before the wait begins
  is only seen at the next message; SIGKILL is as clean for the driver.

Tested off the unit, through a seam that stands in for the driver (`devices-bmc-link-rust`, and
`control-panel-reader` on the C++ holder it was ported from): the wait and the reads until nothing is left, the second holder refusing, the guard refusing while
another process has the file open (on Linux), SIGTERM ending a waiting holder within half a
second, a reader attaching after another went while the device stays open, a reader that goes
dropped at once with no message from the device, and the dump attached to a holder as one
reader. On the Rust holder alone: eight dead readers not refusing a live one, a refusal said once,
and the handover, broken off, completed with a reader attached throughout, unanswered, and with no
holder there (`devices-fantom-start-start`: what the start script does with each answer). On the unit (November 12) the C++ holder held the device from two seconds after Roland's app
stopped and passed the panel on to the engine and the dump; the prompt detaching is not yet run
there. The second `oscairn-engine` process seen that night was the panel reader's forked helper
of the time, a copy-on-write copy of the engine; the holder replaced that reader, and the second
process is gone with it.

### The reader

`PanelReader` ([panel_reader.rs](../devices/roland-fantom0/rust/src/panel_reader.rs))
attaches to the holder and reads its stream on a thread of its own, polling with a 100 ms
timeout, so it never blocks the audio or message thread and stops within that. It never opens
the device. Where no holder answers, it says so once and tries again each second; when the
holder ends, it lets go of what is held, as its release may never come: a switch pressed (a pad, a
button) is released and a sprung analog control (the map's `rest`: the HOLD pedal, WHEEL1, the lever) goes back
to its rest, while the others (sliders, knobs, WHEEL2, the CTRL jacks) keep their last value; and it
attaches again a second later. A byte with bit 7 set starts a message; bytes
before one are skipped and a message cut short by the next one's first byte is dropped, so it
finds its place again after garbage or a lost byte, and messages split across reads join up.
Each message is decoded through the **panel map** and handed to the engine, which plays the
control it names through the controller-mapping layer a MIDI controller's controls go through
(`Session::controllerControl`, RFC 0011's instant controls): analog controls are positions with
pickup, encoders step from the current value (a stepped parameter a whole step a detent, #929), switches toggle on each press. A pad (`pad:N`)
plays through the Performance's pad map, on the control thread, at full velocity unless its
assignment sets one: the panel's pads have none. An analog control's chatter (the map's
`analogDeadband`: the same value again, or a turn back of that many steps or fewer, short of
either end) is not played; a move on in one direction always is, step by step, and the ends are
always reached. Messages no entry names are logged with their bytes, at most ten a second. The
map can be replaced while it runs.

The profile's `panel` says which reader, which device and which map:

```json
"panel": { "protocol": "roland-i2c-slave", "device": "/dev/i2c-slave-2", "map": "fantom-07.json" }
```

The app passes them to the engine it starts (`--panel-device`, `--panel-map`, which the app
also takes on its own command line, to try another map); a map named without a path is found in
`share/oscairn/panels/` beside the installed program. The engine reads the panel from the holder
whatever `--panel-device` names; `oscairn-engine-run` warns when it is given a panel and no
holder runs. A build without `OSCAIRN_ROLAND_FANTOM0` (macOS, the desktop) leaves the reader out and says so when a profile has a panel.

**What a control plays comes from the device's control groups** (the profile's `controls`, RFC
0024's default targets: sliders on part levels, knobs on the banks, ZONE INT/EXT on part mutes).
The app sends them to its engine (`controllers.set`). Without the app nothing did, so on November
12 the engine started by `oscairn-fantom-start` alone read slider 1 (`fader:1`, 0 to 127) and
played nothing: no group named `fader:1`, so the control resolved to no target at all, and the
pickup and the dead band never came into it. The engine now takes the groups from the profile
itself, `--device-profile fantom-07` (built in under its id), which `engine-args.py` adds to
the engine's options for a profile with a panel, until an app sends its own. The engine's
start-up Performance has two parts, Synth (the Basic Synth, which the keys play)
and Groovebox (the step sequencer, playing the same synth): it has parts, and slider 1 is the
Synth part's level. A slider picks up: the Synth part starts at full level, so slider 1 does
nothing until it has been brought up to the top, and then follows. The engine's own test
(`hosts/engine/rust/src/main.rs`, run by `engine-shell-rust`) checks it: the engine on the null
device, no control groups and slider 1 playing nothing without the profile, its 18 groups and
the Synth part's level following with it; `engine-shell-parity` (`hosts/engine/tests/shell_parity.py`)
sends the panel's own bytes for slider 1 to the running engine over the holder's socket. No default Performance needs opening for this. The engine alone with the profile's
groups is not yet run on the unit; with the app, which sends them, the sliders played the part
levels on November 13. The instrument's normal start is the app, which `oscairn-fantom-start`
now starts ([Starting Oscairn on the unit](#starting-oscairn-on-the-unit)); the engine alone
(`--engine-only`) is the headless engine with the startup Performance, for measurements and
tests.

### The app's own file

The app finds its engine (`oscairn-engine`), its plugin scanner, its themes and, without
`--plugins`, its plugins (`../lib/clap`) beside its own program file. JUCE takes that file on
Linux from `argv[0]` against the working directory, so the app started by its bare name through
`PATH` looked for `oscairn-engine` in the working directory, and for its plugins at a build
machine's path compiled in as the last resort. It now reads Linux's own record of it
(`/proc/self/exe`, [executable.rs](../hosts/common/rust/src/executable.rs)), which in the chroot is
`/usr/bin/Oscairn`, so it finds `/usr/bin/oscairn-engine` and `/usr/lib/clap` however it is
started (`executable_file.rs` in `engine-shell-rust` starts a program by its bare name from `/`). The start script
still gives the full path and `--plugins /usr/lib/clap`.

### The map

[devices/roland-fantom0/panels/fantom-07.json](../devices/roland-fantom0/panels/fantom-07.json)
([schema](panel-map.schema.json)). `layout` says where each number sits: a field is a list of
`bytes` (0 to 3) joined most significant first, the low `bits` of each, then `shift`, `mask` and
`signed`; or, where a number's bits are not the low bits of each byte, a list of `parts`, each
`bits` bits of a `byte` from bit `shift` up, joined most significant first. `analogId` is an
analog message's ID where it is not where `id` is. `kinds` gives the kind field's value for each
of the four kinds. `controls` lists each
control's `kind` (`encoder`, `analog`, or `switch` for both switch kinds), `id` and `control`:
an identity above, or a fixed control's function from the profile (`enter`, `play`, `record`). An analog
value is divided by `max` (or the layout's `analogMax`) for 0 to 1; an encoder's delta is
multiplied by `step` (or `encoderStep`). A control may also have a `navigate`: what it does in
the app's lists, whatever the device ([The panel in lists](#the-panel-in-lists)): an `action`
(`move`, `confirm`, `cancel`, `step`, `apps`, which opens the app switcher, or `library`, which goes to the Library and from it back to the Performance), optionally a `pane` (the list pane from the left, 0 first) and,
on a switch that moves, `steps` a press moves by. An encoder's `navigate` is a move in its direction by
1, or by 4 while its turns follow within 50 ms (`kTurnFastGap`, `TurnAcceleration` in the reader; the
panel's own steps are not used) (a negative `step` turns it round); an analog control cannot navigate (an absolute
position has no steps; not yet). An analog or switch control may have `"invert": true`, for a
normally-closed pedal: its position reads 1 minus itself and a press reads as off (the map refuses
it on an encoder, which has a negative `step`, and with a `navigate`). A sprung analog control has a `rest`, 0 to 1 as it
plays: where the reader puts it when the panel holder goes. The CTRL jacks have none, as an expression pedal
stays where it is left and one put to 0 would silence what it plays; a switch pedal there keeps its
last value until it moves. A device with no entry for a role does not have that control.

The shipped map's layout and IDs are Roland's, and on the unit every
control the owner touched decoded to its name
([With Roland's app stopped](#with-rolands-app-stopped)): the factory test tool (`qctest`) prints each message's kind, number and
value, and the app (`mi078`) reads the same bits. Its
`estimated` list is empty. The layout:

| Byte | Bits | What |
|---|---|---|
| 0 | 7 | always set: a message starts here |
| 0 | 6 and 5 | who sent it: 0 the panel's own processor, otherwise a BMC |
| 0 | 4 to 0 | the kind: 1 switch off, 2 switch on, 3 encoder, 4 analog |
| 1 | 6 to 0 | the ID's low seven bits |
| 2 | 2 to 0 | a switch's or encoder's ID, top three bits (an analog ID: bits 1 and 0, its top two) |
| 2 | 6 to 3 | an encoder's step, top four bits |
| 2 | 6 to 2 | an analog value, top five bits |
| 3 | 3 to 0 | an encoder's step, low four bits: eight bits in all, signed |
| 3 | 6 to 0 | an analog value, low seven bits: twelve bits in all |

`controls` gives each control Roland's number for it, in Oscairn's order. What the names rest
on: Roland's test tool names every number (its `STEP01` to `STEP16` are the tone category
buttons, `C1` to `C6` the FUNCTION knobs E1 to E6 and their pushes, `VAL` the VALUE dial,
`VOLUME1` to `VOLUME8` the control knobs, `SELECT` and `CHAIN` SCENE SELECT and SCENE CHAIN,
`ZONE1` to `ZONE8` the ZONE INT/EXT buttons); matching those names to the panel's legends is
Oscairn's reading, and what the owner touched agreed, but for SAMPLING and PAD MODE, whose
numbers were the other way round until the tour of November 12 (SAMPLING 23, PAD MODE 22). The
scale, each seen on the unit and given in each entry: sliders and control knobs have `max` 127;
the lever, the wheels, CUTOFF and RESONANCE `max` 1023. The pedal jacks, not yet seen, keep the
layout's `analogMax` of 1023 (Roland's pedal adjustment checks a reading against 500 to 1024).
`analogDeadband` is 1: one slider chattered by one step at rest. The pads are `pad:1` to
`pad:16` of the Performance's pad map, which counts from the bottom left (as on the KICK): pad 1
is the bottom left, switch 101, and pad 16 the top right, switch 90, as the owner's presses
showed. Roland numbers them the other way up, its pad 1 the top left (switch 91), as its panel
is taken to be printed; the printed labels are not yet checked. The CTRL jacks' plug sensing is switches 35 and 36 (CTRL1 and
CTRL2, Roland's "sense") and 37 and 38 (their ring contacts), as fixed controls nothing plays
(`ctrl1Sense`, `ctrl2Sense`, `ctrl1Ring`, `ctrl2Ring`); Roland's app passes a CTRL jack's position
on only while its sense switch is on. The HOLD jack is analog 2, `footswitch:1`: a position on 0 to 127 (pressed is high) and not a switch, so a
half-damper pedal reads as one; the CTRL jacks are `pedal:1` and `pedal:2` (analog 3 and 4).

Not in the map, with Roland's numbers for them:

- **MASTER VOLUME:** Roland's tables have no number for it. It never reaches the i.MX as a panel
  message (inferred: it acts on the BMC side or in the analog path): an analog master-level
  control, independent of the engine — the engine's master level neither drives it nor is
  driven by it.
- **WRITE, MENU and TEMPO:** numbers 104 to 106 in Roland's tables, but the panel bus never
  carries them (pressed on the unit, they sent nothing there): they are GPIO keys, and Roland's
  programs make the messages themselves from `/dev/input/event1`. The engine reads them there
  ([WRITE, MENU and TEMPO](#write-menu-and-tempo)).
- Switches 39, 51, 63, 81, 84 and 85 are unused; Roland's app drops them.

### The panel in lists

Which physical control does what in a list is the **panel map's** (`navigate` on a control,
[schema](panel-map.schema.json)); the app knows only the actions: move a pane's cursor by some
steps, confirm the item under it, cancel. The FANTOM-07's map (the
controls' names are as sure as the rest of the map; what each does on the unit is
**unverified** until tried):

| Control | Map entry | In a list |
|---|---|---|
| VALUE dial | `data`, encoder 6 | moves the cursor of the pane last touched 1 a message, 4 while turns follow within 50 ms (the reader's own acceleration, not the panel's steps) |
| E1, the knob at the left under the screen | `screen:1`, encoder 0 | moves the first (left) pane's cursor |
| E6, at the right | `screen:6`, encoder 5 | moves the last (right) pane's cursor |
| E1 and E6 pushed | `pushE1`, `pushE6` | confirm in the first and the last pane |
| ENTER | `enter` | confirms in the pane last touched |
| EXIT | `exit` | drops the cursors; with none, goes back as the shell's Back does |
| DEC and INC | `dec`, `inc` | step one back and forward (`step`): on the Setlist the bank before or after; elsewhere they move the cursor one back and forward |
| CURSOR UP and DOWN | `cursorUp`, `cursorDown` | move it one back and forward |
| CURSOR LEFT and RIGHT | `cursorLeft`, `cursorRight` | go to the top bar, LEFT at its last action and RIGHT at its first, and along it (`move`, pane 2), the list's cursor staying on its row for the bar's actions on it (Rename, Remove, Options); past the last, back to the list |
| The numbered buttons 1 to 16 | `tone1` to `tone16` | on any screen, open that slot of the bank shown in the open setlist ([quick access](rust-ui.md#quick-access)) |
| BANK | `bank` | the next numbered button is a bank's, and shows it |
| SINGLE TONE | `singleTone` | on any screen, goes to the Library; in the Library, back to the Performance where it was left ([the Library and the Performance](rust-ui.md#between-the-library-and-the-performance)) |

E2 to E5 have no `navigate`: on Play and the editors they play the page's parameters as before.
With one list on screen both E1 and E6 move it. The VALUE dial has no push of its own on the
panel map (ENTER is its push).

How it reaches the app: the panel reader decodes a message, finds its control's `navigate` and
hands both to the engine. The engine counts
what the panel did to lists by navigation (`controllers.get`'s `navigation`:
[the protocol](control-protocol.md)) and the app reads the totals and takes the difference. The
app tells the engine whether any list is on screen (`controllers.view`'s `lists`): with one, a
control that has a `navigate` navigates and plays nothing, so turning E1 on the Library's list
does not also move Play's first knob; with none (Play, the editors), it plays what it is
assigned and navigates only where it plays nothing (the VALUE dial, ENTER, EXIT). So on pages
that show lists (the Library, the Setlist's list, the Recordings, the plugin and package
lists, Settings' pages, the Parts list and Home's tiles) E1 and E6 scroll, and on Play and the
editors they play parameters as before.

In the app a list has a **cursor** apart from its selection and from what is open: moving it
opens and loads nothing, it is drawn as a 2 px accent border round the row, the row's own look
unchanged (a move repaints the two rows it touches, a page turn the view once), and nothing is
drawn at rest. Confirming does what a tap does (the Library opens the Performance, Home opens
the app, Settings opens the page). The cursor goes when a row is tapped, the page changes (a
view put in or taken out of its parent, the Setlist or Settings page changing) or the list is
off screen, with no timeout. Past the rows shown, the list turns a page at a time (the rows shown
less one). On a computer the arrow, page, Home, End, Return and Escape keys move, confirm and
drop the cursor of the list that has the keyboard, and the mouse wheel scrolls as before.
Home's tiles go in reading order for the dial and knobs; its up and down keys move a row.

A control that is an absolute position (a slider, some other device's encoder that sends where
it is and not how far it moved) cannot navigate: the map refuses it; reading the change from
successive positions is not done. Another device's map says, for example, `{ "kind": "encoder",
"id": 3, "control": "jog", "navigate": { "action": "move" } }` for a jog dial, `{ "kind":
"switch", "id": 8, "control": "up", "navigate": { "action": "move", "steps": -1 } }` for a button,
`"navigate": { "action": "move", "pane": 2 }` for the third pane's knob, and confirm and cancel
for its OK and BACK; the panel reader's test decodes such a map (four knobs, one jog dial, no
`screen:` names).

### WRITE, MENU and TEMPO

`InputKeys` ([input_keys.rs](../devices/roland-fantom0/rust/src/input_keys.rs)),
built only with `OSCAIRN_ROLAND_FANTOM0` and only on Linux, reads them from `gpio-keys` on a
thread of its own, polling with a 100 ms timeout: it finds the input device by its name among
`/dev/input/event*` (the number may change), opens it read-only and never grabs it, so Weston
(and Roland's app, when it runs) go on getting every event. Each press and release of a key the
profile names is played as the panel's switches are, by its fixed function (`write`, `menu`,
`tempo`), through the same controller layer; a key's autorepeat and every other key are passed
over. A device that cannot be found is said once and looked for again each second, and so is
one that fails. The profile's `inputKeys` says which:

```json
"inputKeys": { "protocol": "linux-input", "name": "gpio-keys", "keys": { "write": 157, "menu": 139, "tempo": 152 } }
```

The app passes it to the engine it starts, and `engine-args.py` to the headless one
(`--input-keys gpio-keys --input-key-map 139=menu,152=tempo,157=write`). What they do, in the
Rust control layer: **TEMPO** opens the Rust UI's tempo popup and taps the tempo there
([control protocol](control-protocol.md), `controllers.get`'s `tempo`), and its lamp blinks on the beat while the
transport plays; **MENU** opens the [app switcher](rust-ui.md#the-app-switcher) and puts it away
(`controllers.get`'s `apps`); **SHIFT + WRITE** reloads the open Performance from its saved files, asking first when it has
unsaved edits (Reload fresh, `performance.reload`). WRITE alone plays nothing yet
([What it does not do yet](#what-it-does-not-do-yet)). Tested
on `struct input_event` records through a pipe (`input_keys.rs` in `devices-bmc-link-rust`, Linux; the unit's kernel
has no uinput); not yet run on the unit. MENU held at power-on is still read on its own, by
`oscairn-key-held`, before the engine starts ([Starting at power-on](#starting-at-power-on)).

### What it does not do yet

- **The lamps of DEC and INC:** their numbers are not known. On the unit (2026-11-28) none of the
  lamps 0 to 131 was theirs; higher numbers were tried too, but not watched closely enough to rule
  out. The map gives them none, so `panel.lamps` answers `dec` and `inc` in `unknown`.
- **Fixed controls** (the VALUE dial, cursor, ENTER, EXIT, transport and the rest) decode and show
  in the dump, and WRITE, MENU and TEMPO reach the engine from `gpio-keys`, but the engine has
  nothing to give most of them to: the controller layer plays assignable controls only. PLAY and
  STOP drive the transport, and the controls the map gives a `navigate` move the app's lists
  ([The panel in lists](#the-panel-in-lists)). REC (the map's `record`) starts a take on a press,
  with the same default taps and name as the Recordings app's record button, and ends the take
  recording on the next press; STOP does not end a take. The REC button's lamp is not driven. TR-REC, PATTERN, SONG and
  the rest of that cluster play nothing.
- **STOP ends arpeggios:** each press, whether the transport was playing or not, also sends every
  note effect of the Performance (its arpeggiators) MIDI CC 123, All Notes Off, straight to the
  plugin: it stops and its notes ring out through their release; Hold stays on. Before, the
  transport was never playing while an arpeggio ran free, so STOP changed nothing and only Panic
  ended a latched arpeggio. On the unit (December 22, arpeggiator 0.2.0, ST Final's Arp with Hold on,
  through `transport.set`; the button itself was not pressed): the arpeggio ran on after its key was
  released (peak 0.147), was silent 8 s after the stop, and latched again on the next key (0.139). It
  is what the MODX's STOP button does ([Yamaha's forum](https://yamahasynth.com/community/montage-series-synthesizers/how-to-stop-arppeggio-using-external-midi-command));
  as there, a MIDI Stop from outside is not the button.
- **The HOLD jack is confirmed as analog 2, range 0 to 127, pressed = high (November 15, on the
  unit: the raw dump showed analog id 2 ramping 0 to 127 in 10 to 18 steps when a sustain pedal
  was pressed, and back).** The map had given it no `max`, so it read on the layout's 1023 and a
  full press was 127/1023, CC 16: below the 64 a plugin takes as down, so no sustain. Its entry
  now says `"max": 127`. The panel button HOLD is switch 19. The CTRL jacks (analog 3 and 4) are
  not yet measured, so they keep the layout's 1023.
- **The pedals:** the HOLD jack is `footswitch:1` in the map (analog 2), whose profile function is
  sustain: with nothing assigned to it, its position goes to the parts as CC 64 (0 to 127, so a
  half-damper pedal passes as one) from the built-in source, as the keys' notes, and reaches every part,
  a part played only from another keyboard too, unless the part's `receive` says otherwise. On the
  unit (December 22, `notes.controller`, ST Final, one key of each pad released with the pedal down): the
  Pad, which takes the pedal, held its level for 10 s (0.121), and Pad 2, whose `receive` is `none`,
  faded as it does without the pedal (0.0002). Not yet seen on the
  unit: which way a pedal reads (some switch pedals are inverted; `"invert": true` on its map entry
  flips it), and whether the BMC also sends
  CC 64 with the keys (Roland's app takes one from that link), which would arrive twice. CTRL1 and
  CTRL2 (`pedal:1`, `pedal:2`) have no function in the profile: they play what a Performance or
  Sound assigns them. A pedal or footswitch with a standard controller's function (sustain,
  sostenuto, soft, foot, expression and so on) sends that controller. So do the lever and wheels:
  `wheel:1` (function `pitchBend`) sends a real pitch bend, the same MIDI message an external
  keyboard's pitch wheel sends, from the built-in source; `wheel:2` (`modulation`) sends CC 1.
  The panel gives the lever 0 to 1023 and it rests at 512 (not the exact middle, 511.5), so the
  bend is 8192 (0 to 16383, the instrument's whole travel, no scaling by the host) within 1% of the
  throw either side of the middle, and runs linearly from there to both ends: the lever springing
  back is exactly 8192. The dead zone belongs to a control the profile says is sprung (`rest`, below),
  not to pitch bend: a sprung control's position within 1% of its throw of its rest is the rest.
  The rule, one for every control with a function: a control sends its function to every part, unless
  the Performance has assigned the control to something else (a control moved by learn, `part` 0: the
  control no longer plays its function) or a part's Sound has its own assignment of the control (the
  mod wheel to a filter, say, `part` the part's): then that part's instruments get no CC 1 (or
  bend...), the control drives its target, and other parts still get the function. An assignment
  with `"passes": true` does both, for its part or, the Performance's own, for every part. A part's `receive` object can also turn a function
  off for the part whatever sent it (`pitchBend`, `modulation` and so on: `"none"`); an external
  keyboard's wheel goes through the same filter.

  **Wheels and lever.** The panel map names WHEEL1 (analog 5, the id the panel's own test tool calls
  WHEEL1; the owner calls it the pitch wheel, all the way to the left, to be confirmed by moving it
  and reading `controllers.get`) `wheel:1` and WHEEL2 (analog 6) `wheel:2`: the logical pitch and
  modulation controls that Performances, assignments, `passes` and a part's `receive` mean. WHEEL2's raw
  value falls as it is pushed away from the player, so its entry has `invert`: at the top it is full
  modulation, at the bottom none (the owner, 2026-11-25: read as it came, the top was off). The lever's
  side-to-side (analog 7) and push (analog 8) are `lever:1` and `lever:2`, extra inputs the profile links
  to them by default (`follows: ["wheel:1", "wheel:2"]`): whatever a Performance sets for the pitch or
  mod wheel (its function, a part's assignment, `passes`, a part's `receive`) applies to the lever too.
  The profile also says which are sprung (`rest`, 0 to 1): WHEEL1 rests at 0.5 (the owner), WHEEL2 stays
  where it is left, the lever's axes rest at 0.5 and at 0. Two inputs on one control combine without
  adding: an input that stays where it is left takes over at once; a sprung input takes over only when
  its position reaches or crosses the value (measured from its rest), then follows it, back to its rest
  when released. So with the mod wheel at 0.5 a lever pushed to 0.3 changes nothing, pushed past 0.5 it
  takes over, and let go the value goes to 0 though the wheel is still at 0.5, until the wheel is moved
  again. `controllers.get` names the control moved last by the input's own id (`lever:2`, `wheel:2`).
  A Performance can unlink an extra input (`assignments.link`, `unlinked` in the Performance): the lever
  then drives nothing until it is assigned like any control (`lever:2` to a parameter; a relative
  assignment on the same target the wheel drives is how a user makes the lever add to the wheel). The
  setting and the assignments are kept on a device without the lever and do nothing there.

## The key reader

The link reader ([link_reader.rs](../devices/roland-fantom0/rust/src/link_reader.rs)), built only
with `OSCAIRN_ROLAND_FANTOM0`, reads `/dev/ttyGS0` on a thread of its own, polling with a 100 ms
timeout. Before reading or writing anything it makes the device raw with echo and flow control
off, and reads the settings back; where they do not hold it neither reads nor writes (with echo
on, the tty layer would send each byte received back to the BMC side). It opens the device for
reading and writing, and **writes these only:** with the profile's `keyboard.localOff` (`--keyboard-local off`),
the two Local Switch off frames (The message link), once, the first time the device is
open and raw; on a cold start (`OSCAIRN_BMC_COLD` set) the panel's start word before them and the sound
engine's two start messages after them ([The cold start's audio](#the-cold-starts-audio)), each logged
(`cold start: ...`), all before any lamp frame, then the panel's start word alone again 1, 3 and 6 s
after the open; and the lamp frames `panel.lamps` asks for
(Lamps), each whole, from the engine's control thread under a lock the reader holds
while it opens or closes the device (a lamp asked for while the device is not open is not sent). The engine keeps each lamp's wanted
level, and its 5 ms tick sends again those not written and, once the device has been opened again, every one it
was asked for, leaving half of the 200 a second to new requests. A failed write is
logged (`Local Switch off not sent: ...`, or `Local Switch off sent` when it went) and reading
goes on. The frames are the stock BMC firmware's, as Roland's app sends them; the setting holds
until a power cycle, and nothing turns it back on. Once
open it reads without pause, whatever the engine is doing and whether or not the input is
ignored, since what it does not read waits and Roland's engine then holds its notes. If the
device fails or ends it is opened again a second later.

- **Frames:** each key's own frame (kind 6 from 0x02: 0x88 on or 0x87 off, the note, 0, the
  velocity) is one note, on or off with its velocity, the release velocity included. It comes
  once per key event whatever Roland's zones and Local Switch are. The MIDI words from 0x02 are
  Roland's zones' notes for the key (one per active zone, none with Local Switch off) and are
  passed over, so are the sound engine's status frames (kind 9 from 0xE1). Before November 12's
  trace the reader took the keys from those MIDI words, which gave a note per active zone for
  each key and none with Local Switch off. Kind-3 MIDI words from 0x81, 0xA1, 0xB2, 0xC8 and
  0xD8, the addresses Roland's app takes MIDI from its MIDI ports on, are read as MIDI: notes, controllers, pitch bend, pressure and
  program changes. Anything else is counted and logged with its header bytes, at most ten a
  second.
- **Inputs:** the keys are a MIDI input named `FANTOM keys`, and each of the five addresses one
  named by its address (`FANTOM MIDI 0x81`) until it is known which port is which. They are
  listed in `session.status` and `controllers.inputs` after the devices' inputs, whether or not
  anything has arrived, each with a source number kept while the engine runs, and play like any
  other input: parts' device rules, zones, controller profiles, ignoring and learn. A key's own
  frame carries no channel, so the keys play on channel 1, the channel a keyboard sends on by
  default; a part takes them as it takes any input's channels. The other inputs' channels are
  their words' own.
- **Finding its place:** the link has no delimiter or checksum. The reader takes a position as a
  frame's start only where a frame it knows begins (a MIDI word whose code index agrees with its
  status, a panel word, a status frame no longer than 4 KiB) and the next frame's header after
  it is plausible too; then it follows the headers, and a header that is not (a kind of 0, more
  than seven payload bytes, a long frame over 1 MiB) has it search again from the next byte.
  Started at each of the first 2,048 byte offsets of the owner's capture (and, once, at every
  offset), it found every key event whose frame starts after the offset and nothing else, never
  skipping more than 127 bytes; read from the keys' own frames, that capture gives its 122 note
  events. With Local Switch off no MIDI word flows at all: the keys' own frames and the status
  frames are enough to find the place, on a stream of that shape built in the test and on a
  capture of the unit with Local Switch off (300 key frames in 18 seconds, all found from each
  of the first 2,048 offsets; the capture stays off the repository).
- **What was queued:** for the first half second after each open, and until a read leaves
  nothing waiting, MIDI words are dropped (counted and logged once), so stale notes do not all
  sound at once. When the device fails or ends, each note it passed on and has not seen end
  gets a note off, and a held sustain pedal a release, so nothing is left held across a reopen.

The profile's `keyboard` says which reader and which device:

```json
"keyboard": { "protocol": "roland-bmc-stock", "device": "/dev/ttyGS0", "localOff": true }
```

The protocol names the firmware on the other side: `roland-bmc-stock` is the link as Roland's
stock BMC firmware speaks it, so other firmware on the BMCs would be another value (and the
panel's `roland-i2c-slave` names what Roland's stock panel firmware sends). The app passes the
device to the engine it starts (`--keyboard-device`, which the app also takes on its own command
line). As with the panel, the engine reads it with `--audio null` too: it is a device named on
purpose, not one found by listing. A build without `OSCAIRN_ROLAND_FANTOM0` leaves the reader out
and says so when a profile has a keyboard. Tested on frames built in the test and on a pty in
place of the device (`devices/roland-fantom0/rust/tests/reader.rs`, run by `devices-bmc-link-rust`: the Local Switch frames byte for byte, written once,
after the device is raw, nothing else written, and none to a device that cannot be made raw),
and its parser on the owner's captures; it has not run on the unit.

## Checking the panel map on a unit

On the FANTOM, with the panel holder running (`oscairn-fantom-start` starts it; the engine may
run too, both read the holder's stream), in the bundle:

```sh
./start-chroot.sh oscairn-panel-dump /usr/share/oscairn/panels/fantom-07.json
```

The dump never opens the device: without a holder it says so and ends.

Each message prints on a line: its four bytes, the kind, ID and value the map's layout reads,
and the control it maps to, or `-`. Ctrl-C (or `--seconds N`) ends it with a table of every kind
and ID seen, how often, and its lowest and highest value. Then:

1. **The layout first.** Press and release ENTER slowly, turn the VALUE dial one click each
   way, and move slider 1 end to end. The map is right if the lines read `switchOn` then
   `switchOff` with ID 62 and `enter`; `encoder` with ID 6, `data` and a small value, positive
   one way and negative the other; and `analog` with ID 9, `fader:1` and a value that rises
   steadily with the slider, the ID never changing as it moves. A kind of `unknown`, an ID that
   jumps while one control moves, or a value that wraps mid-travel refutes the layout: send
   back the raw bytes.
2. **Then each control,** one at a time, in the order of the map's `controls`: move it and
   check the line names it. A control that shows another's name refutes that ID: note the kind
   and ID the table gives it. Note each analog control's lowest and highest value (the table's
   `low` and `high`): they settle `analogMax`, or a `max` of its own for a control that differs.
   Give an encoder that turns the wrong way a negative `step`.
3. **What is not in the map** should show with `-`: a pedal in HOLD as analog 2. Each pad
   should name its `pad:N` and a plug going into CTRL1 `ctrl1Sense`. WRITE, MENU and TEMPO
   show nothing at all (seen on November 12).
4. **Check:** with the engine running (`oscairn-fantom-start`), hold a key and move slider 1 to
   the top, then down: the Synth part's level follows from the top on (it picks up there). With
   the app, run it with `--panel-map` pointing at the map (or a corrected copy).

Send back the dump's tables, and a corrected map if anything differed.

## The first run on the unit

November 12, 2026, late evening, with a bundle built from the commit that added
`oscairn-fantom-boot`. One BMC ran a modified diagnostic build of its CORE1 firmware from the
owner's research (mostly stock), so these measurements are not on pure stock firmware.

- **`./oscairn-fantom-start` worked the first time,** run soon after power-on with Roland's app
  running: Roland's app stopped, the panel holder held `/dev/i2c-slave-2` two seconds later, the
  governors went to `performance`, and the engine opened `hw:1,0` (6 channels, 48 kHz, 128
  frames), logged `Local Switch off sent` and `attached to the panel holder`, and answered
  `session.status`. The keys arrived on `FANTOM keys` as one note each (their kind-6 frames),
  Roland's own engine stayed silent, there was no underrun, and the load was about 0.3.
- **The panel reported:** about 1,600 bus interrupts while sliders and knobs moved, and
  `oscairn-panel-dump`, attached to the holder beside the engine, decoded a three-minute tour of
  the panel ([With Roland's app stopped](#with-rolands-app-stopped)). Slider 1 moved the whole way
  and played nothing ([The reader](#the-reader) says why and what changed).
- **Interrupts:** every interrupt on the system lands on core 0.
- **Real-time priorities are granted:** the engine's audio thread at `SCHED_FIFO` 80, its helpers
  and the workers' audio threads at 70.
- **The CPU's 1.5 ms idle state,** disabled, made no difference.
- **A voice ramp on the built-in synth,** at full speed and 128 frames, held notes against the
  block's budget, with no underrun:

  | Notes | Load |
  |---|---|
  | 8 | 0.28 |
  | 16 | 0.35 |
  | 32 | 0.53 |
  | 64 | 0.81 |

  The notes were sent at a very low velocity and the owner could not hear them, so that they
  sounded rests on the synth's block time, which rose from 0.45 to 1.8 ms.
- **`OSCAIRN_AUDIO_THREAD_CORES`** (the audio threads kept off core 0) made no difference the
  hand tests that night could show; it stays off ([Next session](#next-session)).
- **A USB MIDI keyboard on USB MEMORY** worked through raw MIDI: the kernel loaded
  `snd-usb-audio` by itself, the engine opened three inputs, and notes were heard. With that hub
  connected, one of the link's MIDI-input addresses sent frames the key reader logged as unknown:
  `04 a1 60 00 f0 f7 ...` (a short frame of kind 2 from 0xA1) and a 32-byte long frame from 0xA1.
  They are recorded as seen; what they are is not known.
- **The app on the screen:** [The screen](#what-oscairn-has).

The next evening (November 13), with a bundle built from the commit that made the app's window
full screen, and the app started by hand from the chroot (`/usr/bin/Oscairn --profile fantom-07
--play --plugins /usr/lib/clap`, the panel holder already running):

- **The window fills the screen** under Roland's Weston: the offset and border of the first run
  are gone.
- **The sliders play the part levels** with the app running; the slider on the screen follows
  with a little lag. (The engine alone had no control groups then: [The reader](#the-reader).)
- **Started by its bare name** through `PATH`, the app failed with `configure helper launch: No
  such file or directory`, and without `--plugins` it looked for its plugins at a path of the
  build machine; both came from one cause, fixed since ([the app's own file](#the-apps-own-file)).
  `Oscairn --help` printed `Unknown argument: --help` and then crashed; it now prints the
  usage and quits. Why an unknown argument crashed it, beyond `--help`, was not looked into.
- **Timing** (`oscairn-engine-timing`, 128 frames, the `performance` governor):

  | | Callback p50 | Callback max | Lateness max | Deadline misses | Underruns |
  |---|---|---|---|---|---|
  | The engine alone | | 1.4 ms | 0.36 ms | 0 | 0 |
  | With the app drawing, 40 s | about 1 ms | 6.3 ms | 3.75 ms | 2 | 0 |

  With the app drawing, the engine and two workers all stalled at the same instant, for about 3
  to 6 ms. The kernel alone (`cyclictest -m -p 80 -i 2667 -D 30`): at most 48 µs on core 0 and
  38 µs on core 1, 6 µs on average.
- **Memory,** with the threads' 1 MiB stacks: the engine alone 47 MB resident (142 MB before);
  as the app's engine, playing the Groovebox, 96 MB; the app 38 MB; each worker about 10 MB.
  Available: 517 MB with the engine alone, 440 MB with the app.
- **The engine restarted** with the holder kept running: the new engine attached, and the holder
  never let go of the device.

## Next session

From the bundle's folder, as root, soon after power-on with Roland's app running. The timing
tools are in the bundle: `oscairn-engine-timing` (installed with the engine) and `cyclictest`
(`BR2_PACKAGE_RT_TESTS`), both run inside the chroot. `oscairn-fantom-start` now starts the app
on the display; `--engine-only` the engine alone.

1. **The engine alone, then with its audio threads off core 0,** a minute each, holding a chord
   on the keys (every interrupt is on core 0):

   ```sh
   ./oscairn-fantom-start --engine-only
   ./start-chroot.sh oscairn-engine-timing /run/oscairn/engine.sock --seconds 60
   ./oscairn-fantom-stop
   OSCAIRN_AUDIO_THREAD_CORES=1-3 ./oscairn-fantom-start --engine-only
   ./start-chroot.sh oscairn-engine-timing /run/oscairn/engine.sock --seconds 60
   ./oscairn-fantom-stop
   ```

2. **The app drawing, then the same with its engine's audio threads off core 0,** touching and
   scrolling the screen while it measures; the app's engine listens in the bundle's
   `/tmp/oscairn-0` (the start script prints the socket):

   ```sh
   ./oscairn-fantom-start
   ./start-chroot.sh sh -c 'oscairn-engine-timing /tmp/oscairn-0/engine-*.sock --seconds 60'
   ./oscairn-fantom-stop
   OSCAIRN_AUDIO_THREAD_CORES=1-3 ./oscairn-fantom-start
   ./start-chroot.sh sh -c 'oscairn-engine-timing /tmp/oscairn-0/engine-*.sock --seconds 60'
   ./oscairn-fantom-stop
   ```

   The start script hands the variable to the app, which hands it to its engine and workers (it
   also takes it from `etc/default/oscairn-engine`, where `engine-args.py` writes the profile's
   `compute.audioThreadCores`, empty for the FANTOM-07). The profile does not set it until a
   difference is measured: to keep it, add `"audioThreadCores": [1, 2, 3]` to the profile's
   `compute` (or set `OSCAIRN_AUDIO_THREAD_CORES='1-3'` in `etc/default/oscairn-engine`).

   The start script hands `OSCAIRN_WORKER_BUDGET_US` and `OSCAIRN_WORKER_EXTRA_BLOCK` (plugin IDs
   separated by commas; [RFC 0045](rfcs/0045-audio-scheduling-on-small-devices.md)) on in the same
   way, for the app and for `--engine-only`: its own environment's value first, else the file's.
   For example `OSCAIRN_WORKER_BUDGET_US=2000 ./oscairn-fantom-start`.

   The first-party plugins read their own device settings from the environment when an instance
   is created (`OSCAIRN_SAMPLER_MAX_VOICES`, `OSCAIRN_ANALOG_FAST_OSC`,
   `OSCAIRN_FM_POLYPHONY` and so on), and the workers inherit the engine's environment, which
   `start-chroot.sh` empties. So the start script hands on every variable named
   `OSCAIRN_VA_*`, `OSCAIRN_SAMPLER_*`, `OSCAIRN_ANALOG_*`, `OSCAIRN_FM_*`, `OSCAIRN_ARPEGGIATOR_*`
   or `OSCAIRN_EFFECTS_*` in the same way: its own environment's value first, else the file's (an
   empty one counts as unset), for the app and for `--engine-only`; no other variable passes. A
   value with anything but letters, digits and `. , : / = @ % + _ -` (a space, a quote, `;`) is
   refused with a message and a nonzero exit, not quoted. For example
   `OSCAIRN_SAMPLER_MAX_VOICES=64 ./oscairn-fantom-start --dry-run` shows it on the engine's line.

   The Sampler reads five: `OSCAIRN_SAMPLER_MAX_VOICES` (1 to 64, default none, its fixed pool of
   64; it caps the instance, which all of a Performance's sampled parts share),
   `OSCAIRN_SAMPLER_MAX_VOICES_PER_SOUND` (1 to 64, default none; caps each sound),
   `OSCAIRN_SAMPLER_INTERPOLATION` (`hermite`, for comparisons only),
   `OSCAIRN_SAMPLER_DECODE_WHOLE` (`1`, for comparisons and tests, never on the device: it holds
   whole samples in RAM) and `OSCAIRN_SAMPLER_TRACE` (`1`: a line on stderr for each sound
   prepared). The FANTOM sets none of them; the host's voice budget sheds by measured
   load.

   The FANTOM's device defaults live in the profile now (`fantom-07.json`'s `compute`, issue 8),
   so a fresh bundle has them with no hand-set `etc/default`: `compute.workerExtraBlock` puts the
   Sampler alone in RFC 0045's extra block (`org.oscairn.sampler`; VA is left out: 24 rounds on
   the unit with it in showed no gain and added about 2.7 ms of latency on VA parts, issue 318),
   and `compute.workerSpin` 0 sleeps on workers at once.
   `engine-args.py` writes them to the bundle's `etc/default/oscairn-engine` from the profile.
   To switch the extra block off, start with `OSCAIRN_WORKER_EXTRA_BLOCK=none ./oscairn-fantom-start`
   (any value naming no plugin works; an empty one does not, since an empty value counts as
   unset and the file's is used). Seen on the unit (bundle 90c5d6b5, engine only, 2026-11-13):
   the engine's environment then held `OSCAIRN_WORKER_EXTRA_BLOCK=none`, and ST Final's
   arpeggiated Analog part, with no extra block, silenced 1,705 of 15,376 blocks in 41 s and
   was silent in the recorded take.

   Oscairn's engine and workers turn transparent huge pages off for themselves at their start
   (`prctl(PR_SET_THP_DISABLE)`; khugepaged's scan, every 10.24 s, stalled a worker's audio thread
   for 5 to 23 ms, [RFC 0045](rfcs/0045-audio-scheduling-on-small-devices.md); confirmation trial
   pending). `OSCAIRN_THP=keep ./oscairn-fantom-start` hands the variable on the same way and
   leaves them as the kernel has them, for comparing.

   While its audio device runs, the engine holds a request for no CPU wake-up latency
   (`/dev/cpu_dma_latency`, [RFC 0045](rfcs/0045-audio-scheduling-on-small-devices.md#cpu-wake-up-latency)):
   cores 1 to 3 otherwise enter `cpu-sleep` (listed exit latency 1500 us) about 40 times a second
   each while playing, and a worker woken for a block started 330 to 400 us after its hand-over.
   `OSCAIRN_CPU_LATENCY=keep ./oscairn-fantom-start` hands the variable on the same way and asks for
   nothing, for comparing.

   The profile sets `compute.workerSpin` to 0 (issue 8): the engine's thread sleeps on a worker
   at once rather than spin up to 200 us for its result ([RFC 0045](rfcs/0045-audio-scheduling-on-small-devices.md#spinning-before-sleeping)).
   `OSCAIRN_WORKER_SPIN_US=200 ./oscairn-fantom-start` turns the spin back on for comparing.

   No wait on a worker goes past the audio callback's deadline (its start plus the period less
   15 %); with the extra block a worker's block is taken at the next callback's start when it is
   done, else waited for after its wave's other workers, only to the deadline less what the plugins
   after it took in the last block.
   `OSCAIRN_WORKER_DEADLINE=1 ./oscairn-fantom-start` makes each worker wait to its wave's deadline
   instead of its allowance
   ([RFC 0045 step 6](rfcs/0045-audio-scheduling-on-small-devices.md#the-allowance-from-the-deadline-step-6-status)),
   off in the profile until measured.

   The profile places plugins by group (`compute.workers` `chain`,
   [RFC 0045](rfcs/0045-audio-scheduling-on-small-devices.md#placement-by-group-2026-11-15)): a
   part's instrument in a worker of its own, its inserts together in one, each bus and the master
   their own. The owner's decision (2026-11-17), on the unit's figures for a pedalled passage in
   Sick tines (blocks lost, late or silent): a worker per plugin 26 to 31, `chain` 0 to 1, a pool
   of 3 hosts unstable (0 to 21 from run to run). A crash now takes down
   one part's chain (its plugins come back with their state; the other parts keep sounding).
   `OSCAIRN_WORKERS=plugin ./oscairn-fantom-start` gives each plugin instance a worker of its own
   again, for comparing.

   Parts do not share an instance unless a Performance would not fit the memory otherwise (the
   owner's decision, 2026-11-17, [RFC 0045](rfcs/0045-audio-scheduling-on-small-devices.md#parts-apart-by-default-2026-11-17)):
   stacked pianos on one Sampler instance ran its worker at about 1,600 us a block and got 12
   voices each at 24 keys held (TSO Carol Bells); an instance each played every held key for about
   70 MB more and switched within about 0.12 s of shared. A Performance saved sharing is split as it
   opens. `OSCAIRN_SHARING=memory ./oscairn-fantom-start` shares as before, for comparing. Three
   plugin hosts, worker processes holding any plugins each, placed by measured cost
   ([RFC 0045](rfcs/0045-audio-scheduling-on-small-devices.md#plugin-hosts-and-resident-instances)),
   measured worse on the unit (2026-11-14, ST Final in the app, 41 s played and recorded): 3,608
   deadline misses against 512 to 1,335 with a worker per instance, Analog and a Sampler placed in
   one host whose audio thread took 86 % of a core. `OSCAIRN_PLUGIN_HOSTS=3 ./oscairn-fantom-start`
   still gives three hosts, for comparing; there a crash or hang takes down one host, which restarts
   with its instances, and the plugin it is put down to gets a worker of its own from then on;
   `OSCAIRN_OWN_HOST=org.oscairn.va` (IDs separated by commas) gives a plugin a worker of its
   own beside the hosts. `oscairn-engine-timing` still lists every
   instance; its `wake` in a host includes waiting for the host's instances before it in the block.

3. **The kernel beside them,** for comparison, with nothing of Oscairn running but the holder:

   ```sh
   ./start-chroot.sh cyclictest -m -q -p 80 -i 2667 -t 1 -a 0 -D 60
   ./start-chroot.sh cyclictest -m -q -p 80 -i 2667 -t 1 -a 1 -D 60
   ```

4. **The panel and the slider without the app:** `./oscairn-fantom-start --engine-only`, hold a
   key and move slider 1 to the top, then down: the Synth part's level follows from the top on.
   The engine's log should say `control groups from the profile fantom-07`. Press WRITE, MENU
   and TEMPO: nothing about them should be logged. Run
   `oscairn-panel-dump` beside the engine and stop it: the holder's log
   (`var/oscairn/log/oscairn-panel-holder.log`) should show one reader attaching and, as it
   stops, `a reader detached` at once, not at the next message. Push E1 to E6 in the dump: each
   should name `pushE1` to `pushE6`. Read the pads' printed labels, and press the pads in the
   app: pad 1 of the pad map is the bottom left.
5. **Before changing `go.sh`:** `systemctl show weston-term -p Type -p KillMode -p RemainAfterExit`
   ([Starting at power-on](#starting-at-power-on)).

Send back each command's output and the logs in `var/oscairn/log`.

## What needs the owner at the instrument

Each of these needs someone at the panel, Roland's app stopped, or both. Run on November 12, and
done: Oscairn's start ([The first run on the unit](#the-first-run-on-the-unit)), Local Switch
off from the engine, the app on the display, and a USB MIDI keyboard.

1. **The start word on a cold start.** Answered November 25: without it the panel stays dead
   after a power-on in which Roland's app never ran; the engine now sends it ([The cold start's
   audio](#the-cold-starts-audio)).
2. **The buttons not yet pressed:** E1 to E6 pushed, and the pedal jacks; each should show in
   the dump.
3. **Levels and outputs:** which channel pair feeds which jack (MAIN OUT is not measured; SUB
   OUT gets none by default), and the pairs' levels against each other, at low volume, one pair
   at a time (`--audio-outputs 0,1`, then `2,3`, then `4,5`); and whether `--device-channels 16`
   plays as 6 does.

Older, still open:

4. **DIN MIDI.** Send notes into MIDI IN from another instrument while watching
   `cat /proc/tty/driver/IMX-uart` (each UART's `rx:` count) and the `serial` lines. Expected:
   no UART count moves (DIN MIDI is the BMC side's) and the `usb` line's rate rises (the BMC
   tells Roland's app of them). A UART count that moves refutes the first; a `usb` line that
   stays at rest refutes the second.
5. **USB COMPUTER.** Plug a computer into USB COMPUTER, watch `dmesg -w` and the `32e50000`
   and `32e40000` lines on the unit, and list USB devices on the computer. Whatever the computer
   enumerates (its vendor, product and interfaces) is the BMC's if the unit's Linux saw nothing.
6. **DIN MIDI into Oscairn.** The key reader plays the keys (November 12); send notes into
   MIDI IN from another instrument while the engine runs: whichever `FANTOM MIDI 0x..` input
   plays names the DIN socket's address.
7. **Capture:** the link runs without Roland's app (November 12: playback ran to the end,
    [With Roland's app stopped](#with-rolands-app-stopped)); what comes back is not checked.
    `arecord -D hw:1,0 -c 6 -f S32_LE -r 48000 -d 2 /tmp/link.wav`, and look at the file for
    which of the six channels carry signal while someone plays a key, and with a source on
    MIC/LINE IN. Roland's app samples from its first two inputs, taken to be slots 0 and 1, so sound
    there fits; sound on another pair only says which pair that is; silence everywhere says
    only that the BMC feeds its sampling bus when told to. Remove the file afterward.
8. **A lamp** (the one step that sends the BMC side anything; skip it if in doubt). With
    Roland's app stopped:

    ```sh
    printf '\014\140\165\000\205\064\010\177\000\000\000\004' > /dev/ttyGS0
    ```

    is one frame as Roland's programs build it: a panel word to address 0x75 setting lamp 52
    (ENTER) to mode 1, level 127. ENTER lighting confirms the lamps' path and word; nothing
    happening leaves both open (the mode or level may be wrong, or the BMC may want more first).
9. **The touch screen's range:** `evtest /dev/input/event3` prints each axis's minimum and
    maximum before the first event (Ctrl-C after it); touch the four corners to see which way the
    axes run on the landscape screen. Neither the unit nor the bundle has `evtest`: bring a
    static aarch64 build.

## Building it into an image

`-DOSCAIRN_ROLAND_FANTOM0=ON` links the readers from `devices/roland-fantom0/` into the engine
(and the app's panel handling) and installs `oscairn-panel-holder`, `oscairn-panel-dump`,
`oscairn-key-held`, `oscairn-control-request`, `oscairn-tickgen-reset` and the map in `share/oscairn/panels/`; Buildroot
also puts `oscairn-fantom-start`, `oscairn-fantom-stop` and `oscairn-fantom-boot` in the
bundle's top folder. Buildroot passes it
when a defconfig sets `BR2_PACKAGE_OSCAIRN_ROLAND_FANTOM0`, as the chroot bundle's does.
