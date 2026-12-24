#!/usr/bin/env python3
"""Runs the session script's own reset key with a stand-in for oscairn-key-held: held at power-on for the whole time it
asks for a settings reset (RFC 0038); let go, unreadable or no key named, for nothing; an erase asked for stays."""
from pathlib import Path
import subprocess
import tempfile

script = (Path(__file__).resolve().parents[1] / "buildroot/board/common/session/usr/libexec/oscairn-session").read_text()
reset = script[script.index("reset_if_held() {"):script.index("keep_engine() {")]
assert script.index("\nreset_if_held\n") < script.index("\tkeep_engine\n"), "asked for before any engine starts"
for name, answers, key, before, after in (
        ("held", "000000", "68", None, "settings\n"),
        ("let go", "000001", "68", None, None),
        ("not down", "1", "68", None, None),
        ("unreadable", "2", "68", None, None),
        ("no key", "", "", None, None),
        ("an erase waits", "000000", "68", "everything", "everything"),
        ("a settings reset waits", "000000", "68", "settings", "settings\n")):
    with tempfile.TemporaryDirectory(prefix="oscairn-session-reset-") as temporary:
        root = Path(temporary)
        tool = root / "oscairn-key-held"
        tool.write_text(f'#!/bin/sh\n[ "$1" = "A Keyboard" ] && [ "$2" = 68 ] || exit 2\necho >> {root}/asked\n'
                        f'exit "$(echo {answers} | cut -c "$(grep -c "" {root}/asked)")"\n')
        tool.chmod(0o755)
        request = root / ".local/share/oscairn/factory-reset"
        if before:
            request.parent.mkdir(parents=True)
            request.write_text(before)
        body = f"set -e\nsay() {{ echo \"$*\"; }}; sleep() {{ echo slept; }}\n{reset}\nreset_if_held\necho on\n".replace("/usr/bin/oscairn", f"{root}/oscairn")
        done = subprocess.run(["/bin/sh", "-c", body], capture_output=True, text=True, timeout=20, check=True,
                              env={"PATH": "/usr/bin:/bin", "HOME": temporary, "OSCAIRN_RESET_KEY": key, "OSCAIRN_RESET_KEY_DEVICE": "A Keyboard"})
        assert (request.read_text() if request.exists() else None) == after, (name, done)
        asked = (root / "asked").read_text().count("\n") if answers else 0
        assert asked == len(answers) and done.stdout.endswith("on\n") and done.stderr == "", (name, done)
        assert ("asked for by the key" in done.stdout) == (len(answers) == 6 and answers[-1] == "0"), (name, done)
        assert done.stdout.count("slept") == max(asked - 1, 0), (name, "a second apart", done)
print("ok: the board's key held at power-on asks for a settings reset, and nothing less does")
