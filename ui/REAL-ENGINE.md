# How to run the harnesses (required: a root of their own)

`real_engine`, `real_library` and `real_settings` are ignored by default and drive a real engine. They write files (the Library's
exports and installs, a chosen theme, the setlist state file) and the engine they drive saves, deletes and installs (Performances,
Sounds, recordings, packages, keys), so they follow two rules.

**The harness starts its own engine and never connects to another.** (Until 2026-11-16 a harness connected to an engine named by
`OSCAIRN_REAL_SOCKET`, which the guard could not see: if that engine ran on the owner's real data home, every save, delete and
import the harness sent landed there. `OSCAIRN_REAL_SOCKET` set now stops the run.) It needs `OSCAIRN_REAL_ENGINE`, the
`oscairn-engine` binary, and starts it as a child in a process group of its own with `--audio null --buffer-frames 128`
(`--device-profile fantom-07`; `real_settings` the profile it runs, none for `desktop`), `--plugins` from `OSCAIRN_REAL_PLUGINS`
and its socket in a private folder under the root (`engine-run/sock`; the whole path must be under 100 characters, so keep the
root short). Its environment is built from nothing (`engine::child_env`): `PATH`, `HOME`, `OSCAIRN_DATA_HOME` and
`OSCAIRN_CONFIG_HOME` as given for the run, `XDG_DATA_HOME`, `XDG_CONFIG_HOME`, `XDG_CACHE_HOME`, `XDG_STATE_HOME`,
`XDG_RUNTIME_DIR` and `TMPDIR` in `engine-run/`, all inside the root; nothing else is inherited (these are all the variables
the engine and its workers read to find data, config, plugins and temporary files: `data_home` in `core/control/rust/src/files.rs`,
`core/control/rust/src/asset_store.rs`, `core/clap-host/rust/src/discovery.rs` for `CLAP_PATH` and `HOME`). Before the first request
the harness checks the engine is using the root (`engine::verify`): the engine has written into the run's data home (it does at
start), and every `path` of `library.query`, `library.libraries` and `assets.libraries` is inside the root. (The engine has no
request that reports its data folder.) Every request that names a path (`library.export`, `library.install`,
`library.addFolder`, `performance.import` and the rest of the engine's table of path arguments), from the shell through the
proxy or from the harness, is checked by `Root::inside` before it is sent: outside the root, relative, a `..` or a symlink out
is not sent and stops the run. When the harness ends, however it ends, the child and its workers are killed (`killpg`).

**The root.** The environment of the test run names one directory:

- `OSCAIRN_TEST_ROOT`: an existing directory that is empty (the harness then writes `.oscairn-test-root` in it) or already has that
  marker, and that is not the real home folder (read from the password database, not `$HOME`) nor a parent of it;
- `HOME`, `OSCAIRN_DATA_HOME` and `OSCAIRN_CONFIG_HOME`: all set, all inside that directory, none the real home. The engine is
  started with the same three.

Everything the harnesses make goes to folders of the run inside the root (the file pages are pointed at `documents-PID` there, never
at the default `~/Documents`, which the product's chooser starts in), and every delete goes through `guard::Root` (src/tests/
real_engine/guard.rs): it refuses a path outside the root, a `..`, a symlink out, the root itself, and anything the harness did not
make itself. The guard and the engine's environment, verification, path check and kill have tests that are not ignored.
Example: `OSCAIRN_TEST_ROOT=/tmp/oscairn-root HOME=/tmp/oscairn-root/home OSCAIRN_DATA_HOME=/tmp/oscairn-root/data
OSCAIRN_CONFIG_HOME=/tmp/oscairn-root/config OSCAIRN_REAL_ENGINE=/path/to/oscairn-engine cargo test real_library -- --ignored
--nocapture` (with `CARGO_HOME` and `RUSTUP_HOME` kept at their real places). Not covered: the plugin folder is read from where
`OSCAIRN_REAL_PLUGINS` says (read only), and the engine's own plugins may write where their own code says.

**Seeds.** Each harness makes its own data in its engine, through the engine's requests (`src/tests/real_engine/seed.rs`),
with invented names: `real_engine` the Performance "Real Engine Check" (Lead, Sequencer, Split with two lanes, Empty, Bus A,
scenes Verse and Chorus, a control with two targets) and `real_library` Brass Hall, Glass Choir and Night Strings, the Sound
Soft Felt and the setlist Friday Set. They use the plugins in `OSCAIRN_REAL_PLUGINS` (a folder with the built
`oscairn-basic-synth.clap`, `oscairn-test-delay.clap`, `oscairn-transpose.clap` and the rest of `build/plugins/*.clap`; the engine
also starts from it). Nothing depends on an earlier run.

Runs under the guard (2026-11-16, engine built from main e16f7e4d, `--audio null`, each in a fresh root): `real_settings` for
`desktop` and `fantom-07`: 0 findings; `real_library`: 0 findings; `real_engine`: 1 finding, the engine's known "Presets are being
listed; ask again" (the screen asks again). No request was refused by the guard and no process was left.

---

# The three apps against the real engine: the joined branch (2026-11-16, third run)

Branch `rust-ui-main`: the Performance app, the Library app, the FM operators view and the Settings app on main 40003f71.
Engine built from this tree (`.scratch/build-real`, RelWithDebInfo, `-DOSCAIRN_ENGINE=ON`, `BUILD_TESTING=OFF`), Mac, no sound:
each engine `--audio null --buffer-frames 128 --device-profile fantom-07` (the Settings run on a computer's profile without
one), `HOME`, `OSCAIRN_DATA_HOME` and `OSCAIRN_CONFIG_HOME` under the worktree's `.scratch/`, its socket in a private 0700 folder in
/tmp; every engine log said `audio output "null"` and `0 MIDI inputs open`. The Library's export writes to `Documents` under
`HOME`: the harness is run with a `HOME` of its own (`ui/target/real.sh`), never the real one. Each harness ran against an engine
of its own: the Performance "Real Engine Check" (built by documented requests), a small library (three Performances, a Sound and a
setlist, invented names), and the Settings app twice (the keyboard's profile and a computer's).

| Harness | Result |
| --- | --- |
| `real_engine` (the Performance app, all 12 sections) | 2 findings, one fixed (below), one the engine's known "Presets are being listed; ask again" that the screen asks again |
| `real_library` (both cuts) | 0 findings |
| `real_settings`, fantom-07 | 0 findings |
| `real_settings`, desktop | 0 findings |

Idle (nothing touched, 20 s, after the first 4 s of a load): **0 requests** on Home, on Play, on the Library's list and on the
Settings' Appearance page; frames never exceed the changes of the CPU or RAM figure on the bar (Home 21 in 20 s, Play 19, Library
10, Settings 16 and 31).

