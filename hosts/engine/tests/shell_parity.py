#!/usr/bin/env python3
"""An engine answers for the host as the C++ one did (RFC 0049; its answers are in recorded/shell_parity.json): the command line's refusals, texts and exit
codes; on the null device with a real device profile, the status, the devices, the controllers, a device setting and its
refusal; the FANTOM's keyboard, lamps and panel, where the build reads them, on a pty and a stand-in panel holder; a
socket that cannot be served; and the end on SIGINT and SIGTERM.

    shell_parity.py ENGINE PROFILE.json [--record]

--record writes this build's answers instead (from oscairn-engine-cpp, while it is there): the refusals of a build with the
FANTOM's readers and one without are apart, and the keyboard and panel are each system's.
"""
import json
import os
import pty
import re
import signal
import socket as sockets
import subprocess
import sys
import tempfile
import time
import tty

engine, profile = sys.argv[1:3]
record = os.path.join(os.path.dirname(os.path.abspath(__file__)), "recorded", "shell_parity.json")
panel_map = os.path.join(os.path.dirname(os.path.abspath(__file__)), "../../../devices/roland-fantom0/panels/fantom-07.json")
# Measured as it runs: a number in both, not the same one.
MEASURED = {"cpuLoad", "cpu", "memory", "block", "blockMax", "late", "silent", "deadlineMisses", "lateBlocks", "silentBlocks", "audioUnderruns"}


def environment(home):
    unset = ("OSCAIRN_RELIABILITY", "OSCAIRN_LOG_DIR", "OSCAIRN_BMC_COLD")
    return {**{k: v for k, v in os.environ.items() if k not in unset}, "HOME": home,
            "OSCAIRN_DATA_HOME": os.path.join(home, "data"), "OSCAIRN_CONFIG_HOME": os.path.join(home, "config")}


def why(errors):
    """The last line, without the system's number for its reason, which the Rust texts add, or which call met it."""
    line = re.sub(r" \(os error \d+\)$", "", (errors.splitlines() or [""])[-1])
    line = re.sub(r"(cannot read the panel map .*?): No such file or directory$", r"\1", line)
    return line.replace("listen Unix socket: No such", "socket parent directory: No such")


def refusals(engine):
    """Every command line that ends before it plays: (arguments, exit code, output, why)."""
    ended = []
    with tempfile.TemporaryDirectory() as home:
        with open(os.path.join(home, "bad.json"), "w", encoding="utf-8") as out:
            out.write("{\"format\":")
        serve = ["--socket", os.path.join(home, "run", "engine.sock"), "--audio", "null"]
        for arguments in (
                ["--help"], ["--socket", "s", "--help"], [], ["--audio", "null"], ["--socket"], ["--loud"], ["--socket", "s", "--loud"], ["--socket", "s", "--panel-device"],
                [*serve, "--audio", "loud"], [*serve, "--audio-inputs", "x"], [*serve, "--audio-outputs", "none"],
                [*serve, "--audio-outputs", "1,1"], [*serve, "--audio-outputs", "0,300"], [*serve, "--device-channels", "0"],
                [*serve, "--device-channels", "2", "--audio-outputs", "5"], [*serve, "--sample-rate", "1"], [*serve, "--sample-rate", "nan"],
                [*serve, "--buffer-frames", "0"], [*serve, "--buffer-frames", "128x"], [*serve, "--keyboard-local", "maybe"],
                [*serve, "--input-key-map", "30"], [*serve, "--input-key-map", "30=play"], [*serve, "--input-keys", "keys"],
                [*serve, "--panel-device", "/dev/panel"], [*serve, "--panel-map", "map.json"],
                [*serve, "--panel-device", "/dev/panel", "--panel-map", os.path.join(home, "none.json")],
                [*serve, "--device-profile", "no-such-device"], [*serve, "--device-profile", os.path.join(home, "none.json")],
                [*serve, "--device-profile", os.path.join(home, "bad.json")], [*serve, "--controller", os.path.join(home, "none.json")],
                [*serve, "--controller", os.path.join(home, "bad.json")],
                serve,  # its parent folder is not there
        ):
            done = subprocess.run([engine, *arguments], env=environment(home), cwd=home, capture_output=True, text=True, timeout=60)
            ended.append([" ".join(arguments).replace(home, "~"), done.returncode, done.stdout.replace(home, "~"), why(done.stderr.replace(home, "~"))])
    return ended


