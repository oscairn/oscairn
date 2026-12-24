// SPDX-License-Identifier: AGPL-3.0-or-later
//! `WebTransport.cpp`: libcurl, which verifies certificates against the system's CA bundle.

use super::{Limits, TOO_LARGE, TOO_MANY_HEADERS};
use std::ffi::{c_char, c_int, c_long, c_void, CStr, CString};
use std::sync::LazyLock;

// curl/curl.h's, fixed by libcurl's ABI.
const GLOBAL_DEFAULT: c_long = 3;
const OK: c_int = 0;
const WRITE_ERROR: c_int = 23;
const ABORTED_BY_CALLBACK: c_int = 42;
const RESPONSE_CODE: c_int = 0x20_0002;
const LOW_SPEED_LIMIT: c_int = 19;
const LOW_SPEED_TIME: c_int = 20;
const NOPROGRESS: c_int = 43;
const FOLLOWLOCATION: c_int = 52;
const MAXREDIRS: c_int = 68;
const NOSIGNAL: c_int = 99;
const TIMEOUT_MS: c_int = 155;
const CONNECTTIMEOUT_MS: c_int = 156;
// The bit mask, not the _STR option that replaces it: that is 7.85's, and Ubuntu 22.04 has 7.81.
const PROTOCOLS: c_int = 181;
const HTTP_AND_HTTPS: c_long = 1 | 2;
const WRITEDATA: c_int = 10001;
const URL: c_int = 10002;
const RANGE: c_int = 10007;
const HEADERDATA: c_int = 10029;
const XFERINFODATA: c_int = 10057;
const WRITEFUNCTION: c_int = 20011;
const HEADERFUNCTION: c_int = 20079;
const XFERINFOFUNCTION: c_int = 20219;

type Callback = unsafe extern "C" fn(*mut c_char, usize, usize, *mut c_void) -> usize;
type Progress = unsafe extern "C" fn(*mut c_void, i64, i64, i64, i64) -> c_int;

#[link(name = "curl")]
extern "C" {
    fn curl_global_init(flags: c_long) -> c_int;
    fn curl_easy_init() -> *mut c_void;
    fn curl_easy_cleanup(easy: *mut c_void);
    fn curl_easy_setopt(easy: *mut c_void, option: c_int, ...) -> c_int;
    fn curl_easy_getinfo(easy: *mut c_void, info: c_int, ...) -> c_int;
    fn curl_easy_perform(easy: *mut c_void) -> c_int;
}

struct Easy(*mut c_void);

impl Easy {
    fn status(&self) -> i32 {
        let mut status: c_long = 0;
        // SAFETY: a live handle; RESPONSE_CODE writes one long.
        unsafe { curl_easy_getinfo(self.0, RESPONSE_CODE, &mut status as *mut c_long) };
        i32::try_from(status).unwrap_or(0)
    }
}

impl Drop for Easy {
    fn drop(&mut self) {
        // SAFETY: the handle curl_easy_init gave, freed once.
        unsafe { curl_easy_cleanup(self.0) };
    }
}

struct Download<'a> {
    easy: &'a Easy,
    sink: &'a mut dyn FnMut(i32, &[u8]) -> bool,
    limits: &'a Limits,
    from: u64,
    headers: usize,
    body: u64,
    refused: Option<&'static str>,
}

/// The body as it arrives. Returning less than was given stops the transfer: the sink had enough, or a limit is passed.
unsafe extern "C" fn received(data: *mut c_char, size: usize, count: usize, user: *mut c_void) -> usize {
    // SAFETY: `user` is the Download `fetch` keeps on its stack through curl_easy_perform, which calls back on that
    // thread, one callback at a time.
    let d = unsafe { &mut *user.cast::<Download>() };
    let n = size.saturating_mul(count);
    let status = d.easy.status();
    d.body = d.body.saturating_add(n as u64);
    if d.body > d.limits.room(status, d.from) {
        d.refused = Some(TOO_LARGE);
        return 0;
    }
    // SAFETY: libcurl's `n` bytes at `data`, which may be null only when there are none.
    let bytes = if n == 0 { &[] } else { unsafe { std::slice::from_raw_parts(data.cast::<u8>(), n) } };
    if (d.sink)(status, bytes) {
        n
    } else {
        0
    }
}