Found and fixed in this run:

1. **An envelope drag is one undo step** now: one `params.set` carries both values (`edit.history` says "synth Decay and 1 more";
   one `edit.undo` returns both). The first run's "Left" item is done.
2. **After the Undo of that request no `params.changed` came** (the engine sent none for the undo of a request of two values), so
   the page showed the dragged values with the engine's back: the page reads every parameter of its plugin again behind an Undo or a
   Redo shown on a plugin page (`Screen::values_again`, in requests of 128: the engine's limit, which a sequencer's thousands of
   parameters met at first). The harness itself had left the page with a Cancel before the drag (the Undo was another screen's):
   fixed. The last full run of `real_engine` on a fresh engine: 1 finding, the presets one.
3. Joining: the shell's status key (the cost-at-rest compare) did not carry the MIDI port counter the Settings page watches; it does
   now (`midiPortList`), and the Settings' test of it passes again.

Not exercised: sound, a touch panel, a unit, a window size other than 1280x720 (scale 1) in the harness; the Settings harness leaves the
engine's audio device alone (null) and never touches this Mac's audio or MIDI settings.

---

# The Performance app against the real engine

Date: 2026-11-16, second run (the first is 2026-11-15, kept below as history). Branch `rust-perf-finish` (local
`rust-app` adcf9952 rebased onto main 40003f71; one conflict, in docs/plugin-porting.md, resolved by keeping both sides).
Engine: built from this tree (`build-real`, RelWithDebInfo, `-DOSCAIRN_ENGINE=ON`, `BUILD_TESTING=OFF`); its sources are
main 40003f71's, the branch changes only `ui/` and docs. Mac, no sound.

## What was run

- **Engine:** `oscairn-engine --socket /tmp/oscrui2/engine.sock --audio null --buffer-frames 128 --plugins <scratch>/plugins
  --device-profile fantom-07`, `HOME`, `OSCAIRN_DATA_HOME` and `OSCAIRN_CONFIG_HOME` in the worktree's `.scratch/`, the socket in
  a private 0700 folder in /tmp. The log said `audio output "null", 48000 Hz, 128-sample buffer` and `0 MIDI inputs open`
  (a CoreMIDI client line comes first on this Mac; no port is opened). The plugin folder held links to the build's Basic Synth,
  Delay, Transpose, Splitters, Step Sequencer, LFO, MIDI Delay and the control fixture. Ended after the runs.
- **The Performance** "Real Engine Check", built by documented requests (Lead: Basic Synth + Delay and a send to Bus A;
  Sequencer: the step sequencer; Split: layers, lane 1 Low Synth on C-1 to B3, lane 2 Transpose + High Synth on C4 and up at
  80%; Empty; Bus A with a Delay; scenes Verse and Chorus; a control with two targets). The private library had no Sound at the
  start of the run (the Sounds section makes the first through the UI).
- **The harness** `src/tests/real_engine.rs` (ignored by default): the real shell on a headless window through a recording proxy,
  the engine's state read again on a connection of its own, every edit checked (state changed, Undo on the top bar enabled and
  returns it, the rows or tiles show it). Updated for the navigation of today: EXIT leaves a screen's layer in one step (the
  two-step `Cancel, Cancel` of before is gone), the loop that fed the shell one event per frame now hands it everything that
  arrived (the old one let a notification wait behind a burst of answers: a false fault), a new section measures idle, and the
  workarounds for engine problems that are fixed are gone (the reload before Sounds and before the top bar, the first Sound
  saved by another client, the scene tapped before the Scene screen). A full run takes about 8 minutes. Pictures:
  `ui/target/real-engine/`.

