---
title: "A root engine's plugin workers become users of their own; no mount namespace, and plugin state crosses by copy"
author: Jacob
date: 2026-12-22
branch: opus-648-workers-unprivileged
cost: { minutes: 6, tokens: 228726 }
id: l-ea88fa06
scope: repo
status: active
src: agent
touches:
  - devices/roland-fantom0/rust/src/panel_reader.rs
---

## Decided
On Linux a root engine starts each worker as root and the worker gives root up itself, last thing before it serves the engine: the memory lock, the out-of-memory score and the real-time limit need root and are set first. Each worker gets a user nobody else has, so one plugin cannot read another's files. The numbers 60706 to 61183 are ones systemd leaves unused, so no account is needed on any image. State is copied in and out by the engine instead of opening the data folder to plugins.

## Tried and ruled out
A mount namespace per worker: on the FANTOM-0 Oscairn runs in a chroot whose root is no mount point, and binds could spread to the host system. Landlock: the kernel there is too old. An unprivileged engine: it needs the data folder moved, device permissions, cpusets and reboot rights, so it is a job of its own.

## Watch out
Tests run as root (every Docker run) keep files the fixtures read or write in a private temporary folder: open that folder to all users, or the plugin is refused. A plugin bundle or registered asset folder outside the data folder must be readable by every user for the same reason. The timing tests fail as often without root on a loaded Mac, so compare root with a normal user on the same build before blaming the change.
In the code: isolated.rs drop_root and guard_data_home, state.rs copy_bundle, worker_host/os.rs worker_user, test worker-unprivileged (needs root; CI runs it with sudo).
