---
title: "The recorded plugin group transcripts are held in load order, since the C++ freed a group's plugins in the standard library's map order"
author: Jacob
date: 2026-12-24
branch: opus-23-step5-delete-cpp
cost: { minutes: 28, tokens: 95366 }
id: l-d1ac1490
scope: repo
status: active
src: agent
---

## Decided
The recorded C++ transcripts of plugin groups differed from the Rust host only in the order a shared host's plugins are destroyed when its graph goes away. That order never meant anything: the C++ graph held its plugins in a std::map, and the map's teardown order is the standard library's. The recorded lines are restated for load order, which the Rust gives by construction, so the check still pins the order.
In the code: plugin-groups-rest-0 and -all in core/engine/tests/worker-host-vectors, message 0x0a (destroy) in the requests; Graph's hosts is a BTreeMap.

## Tried and ruled out
Blaming the known failure on newer Macs (#834) and leaving it: Linux failed on the same transcripts, so CI would have been red. The same cause explains #834: this Mac's C++ gave load order when recorded again.
Sorting the destroys in the checker: it would stop the check from seeing the order at all.
Path lengths hidden in outer messages: no message holds more than one plugin path.

## Watch out
The vectors hold only hashes. The cause was found by reordering a run's own messages until the recorded hash came out. All were found that way except the macOS line of the ten-plugin chain (transcript 75), which is restated from its Linux twin and this Mac's run.
Not run on the hosted CI runners, nor on Linux x86_64, whose request hashes are the same as Linux aarch64's.
