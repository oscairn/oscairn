#!/usr/bin/env python3
"""Runs the session script's own cgroup and compressed swap part on a stand-in system: the swap is made once, at half
the RAM, and only when everything but the apps is kept out of it; without it the cgroups are as before."""
from pathlib import Path
import subprocess
import tempfile

script = (Path(__file__).resolve().parents[1] / "buildroot/board/common/session/usr/libexec/oscairn-session").read_text()
part = script[script.index("cg=/sys/fs/cgroup\n"):script.index("# RFC 0035: the audio cores")]


def session(root, runs=1):
    """What the part said and ran (mkswap and swapon), run `runs` times."""
    for folder in ("proc", "bin", "sys/fs/cgroup"):
        (root / folder).mkdir(parents=True, exist_ok=True)
    (root / "proc/mounts").write_text(f"none {root}/sys/fs/cgroup cgroup2 rw 0 0\n")
    (root / "proc/meminfo").write_text("MemTotal:        2048000 kB\nMemFree:          100000 kB\n")
    (root / "proc/swaps").write_text("Filename Type Size Used Priority\n")
    for command, then in (("mkswap", ""), ("swapon", f'echo "$1 partition 1 0 -1" >> {root}/proc/swaps\n')):
        (root / "bin" / command).write_text(f'#!/bin/sh\necho "{command} $*" >> {root}/ran\n{then}')
        (root / "bin" / command).chmod(0o755)
    text = part.replace("/sys/", f"{root}/sys/").replace("/proc/", f"{root}/proc/").replace("^/dev/zram0 ", f"^{root}/dev/zram0 ").replace(" /dev/zram0", f" {root}/dev/zram0")
    for _ in range(runs):
        subprocess.run(["/bin/sh", "-c", f'say() {{ echo "$*" >> {root}/said; }}\n' + text], env={"PATH": f"{root}/bin:/usr/bin:/bin"}, timeout=20, check=True)
    ran = root / "ran"
    return (root / "said").read_text().splitlines(), ran.read_text().splitlines() if ran.exists() else []


with tempfile.TemporaryDirectory(prefix="oscairn-session-swap-") as temporary:
    # Started twice, as after S95oscairn restart.
    root = Path(temporary) / "zram"
    (root / "sys/block/zram0").mkdir(parents=True)
    said, ran = session(root, runs=2)
    assert said.count("compressed swap for apps: on") == 2, said
    assert ran == [f"mkswap {root}/dev/zram0", f"swapon {root}/dev/zram0"], ran
    assert (root / "sys/block/zram0/disksize").read_text().strip() == str(2048000 * 1024 // 2)
    cgroup = root / "sys/fs/cgroup"
    for group in ("oscairn-audio", "oscairn/shell", "oscairn-session"):
        assert (cgroup / group / "memory.swap.max").read_text().strip() == "0", group
    assert not (cgroup / "oscairn/memory.swap.max").exists(), "the apps may swap"
    assert (cgroup / "oscairn-session/cgroup.procs").read_text().strip().isdigit(), "the script and what it starts are kept out"

    # A kernel without zram, and one where a cgroup cannot be kept out of swap (here its file is a folder).
    for name in ("no-zram", "no-limit"):
        root = Path(temporary) / name
        if name == "no-limit":
            (root / "sys/block/zram0").mkdir(parents=True)
            (root / "sys/fs/cgroup/oscairn-audio/memory.swap.max").mkdir(parents=True)
        said, ran = session(root)
        assert said[-1] == "compressed swap for apps: none" and ran == [], (name, said, ran)
        assert said[0].startswith("memory cgroups: ") and (root / "sys/fs/cgroup/oscairn/memory.min").read_text() == "max\n", (name, said)
print("ok: compressed swap once, for the apps alone; none where the rest cannot be kept out of it")
