#!/usr/bin/env python3
"""Both engine control layers apply the same real device profile's CPU budget.

    profile_budget.py CPP_ENGINE RUST_ENGINE PROFILE.json
"""
import json
import os
import socket as sockets
import subprocess
import sys
import tempfile
import time

cpp_engine, rust_engine, profile_file = sys.argv[1:4]
with open(profile_file, encoding="utf-8") as source:
    profile = json.load(source)
# hosts/common/Profile.h:165: pass-through .6, instrument .75, desktop .9.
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


def engine_budget(engine):
    with tempfile.TemporaryDirectory() as home:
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
            return rpc(path, "budget.estimate")["budget"]["cpu"]
        except Exception:
            log.seek(0)
            print(log.read())
            raise
        finally:
            process.terminate()
            process.wait(30)
            log.close()


cpp = engine_budget(cpp_engine)
rust = engine_budget(rust_engine)
assert cpp == expected, (cpp, expected, profile_file)
assert rust == cpp, (cpp, rust, profile_file)
print("ok: C++ and Rust engines report the profile's CPU budget", cpp)
