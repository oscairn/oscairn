# The Oscairn elements in Slint

The Slint implementation of [the Oscairn elements](../../docs/elements.md) (knob, fader, button, toggle, selector, meter,
tab bar, section, label, their theme tokens and their focus rules), and the runner that opens a plugin's UI built from
them as a program of its own on the desktop, bound to a node over the engine's control socket.

**License.** This source is MIT. A program that links Slint is under Slint's terms: GPLv3 for an open plugin, or a
Slint license of your own (royalty-free on the desktop with its attribution, commercial for a device). See [RFC 0048,
Slint licensing](../../docs/rfcs/0048-plugin-sdk.md#slint-licensing-for-plugin-uis). If those terms don't suit you, draw
the elements from the spec in another toolkit; `src/reference.rs` draws the knob from the spec with no Slint.

## A UI module

`examples/gain-ui` is the SDK's gain example (`sdk/rust/examples/gain`) as a UI with a knob and a fader:

- `build.rs` compiles the module's `.slint` file with the elements' folder under the name `@oscairn`.
- The root `.slint` file imports the elements and exports `Tokens` and `Params` beside its window:
  `export { Tokens, Params }`.
- `main.rs` binds the window (`oscairn_elements::bind!(GainUi)`). It names the parameters it shows, where slot i is
  `Params.slots[i]` and an element's `param: i`, and its UI channels, where level i is `Params.levels[i]` and a meter's
  `channel: i`. It then calls `oscairn_elements::run`.

```
cargo run -p oscairn-example-gain-ui -- --socket <engine.sock> --node <id> [--theme hosts/common/themes/oscairn-light/theme.json]
```

Inside a plugin exported to another host (a DAW, a clap-wrapper standalone), the Rust SDK's `gui::Module` runs the same
program as `<program> --stdio`: it edits that plugin's parameters over its standard input and output, in a floating
window, and exits when the plugin closes them. The plugin's UI channels do not reach it there yet (meters rest at 0).

## Tests

`cargo test --workspace` (ctest's `sdk-elements-rust` in a build with `OSCAIRN_UI`). The tests draw into a buffer, with
no display. They drive the elements with the pointer and the keys, check their pixels against the tokens, the knob's
geometry against the spec, and a theme change, and run the runner against a fake engine on a real socket until the
engine closes it.
