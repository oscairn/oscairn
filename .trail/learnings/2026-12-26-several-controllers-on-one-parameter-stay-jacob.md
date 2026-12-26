---
title: Several controllers on one parameter stay separate controls that add up; no assignment with several sources
author: Jacob
date: 2026-12-26
branch: opus-544-541-control-pkg
cost: { minutes: 33, tokens: 312590 }
id: l-4a73957f
scope: repo
status: active
src: agent
touches:
  - ui/src/controls.rs
  - core/control/rust/src/session/controls.rs
---

## Decided
- A parameter moved by several controllers (#544) is one control per controller, each with a target on it. The engine has added those up since RFC 0011's summing rule, saved and loaded, so nothing was added to assignments or to the file format. What was missing was that the Controls screen did not say a target is shared: each such row now names the other controls.
- The converter's VCM Rotary parameters use the same path as every other effect parameter, which already writes relative targets when several controllers share one.

## Tried and ruled out
- A new kind of target holding a list of sources: it would be a second summing rule beside the one the lanes, scenes and controller input already share.

## Watch out
- The test that plays two boxes on one parameter after a save and a load is skipped by a plain cargo test: it needs the plugin fixture.
- Two runs of the converter can differ with no change in it: the order of a Part's sends follows Python's hash seed. Fix the seed before comparing conversions.

In the code: `describe_shared` in ui/src/controls.rs; `contributions` in core/control/rust/src/session/controls.rs; test `a_controllers_table_curves` with `OSCAIRN_TEST_FIXTURE_V1`; `PYTHONHASHSEED=0`, `send_kinds` in the converter's perfconv/controls.py.
