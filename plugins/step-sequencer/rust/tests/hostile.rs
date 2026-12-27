// SPDX-License-Identifier: AGPL-3.0-or-later
//! Null pointers from a host get a refusal, not a crash; an unaligned event in a host's list is read; a sample rate
//! past 768 kHz is refused.
use oscairn_plugin::clap_sys::events::*;
use oscairn_plugin::clap_sys::ext::note_ports::*;
use oscairn_plugin::clap_sys::ext::params::*;
use oscairn_plugin::clap_sys::factory::plugin_factory::*;
use oscairn_plugin::clap_sys::plugin::clap_plugin;
use oscairn_plugin::clap_sys::process::CLAP_PROCESS_ERROR;
use oscairn_plugin::sys;
use oscairn_step_sequencer::params;
use std::ffi::{c_void, CStr};
use std::mem::size_of;
use std::ptr::{null, null_mut};

fn create() -> *const clap_plugin {
    // SAFETY: the entry and factory called as a host calls them, with no host table.
    unsafe {
        let entry = &oscairn_step_sequencer::clap_entry;
        assert!((entry.init.unwrap())(c"".as_ptr()));
        let factory = &*(entry.get_factory.unwrap())(CLAP_PLUGIN_FACTORY_ID.as_ptr()).cast::<clap_plugin_factory>();
        let p = (factory.create_plugin.unwrap())(factory, null(), c"org.oscairn.step-sequencer".as_ptr());
        assert!(!p.is_null());
        p
    }
}

/// # Safety
/// `p` is a live plugin; T is the extension's table type.
unsafe fn extension<T>(p: *const clap_plugin, id: &CStr) -> &'static T {
    // SAFETY: the caller's.
    unsafe { &*((*p).get_extension.unwrap())(p, id.as_ptr()).cast::<T>() }
}

#[test]
fn null_pointers_are_refused() {
    let p = create();
    // SAFETY: each call as a host makes it, with a null where a pointer belongs.
    unsafe {
        let plugin = &*p;
        assert!(!(plugin.init.unwrap())(null()));
        assert!((plugin.init.unwrap())(p));
        assert!(!(plugin.activate.unwrap())(null(), 48000.0, 1, 256));
        assert!(!(plugin.activate.unwrap())(p, 1e9, 1, 256));
        assert!((plugin.activate.unwrap())(p, 48000.0, 1, 256));
        (plugin.reset.unwrap())(null());
        assert_eq!((plugin.process.unwrap())(null(), null()), CLAP_PROCESS_ERROR);
        assert_eq!((plugin.process.unwrap())(p, null()), CLAP_PROCESS_ERROR);
        let ps = extension::<clap_plugin_params>(p, CLAP_EXT_PARAMS);
        assert!(!(ps.get_info.unwrap())(p, 0, null_mut()));
        assert!(!(ps.get_value.unwrap())(p, params::id(0), null_mut()));
        let mut v = 0.0;
        assert!(!(ps.get_value.unwrap())(null(), params::id(0), &mut v));
        assert!(!(ps.value_to_text.unwrap())(p, params::id(0), 0.0, null_mut(), 8));
        assert!(!(ps.text_to_value.unwrap())(p, params::REQUESTED_PATTERN, null(), &mut v));
        assert!(!(ps.text_to_value.unwrap())(p, params::REQUESTED_PATTERN, c"B".as_ptr(), null_mut()));
        (ps.flush.unwrap())(null(), null(), null());
        let ports = extension::<clap_plugin_note_ports>(p, CLAP_EXT_NOTE_PORTS);
        assert!(!(ports.get.unwrap())(p, 0, false, null_mut()));
        let lanes = extension::<sys::oscairn_plugin_param_target_lanes>(p, CStr::from_bytes_with_nul(sys::OSCAIRN_EXT_PARAM_TARGET_LANES).unwrap());
        assert!(!(lanes.get.unwrap())(p, 0, null_mut()));
        (plugin.destroy.unwrap())(null());
        (plugin.destroy.unwrap())(p);
    }
}

struct List {
    at: *const clap_event_header,
}
unsafe extern "C" fn size(_: *const clap_input_events) -> u32 {
    1
}
unsafe extern "C" fn get(l: *const clap_input_events, _: u32) -> *const clap_event_header {
    // SAFETY: the test's list.
    unsafe { (*(*l).ctx.cast::<List>()).at }
}

#[test]
fn an_unaligned_parameter_event_is_read() {
    let p = create();
    let e = clap_event_param_value {
        header: clap_event_header {
            size: size_of::<clap_event_param_value>() as u32,
            time: 0,
            space_id: CLAP_CORE_EVENT_SPACE_ID,
            type_: CLAP_EVENT_PARAM_VALUE,
            flags: 0,
        },
        param_id: params::REQUESTED_PATTERN,
        cookie: null_mut(),
        note_id: -1,
        port_index: -1,
        channel: -1,
        key: -1,
        value: 1.0,
    };
    // Aligned for the header (u32), not for the event's f64 value.
    let mut bytes = vec![0u8; size_of::<clap_event_param_value>() + 16];
    let at = (1..16).find(|i| (bytes.as_ptr() as usize + i) % 8 == 4).unwrap();
    // SAFETY: the buffer holds the event from `at`; each call as a host makes it.
    unsafe {
        std::ptr::copy_nonoverlapping(std::ptr::from_ref(&e).cast::<u8>(), bytes.as_mut_ptr().add(at), size_of::<clap_event_param_value>());
        let mut list = List { at: bytes.as_ptr().add(at).cast() };
        let input = clap_input_events { ctx: std::ptr::from_mut(&mut list).cast::<c_void>(), size: Some(size), get: Some(get) };
        assert!(((*p).init.unwrap())(p));
        let ps = extension::<clap_plugin_params>(p, CLAP_EXT_PARAMS);
        (ps.flush.unwrap())(p, &input, null());
        let mut v = 0.0;
        assert!((ps.get_value.unwrap())(p, params::REQUESTED_PATTERN, &mut v));
        assert_eq!(v, 1.0);
        ((*p).destroy.unwrap())(p);
    }
}
