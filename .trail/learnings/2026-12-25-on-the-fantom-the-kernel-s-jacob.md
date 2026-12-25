---
title: "On the FANTOM the kernel's reserved memory looks available but plugins cannot have it, and nothing left must not read as not known"
author: Jacob
date: 2026-12-25
branch: opus-901-902-fantom-oom-log
cost: { minutes: 1, tokens: 3802 }
id: l-33e34d05
scope: repo
status: active
src: agent
touches:
  - core/control/rust/src/session/budget.rs
  - hosts/common/profiles/fantom-07.json
---

## Decided
The memory the engine counts as usable leaves out the free part of the kernel's contiguous reserve. At all twelve kills recorded on the unit, what was reported available less that part was 6 to 8 MiB below nothing. So the figure stops just above 0, because 0 already means "not known" to everything that reads it, and then nothing is let go.
Preparing a Performance ahead looks at the system's memory as opening one does, since a Setlist prepares its neighbors all the time.
The floor in the FANTOM's profile went from 200 to 100 MiB, because the 200 was chosen with the reserve counted in and really kept about 25.

## Tried and ruled out
Keeping the floor at 200 with the corrected figure: that equals about 375 as it was read before, more than was ever free in the soak, so nothing would be kept warm at all.
Raising the system's share by the size of the reserve without reading it with an empty Performance: a wrong figure refuses Performances that would open.

## Watch out
The profile tests replay answers of the deleted C++, which are never rewritten. A changed figure in a built-in profile is put back in the test before it is compared.
The unit's kernel is too old for memory pressure reports, so that trigger never fires there.

In the code: `usable_memory` in core/control/rust/src/session/budget.rs, `room_to_prepare` in session/performance/load.rs, `availableMemory` and `osMemory` in hosts/common/profiles/fantom-07.json.
