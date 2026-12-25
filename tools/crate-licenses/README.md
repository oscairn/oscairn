# Licenses crates leave out of their archives

A desktop release holds the license text of every crate linked into it (`Licenses/Rust-crates.txt`), read by
[`os/scripts/crate-licenses.py`](../../os/scripts/crate-licenses.py) from the crates' own archives as the app is built.
The crates of a few repositories are published without theirs; the files here are those, unchanged, from each repository:

| File | From |
| --- | --- |
| `clipboard-win.txt` | `LICENSE` of [DoumanAsh/clipboard-win](https://github.com/DoumanAsh/clipboard-win) |
| `dasp.txt` | `LICENSE-MIT` of [RustAudio/dasp](https://github.com/RustAudio/dasp), which `dasp_sample` names as `rustaudio/sample` |
| `dispatch.txt` | `LICENSE.txt` of [SSheldon/rust-objc](https://github.com/SSheldon/rust-objc), by the same author: `rust-dispatch` states MIT and has no license file |
| `lyon.txt` | `LICENSE-MIT` of [nical/lyon](https://github.com/nical/lyon) |
| `objc2.txt` | `LICENSE-MIT.txt` of [madsmtm/objc2](https://github.com/madsmtm/objc2) |
| `profiling.txt` | `LICENSE-MIT` of [aclysma/profiling](https://github.com/aclysma/profiling) |
| `rspirv.txt` | `LICENSE` of [gfx-rs/rspirv](https://github.com/gfx-rs/rspirv) |
| `taffy.txt` | `LICENSE` of [DioxusLabs/taffy](https://github.com/DioxusLabs/taffy) |

When the build stops with "no license text for" a crate, find its text in the crate's repository, add it here and to this
table, and name the repository, as the crate's `Cargo.toml` states it, in `SUPPLIED` in the script.
