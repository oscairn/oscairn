//! oscairn-core-bench: the engine core's voice budget, timed per block (core/engine/rust/src/bench.rs).
//!   oscairn-core-bench [--check] [blocks]

fn main() {
    oscairn_engine_core::bench::run_main();
}
