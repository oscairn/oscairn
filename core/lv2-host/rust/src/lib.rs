// SPDX-License-Identifier: AGPL-3.0-or-later
//! The LV2 host's URID map (`core/lv2-host/Urids.h`) in Rust.
//!
//! The C++ class maps a URI to a small integer, 1 upward, in the order it is first seen, and back.
//! The host and the plugin share one map per instance; the plugin calls the map and unmap through the
//! `LV2_URID_Map`/`LV2_URID_Unmap` features. Those callbacks are not realtime safe (LV2 permits it):
//! they serialize with a `Mutex`, as the C++'s `std::mutex`, and mapping allocates.
//!
//! The two `extern "C"` functions have the exact signatures of `LV2_URID_Map`'s `map` and
//! `LV2_URID_Unmap`'s `unmap`, so a `Urids` can be handed to a plugin as the feature's handle. They
//! never unwind: a panic is caught and turned into the C++ failure value (0, or a null pointer).

pub mod clap;
pub mod discovery;
pub mod events;
pub mod ffi;
pub mod host;
pub mod lilv;
pub mod load;
pub mod patch;
pub mod ports;
pub mod run;
pub mod state;
pub mod state_bridge;
pub mod state_files;
pub mod worker;

pub use host::Host;
pub use load::load_lv2_plugin;

/// ThreadSanitizer sees only instrumented C/C++ code, not Rust's atomics or Linux futex `Mutex`.
/// Notify it of cross-thread release/acquire handovers in `OSCAIRN_TSAN=1` builds (matching
/// `clap-host/rust/src/host.rs` and `engine/rust/src/worker/mod.rs`).
pub(crate) mod tsan {
    #[cfg(oscairn_tsan)]
    extern "C" {
        fn __tsan_acquire(addr: *mut std::ffi::c_void);
        fn __tsan_release(addr: *mut std::ffi::c_void);
    }

    #[inline(always)]
    pub fn acquire<T>(word: &T) {
        #[cfg(oscairn_tsan)]
        // SAFETY: ThreadSanitizer's runtime is linked into the test/host binary and only records `word`.
        unsafe {
            __tsan_acquire((word as *const T).cast_mut().cast());
        }
        let _ = word;
    }

    #[inline(always)]
    pub fn release<T>(word: &T) {
        #[cfg(oscairn_tsan)]
        // SAFETY: as `acquire`.
        unsafe {
            __tsan_release((word as *const T).cast_mut().cast());
        }
        let _ = word;
    }
}

use std::collections::HashMap;
use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_void};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::Mutex;

/// The map: a URI to its ID and back, safe to call from several threads.
///
/// The IDs start at 1 in first-seen order, as the C++'s `ids_.size() + 1`. `map` of a null URI gives
/// 0; `unmap` of 0 or of an unknown ID gives a null pointer. A returned string's address survives
/// later insertions, as the C++'s `std::map` keys do: the bytes live in their own allocation.
pub struct Urids {
    state: Mutex<State>,
}

struct State {
    names: HashMap<Box<[u8]>, u32>,
    ids: Vec<CString>,
}

impl Urids {
    /// A new, empty map.
    pub fn new() -> Self {
        Urids { state: Mutex::new(State { names: HashMap::new(), ids: Vec::new() }) }
    }

    /// The ID for `uri`, 1 upward in first-seen order, or 0 if the map is full.
    fn map(&self, uri: &[u8]) -> u32 {
        // A poisoned lock is recovered, as the C++ has no poisoning: the map is still usable.
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        tsan::acquire(&self.state);
        let id = if let Some(&id) = state.names.get(uri) {
            id
        } else if state.ids.len() >= u32::MAX as usize {
            // The C++ stops at `numeric_limits<LV2_URID>::max()`; ids grow by one, so `>=` is the same.
            0
        } else {
            let id = state.ids.len() as u32 + 1;
            // A URI from a plugin is a C string, so it holds no interior NUL: `CString::new` cannot fail.
            let owned = CString::new(uri).unwrap_or_default();
            state.names.insert(uri.into(), id);
            state.ids.push(owned);
            id
        };
        tsan::release(&self.state);
        id
    }

    /// The ID for `uri`, 1 upward in first-seen order, as the C++'s `urids(uri)`.
    pub fn urid(&self, uri: &str) -> u32 {
        self.map(uri.as_bytes())
    }

    /// The string for `id`, or a null pointer for 0 or an unknown ID. The address is stable.
    fn unmap(&self, id: u32) -> *const c_char {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        tsan::acquire(&self.state);
        let ptr = if id != 0 && (id as usize) <= state.ids.len() {
            state.ids[id as usize - 1].as_ptr()
        } else {
            std::ptr::null()
        };
        tsan::release(&self.state);
        ptr
    }
}

impl Default for Urids {
    fn default() -> Self {
        Self::new()
    }
}

/// `LV2_URID_Map`'s `map`: the URI for `handle`, or 0 for a null URI or on failure. Never unwinds.
///
/// # Safety
/// `handle` must be null or point to a live `Urids`, and `uri` must be null or a NUL-terminated C
/// string that stays valid for the call.
pub unsafe extern "C" fn map(handle: *mut c_void, uri: *const c_char) -> u32 {
    catch_unwind(AssertUnwindSafe(|| {
        if handle.is_null() || uri.is_null() {
            return 0;
        }
        let urids = &*(handle as *const Urids);
        urids.map(CStr::from_ptr(uri).to_bytes()) // any bytes, as the C++'s std::string: a URI need not be UTF-8
    }))
    .unwrap_or(0)
}

/// `LV2_URID_Unmap`'s `unmap`: the string for `id`, or a null pointer for 0 or an unknown ID. Never
/// unwinds.
///
/// # Safety
/// `handle` must be null or point to a live `Urids` that outlives every returned string.
pub unsafe extern "C" fn unmap(handle: *mut c_void, id: u32) -> *const c_char {
    catch_unwind(AssertUnwindSafe(|| {
        if handle.is_null() {
            return std::ptr::null();
        }
        let urids = &*(handle as *const Urids);
        urids.unmap(id)
    }))
    .unwrap_or(std::ptr::null())
}
