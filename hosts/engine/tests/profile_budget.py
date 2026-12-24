#!/usr/bin/env python3
"""An engine sets the session up from a real device profile, with a repository of its own added, as the C++ one did (its
answers are in recorded/profile_budget.json): the budget and memory classes, the repositories and the capture bounds.

    profile_budget.py ENGINE PROFILE.json [--record]
"""
import json
import os
import socket as sockets
import subprocess
import sys
import tempfile
import time

engine, profile_file = sys.argv[1:3]
record = os.path.join(os.path.dirname(os.path.abspath(__file__)), "recorded", "profile_budget.json")
with open(profile_file, encoding="utf-8") as source:
    profile = json.load(source)
profile["repositories"] = {"list": [{"address": "https://packages.example.org", "name": "Example", "key": "ab" * 32}], "hideOfficial": True}
profile["alwaysAvailable"] = ["oscairn.performance"]
profile["compute"].update(captureSeconds=15, captureBufferMax=60)
# hosts/common/rust/src/profile.rs: pass-through .6, instrument .75, desktop .9.
expected = {"pass-through": 0.6, "instrument": 0.75}.get(profile.get("reliability"), 0.9)


def rpc(path, method):
    with sockets.socket(sockets.AF_UNIX, sockets.SOCK_STREAM) as client:
        client.settimeout(30)
        client.connect(path)
        request = {"jsonrpc": "2.0", "id": 1, "method": method, "params": {}}
        client.sendall((json.dumps(request) + "\n").encode())
        data = b""
        while b"\n" not in data:
            chunk = client.recv(65536)
            assert chunk, "the engine closed the connection"
            data += chunk
    reply = json.loads(data.split(b"\n", 1)[0])
    assert "error" not in reply, (method, reply)
    return reply["result"]


def engine_setup(engine):
    with tempfile.TemporaryDirectory() as home:
        profile_file = os.path.join(home, "profile.json")
        with open(profile_file, "w", encoding="utf-8") as out:
            json.dump(profile, out)
        path = os.path.join(home, "run", "engine.sock")
        os.mkdir(os.path.dirname(path), 0o700)
        env = {**os.environ, "HOME": home, "OSCAIRN_DATA_HOME": os.path.join(home, "data"),
               "OSCAIRN_CONFIG_HOME": os.path.join(home, "config")}
        log = open(os.path.join(home, "engine.log"), "w+")
        process = subprocess.Popen(
            [engine, "--socket", path, "--audio", "null", "--buffer-frames", "128",
             "--startup-performance", "--device-profile", profile_file],
            env=env, stdout=log, stderr=subprocess.STDOUT)
        try:
            for _ in range(300):
                if os.path.exists(path) or process.poll() is not None:
                    break
                time.sleep(0.1)
            assert os.path.exists(path), "the engine did not listen"
            memory = rpc(path, "memory.state")
            del memory["systemAvailable"]  # read from the system as it is now
            return {"budget": rpc(path, "budget.estimate")["budget"], "memory": memory,
                    "repositories": rpc(path, "packages.repositories"), "capture": rpc(path, "record.get")["retro"]}
        except Exception:
            log.seek(0)
            print(log.read())
            raise
        finally:
            process.terminate()
            process.wait(30)
            log.close()


now = engine_setup(engine)
del now["memory"]["committed"]  # what the process holds as it is asked
if sys.argv[3:] == ["--record"]:
    with open(record, "w", encoding="utf-8") as out:
        json.dump(now, out, indent=1, sort_keys=True)
        out.write("\n")
    sys.exit()
with open(record, encoding="utf-8") as kept:
    cpp = json.load(kept)
assert cpp["budget"]["cpu"] == expected, (cpp, expected, profile_file)
assert cpp["memory"]["alwaysAvailable"], cpp
assert any(r["address"] == "https://packages.example.org" for r in cpp["repositories"]["repositories"]), cpp
# What is kept for the system is the recorded 400 MiB, or more where the process holds more; the plugins' share is the rest.
memory, was = now["memory"], cpp["memory"]
assert memory["reserved"] >= was["reserved"] and now["budget"]["memory"] == memory["share"] == memory["device"] - memory["reserved"] - memory["margin"], now
memory["reserved"], memory["share"], now["budget"]["memory"] = was["reserved"], was["share"], cpp["budget"]["memory"]
assert now == cpp, (cpp, now, profile_file)
print("ok: the engine sets the session up from the profile as the C++ one did:", json.dumps(now))
