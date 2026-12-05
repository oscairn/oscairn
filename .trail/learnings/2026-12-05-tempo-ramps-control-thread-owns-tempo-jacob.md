---
title: "Tempo ramps: control thread owns tempo_, audio takes the ramp by seqlock"
author: Jacob
date: 2026-12-05
branch: issue-471-tempo
cost: { minutes: 7375, tokens: 44541855 }
id: l-d9aa84a1
scope: repo
status: active
src: agent
touches:
  - "core/control/src/session.cpp#Session::process"
  - "core/engine/src/transport.cpp#Transport::startRamp"
  - "core/control/src/parts.cpp#Session::blendScenes"
---

decided: Session::tempo_ is written only by the control thread; rampTempo publishes the ramp (target, length, curve) under the rampSeq_ seqlock before storing tempo_, and process() ramps only when the untaken request's target equals the new tempo_, else applies it at once. Ernie's first take had the audio thread compare_exchange tempo_, which dropped a ramp asked for right after an instant tempo (open() then a scene ramp) and could pair one request's target with another's length.
watch out: Transport::startRamp must re-anchor (anchorBeats_/anchorSample_) before the ramp, and every way a ramp ends early (rewind on a Performance switch, setClockSource, setSampleRate) goes through endRamp so the transport lands on the target; process() no longer calls setTempo every block, so a ramp left mid-way would stick there.
watch out: blendScenes copies 'to' into mid and calls applyScene every glide tick and morph move, so scene tempo is idempotent by design (same tempo_ = no change) and switches at switchAt like plugins on/off.
watch out: the session.hello capabilities raw string is easy to break when editing by hand: a misplaced )" swallowed the engine.attach handler into the string and only control-json-protocol (json_rpc.py) noticed.
