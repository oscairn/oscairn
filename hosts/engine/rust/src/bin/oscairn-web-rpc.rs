// SPDX-License-Identifier: AGPL-3.0-or-later
//! oscairn-json-rpc (core/control/rust/src/bin) fetching package repositories from the web as the engine does: for the
//! repository and preinstall tests over HTTP (hosts/audio/web_rpc_test.cpp in Rust).

#[path = "../../../../../core/control/rust/src/bin/oscairn-json-rpc.rs"]
mod json_rpc;

fn main() -> std::process::ExitCode {
    oscairn_control::repository::set_transport(oscairn_audio_host::web_transport::transport());
    json_rpc::main()
}
