// SPDX-License-Identifier: AGPL-3.0-or-later
//! The control layer in Rust (RFC 0049 step 4), grown beside the C++ one in core/control/src and
//! checked against it on the control transcripts (core/control/tests/replay.py).

mod asset_store;
pub mod capi;
pub mod files;
/// JSON as the C++ reads it, shared with the layout reader (core/layout/rust).
pub use oscairn_layout::json;
pub mod local_socket;
pub mod local_transport;
pub mod rpc;
pub mod session;
mod sys;
pub mod transcript;

pub use files::repository;
pub use oscairn_engine_core::transport;
pub use local_socket::{LocalClient, LocalServer};
pub use rpc::JsonRpc;
pub use session::Session;