class Engine:
    """One running on the null device until the block ends."""

    def __init__(self, engine, *arguments):
        self.home = tempfile.TemporaryDirectory()
        home = self.home.name
        self.path = os.path.join(home, "run", "engine.sock")
        os.mkdir(os.path.dirname(self.path), 0o700)
        self.log = open(os.path.join(home, "engine.log"), "w+", encoding="utf-8")
        self.process = subprocess.Popen([engine, "--socket", self.path, "--audio", "null", "--buffer-frames", "128", "--startup-performance", *arguments],
                                        env=environment(home), cwd=home, stdout=self.log, stderr=subprocess.STDOUT)

    def __enter__(self):
        try:
            assert until(lambda: os.path.exists(self.path) or self.process.poll() is not None) and os.path.exists(self.path), "the engine did not listen"
        except AssertionError:
            self.__exit__(AssertionError)
            raise
        return self

    def __exit__(self, failed, *_):
        if failed:
            self.log.seek(0)
            print(self.log.read())
        self.process.kill()
        self.process.wait(30)
        self.log.close()
        self.home.cleanup()

    def call(self, method, params=None):
        with sockets.socket(sockets.AF_UNIX, sockets.SOCK_STREAM) as client:
            client.settimeout(30)
            client.connect(self.path)
            client.sendall((json.dumps({"jsonrpc": "2.0", "id": 1, "method": method, "params": params or {}}) + "\n").encode())
            data = b""
            while b"\n" not in data:
                chunk = client.recv(65536)
                assert chunk, "the engine closed the connection"
                data += chunk
        reply = json.loads(data.split(b"\n", 1)[0])
        return reply.get("result", {"error": reply.get("error")})


def until(done, seconds=30):
    end = time.time() + seconds
    while time.time() < end:
        if done():
            return True
        time.sleep(0.02)
    return False


def answers(engine):
    """What a client is told of the host, and how the engine ends."""
    with Engine(engine, "--device-profile", profile) as e:
        assert until(lambda: e.call("session.status").get("audioReady") and len(e.call("session.status")["workers"]) == 2), "the null device plays, its plugins with it"
        # A worker's allowance is half its longest block until the running length has come twice: compared once it has.
        def paced(status):
            return all(abs(w["allowance"] - .5e6 * status["bufferSize"] / status["sampleRate"]) < 1 for w in status["workers"])
        assert until(lambda: paced(e.call("session.status"))), ("each worker's allowance follows the block length", e.call("session.status")["workers"])
        told = {method: e.call(method) for method in ("session.status", "audio.devices", "controllers.get", "controllers.inputs")}
        told["timing"] = sorted(e.call("engine.timing"))
        told["set"] = e.call("audio.set", {"bufferSize": 256})
        told["refused"] = [e.call("audio.set", {"sampleRate": 12345}), e.call("audio.set", {"output": "Nowhere"}), e.call("audio.set", {"input": "Microphone"})]
        told["lamps"] = e.call("panel.lamps", {"set": [{"control": "button:1", "on": True}]})
        told["ignored"] = [e.call("controllers.ignore", {"input": "Nothing", "ignored": True}), e.call("controllers.choose", {"input": "Nothing", "profiles": ["none"]})]
        # A second engine on the same socket is refused, and the first goes on.
        second = subprocess.run([engine, "--socket", e.path, "--audio", "null", "--startup-performance"], env=environment(e.home.name), capture_output=True, text=True, timeout=60)
        told["second"] = [second.returncode, why(second.stderr.replace(e.home.name, "~"))]
        told["on"] = "error" not in e.call("session.status")
        e.process.send_signal(signal.SIGTERM)
        told["SIGTERM"] = [e.process.wait(30), os.path.exists(e.path)]
    with Engine(engine) as e:
        e.process.send_signal(signal.SIGINT)
        told["SIGINT"] = [e.process.wait(30), os.path.exists(e.path)]
    return told


def frame(kind, source, to, payload):
    return bytes([kind << 1, source, to, 0, *payload, *[0] * (7 - len(payload)), len(payload)])


def key(on, note):
    return frame(6, 0x02, 0x60, [0x88 if on else 0x87, note, 0, 100])


