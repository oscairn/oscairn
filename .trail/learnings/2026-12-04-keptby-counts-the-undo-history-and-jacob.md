---
title: "keptBy counts the undo history and an audition's set-aside Performance"
author: Jacob
date: 2026-12-04
branch: worktree-agent-a497f3a6a53758da8
cost: { minutes: 6379, tokens: 42646932 }
id: l-e5fadd23
scope: repo
status: active
src: agent
touches:
  - "core/control/src/performance.cpp#Session::installedPlugins"
  - core/control/tests/version_moves.cpp
---

Decided: Session::installedPlugins reads the builds held by every Step's before/after Model in undo_ and redo_ (keptBy undo) and by audition_->before plus the audition's saved undo/redo (keptBy audition), matched by the host's descriptor().path under the store folder like open, skipping stand-ins (failure() not empty). Why: after parts.useVersion 1->2, or while auditioning a Performance on another version, version 1 was held only by those models, so plugins.removeUnused offered it and removed its files; edit.undo or audition.stop then put back an instance whose build was gone, which a save, reload or worker restart turns into a stand-in, losing the owner's sound. One entry per kind, not per step. Watch out: the undo history keeps every version it ever held until Session::clearHistory empties it, so a long editing session pins old builds; that is the intended trade (nothing the owner made may be lost).
