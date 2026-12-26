---
title: "Settings asks for a system update through a pipe to a program outside the engine's chroot, and an answer that is missing means the work goes on"
author: Jacob
date: 2026-12-26
branch: opus-219-settings-update-ui
cost: { minutes: 34, tokens: 406808 }
id: l-e71b226f
scope: repo
status: active
src: agent
---

## Decided
The engine and the UI run where neither the other systems nor the boot folder can be seen, so they cannot install an update. A small listener outside takes one word at a time through a pipe, runs the updater, and leaves one line of JSON in a file. The engine deletes that file as it asks, so a missing file is the busy state: there is no separate busy mark that a crash could leave behind, and an old answer is never taken for a new one.

The engine opens the pipe without waiting. When nothing reads it the open fails at once, so a dead listener is an error on the screen and never a wait without end.

The page is shown only where the device's profile says Oscairn updates itself. It offers no restart: the update is tried at the next power-on.

The pipe is on the system's own disk, not in the memory folder that is mounted for the engine: a listener holding a file there would keep the stop script from unmounting it.

In the code: core/control/rust/src/rpc/update.rs, devices/roland-fantom0/bundle/oscairn-fantom-update (serve), ui/src/settings_update.rs.

## Tried and ruled out
Considered, not built: polling for a request file, as Roland's system at the next power-on is asked for. That is read once at power-on; an update page would need a loop that wakes the processor all the time on an instrument that plays.

Considered, not built: showing the updater's text for a person. The page would have to read words that change.

## Watch out
The listener's process number is kept on the disk and outlives a power cut. The same number can belong to another program afterward, or to the new listener itself, so it counts only with the listener's own command line and never when it is one's own.

A script that breaks the code on purpose and puts it back must not be killed: the break stayed in the stop script, and only the new test for a foreign process number showed it. Commit first, so git puts it back.
