#!/usr/bin/env python3
"""Boots an Oscairn QEMU image and checks that Oscairn starts: the engine, and the Rust UI on the display.

Runs QEMU's generic ARM64 machine with a Cortex-A76, a 1024 x 600 virtio display and the
kernel's dummy sound card. Passes when, within the time limit:
- the session reports that the Rust UI is running;
- the Rust UI has not exited, is the only UI process (no Oscairn app and no X server), and has
  drawn its first frame (oscairn-timing: shell first frame, in /var/log/oscairn-ui.log);
- the engine reports the audio device it opened;
- the session raised the locked-memory limit (RLIMIT_MEMLOCK) to unlimited, for the engine
  and its workers (RFC 0025);
- the screen shows a picture (Home, RFC 0030; it starts there, so nothing has to move);
- the UI runs in the device's compositor (docs/rust-ui.md) and hears the keyboard, and a second app can show a surface: another
  oscairn-ui, started in the guest as a client of the compositor, takes the screen below the UI's top bar,
  the Super key brings the UI back with the app a tile on Home, and when the app ends its tile goes and the
  UI is still there (screen-app.png, screen-back.png, screen-ended.png); a second compositor, the display
  taken, ends with status 69, which has the session run the UI straight on the display;
- where the image's profile asks for audio cores (IMAGES_DIR/kernel-args has nohz_full=, RFC 0035):
  the kernel was booted with them, the session made an isolated cpuset partition of them, the
  engine and its plugin workers and nothing else are in it, every one of their threads may run
  only there, the engine's audio thread is SCHED_FIFO 80, the Rust UI is kept off the audio
  cores, no interrupt that can move is on them, and session.status, read in the guest with
  control-request.c, reports audioUnderruns.
- the engine, each of its workers and the UI are in the memory cgroups the session made for them, with what those promise
  them, and nothing was killed for memory (RFC 0025 step 10);
- compressed swap is on and only an app's cgroup may use it: a process held to less than it has there is swapped and counted
  (memory.events' high), and nothing of the engine, its workers, the UI or the compositor is in swap.
Whether sound actually plays is what --record checks.
Writes the console log, the screenshots and audio-cores.txt (what was read in the guest) to the
output folder.

With --record SECONDS, the image gets a virtio sound card instead of the dummy one, and
QEMU writes everything it plays for that long to OUTPUT_DIR/oscairn.wav (44.1 kHz, 16-bit
stereo).

With --no-display, the machine has no display at all, and the session must run headless: it
says so once, starts no UI, and runs the engine alone. Passes when the session
reports the engine running within the time limit and, 30 s later, has never restarted it; the
engine opened its audio device and holds locked memory (VmLck); the locked-memory limit is
unlimited; no oscairn-ui, Oscairn or Xorg process runs; and the audio cores' checks above pass
(without the UI's, which is not there).

    boot-test.py IMAGES_DIR OUTPUT_DIR [--timeout SECONDS] [--record SECONDS] [--no-display]
"""
import argparse
import os
import re
import socket
import subprocess
import sys
import time

from PIL import Image, ImageChops

import qemu_guest


def monitor(sock_path, command):
    s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    s.connect(sock_path)
    s.settimeout(5)
    time.sleep(0.2)
    try:
        s.recv(4096)  # banner
    except socket.timeout:
        pass
    s.sendall((command + "\n").encode())
    time.sleep(1.0)
    s.close()


def screenshot(sock_path, out_dir, name):
    ppm = f"/tmp/{name}.ppm"
    if os.path.exists(ppm):
        os.remove(ppm)
    monitor(sock_path, f"screendump {ppm}")
    for _ in range(20):
        if os.path.exists(ppm) and os.path.getsize(ppm) > 0:
            break
        time.sleep(0.25)
    image = Image.open(ppm).convert("RGB")
    image.save(os.path.join(out_dir, f"{name}.png"))
    return image


def differs(a, b, box):
    """The share of a box's pixels that two screenshots show differently."""
    histogram = ImageChops.difference(a.crop(box), b.crop(box)).convert("L").histogram()
    return sum(histogram[9:]) / sum(histogram)


