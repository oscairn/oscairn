#!/usr/bin/env python3
"""The image's session and the FANTOM bundle start the engine with the glibc settings its locked memory needs (RFC 0025,
"Locking"): the start lines are run with a stand-in engine, which writes down what it was given. Its workers inherit it."""
from pathlib import Path
import os
import subprocess
import tempfile

board = Path(__file__).resolve().parents[1] / "buildroot/board"
NEEDED = {"glibc.malloc.hugetlb=0", "glibc.pthread.stack_cache_size=0"}

with tempfile.TemporaryDirectory(prefix="oscairn-engine-malloc-") as temporary:
    root = Path(temporary)
    engine = root / "oscairn-engine"
    engine.write_text(f'#!/bin/sh\necho "$GLIBC_TUNABLES" > {root}/given\n')
    engine.chmod(0o755)
    session = (board / "common/session/usr/libexec/oscairn-session").read_text()
    line = next(l for l in session.splitlines() if "/usr/bin/oscairn-engine --socket" in l)
    bundle = (board / "fantom-bundle/overlay/usr/bin/oscairn-engine-run").read_text()
    for name, text in (("session", f"sink={root}/log\n{line}\nwait\n"), ("bundle", bundle)):
        (root / "given").unlink(missing_ok=True)
        text = text.replace("/usr/bin/oscairn-engine ", f"{engine} ").replace("/run/oscairn", f"{root}/run")
        environment = {k: v for k, v in os.environ.items() if k != "GLIBC_TUNABLES"}
        subprocess.run(["/bin/sh", "-c", text], env=environment, timeout=20, check=True)
        given = (root / "given").read_text().strip()
        assert set(given.split(":")) == NEEDED, (name, given)
print("ok: the engine starts with", ", ".join(sorted(NEEDED)))
