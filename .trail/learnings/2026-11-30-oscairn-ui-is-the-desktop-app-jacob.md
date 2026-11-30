---
title: oscairn-ui is the desktop app and supervises the engine
author: Jacob
date: 2026-11-30
branch: worktree-agent-aa048498bb567dd0a
cost: { minutes: 4932, tokens: 31385004 }
id: l-7c1be545
scope: repo
status: active
src: agent
touches:
  - hosts/engine/main.cpp
  - hosts/common/SessionSetup.cpp
---

Decided (#283): oscairn-ui starts oscairn-engine from beside itself on a computer (not a device profile, no --socket) with --device-profile desktop; the engine applies session setup, capture and the compute environment itself (applyDeviceProfile, only for a profile with no platform.runtime, so a device image's engine-args.py path is unchanged). The UI restarts an engine that ends and gives up at the fourth end within 60 s (the boot supervisor's rule), banner not alarm. Single instance: engine.sock.lock (flock) in the runtime folder; a second launch connects to the running engine and neither supervises nor stops it, and the owner's quit ends it under any other window (shortcut, attach counting is the upgrade). Ruled out: the JUCE host (deleted), the engine's --managed lease for this (the UI never sends engine.attach). Watch out: sips cannot write an icns here (error 13); hosts/standalone/make-icns.sh uses iconutil. Unverified: a run with a window (Dock icon, Cmd-Q, banner).