def second_app(guest, sock, out, home):
    """An app beside the UI: shown below the top bar, left by the Super key, ended. True when all hold."""
    width, height = home.size
    # Home's first row of tiles, and the second, where the app's own tile comes.
    bar, tiles, app_tile = (0, 0, width, height // 20), (0, height // 10, width, height * 29 // 100), (0, height * 30 // 100, width // 5, height // 2)

    def until(name, wanted):
        for _ in range(30):
            image = screenshot(sock, out, name)
            if wanted(differs(home, image, tiles), differs(home, image, app_tile)):
                return image
            time.sleep(1)
        return None

    # A keyboard's key reaches the UI before any app has run: Home's cursor shows, and stays in the pictures compared below.
    monitor(sock, "sendkey right")
    keyed = until("screen-key", lambda first, _: first > 0.003)
    home = keyed or home
    guest.run("(. /etc/default/oscairn-engine; . /etc/default/oscairn; WAYLAND_DISPLAY=wayland-0 XDG_RUNTIME_DIR=/run/oscairn SLINT_BACKEND=winit-software "
              "XKB_CONFIG_ROOT=/usr/share/X11/xkb exec oscairn-ui --profile \"$OSCAIRN_PROFILE\" --socket /run/oscairn/engine.sock) > /tmp/app.log 2>&1 &")
    app = until("screen-app", lambda first, _: first > 0.02)
    checks = {"a keyboard's key reaches the UI": keyed is not None, "a second app shows a surface": app is not None,
              "below the UI's top bar": app is not None and differs(home, app, bar) < 0.1}
    monitor(sock, "sendkey meta_l")
    checks["the Super key brings the UI back, the app a tile"] = until("screen-back", lambda first, second: first < 0.02 < second) is not None
    ended = guest.run("cat /tmp/app.log; kill $!; XDG_RUNTIME_DIR=/tmp oscairn-compositor -- true; echo second $?")
    checks["the app ended, its tile gone"] = until("screen-ended", lambda first, second: first < 0.02 and second < 0.02) is not None
    checks["a second compositor says it can show nothing"] = ["second", "69"] in [l.split() for l in ended.splitlines()]
    facts = guest.run("echo ui $(pidof oscairn-ui | wc -w); echo compositor $(pidof oscairn-compositor | wc -w)")
    lines = [l.split() for l in facts.splitlines()]
    checks["the UI and the compositor run on"] = ["ui", "1"] in lines and ["compositor", "1"] in lines
    for name, ok in checks.items():
        print(("ok: " if ok else "FAIL: ") + name)
    if not all(checks.values()):
        print(ended, facts, sep="\n")
    return all(checks.values())


def cpu_list(text):
    """'0-2,3' as {0, 1, 2, 3}."""
    cpus = set()
    if not re.fullmatch(r"[0-9,-]+", text.strip()):
        return cpus
    for part in filter(None, text.strip().split(",")):
        first, _, last = part.partition("-")
        cpus.update(range(int(first), int(last or first) + 1))
    return cpus


# Run in the guest: one line per fact, read by audio_cores().
AUDIO_CORES_SCRIPT = r"""
A=/sys/fs/cgroup/oscairn-audio
echo "cmdline $(cat /proc/cmdline)"
echo "partition $(cat $A/cpuset.cpus.partition) $(cat $A/cpuset.cpus.effective)"
for p in $(cat $A/cgroup.procs $A/engine/cgroup.procs $A/workers/*/cgroup.procs 2>/dev/null); do echo "member $p $(cat /proc/$p/comm)"; done
for p in $(pidof oscairn-engine oscairn-plugin-worker); do for t in /proc/$p/task/*; do echo "thread $(cat /proc/$p/comm) $(cat $t/comm | tr ' ' _) $(sed 's/.*) //' $t/stat | awk '{print $37, $38, $39}') $(awk '/^Cpus_allowed_list/ {print $2}' $t/status)"; done; done
for p in $(pidof oscairn-ui oscairn-compositor); do echo "other $(cat /proc/$p/comm) $(awk '/^Cpus_allowed_list/ {print $2}' /proc/$p/status)"; done
for i in /proc/irq/[0-9]*; do echo "irq ${i##*/} $(cat $i/effective_affinity_list 2>/dev/null) $(grep "^ *${i##*/}:" /proc/interrupts | tr -s ' ' | cut -d' ' -f7- | tr ' ' _)"; done
"""


# RFC 0025 step 10, as AUDIO_CORES_SCRIPT, read by memory_cgroups().
MEMORY_SCRIPT = r"""
C=/sys/fs/cgroup
for f in oscairn-audio oscairn-audio/engine oscairn; do echo "min $f $(cat $C/$f/memory.min)"; done
echo "low $(cat $C/oscairn/shell/memory.low)"
for p in $(pidof oscairn-engine oscairn-plugin-worker oscairn-ui); do echo "in $(cat /proc/$p/comm) $(cut -d: -f3 /proc/$p/cgroup) $(cat /proc/$p/oom_score_adj)"; done
[ -e /proc/pressure/memory ] && echo "pressure read"
grep -h '^oom_kill ' $C/oscairn-audio/memory.events $C/oscairn/memory.events
echo "zram $(grep -c '^/dev/zram0 ' /proc/swaps) $(cat /sys/block/zram0/comp_algorithm)"
for f in oscairn-audio oscairn/shell oscairn-session; do echo "noswap $f $(cat $C/$f/memory.swap.max)"; done
# A stand-in for an app: 32 MiB held, then allowed 8.
echo +memory > $C/oscairn/cgroup.subtree_control
mkdir $C/oscairn/boot-test
sh -c 'echo $$ > /sys/fs/cgroup/oscairn/boot-test/cgroup.procs; x=$(head -c 33554432 /dev/zero | tr "\\0" x); echo > /tmp/held; while :; do sleep 1; done' &
for i in $(seq 60); do [ -e /tmp/held ] && break; sleep 1; done
echo 8388608 > $C/oscairn/boot-test/memory.high
for i in $(seq 30); do [ "$(cat $C/oscairn/boot-test/memory.swap.current)" -gt 0 ] && break; sleep 1; done
echo "swapped $(cat $C/oscairn/boot-test/memory.swap.current)"
echo "past $(sed -n 's/^high //p' $C/oscairn/memory.events)"
for p in $(pidof oscairn-engine oscairn-plugin-worker oscairn-ui oscairn-compositor); do echo "vmswap $(cat /proc/$p/comm) $(awk '/^VmSwap/ {print $2}' /proc/$p/status)"; done
echo 1 > $C/oscairn/boot-test/cgroup.kill; rm /tmp/held; sleep 1; rmdir $C/oscairn/boot-test
"""


def memory_cgroups(guest, headless=False):
    """The session's memory cgroups in the guest; True when every check passes."""
    lines = [l.split() for l in (re.sub(r"^(# )+", "", l) for l in guest.run(MEMORY_SCRIPT, 240).splitlines()) if l.strip()]
    get = lambda kind: [l[1:] for l in lines if l[0] == kind]
    least = dict(m for m in get("min") if len(m) == 2)
    where = {}
    for name, group, score in get("in"):
        where.setdefault(name, []).append((group, score))
    engine, workers, ui = where.get("oscairn-engine", []), where.get("oscairn-plugin-", []), where.get("oscairn-ui", [])
    checks = {
        "the engine in its memory cgroup, last in the out-of-memory order": engine == [("/oscairn-audio/engine", "-999")],
        "each worker in a memory cgroup of its own": bool(workers) and all(g.startswith("/oscairn-audio/workers/") and s in ("300", "1000") for g, s in workers)
                                                     and len({g for g, _ in workers}) == len(workers),
        "the engine's memory promised, by its parent too": least.get("oscairn-audio") == "max" and int(least.get("oscairn-audio/engine", 0)) > 1 << 20,
        "the apps' subtree promised": least.get("oscairn") == "max",
        "memory pressure readable": ["read"] in get("pressure"),
        "nothing killed for memory": get("oom_kill") == [["0"], ["0"]],
        "compressed swap on, by lz4": any(l[0] == "1" and "[lz4]" in l for l in get("zram")),
        "no swap for the engine, its workers, the UI and the session": get("noswap") == [["oscairn-audio", "0"], ["oscairn/shell", "0"], ["oscairn-session", "0"]],
        "an app's memory goes there, and its growth is counted": any(int(l[0]) > 0 for l in get("swapped") if l) and any(int(l[0]) > 0 for l in get("past") if l),
        "nothing of the session's own in swap": len(get("vmswap")) >= (2 if headless else 4) and all(l[-1] == "0" for l in get("vmswap")),
    }
    if not headless:
        checks["the UI in the shell's memory cgroup, its share protected"] = [g for g, _ in ui] == ["/oscairn/shell"] and any(int(l[0]) > 1 << 20 for l in get("low") if l)
    for name, ok in checks.items():
        print(("ok: " if ok else "FAIL: ") + name)
    if not all(checks.values()):
        print("memory cgroups:", lines)
    return all(checks.values())


def audio_cores(guest, images, out, headless=False):
    """RFC 0035 step 3 in the guest; True when every check passes. Writes audio-cores.txt."""
    want = cpu_list(qemu_guest.cmdline(images).split("nohz_full=")[1].split()[0])
    facts = guest.run(AUDIO_CORES_SCRIPT, 120)
    guest.install_client(images)
    status = guest.session_status()
    with open(os.path.join(out, "audio-cores.txt"), "w") as f:
        f.write(facts + "\n" + status + "\n")
    # Output lines can follow the shell's "# " prompts; typed commands start with other words.
    lines = [l.split() for l in (re.sub(r"^(# )+", "", l) for l in facts.splitlines()) if l.strip()]
    get = lambda kind: [l[1:] for l in lines if l[0] == kind]
    checks = {}
    checks["kernel booted with nohz_full= and irqaffinity="] = any("nohz_full=" in " ".join(l) and "irqaffinity=" in " ".join(l) for l in get("cmdline"))
    partition = get("partition")
    checks["an isolated partition on the audio cores"] = bool(partition) and partition[0][0] == "isolated" and cpu_list(partition[0][1]) == want
    members = {m[1] for m in get("member")}
    checks["only the engine and its workers in it"] = "oscairn-engine" in members and members <= {"oscairn-engine", "oscairn-plugin-"}
    threads = get("thread")
    checks["every engine and worker thread only on the audio cores"] = bool(threads) and all(cpu_list(t[5]) == want and int(t[2]) in want for t in threads)
    checks["the engine's audio thread SCHED_FIFO 80"] = any(t[0] == "oscairn-engine" and t[3:5] == ["80", "1"] for t in threads)
    checks["workers' audio threads SCHED_FIFO 70"] = not any(t[0] == "oscairn-plugin-" for t in threads) or any(t[0] == "oscairn-plugin-" and t[3:5] == ["70", "1"] for t in threads)
    others = get("other")
    if not headless:
        checks["the Rust UI and the compositor off the audio cores"] = len(others) >= 2 and all(not cpu_list(o[1]) & want for o in others)
    # Per-core interrupts (the timer, and the like) cannot move; every other one must be off.
    on_audio = [i for i in get("irq") if len(i) > 1 and cpu_list(i[1]) & want and "arch_timer" not in i[-1]]
    checks["no movable interrupt on the audio cores"] = not on_audio
    checks["session.status reports audioUnderruns"] = '"audioUnderruns":' in status
    for name, ok in checks.items():
        print(("ok: " if ok else "FAIL: ") + name)
    if on_audio:
        print("interrupts on the audio cores:", on_audio)
    print("threads:", "; ".join(" ".join(t) for t in threads))
    print("session.status audioUnderruns:", status.split('"audioUnderruns":')[1].split(",")[0] if '"audioUnderruns":' in status else "missing")
    return all(checks.values())


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("images")
    parser.add_argument("out")
    parser.add_argument("--timeout", type=float, default=600)
    parser.add_argument("--record", type=float, default=0)
    parser.add_argument("--no-display", action="store_true")
    args = parser.parse_args()
    os.makedirs(args.out, exist_ok=True)
    console = os.path.join(args.out, "console.log")
    sock = "/tmp/oscairn-qemu-monitor.sock"
    serial = "/tmp/oscairn-qemu-serial.sock"
    for path in (console, sock, serial):
        if os.path.exists(path):
            os.remove(path)

    extra = ""
    audio = []
    if args.record > 0:
        wav = os.path.join(args.out, "oscairn.wav")
        if os.path.exists(wav):
            os.remove(wav)
        extra = "snd_dummy.enable=0"
        audio = ["-audiodev", f"wav,id=snd0,path={wav},out.frequency=44100,out.channels=2,out.format=s16",
                 "-device", "virtio-sound-pci,audiodev=snd0,romfile="]

    qemu = subprocess.Popen([
        "qemu-system-aarch64", "-M", "virt", "-cpu", "cortex-a76", "-smp", "4", "-m", "2048",
        "-kernel", os.path.join(args.images, "Image"),
        "-append", qemu_guest.cmdline(args.images, extra),
        "-drive", f"file={os.path.join(args.images, 'rootfs.ext4')},if=none,format=raw,id=hd0,snapshot=on",
        "-device", "virtio-blk-device,drive=hd0",
    ] + ([] if args.no_display else ["-device", "virtio-gpu-pci,xres=1024,yres=600,romfile="]) + [
        "-device", "virtio-keyboard-pci", "-device", "virtio-tablet-pci",
        "-nic", "none", "-display", "none",
        "-chardev", f"socket,id=s0,path={serial},server=on,wait=off", "-serial", "chardev:s0",
        "-monitor", f"unix:{sock},server,nowait",
    ] + audio)
    start = time.time()
    result = 1
    log = open(console, "w")
    try:
        guest = qemu_guest.Console(serial, log)
        running = False
        marker = "oscairn-session: engine running" if args.no_display else "oscairn-session: Rust UI running"
        while time.time() - start < args.timeout:
            if qemu.poll() is not None:
                print("FAIL: QEMU exited", qemu.returncode)
                break
            try:
                guest.wait_for(marker, 2)
                running = True
                break
            except TimeoutError:
                pass
        elapsed = time.time() - start
        if not running:
            print(f"FAIL: {marker!r} not seen within {elapsed:.0f} s")
        elif args.no_display:
            print(f"engine running headless {elapsed:.0f} s after power-on")
            time.sleep(30)  # long enough for a restart loop to show
            guest.login()
            facts = guest.run("cat /var/log/oscairn-engine.log; echo others $(pidof oscairn-ui Oscairn Xorg); echo engines $(pidof oscairn-engine | wc -w); "
                              "grep VmLck /proc/$(pidof oscairn-engine | cut -d' ' -f1)/status")
            text = guest.text
            lines = [l.split() for l in facts.splitlines()]
            locked = [l for l in lines if l and l[0] == "VmLck:"]
            checks = {
                "the session said once why it runs headless": text.count("oscairn-session: headless:") == 1,
                "the engine opened its audio device": "audio output" in facts,
                "the engine holds locked memory": bool(locked) and int(locked[0][1]) > 0,
                "the locked-memory limit is unlimited": "oscairn-session: locked memory: unlimited" in text,
                "the engine was never restarted": "engine exited" not in text and text.count("oscairn-session: engine running") == 1,
                "one engine runs": ["engines", "1"] in lines,
                "no UI started": ["others"] in lines and "Rust UI running" not in text,
            }
            for name, ok in checks.items():
                print(("ok: " if ok else "FAIL: ") + name)
            print("engine locked memory:", " ".join(locked[0][1:]) if locked else "unknown")
            cores = audio_cores(guest, args.images, args.out, headless=True) if "nohz_full=" in qemu_guest.cmdline(args.images) else True
            memory = memory_cgroups(guest, headless=True)
            result = 0 if all(checks.values()) and cores and memory else 1
            print("PASS" if result == 0 else "FAIL")
        else:
            print(f"Rust UI running {elapsed:.0f} s after power-on")
            time.sleep(5)
            a = screenshot(sock, args.out, "screen-1")
            guest.login()
            # The Rust UI came up: its process runs, alone (no Oscairn app, no X server), and its log
            # says the display showed its first frame.
            facts = guest.run("echo ui $(pidof oscairn-ui | wc -w); echo compositor $(pidof oscairn-compositor | wc -w); echo others $(pidof Oscairn Xorg); grep -c 'oscairn-timing: shell first frame' /var/log/oscairn-ui.log")
            text = guest.text
            flines = [l.split() for l in facts.splitlines()]
            ui = ["ui", "1"] in flines and ["compositor", "1"] in flines and ["others"] in flines and any(len(l) == 1 and l[0].isdigit() and int(l[0]) > 0 for l in flines)
            lit = a.convert("L").getextrema()[1] > 64
            audio = "audio output" in text
            exited = "Rust UI exited" in text
            memlock = "oscairn-session: locked memory: unlimited" in text
            print(f"screen {a.size[0]}x{a.size[1]}, has content: {lit}, audio device opened: {audio}, Rust UI exited: {exited}, locked memory unlimited: {memlock}, Rust UI alone and drawn: {ui}")
            cores = audio_cores(guest, args.images, args.out) if "nohz_full=" in qemu_guest.cmdline(args.images) else True
            memory = memory_cgroups(guest)
            app = second_app(guest, sock, args.out, a)
            result = 0 if lit and audio and memlock and ui and not exited and cores and memory and app else 1
            print("PASS" if result == 0 else "FAIL")
            if args.record > 0:
                time.sleep(args.record)
                monitor(sock, "quit")  # a clean exit, so the WAV header is complete
                qemu.wait(timeout=30)
                print("recorded", os.path.join(args.out, "oscairn.wav"))
    finally:
        if qemu.poll() is None:
            qemu.kill()
        qemu.wait()
        log.close()
        print("console log:", console)
        lines = open(console, errors="replace").read().splitlines() if os.path.exists(console) else []
        print("\n".join(lines[-25:]))
    return result


if __name__ == "__main__":
    sys.exit(main())
