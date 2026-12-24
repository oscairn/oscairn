// SPDX-License-Identifier: AGPL-3.0-or-later
//! worker_sleep.cpp with OSCAIRN_WORKER_REST unset (all, the default): see sleep_common/mod.rs. Its own test binary: the engine reads the variable once.
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod common;
#[path = "sleep_common/mod.rs"]
mod sleep;
use common::Res;

#[test]
fn a_plugin_asleep_is_called_only_for_what_wakes_it() -> Res {
    sleep::run("")
}
