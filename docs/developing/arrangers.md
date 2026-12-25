# Arrangers and other plugins that play many parts

An arranger, a multi-track sequencer or a MIDI router is one plugin whose notes several parts play. This page is what the host
gives such a plugin and the app that shows it. Every request below is run by
`core/control/rust/tests/arranger.rs`, as it is written here; the full reference is the [control protocol](../control-protocol.md).

In the examples part 1 holds the arranger, node 1. Parts 2 and 3 are its accompaniment, and parts 4 and 5 are the right hand,
played from the keyboard.

## One plugin, many parts

The plugin sends each track on a CLAP note output port of its own (up to 16), or on a MIDI channel of its own, or both. It needs
no Oscairn extension for this. The chord held at its part's input is in the [harmony events](../plugin-porting.md#oscairn-extensions).

A part takes its notes from another part's plugins when its input names that part in `part`. Its zones then choose what it hears:
`ports` is a mask of the plugin's note ports (bit 0 the first; 0 or left out: every port), and `channels` is a mask of MIDI
channels. Here part 2 plays the first port, and part 3 what comes on channel 2 of the second:

```json
{"jsonrpc":"2.0","id":1,"method":"parts.input","params":{"part":2,"input":{"kind":"notes","part":1,"zones":[{"ports":1}]}}}
```
```json
{"jsonrpc":"2.0","id":2,"method":"parts.input","params":{"part":3,"input":{"kind":"notes","part":1,"zones":[{"ports":2,"channels":2}]}}}
```
```json
{"jsonrpc":"2.0","id":3,"method":"graph.commit","params":{}}
```

- The notes arrive in the block they were sent in, at their sample, with bends, controllers and pedals of the same port and
  channel. The audio thread neither allocates nor locks for it.
- A zone that names ports plays what it takes on the instrument's first note port, so an instrument with one port can be on any
  track. With no `ports` in any zone an event keeps its port, which an instrument with fewer ports may not have: name the ports of
  a plugin that has several.
- The rest of a zone works as for the keyboard: key and velocity range, transpose, curve; so do the part's `maxNotes`, `reserve`
  and `priority`.
- The notes are those of the last plugin in the named part's chain that sends any, in each lane of a split.
- Several parts may take the same port, and a part taken from may take its own notes from a third. A circle is refused.
- A part removed leaves the parts that played from it with no input (`none`). They do not fall back to the keyboard.
- The input is saved in the Performance, and importing one accompaniment part brings the arranger's with it.

## New Sounds for some parts while the rest play

`parts.loadSound` takes one part's Sound, or `sounds`, at most 32 of them, for a one-touch setting's right-hand parts or for a
style's accompaniment:

```json
{"jsonrpc":"2.0","id":4,"method":"parts.loadSound","params":{"sounds":[{"part":4,"id":"lead-sound"},{"part":5,"id":"pad-sound"}]}}
```

- Every Sound is read before any part changes, so the time a sampler takes to load is not heard. Then all the parts change in one
  commit, between two blocks.
- The parts not named play on: their notes, tails and the arranger's place in its pattern are untouched. Notes held in a part
  that changes are cut.
- If one Sound cannot be loaded, no part changes.
- The set is one undo step.
- A part keeps its input, fader, sends and output. Levels, mutes and zones that should change too are a
  [scene](../control-protocol.md#parts-and-wires) whose scope is those, or `parts.level` and `parts.input`.

`performance.import` with `parts` adds parts of another Performance beside those that play.

## What the plugin plays now

The chord it reads, the section playing and the fill waiting for the next bar are read-only parameters of the plugin
(`CLAP_PARAM_IS_READONLY`, with `CLAP_PARAM_IS_STEPPED`). `process()` sends a parameter value event when one changes. The host
passes it to the control thread through a fixed queue, from a worker too, so nothing waits on the audio thread. A parameter's
`value_to_text` gives the words: "Am7", "Main B", "Fill". Read-only values are never set, mapped or automated by the host, and a
change of one is not an edit of the Performance.

An app finds them once in `params.list`, where bit 3 of `flags` is read-only, and follows them with `params.changed`:

```json
{"jsonrpc":"2.0","id":5,"method":"params.list","params":{"node":1}}
```
```json
{"jsonrpc":"2.0","id":6,"method":"subscribe","params":{"topics":["params.changed"]}}
```

A change comes when the value does, at most 60 times a second, the latest value of each parameter:

```json
{"jsonrpc":"2.0","method":"params.changed","params":{"changes":[{"sequence":81,"node":1,"param":3,"kind":"value","source":"plugin","value":22}]}}
```

Ask for a value's words once and keep them:

```json
{"jsonrpc":"2.0","id":7,"method":"params.text","params":{"node":1,"param":3,"value":22}}
```

- An app needs the `play` or `edit` permission for these.
- After `session.resync`, read the values again with `params.get`.
- A button of the app (a fill, a variation) sets an ordinary parameter with `params.set`, and the plugin decides when it takes
  effect. A second, read-only parameter shows what waits.
- A picture made of many numbers, such as a pattern's grid, is a [data feed](../plugin-porting.md#data-feeds-for-widgets) instead.
