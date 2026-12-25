#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-or-later
"""Makes the FANTOM-07's USB installer from a signed system update (docs/devices/roland-fantom-0/usb-install.md).

The update's signature is checked here, by a key you name, and the SHA-256 of the system in it is written into the
installer, which compares it on the keyboard before it writes anything.

The keyboard's update mode only runs an installer encrypted with a passphrase of Roland's. It is not in this repository
and must not be: --passphrase-file names a file of yours that holds it. Without one the output holds the installer as
plain text (install.sh), to read and to test; a keyboard does not run that."""
import argparse
import hashlib
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import zipfile

HERE = Path(__file__).resolve().parent
DEVICE = "fantom-07"
# SHA-256 of Roland's app (mi078) in each System Program accepted, and of the start script, the same in both.
APP_108 = "90515931ab039e926fea9cd1b237e341d4097002dcb119674eed7df00f3d9bb7"
APP_150 = "42f2cba0034447e69d944a068f3ed7e79de996632115b92c5ed65d32f2ae1c7f"
GO_SH = "e51155f468927d69792cd9612d8bc676f8b2ee41901d769112c134c83b126964"
PROGRAMS = ("oscairn-fantom-boot", "oscairn-fantom-start", "oscairn-fantom-stop", "start-chroot.sh")
CONTENT = "root/.local/share/oscairn"
KEEP_FREE_KB = 256 << 10  # as oscairn-update leaves free
FAT32_FILE = (4 << 30) - 1


def verified(sign, update, key):
    """The release, and the system's SHA-256 and size, of an update signed by `key` for this device."""
    run = subprocess.run([sign, "verify-update", update, DEVICE, key], capture_output=True, text=True)
    if run.returncode:
        sys.exit(f"{update}: {run.stderr.strip() or 'does not verify'}")
    head, *files = [line.split() for line in run.stdout.splitlines()]
    if len(files) != 1 or files[0][:2] != ["file", "system"]:
        sys.exit(f"{update}: this device's update is one file, `system`")
    release, sha256, size = head[1], files[0][2], int(files[0][3])
    if not re.fullmatch(r"[0-9A-Za-z][0-9A-Za-z.+-]*", release) or not re.fullmatch(r"[0-9a-f]{64}", sha256):
        sys.exit(f"{update}: its release or SHA-256 is not one")
    return release, sha256, size


def extract(update, sha256, size, out):
    digest = hashlib.sha256()
    with zipfile.ZipFile(update) as z, z.open(f"blobs/{sha256[:2]}/{sha256}") as src, out.open("wb") as dst:
        while block := src.read(1 << 20):
            digest.update(block)
            dst.write(block)
    if digest.hexdigest() != sha256 or out.stat().st_size != size:
        sys.exit(f"{update}: the system read from it is not the one verified")


def unpacked_kb(system):
    """What the system needs on the drive, in KB; refuses one that is not a system or would touch the user's content."""
    kb, programs = 0, set()
    with tarfile.open(system, "r:gz") as tar:
        for m in tar:
            name = m.name.removeprefix("./")
            if name.startswith("/") or ".." in name.split("/"):
                sys.exit(f"the system holds a file outside its folder: {m.name}")
            if name.startswith(CONTENT + "/") or (name == CONTENT and not m.isdir()):
                sys.exit(f"the system holds files where the user's content goes: {m.name}")
            if m.isfile() and m.mode & 0o100:
                programs.add(name)
                if name == "start-chroot.sh" and b"data-folder" not in tar.extractfile(m).read():
                    sys.exit("the system is too old: it would not find the user's content outside itself")
            kb += 4 + (m.size + 4095) // 4096 * 4
    if missing := [p for p in PROGRAMS if p not in programs]:
        sys.exit(f"it is not a system for the FANTOM-07: no {missing[0]}")
    return kb


def fill(name, values):
    text = (HERE / name).read_text()
    for key, value in values.items():
        text = text.replace(f"@{key}@", str(value))
    if left := re.search(r"@[A-Z][A-Z0-9_]*@", text):
        sys.exit(f"{name}: {left[0]} has no value")
    return text


def encrypt(script, passphrase_file, out):
    passphrase = passphrase_file.read_bytes().rstrip(b"\r\n")
    if not passphrase or b"\n" in passphrase:
        sys.exit(f"{passphrase_file}: one line, the passphrase, was expected")
    with tempfile.TemporaryDirectory(prefix="oscairn-gpg-") as home:
        plain = Path(home) / "install.sh"
        plain.write_text(script)
        # The keyboard has GnuPG 1.4.7: its formats, not today's.
        subprocess.run(["gpg", "--homedir", home, "--batch", "--quiet", "--pinentry-mode", "loopback", "--passphrase-fd", "0",
                        "--rfc4880", "--force-mdc", "--symmetric", "--cipher-algo", "AES256", "--compress-algo", "ZIP",
                        "--s2k-digest-algo", "SHA1", "--output", out, plain], input=passphrase + b"\n", check=True)


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--oscairn-sign", type=Path, required=True, help="the oscairn-sign program")
    p.add_argument("--update", type=Path, required=True, help="the signed update, oscairn-fantom-07.oupdate")
    p.add_argument("--key", required=True, help="the public key that must have signed it")
    p.add_argument("--passphrase-file", type=Path, help="a file with the update mode's passphrase")
    p.add_argument("--out", type=Path, required=True, help="a new folder for the drive's files; the zip is made beside it")
    a = p.parse_args()

    release, sha256, size = verified(a.oscairn_sign, a.update, a.key)
    if size > FAT32_FILE:
        sys.exit("the system is too large for a FAT32 drive")
    a.out.mkdir(parents=True)
    try:
        system = a.out / "oscairn-system.tar.gz"
        extract(a.update, sha256, size, system)
        script = fill("install.sh.in", {"RELEASE": release, "SYSTEM": sha256, "NEEDED_KB": unpacked_kb(system) + KEEP_FREE_KB,
                                        "APP_108": APP_108, "APP_150": APP_150, "GO_SH": GO_SH})
        subprocess.run(["sh", "-n"], input=script, text=True, check=True)
        if a.passphrase_file:
            encrypt(script, a.passphrase_file, a.out / "update_fntm0")
        else:
            (a.out / "install.sh").write_text(script)
        (a.out / "README.txt").write_text(fill("README.txt", {"RELEASE": release}))
        sums = [f"{hashlib.sha256(f.read_bytes()).hexdigest()}  {f.name}\n" for f in sorted(a.out.iterdir())]
        (a.out / "SHA256SUMS").write_text("".join(sums))
    except BaseException:
        shutil.rmtree(a.out)
        raise
    if not a.passphrase_file:
        print(f"{a.out}: NOT an installer a keyboard runs (no --passphrase-file); install.sh is there to read and test")
        return
    made = a.out.with_name(a.out.name + ".zip")
    with zipfile.ZipFile(made, "w") as z:  # stored: the system is compressed already
        for f in sorted(a.out.iterdir()):
            z.write(f, f.name)
    print(made)


if __name__ == "__main__":
    main()
