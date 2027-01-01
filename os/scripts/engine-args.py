#!/usr/bin/env python3
"""Prints, as shell assignments, what the session needs to run the engine without the app
(headless), from a device profile (RFC 0024):

    OSCAIRN_HEADLESS     1 when the profile has no screen: the session never starts X or the app
    OSCAIRN_RELIABILITY  the profile's reliability level, which the engine reads (RFC 0025)
    OSCAIRN_PROFILE      the profile's id, which a script starting the app passes it (--profile)
    OSCAIRN_ENGINE_ARGS  oscairn-engine's audio options, as the app passes them to the engine it
                         starts: the block, the audio device and its channel map (audio.device),
                         the panel, the input keys and the keyboard; with a panel, the profile's
                         id, whose control groups the panel plays by (the app sends them when it
                         runs). Quoted for the shell: the session evaluates it.
    OSCAIRN_AUDIO_THREAD_CORES  compute.audioThreadCores as a CPU list ("1,2,3"), the cores the
                         engine's and workers' audio threads may run on; empty: anywhere
    OSCAIRN_WORKER_BUDGET_US  compute.workerAllowance, each plugin worker's allowance per block in
                         microseconds; empty: derived from the block (half its period)
    OSCAIRN_WORKER_DEADLINE  compute.workerDeadline as 1, each worker waiting to its wave's deadline
                         in place of its allowance; empty: the allowance
    OSCAIRN_WORKER_SPIN_US  compute.workerSpin, how long an audio thread waiting on a worker spins
                         before it sleeps, in microseconds; empty: none
    OSCAIRN_PLUGIN_HOSTS  compute.pluginHosts, the plugin hosts the plugins in workers share;
                         empty: a worker per plugin instance
    OSCAIRN_OWN_HOST     compute.ownHost as plugin IDs (or publishers, "com.example.*") separated by
                         commas, given workers of their own
    OSCAIRN_WORKERS      compute.workers: plugin, chain or pool (RFC 0045's plugin groups); empty: as
                         compute.pluginHosts says
    OSCAIRN_WORKER_EXTRA_BLOCK  compute.workerExtraBlock, plugin IDs given RFC 0045's extra block
                         (their real-time instances render each block a block late); empty: none
    OSCAIRN_ENGINE_AUDIO_CORES  compute.engineAudioCores as a CPU list, the cores the engine's audio
                         thread and helpers keep to in place of audioThreadCores; empty: those
    OSCAIRN_WORKER_AUDIO_CORES  compute.workerAudioCores likewise for workers' audio threads; with
                         chain or pool, each worker process one of them, round-robin
    OSCAIRN_MAX_STREAM_RINGS  compute.maxStreamRings, cap on streaming ring buffers per plugin
                         worker (and in-process plugins); empty or 0: uncapped
    OSCAIRN_UI_ROTATION  the first screen's rotation in degrees (0 absent), for the Rust UI and its touch
    OSCAIRN_UI_GPU       1 when the first screen's gpu is true: the Rust UI on the GPU; empty: in software

    engine-args.py PROFILE.json
"""
import json
import shlex
import sys


def engine_args(profile, panels="/usr/share/oscairn/panels"):
    """oscairn-engine's options for a profile, as Main.cpp and Profile::configureAudio give them."""
    sound = profile.get("audio") or {}
    args = []
    if sound.get("block"):
        args += ["--buffer-frames", str(sound["block"])]
    if sound.get("usbInput"):
        args += ["--usb-audio", sound["usbInput"]]
    if sound.get("usbOutput"):
        args += ["--usb-audio-out", sound["usbOutput"]]
    device = sound.get("device")
    if device:
        def channels(logical):  # main first, then the others in the profile's order
            names = ["main"] + [n for n in logical if n != "main"]
            return ",".join(str(c) for n in names for c in logical[n])
        args += ["--output-device", device["name"]]
        if device.get("outputs"):
            args += ["--audio-outputs", channels(device["outputs"])]
        if device.get("inputs"):
            args += ["--input-device", device["name"], "--audio-inputs", channels(device["inputs"])]
        if device.get("channels"):
            args += ["--device-channels", str(device["channels"])]
        if device.get("rate"):
            args += ["--sample-rate", str(device["rate"])]
    panel = profile.get("panel")
    if panel:
        path = panel["map"] if panel["map"].startswith("/") else f"{panels}/{panel['map']}"
        args += ["--panel-device", panel["device"], "--panel-map", path]
        # The panel's controls play by the device's control groups, which the app sends; without
        # it the engine takes them from the profile, built in under its id.
        args += ["--device-profile", profile["id"]]
    keys = profile.get("inputKeys")
    if keys:
        codes = sorted((code, function) for function, code in keys["keys"].items())
        args += ["--input-keys", keys["name"], "--input-key-map", ",".join(f"{c}={f}" for c, f in codes)]
    keyboard = profile.get("keyboard")
    if keyboard:
        args += ["--keyboard-device", keyboard["device"]]
        if keyboard.get("localOff"):
            args += ["--keyboard-local", "off"]
    return args


def settings(profile):
    return {
        "OSCAIRN_HEADLESS": "0" if profile.get("screens") else "1",
        "OSCAIRN_RELIABILITY": profile.get("reliability", "desktop"),
        "OSCAIRN_PROFILE": profile.get("id", ""),
        "OSCAIRN_ENGINE_ARGS": " ".join(shlex.quote(a) for a in engine_args(profile)),
        "OSCAIRN_AUDIO_THREAD_CORES": ",".join(str(c) for c in (profile.get("compute") or {}).get("audioThreadCores", [])),
        "OSCAIRN_WORKER_BUDGET_US": str((profile.get("compute") or {}).get("workerAllowance") or ""),
        "OSCAIRN_WORKER_DEADLINE": "1" if (profile.get("compute") or {}).get("workerDeadline") else "",
        "OSCAIRN_WORKER_SPIN_US": str((profile.get("compute") or {}).get("workerSpin") or ""),
        "OSCAIRN_PLUGIN_HOSTS": str((profile.get("compute") or {}).get("pluginHosts") or ""),
        "OSCAIRN_OWN_HOST": ",".join((profile.get("compute") or {}).get("ownHost", [])),
        "OSCAIRN_WORKERS": (profile.get("compute") or {}).get("workers", ""),
        "OSCAIRN_WORKER_EXTRA_BLOCK": (profile.get("compute") or {}).get("workerExtraBlock", ""),
        "OSCAIRN_ENGINE_AUDIO_CORES": ",".join(str(c) for c in (profile.get("compute") or {}).get("engineAudioCores", [])),
        "OSCAIRN_WORKER_AUDIO_CORES": ",".join(str(c) for c in (profile.get("compute") or {}).get("workerAudioCores", [])),
        "OSCAIRN_MAX_STREAM_RINGS": str((profile.get("compute") or {}).get("maxStreamRings") or ""),
        "OSCAIRN_UI_ROTATION": str(((profile.get("screens") or [{}])[0]).get("rotation", 0)),
        "OSCAIRN_UI_GPU": "1" if ((profile.get("screens") or [{}])[0]).get("gpu") else "",
    }


if __name__ == "__main__":
    for key, value in settings(json.load(open(sys.argv[1]))).items():
        print(f"{key}={shlex.quote(value)}")
