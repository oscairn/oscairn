// SPDX-License-Identifier: AGPL-3.0-or-later
//! `hosts/audio/WebTransport.{h,cpp}`, `WebTransport_mac.mm` and `WebTransport_win.cpp`: package repositories on the
//! web (RFC 0031) through the system's HTTP(S), called directly: libcurl, or on macOS an ephemeral NSURLSession, which
//! keeps nothing on disk. Both verify certificates as the system does. Every byte fetched is checked by its hash and
//! signature in the control layer; here a server's answer is only bounded (`LIMITS`).
//!
//! It blocks and allocates: for the control layer's package jobs, never the audio thread.

use std::sync::Arc;

#[cfg(all(unix, not(target_os = "macos")))]
#[path = "web_transport/curl.rs"]
mod system;
#[cfg(target_os = "macos")]
#[path = "web_transport/mac.rs"]
mod system;
#[cfg(all(test, unix))]
mod tests;

/// A GET of a URL from a byte (a Range request when not 0), its body to the sink with the status as it arrives, until
/// the sink returns false; the status, or an error when there is no answer. While nothing arrives the sink is asked with no
/// bytes, at least about once a second, so that it can end a stalled fetch. The same type as the Rust control layer's
/// `repository::Transport`, so `repository::set_transport(web_transport::transport())` needs no adapter.
pub type Transport = Arc<dyn Fn(&str, u64, &mut dyn FnMut(i32, &[u8]) -> bool) -> Result<i32, String> + Send + Sync>;

/// `useWebTransport`'s transport. None on Windows, as in the C++: a repository on the web cannot be reached there yet.
/// shortcut: no transport on Windows, port it with WinHTTP (RFC 0041).
pub fn transport() -> Option<Transport> {
    #[cfg(unix)]
    return Some(Arc::new(|url, from, sink| fetch(url, from, sink, &LIMITS)));
    #[cfg(not(unix))]
    None
}

/// What a server may make this device do.
#[cfg(unix)]
struct Limits {
    url: usize,
    redirects: u32,
    /// Bytes of headers in one fetch, its redirects' included.
    headers: usize,
    /// Bytes of a file, what was fetched before (`from`) included.
    body: u64,
    /// Seconds to connect, and seconds without a byte.
    idle: u32,
    /// Seconds in all; a package cut short resumes at the next install.
    whole: u32,
}

/// The connect time and redirects are the C++'s. The body is the control layer's own limit for a package file
/// (`MAX_PIECE_BYTES`), whose callers stop earlier, at the size they expect.
#[cfg(unix)]
const LIMITS: Limits = Limits { url: 8192, redirects: 5, headers: 256 << 10, body: 8 << 30, idle: 15, whole: 6 * 3600 };

#[cfg(unix)]
const TOO_LARGE: &str = "the answer is too large";
#[cfg(unix)]
const TOO_MANY_HEADERS: &str = "the answer's headers are too large";

#[cfg(unix)]
impl Limits {
    /// The most body an answer with this status may carry: a 206 continues at `from`, any other starts over.
    fn room(&self, status: i32, from: u64) -> u64 {
        self.body.saturating_sub(if status == 206 { from } else { 0 })
    }
}

#[cfg(unix)]
fn fetch(url: &str, from: u64, sink: &mut dyn FnMut(i32, &[u8]) -> bool, limits: &Limits) -> Result<i32, String> {
    if url.len() > limits.url {
        return Err("cannot fetch from the web: the address is too long".into());
    }
    if !web_address(url) || url.bytes().any(|c| c < b' ' || c == 127) {
        return Err(format!("cannot reach {url:?}: not an http:// or https:// address"));
    }
    let address = std::ffi::CString::new(url).map_err(|_| format!("cannot reach {url:?}"))?;
    system::fetch(url, &address, from, sink, limits)
}

#[cfg(unix)]
fn web_address(url: &str) -> bool {
    url.split_once("://").is_some_and(|(scheme, _)| scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http"))
}
