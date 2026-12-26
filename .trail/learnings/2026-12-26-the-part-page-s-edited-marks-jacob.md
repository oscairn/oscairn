---
title: "The PART page's edited marks differ from the last save, which the engine keeps and gives with an option of graph.get"
author: Jacob
date: 2026-12-26
branch: opus-513-531-ui-stage
cost: { minutes: 27, tokens: 591115 }
id: l-0e0b2b74
scope: repo
status: active
src: agent
---

## Decided
A setting on the PART page is marked when it differs from the Performance as last saved or opened. The engine keeps the parts, their wires and which plugins were off at each save and open, and an audition taken back restores them. The page is drawn a second time over that saved part and the two are compared, by value and by words, so a new setting on the page is marked without code of its own.

In the code: `graph.get {"saved":true}`, `Session::saved_graph`, `part/page.rs` `edited()`.

## Tried and ruled out
- A request name of its own for the saved graph: the hello message lists every name, so the recorded transcripts and the fuzz record would all be recorded again for one small answer.
- Comparing with the library Sound the part came from: a Sound has no level, pan, devices or sends, which is most of the page. The engine's own "modified" still marks the sound.
- Keeping the reference in the UI when it sends a save: a save or an open by another client, and a UI started again, would leave it wrong.

## Watch out
- The octave shown is remembered on the page, so the saved side must work it out again when the transpose differs, or a transpose of a whole octave marks the wrong setting.
- The page must list the same parameters in the same order whatever the part is: the comparison pairs them by place.
- A part added since the save has no reference, and shows no marks but the sound's.