## Engine problems of the first run, checked against the engine of today

Each by a request script on the Performance above (`parts.saveSound`, `scenes.*`, `edit.history`, `harmony.set`, `params.set`,
`parts.fromSound`, `graph.commit` and a second connection subscribed to `graph.changed`):

| # | Problem (2026-11-15) | Now |
| --- | --- | --- |
| 1 | After a `scenes.select` every save is refused | **Fixed**: `parts.saveSound` accepted at +0.3, +1.0 and +3.0 s after `scenes.select` |
| 2 | Another client's `library.load` sends no `graph.changed` | **Fixed**: `graph.changed` then `session.resync` |
| 3 | `edit.history` lags edits that need no commit | **Fixed**: `scenes.name`, `controls.name` and `parts.level` are named by `edit.history` at once |
| 4 | `harmony.set` is not undone | **Fixed**: the part's own key comes back with one `edit.undo` |
| 5 | One `params.set` with two values is two steps | **Fixed** for one request (one undo returns both). **Still two steps in the UI** for an envelope drag, which sends one `params.set` for each of the two parameters it moves (below) |
| 6 | `parts.fromSound` is two steps | **Fixed**: 5 parts, 6 after, 5 after one undo |
| 7 | After an undone `scenes.add`, `scene` names the removed scene | **Fixed**: `scene` is 0. The UI had no answer to 0 (an empty Scene screen): its Scene action is now off while no scene is selected |
| 8 | `graph.commit` with nothing staged returns the same revision | **Fixed**: 207 then 208 |
| 9 | The Output bus text reads "0.0 " | Still there (the engine's text, shown as is) |
| 10 | Plugin workers accumulate | Not investigated again: 23 `oscairn-plugin-worker` processes of this engine after about fifty loads, undos and removals for a Performance of 7 nodes (4 of them playing alone); the history holds up to 8 removed plugins and there is a resident pool by design, so this is not shown to be a leak |

A new engine behavior met: the three synths of the Split part share one instance, and a client's `params.set` of a shared node's
Output bus is put back (the value reads 3 after a set of 1; the engine's history still names "synth Output bus"). The UI offered
it: it is now shown and not offered (read only) for a node with `shared`.

## Per screen

| Screen | Opened | Actions exercised | Result |
| --- | --- | --- | --- |
| Home | yes | the Performance tile | ok |
| Play | yes | scene tap, left knob and a press, M, S, a part fader, the master, the knob row's knob, + Scene (undone), the bank button | ok, each undone; idle below |
| Part | yes | Level, Pan, both keys, Transpose, Input channel, both velocities, Notes at once, Priority, the three pedals, Plays to, Send to Bus A, Key, MIDI out, Mute, Solo, Plays from | ok, each undone |
| Chain | yes | Turn off, Move earlier, Remove, Presets, Parameters, insert after the last | ok (the preset list is refused `-32005 Presets are being listed; ask again` once, and the screen's Ask again takes it) |
| Splits and lanes | yes | open a split, Add lane, a lane's keys, level, pan, Mute, Solo, its plugin's Turn off, insert, Remove lane, Remove split; the four kinds on Empty | ok, each undone |
| Parameter pages | yes | Basic Synth, Delay, Step Sequencer, Transpose, Bus Echo: every kind of tile, the dial, a view, search | ok but one: an envelope drag is two undo steps (below). The Output bus of a shared synth is read only now |
| Sound chooser | yes | the empty library's "Save this part as the first Sound" typed on the keyboard, audition, favorites, save over, save as new, load, new part, filters, search | ok |
| Scene | yes | Store, Rename, the six scopes, Glide, Curve, While playing | ok after the Scene action learned scene 0 |
| Parts list, Mixer, Controls, Routing | yes | as in the first run | ok |
| Top bar | yes | Undo, Redo, Save, Save As New, Learn, the recording mark of a take another client started | ok. Record and Capture were not pressed against the engine (they are tested against the fake engine only) |

## UI faults found by this run and fixed

1. **Nothing at rest.** Idle was measured on Home and on Play for 20 s each: before, 4.10 requests/s on Home
   (memory.state and transport.get on every status) and 13.45/s on Play (parts.meters 9.5/s on top), 28 and 31 frames in 20 s.
   Cause: the engine's `status` carries each worker's CPU and block times, which differ every time, so no status ever "said what
   the last said". Fixed: a status is compared by what the shell reads of it; RAM and the tempo are read when something besides the
   load changed (the tempo follows the `transport` topic); the meters stop being asked after two seconds of silence and wake on
   what may make a sound (docs/rust-ui.md). After: **0 requests in 20 s on Home and on Play** (the first 4 s after a connect are
   left out: a load and the first status ask what they ask once), 21 and 17 frames in 20 s, each of them the CPU or RAM figure
   on the bar changing (the harness counts the figure's changes: frames never exceed them). The null device's load figure moves
   by a percent or two about once a second.
2. **A second ask for what undo names was dropped while one was out**, and an edit the engine does not echo (the envelope drag
   got no `params.changed`) left Undo off on the bar. Asked again when the first answers; asked when a `params.set` is answered.
3. **The Scene action opened an empty screen with no scene selected** (engine problem 7): off now.
4. **A shared plugin's Output bus was offered** and the engine put the value back: read only now.
5. The sound chooser had no way to make the first Sound: it offers it.

## Left

- **Meters and a short note**: asleep meters wake on a status that lists a key held, and a status comes at most four times a
  second; a note shorter than that and in no status is not metered until the next wake. Needs an engine push of the levels to
  be exact.
- **Not exercised against the engine:** sound (no audio device, no MIDI: no meter showed a signal, the playing keyboard and
  Learn's assignment were not used), Setlist, a plugin's own view, the Controls' Now... and Scenes... menus, a crossover's dial,
  presets on a plugin that has some, Record and Capture buttons, the text keyboard overlay (headless pictures only), the lane key
  strip dragged (fake engine and pictures only), one window size and scale (1280x720 at 1), no touch panel, no KMS, no device.
- The harness waits fixed times: a slower machine may need longer waits.

---

# History: the first run (2026-11-15)

Branch `rust-app-real` (local `rust-app` 4d6bbb85 rebased onto main bd14ad34). The same engine setup and Performance; the table,
the five protocol disagreements the UI had (a scene select or add and a control add or rename send no `graph.changed`; a live
level or a value set is undoable with none; the chain's actions named a place, not a plugin; the Scene screen did not read after its
edits), the ten engine problems above as first recorded, the real desktop window (4.8% of a core and 8 requests/s at rest on Home,
since fixed and now measured: above), and what was not exercised, are in that commit's version of this file
(`git show adcf9952:ui/REAL-ENGINE.md`).
