#!/usr/bin/env python3
"""Tests engine-args.py: a headless session gives the engine the options the app would (the same
lists common-profile checks for the app), and a profile without a screen is headless."""
import importlib.util
import json
from pathlib import Path
import subprocess
import sys

here = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("engine_args", here / "engine-args.py")
engine = importlib.util.module_from_spec(spec)
spec.loader.exec_module(engine)
profiles = here.parents[1] / "hosts/common/profiles"
load = lambda name: json.load(open(profiles / f"{name}.json"))

fantom = load("fantom-07")
assert engine.engine_args(fantom) == [
    "--buffer-frames", "128",
    "--output-device", "hw:1,0", "--audio-outputs", "0,1", "--input-device", "hw:1,0", "--audio-inputs", "0,1", "--device-channels", "6", "--sample-rate", "48000",
    "--panel-device", "/dev/i2c-slave-2", "--panel-map", "/usr/share/oscairn/panels/fantom-07.json", "--device-profile", "fantom-07",
    "--input-keys", "gpio-keys", "--input-key-map", "139=menu,152=tempo,157=write",
    "--keyboard-device", "/dev/ttyGS0", "--keyboard-local", "off"], engine.engine_args(fantom)
assert engine.settings(fantom)["OSCAIRN_HEADLESS"] == "0"
assert "OSCAIRN_UI" not in engine.settings(fantom), "the Rust UI is the only one: no choice is handed to the start script"
assert engine.settings(fantom)["OSCAIRN_UI_ROTATION"] == "90", "the panel turned a quarter"
assert engine.settings(load("kick"))["OSCAIRN_UI_ROTATION"] == "0"
assert engine.settings(fantom)["OSCAIRN_UI_GPU"] == "", "no GPU in the profile: the UI in software"
assert engine.settings({**fantom, "screens": [{**fantom["screens"][0], "gpu": True}]})["OSCAIRN_UI_GPU"] == "1"
assert engine.settings(fantom)["OSCAIRN_RELIABILITY"] == "instrument"
assert engine.settings(fantom)["OSCAIRN_PROFILE"] == "fantom-07"

placed = {**fantom, "compute": {**fantom["compute"], "audioThreadCores": [1, 2, 3]}}
assert engine.settings(placed)["OSCAIRN_AUDIO_THREAD_CORES"] == "1,2,3", "the audio threads' cores as a CPU list"
allowed = {**fantom, "compute": {**fantom["compute"], "workerAllowance": 2000}}
assert engine.settings(allowed)["OSCAIRN_WORKER_BUDGET_US"] == "2000", "the workers' allowance in microseconds"
assert engine.settings(fantom)["OSCAIRN_WORKER_BUDGET_US"] == "", "none named: derived from the block"
assert engine.settings(fantom)["OSCAIRN_WORKER_SPIN_US"] == "", "the FANTOM-07 sleeps on a worker at once (spin 0, issue 8)"
assert engine.settings(load("kick"))["OSCAIRN_WORKER_SPIN_US"] == "", "none named: none"
assert engine.settings(fantom)["OSCAIRN_WORKER_EXTRA_BLOCK"] == "org.oscairn.sampler", "the FANTOM-07's Sampler alone in RFC 0045's extra block (issue 8)"
assert engine.settings(load("kick"))["OSCAIRN_WORKER_EXTRA_BLOCK"] == "", "none named: none"
assert engine.settings(fantom)["OSCAIRN_PLUGIN_HOSTS"] == "", "the FANTOM-07: a worker per instance (three hosts measured worse on the unit)"
assert engine.settings(load("kick"))["OSCAIRN_PLUGIN_HOSTS"] == "" and engine.settings(load("kick"))["OSCAIRN_OWN_HOST"] == "", "none named: a worker per instance"
assert engine.settings(fantom)["OSCAIRN_WORKER_DEADLINE"] == "", "the allowance until the deadline is measured on the unit"
assert engine.settings({**fantom, "compute": {**fantom["compute"], "workerDeadline": True}})["OSCAIRN_WORKER_DEADLINE"] == "1"

kick = load("kick")
assert engine.settings(kick)["OSCAIRN_AUDIO_THREAD_CORES"] == "", "none named: anywhere"
assert engine.engine_args(kick) == ["--buffer-frames", "128"], "no device: the engine's default device, as before"

pedal = {**kick, "screens": []}
assert engine.settings(pedal)["OSCAIRN_HEADLESS"] == "1", "no screen: headless"
del pedal["screens"]
assert engine.settings(pedal)["OSCAIRN_HEADLESS"] == "1"

# Main first, the others in order; a name with spaces survives the shell.
mapped = {**kick, "audio": {"device": {"name": "My interface", "outputs": {"cue": [4, 5], "main": [7, 6]}, "inputs": {"main": [1, 0]}}}}
assert engine.engine_args(mapped) == ["--output-device", "My interface", "--audio-outputs", "7,6,4,5",
                                      "--input-device", "My interface", "--audio-inputs", "1,0"]
assert engine.engine_args({**kick, "audio": {"usbInput": "hw:3,0"}}) == ["--usb-audio", "hw:3,0"], "a computer's USB audio, without a device named"
assert engine.engine_args({**kick, "audio": {"usbOutput": "hw:3,0"}}) == ["--usb-audio-out", "hw:3,0"], "USB audio output to a computer (#435)"
assert engine.engine_args({**kick, "audio": {"usbInput": "hw:3,0", "usbOutput": "hw:3,0"}}) == ["--usb-audio", "hw:3,0", "--usb-audio-out", "hw:3,0"]
script = "\n".join(f"{k}={v}" for k, v in
                   (line.split("=", 1) for line in subprocess.run(
                       [sys.executable, str(here / "engine-args.py"), "/dev/stdin"], input=json.dumps(mapped),
                       capture_output=True, text=True, check=True).stdout.splitlines()))
out = subprocess.run(["/bin/sh", "-c", script + '\neval "set -- $OSCAIRN_ENGINE_ARGS"; printf "%s\\n" "$@"'],
                     capture_output=True, text=True, check=True).stdout.splitlines()
assert out == engine.engine_args(mapped), out
print("ok: the headless engine's options match the app's; no screen is headless")
assert engine.settings(fantom)["OSCAIRN_WORKERS"] == "chain" and engine.settings(fantom)["OSCAIRN_WORKER_AUDIO_CORES"] == "", "the FANTOM-07: chain placement (RFC 0045), one core list"
assert engine.settings(fantom)["OSCAIRN_MAX_STREAM_RINGS"] == "256", "the FANTOM-07 caps streaming rings at 256"
assert engine.settings(kick)["OSCAIRN_MAX_STREAM_RINGS"] == "256", "embedded Linux profiles cap streaming rings at 256"
assert engine.settings({**kick, "compute": {**kick["compute"], "maxStreamRings": 0}})["OSCAIRN_MAX_STREAM_RINGS"] == "", "0 is uncapped"
assert engine.settings({"compute": {}})["OSCAIRN_MAX_STREAM_RINGS"] == "", "omitted is uncapped"
split = {"compute": {"workers": "chain", "engineAudioCores": [3], "workerAudioCores": [0, 1, 2]}}
assert engine.settings(split)["OSCAIRN_WORKERS"] == "chain" and engine.settings(split)["OSCAIRN_ENGINE_AUDIO_CORES"] == "3" and engine.settings(split)["OSCAIRN_WORKER_AUDIO_CORES"] == "0,1,2", "workers and the two core lists"
