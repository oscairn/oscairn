# OSC

`oscairn-osc` lets OSC controllers and programs (TouchOSC, Open Stage Control, Max, Pure Data,
SuperCollider) play a running engine: notes, pads, controls, scenes and the transport, as
[OSC 1.0](https://opensoundcontrol.stanford.edu/spec-1_0.html) messages over UDP. It is a program of its
own (`core/control/rust`, step 6 of [RFC 0003](rfcs/0003-control-api.md)) and a client of the engine's
local socket, so a crash in it stops no sound. Nothing starts it: it is off until you run it.

No release or device image carries it yet; build it with
`cargo build --release -p oscairn-control --bin oscairn-osc` in `core/`.

```sh
# From this computer only, on port 9000:
oscairn-osc --socket /private/directory/control.sock

# From a tablet at 192.168.1.30, on the network interface whose address is 192.168.1.20:
oscairn-osc --socket /private/directory/control.sock --listen 192.168.1.20:9000 --allow 192.168.1.30
```

**OSC has no authentication.** Anyone who can send from an allowed address can play, and an address is
easy to forge, so the list stops accidents, not attackers: use a wired or private network. The bridge
listens on one interface's address, never on all of them, and on a network only with `--allow` (once per
sender). It offers the methods of the Play permission and no others
([RFC 0039](rfcs/0039-network-security.md#the-osc-bridge-and-rfc-0026)): no edits, no library, no files.

## Addresses

Numbers are the [control protocol](control-protocol.md)'s: keys, controllers and pads from 0, channels 0
to 15 (0 when left out), and controls and scenes by their ID in the Performance that is open.

| Address | Arguments | Does | Method |
| --- | --- | --- | --- |
| `/note/{key}` | velocity, channel (optional) | Plays a key (0 to 127); velocity 0 lets it go | `notes.send` |
| `/controller/{number}` | value, channel (optional) | A MIDI control change (0 to 119), its 0 to 127 sent as 0 to 1 | `notes.controller` |
| `/pad/{pad}` | velocity, channel (optional) | Hits a pad (0 to 15, from the bottom left); velocity 0 lets it go | `pads.play` |
| `/pad/{pad}/pressure` | pressure | Presses a held pad | `pads.pressure` |
| `/control/{control}` | value | Moves a control of the Performance or a part, and all it is assigned to | `controls.set` |
| `/scene/{scene}` | none, or a button's | Recalls a scene | `scenes.select` |
| `/transport/play` | none, or a button's | Starts the transport | `transport.set` |
| `/transport/stop` | none, or a button's | Stops it | `transport.set` |
| `/transport/tempo` | BPM | Sets the tempo (1 to 1000) | `transport.set` |
| `/panic` | none, or a button's | All notes off | `notes.panic` |

- Velocities, values and pressures are 0 to 1. A button sends 1 when pressed and 0 when let go; where
  the table says "a button's", the 0 does nothing.
- A part is played on its MIDI channel, as from a keyboard. Its level, sends and plugin parameters
  are reached through a control assigned to them; editing a parameter directly is not Play's.
- Arguments may be OSC's `f`, `d`, `i`, `h`, `T`, `F` or `I`. Address patterns (`*`, `?`) are not
  matched.
- Messages in a bundle run in their order, as they arrive: its time tag is not kept.
- UDP can lose a message. If a note hangs, send `/panic`.
- A message refused, by the bridge or the engine, changes nothing and is named on standard error, at
  most a line a second. While a Performance opens, the engine takes notes and panic and refuses the
  rest.
- The bridge sends nothing back. It ends when the engine does; start it again with the engine.
