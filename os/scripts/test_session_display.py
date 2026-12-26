#!/usr/bin/env python3
"""Runs the session script's own display loop with stand-ins: the UI starts in the compositor, again in it
after an ordinary end, and straight on the display after the compositor says it could show nothing (69); on the GPU
first where the profile has one, and in software after that failed."""
from pathlib import Path
import subprocess
import tempfile

script = (Path(__file__).resolve().parents[1] / "buildroot/board/common/session/usr/libexec/oscairn-session").read_text()
# With no log reader (the script's test of it is before these), the functions name the plain log file.
loop = script[script.index("sink() {"):script.index("keep_engine() {")] + script[script.index("export XKB_CONFIG_ROOT="):]


def run(gpu, ends):
    """What the session starts, in order, and its console: `ends` are the statuses the UI's starts on the GPU end with;
    a start past them stops the session, as the second one straight on the display in software does."""
    with tempfile.TemporaryDirectory(prefix="oscairn-session-test-") as temporary:
        root = Path(temporary)
        # The compositor ends as an ordinary crash (1), then as unable to show anything (69).
        (root / "oscairn-compositor").write_text(f"""#!/bin/sh
echo "compositor $XDG_RUNTIME_DIR $*" >> {root}/ran
[ "$(grep -c ^compositor {root}/ran)" = 1 ] && exit 1
exit 69
""")
        (root / "oscairn-ui").write_text(f"""#!/bin/sh
echo "direct $SLINT_BACKEND $SLINT_KMS_ROTATION $*" >> {root}/ran
n=$(grep -c "^direct $SLINT_BACKEND " {root}/ran)
if [ "$SLINT_BACKEND" = linuxkms-femtovg ]; then
	set -- {" ".join(map(str, ends))}
	[ "$n" -gt $# ] && {{ kill $PPID; exit; }}
	shift $((n - 1)); exit $1
fi
[ "$n" = 1 ] || kill $PPID
""")
        for stand_in in ("oscairn-compositor", "oscairn-ui"):
            (root / stand_in).chmod(0o755)
        text = loop.replace("/usr/bin/", f"{root}/").replace("/var/log/", f"{root}/").replace("> /dev/console", f">> {root}/console")
        subprocess.run(["/bin/sh", "-c", f'say() {{ echo "$*" >> {root}/console; }}; sleep() {{ :; }}\n' + text],
                       env={"PATH": "/usr/bin:/bin", "OSCAIRN_PROFILE": "test", "OSCAIRN_UI_ROTATION": "90", "OSCAIRN_UI_GPU": gpu}, timeout=20)
        return (root / "ran").read_text().replace(f"{root}/", "").splitlines(), (root / "console").read_text()


ui = "--profile test --socket /run/oscairn/engine.sock"
composed = f"compositor /run/oscairn --rotation 90 -- oscairn-ui {ui}"
direct = f"direct linuxkms-software 90 {ui}"
on_gpu = f"direct linuxkms-femtovg 90 {ui}"
ran, console = run("", [])
assert ran == [composed, composed, direct, direct], ran
assert console.count("the compositor could show nothing") == 1 and "GPU" not in console
print("ok: the UI in the compositor, and straight on the display once the compositor can show nothing")
# On the GPU (#911): again after a clean end; after any other (an error, no first frame, a driver's crash) in software for good.
ran, console = run("1", [0])
assert ran == [on_gpu, on_gpu] and "GPU" not in console, ran
for status in (1, 4, 139):
    ran, console = run("1", [0, status])
    assert ran == [on_gpu, on_gpu, composed, composed, direct, direct], (status, ran)
    assert console.count("did not stay up on the GPU") == 1, console
print("ok: the UI on the GPU where the profile has one, and in software once it does not stay up there")
