// SPDX-License-Identifier: AGPL-3.0-or-later
//! The control layer in Rust (RFC 0049 step 4), grown beside the C++ one it replaced and
//! held to that one's answers on the control transcripts (core/control/tests/replay.py).

#[macro_use(eprintln)]
extern crate oscairn_clap_host;
/// For the hosts, whose messages must not end them either.
pub use oscairn_clap_host::eprintln;

pub mod asset_store; // its answer and table, for the tests that lend a worker the store
pub mod files;
mod link;
/// JSON as the C++ reads it, shared with the layout reader (core/layout/rust).
pub use oscairn_layout::json;
pub mod local_socket;
pub mod local_transport;
pub mod osc;
pub mod rpc;
pub mod session;
pub mod start;
mod sys;
/// A process's resident memory (the plugin check watches its widget checker with it).
pub use sys::resident_bytes;
pub mod transcript;

pub use files::repository;
pub use oscairn_engine_core::transport;
pub use local_socket::{LocalClient, LocalServer};
pub use rpc::JsonRpc;
pub use session::Session;