def keyboard_and_panel(engine):
    """The keyboard on a pty and, on Linux, the panel through a holder of the test's own; none where the build reads no keyboard."""
    master, slave = pty.openpty()
    tty.setraw(slave)
    os.set_blocking(master, False)
    device = os.ttyname(slave)
    arguments = ["--device-profile", profile, "--keyboard-device", device, "--panel-device", "/dev/panel", "--panel-map", panel_map]
    holder = None
    if sys.platform == "linux":
        holder = sockets.socket(sockets.AF_UNIX, sockets.SOCK_STREAM)
        holder.bind("\0oscairn-panel")
        holder.listen(1)
        holder.settimeout(30)

    def written():
        data = b""
        try:
            while chunk := os.read(master, 4096):
                data += chunk
        except BlockingIOError:
            pass
        return data

    told = {}
    try:
        with Engine(engine, *arguments) as e:
            def held():
                return e.call("session.status")["heldNotes"]

            def synth():
                return next(p["level"] for p in e.call("graph.get")["parts"] if p["name"] == "Synth")

            told["inputs"] = [e.call("session.status")["midiInputs"], e.call("controllers.inputs")]

            def first():  # again until it is held: one before the reader has its device is not read
                os.write(master, key(True, 60))
                time.sleep(0.05)
                return held()

            assert until(first), "a key is held"
            os.write(master, key(True, 64))
            time.sleep(0.2)
            told["held"] = held()
            os.write(master, key(False, 60) + key(False, 64))
            assert until(lambda: not held()), "and let go"
            written()
            for lamps in ([{"control": "button:1", "on": True}], [{"control": "button:1", "on": True}], [{"control": "pad:1", "color": [10, 20, 30]}],
                          [{"lamp": 83, "level": 60}, {"control": "nothing", "on": True}]):
                asked = e.call("panel.lamps", {"set": lamps})
                time.sleep(0.05)
                told.setdefault("lamps", []).append([asked, written().hex()])
            if holder:
                panel, _ = holder.accept()
                before = synth()
                # Slider 1 from the bottom to the top, then down to the middle: it picks the Synth's level up where it is.
                for value in [*range(0, 128, 8), 127, *range(120, 63, -8)]:
                    panel.sendall(bytes([0x84, 9, (value >> 7) << 2, value & 0x7F]))
                    time.sleep(0.01)
                assert until(lambda: abs(synth() - 64 / 127) < 1e-6), ("the slider plays the Synth's level", synth())
                told["slider"] = [before, synth()]
                panel.close()
            e.process.send_signal(signal.SIGTERM)
            told["end"] = e.process.wait(30)
    finally:
        os.close(master)
        os.close(slave)
        if holder:
            holder.close()
    return told


def same(cpp, now, at=""):
    """Each place the two differ, the measured values compared by their kind only."""
    if isinstance(cpp, dict) and isinstance(now, dict):
        return [d for k in {**cpp, **now} for d in (same(cpp[k], now[k], f"{at}.{k}") if k in cpp and k in now else [f"{at}.{k}: only in {'the record' if k in cpp else 'this engine'}"])]
    if isinstance(cpp, list) and isinstance(now, list) and len(cpp) == len(now):
        return [d for i, pair in enumerate(zip(cpp, now)) for d in same(*pair, f"{at}[{i}]")]
    if at.rsplit(".", 1)[-1] in MEASURED:
        return [] if isinstance(cpp, (int, float)) and isinstance(now, (int, float)) else [f"{at}: {cpp!r} / {now!r}"]
    return [] if cpp == now else [f"{at}:\n  C++  {cpp!r}\n  this {now!r}"]


refused = subprocess.run([engine, "--socket", "/nowhere/engine.sock", "--audio", "null", "--keyboard-device", "/dev/none"], capture_output=True, text=True, timeout=60, env=environment("/nowhere"))
legs = {"refusals": refusals, "answers": answers}
if "this build reads no keyboard" not in refused.stderr:
    legs = {"refusals with the FANTOM's readers": refusals, "answers": answers, f"keyboard and panel on {sys.platform}": keyboard_and_panel}
with open(record, encoding="utf-8") as kept:
    recorded = json.load(kept)
told = {name: json.loads(json.dumps(leg(engine))) for name, leg in legs.items()}
if sys.argv[3:] == ["--record"]:
    with open(record, "w", encoding="utf-8") as out:
        json.dump({**recorded, **told}, out, indent=1, sort_keys=True)
        out.write("\n")
    sys.exit()
failures = []
for name, now in told.items():
    assert name in recorded, f"no record of the {name}"
    failures += [name + d for d in same(recorded[name], now)]
if failures:
    sys.exit("the engine differs from the C++ one's record:\n" + "\n".join(failures))
print("ok: the engine answers as the C++ one did:", ", ".join(legs))
