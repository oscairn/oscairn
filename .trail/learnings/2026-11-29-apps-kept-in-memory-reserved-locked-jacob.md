---
title: "Apps kept in memory: reserved, locked, let go before a switch's steps, refusal names them (issue 360)"
author: Jacob
date: 2026-11-29
branch: apps-kept
cost: { minutes: 13, tokens: 118198 }
id: l-b13caf2c
scope: repo
status: active
src: agent
touches:
  - hosts/standalone/PlayView.cpp
  - docs/profile.schema.json
  - hosts/standalone/Engine.h
  - hosts/standalone/ParameterGrid.cpp
  - hosts/standalone/ParameterGrid.h
  - hosts/standalone/PlayView.h
  - hosts/standalone/Profile.cpp
  - hosts/standalone/tests/desktop_shell.cpp
  - hosts/standalone/tests/profile.cpp
  - docs/fantom-0.md
---

decided: Session keeps reason and locked on each running app (AppMemory), so both end with the app (appClosed) and need no second list; memory.state reports them. makeRoomFromApps runs in openPerformance right after the first sharing(): when the incoming does not fit beside the outgoing (memory only: !memoryFits, or fits but neither seamless nor fades), it first checks that the incoming alone fits the ceiling plus every evictable app; if not and a reserved or locked app exists it throws a refusal naming them BEFORE letting anything go (nothing lost for a switch that cannot happen), else it lets unreserved unlocked apps go largest first, one at a time, re-estimating, and only then do the 330 steps run. Always-available apps (the shell's) count as kept. A let-go app is told first by the transport: Control::onAppLetGo, set by LocalServer, sends apps.requested app.save from nobody and waits up to 2 s (saveWait) for any apps.answer, then tells the host apps.letGo so it closes the process; the engine drops the reservation at once, so memory is briefly counted free before the process exits. memory.letGo force is the player's override and the hook the socket test uses. Cap: budget.set appCap, profile compute.reservedAppMemory (MiB). ruled out: a CPU/memory step order inside the 330 steps (apps first is the owner's rule); refusing after letting apps go. watch out: apps are let go before the CPU is judged, so a switch the CPU then refuses has already let them go (told to save); a reserved app counts in reservedMemory as before (no second accounting). Tests: control-apps-kept (core/control/tests/apps_kept.cpp) and the apps block of control-local-stream.