unsafe extern "C" fn header(_: *mut c_char, size: usize, count: usize, user: *mut c_void) -> usize {
    // SAFETY: as `received`.
    let d = unsafe { &mut *user.cast::<Download>() };
    let n = size.saturating_mul(count);
    d.headers = d.headers.saturating_add(n);
    if d.headers > d.limits.headers {
        d.refused = Some(TOO_MANY_HEADERS);
        return 0;
    }
    n
}

/// Called through the whole transfer, about once a second while nothing arrives: the sink may have had enough.
unsafe extern "C" fn waiting(user: *mut c_void, _: i64, _: i64, _: i64, _: i64) -> c_int {
    // SAFETY: as `received`.
    let d = unsafe { &mut *user.cast::<Download>() };
    c_int::from(!(d.sink)(d.easy.status(), &[]))
}

pub(super) fn fetch(url: &str, address: &CStr, from: u64, sink: &mut dyn FnMut(i32, &[u8]) -> bool, limits: &Limits) -> Result<i32, String> {
    // SAFETY: called once, before any other call of libcurl here.
    static INITIALIZED: LazyLock<bool> = LazyLock::new(|| unsafe { curl_global_init(GLOBAL_DEFAULT) } == OK);
    if !*INITIALIZED {
        return Err("cannot start libcurl".into());
    }
    // SAFETY: libcurl is initialized.
    let easy = Easy(unsafe { curl_easy_init() });
    if easy.0.is_null() {
        return Err("cannot start libcurl".into());
    }
    let range = CString::new(format!("{from}-")).map_err(|_| "cannot start libcurl")?;
    let mut download = Download { easy: &easy, sink, limits, from, headers: 0, body: 0, refused: None };
    let user: *mut c_void = (&raw mut download).cast();
    let numbers = [
        (CONNECTTIMEOUT_MS, c_long::from(limits.idle) * 1000),
        (LOW_SPEED_LIMIT, 1),
        (LOW_SPEED_TIME, c_long::from(limits.idle)),
        (TIMEOUT_MS, c_long::from(limits.whole) * 1000),
        (FOLLOWLOCATION, 1), // release downloads redirect to another host
        (MAXREDIRS, c_long::from(limits.redirects)),
        (NOSIGNAL, 1),
        (NOPROGRESS, 0),
        (PROTOCOLS, HTTP_AND_HTTPS), // redirects too
    ];
    // SAFETY: a live handle, each option with the type it takes (a long; a string, which libcurl copies; a callback; a
    // pointer to `download`, which outlives the transfer).
    let set = unsafe {
        numbers.iter().all(|&(option, value)| curl_easy_setopt(easy.0, option, value) == OK)
            && curl_easy_setopt(easy.0, URL, address.as_ptr()) == OK
            && (from == 0 || curl_easy_setopt(easy.0, RANGE, range.as_ptr()) == OK)
            && curl_easy_setopt(easy.0, WRITEFUNCTION, received as Callback) == OK
            && curl_easy_setopt(easy.0, WRITEDATA, user) == OK
            && curl_easy_setopt(easy.0, HEADERFUNCTION, header as Callback) == OK
            && curl_easy_setopt(easy.0, HEADERDATA, user) == OK
            && curl_easy_setopt(easy.0, XFERINFOFUNCTION, waiting as Progress) == OK
            && curl_easy_setopt(easy.0, XFERINFODATA, user) == OK
    };
    if !set {
        return Err("cannot start libcurl".into());
    }
    // SAFETY: a live handle, set up above; `download` is touched only through `user` until this returns.
    let result = unsafe { curl_easy_perform(easy.0) };
    if let Some(why) = download.refused {
        return Err(format!("cannot reach {url}: {why}"));
    }
    // A sink that stopped the transfer is not a failure; one that could not reach the server is.
    if ![OK, WRITE_ERROR, ABORTED_BY_CALLBACK].contains(&result) {
        return Err(format!("cannot reach {url}"));
    }
    Ok(easy.status())
}
