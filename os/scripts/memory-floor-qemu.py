#!/usr/bin/env python3
"""RFC 0025 step 11 on the QEMU image: hosts/engine/tests/memory_floor.py run in the guest, at 4 GiB, against the image's own
engine and kernel (its test plugin built with the image's compiler, its Python from this container, on a second disk). The
session is stopped first, so the test's engine, workers and apps have the machine; the test makes its cgroups itself
(boot-test.py checks the session's). Passes when the test does and the kernel's log names no out-of-memory kill.

    memory-floor-qemu.py IMAGES_DIR OUT

In the build container (os/build.sh's image, with the oscairn-os volume at /work and the checkout at /src), after os/build.sh.
"""
import glob
import os
import shutil
import subprocess
import sys
import tempfile

import qemu_guest

images, out = sys.argv[1:3]
os.makedirs(out, exist_ok=True)
source = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "..")
host = os.path.join(images, "..", "host")
work = tempfile.mkdtemp()

# The second disk: the test, its plugin, and Python with the two libraries of its own the image may lack.
disk = os.path.join(work, "disk")
os.makedirs(os.path.join(disk, "lib"))
subprocess.run([glob.glob(os.path.join(host, "bin", "*-buildroot-linux-gnu-g++"))[0], "-std=c++20", "-O2", "-shared", "-fPIC", "-DOSCAIRN_GROWING_SYNTH_MB=80", "-fvisibility=hidden",
                "-I", os.path.join(source, "core/clap-host/third_party/clap/include"), "-I", os.path.join(source, "core/clap-ext/include"),
                "-o", os.path.join(disk, "growing-synth.clap"), os.path.join(source, "core/control/tests/growing_synth.cpp")], check=True)
shutil.copy(os.path.join(source, "hosts/engine/tests/memory_floor.py"), disk)
python = f"python{sys.version_info.major}.{sys.version_info.minor}"
shutil.copy(os.path.realpath(sys.executable), os.path.join(disk, "python3"))
shutil.copytree(f"/usr/lib/{python}", os.path.join(disk, "lib", python), symlinks=True, ignore=shutil.ignore_patterns("__pycache__"))
for library in ("libexpat.so.1", "libz.so.1"):
    shutil.copy(os.path.realpath(glob.glob(f"/usr/lib/*/{library}")[0]), os.path.join(disk, "lib", library))
image = os.path.join(work, "disk.ext4")
subprocess.run([glob.glob(os.path.join(host, "*bin", "mke2fs"))[0], "-q", "-t", "ext4", "-d", disk, image, "8G"], check=True)

sock = os.path.join(work, "serial.sock")
qemu = subprocess.Popen([
    "qemu-system-aarch64", "-M", "virt", "-cpu", "cortex-a76", "-smp", "4", "-m", "4096",
    "-kernel", os.path.join(images, "Image"), "-append", qemu_guest.cmdline(images),
    # The machine numbers these devices from the last: the root is /dev/vda.
    "-drive", f"file={image},if=none,format=raw,id=hd1", "-device", "virtio-blk-device,drive=hd1",
    "-drive", f"file={os.path.join(images, 'rootfs.ext4')},if=none,format=raw,id=hd0,snapshot=on", "-device", "virtio-blk-device,drive=hd0",
    "-nic", "none", "-display", "none",
    "-chardev", f"socket,id=s0,path={sock},server=on,wait=off", "-serial", "chardev:s0",
])
try:
    guest = qemu_guest.Console(sock, open(os.path.join(out, "console.log"), "w"))
    guest.login()
    guest.wait_for("oscairn-session: engine running", 600)
    report = guest.run("""/etc/init.d/S95oscairn stop
mount /dev/vdb /mnt
free -m
mkdir -p /sys/fs/cgroup/floor-test /mnt/tmp
ulimit -l unlimited
OSCAIRN_CGROUP=/sys/fs/cgroup/floor-test TMPDIR=/mnt/tmp PYTHONHOME=/mnt LD_LIBRARY_PATH=/mnt/lib /mnt/python3 /mnt/memory_floor.py /usr/bin/oscairn-engine /mnt/growing-synth.clap 5 2>&1
echo "floor test exit $?"
echo "kills $(dmesg | grep -c -i 'out of memory\\|oom-kill')" """, 1800)
finally:
    qemu.kill()
    qemu.wait()
print(report)
lines = report.splitlines()
if "floor test exit 0" not in lines or "kills 0" not in lines:
    raise SystemExit("FAIL: the memory floor test at 4 GiB")
print("PASS")
