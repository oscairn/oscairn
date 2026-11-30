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

decided: Session keeps reason and locked on each running app (AppMemory), so both end with the app (appClosed) and need no second list; memory.state reports them. makeRoomFromApps runs in openPerformance right after the first sharing(): when the incoming does not fit beside the outgoing (memory only: !memoryFits, or fits but neither seamless nor fades), it first checks that the incoming alone fits the ceiling plus every evictable app; if not and a reserved or locked app exists it throws a refusal naming them BEFORE letting anything go (nothing lost for a switch that cannot happen), else it lets unreserved unlocked apps go largest first, one at a time, re-estimating, and only then do the 330 steps run. Always-available apps (the shell's) count as kept. A let-go app is told first by the transport: Control::onAppLetGo, set by LocalServer, sends apps.requested app.save from nobody and waits up to 2 s (saveWait) for any apps.answer, then asks the host app.close (answered when the process ended, 3 s) and app.kill (2 s); the engine keeps the reservation counted until the hook returns, so the switch waits at most 7 s an app and memory is never counted free before the process ends. makeRoomFromApps plans the let-gos by taking apps out of running_ in a plan only, re-judging memory and CPU, and lets them go only if the plan fits; a CPU refusal lets none go. memory.letGo force is the player's override and the hook the socket test uses. Cap: budget.set appCap, profile compute.reservedAppMemory (MiB). ruled out: a CPU/memory step order inside the 330 steps (apps first is the owner's rule); refusing after letting apps go. watch out: an app with no connection of its own is neither told nor waited for; apps.status stays the ping liveness notice (built on the helper thread, where Control is off limits), the UI lists apps from memory.state; a reserved app counts in reservedMemory as before (no second accounting). Tests: control-apps-kept (core/control/tests/apps_kept.cpp) and the apps block of control-local-stream.

Later (owner, 2026-11-29): 'oldest' is the app gone longest without use, not start order: the Rust UI sends apps.front {app} from App::go/hand_over when the app shown changes (once per change), Session keeps AppMemory::used (a count set at start and at front) and evictable() sorts by it. The transport's end-of-process notice is keyed on the connections the app had when it was let go (Ending::peers) and calls Control::appEnded (clears only ending_), so a same-named app started again is neither killed nor closed by it; the host's app.close/app.kill still name the app, so a host that kills by name could kill the new one: a pid would fix it.
Follow-up (owner, 2026-11-29): order is the outgoing silent plugins (Steps::soundingCut false), then unreserved unlocked apps oldest first (running_ is start order; the engine does not know when the player last used an app), then sounding cuts; the let-go is a background state machine in LocalServer (advanceEndings, run by serve() on the helper and poll() on the control thread; Control::appClosed from poll when it ends), not a wait. Admission counts a let-go app gone at once (Session::ending_ only remembers it); the real-memory guard is Session::waitForAppExit: with ending_ non-empty and MemAvailable below budget.available + the incoming estimate, wait up to 7 s polling MemAvailable, notice says so. Notices made before the Performance is installed are lost (notices_ is swapped), so makeRoomFromApps queues appNotices_ and openPerformance says them after. Graph::silent is false for a node that has not rendered 3 s of frames: tests render 2400 blocks first. Shortcut: Control::appClosed from the transport also closes a same-named app started again meanwhile.
