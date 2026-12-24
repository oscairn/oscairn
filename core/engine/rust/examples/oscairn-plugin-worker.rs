// SPDX-License-Identifier: AGPL-3.0-or-later
//! The plugin worker for the sanitizer builds (CMake's OSCAIRN_RUST_SANITIZER), linked by rustc, which brings its sanitizer's
//! runtime: rust_worker_main.c's program, linked by the C++ compiler, would bring another one or none.
#![allow(unsafe_code)] // the worker's entry is C's
use oscairn_engine_core as _;
use std::ffi::{c_char, c_int, CString};

extern "C" {
    fn oscairn_plugin_worker_main(argc: c_int, argv: *const *const c_char, sanitized: bool) -> c_int;
}

fn main() {
    let args: Vec<CString> = std::env::args_os().filter_map(|a| CString::new(a.into_encoded_bytes()).ok()).collect();
    let argv: Vec<*const c_char> = args.iter().map(|a| a.as_ptr()).collect();
    // SAFETY: argv holds args' NUL-terminated strings, alive through the call.
    std::process::exit(unsafe { oscairn_plugin_worker_main(argv.len() as c_int, argv.as_ptr(), true) });
}
