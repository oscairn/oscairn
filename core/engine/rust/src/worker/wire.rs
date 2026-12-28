// SPDX-License-Identifier: AGPL-3.0-or-later
//! The control socket's messages (Worker.h): length-prefixed, each field little-endian as the machine lays it out, and
//! the request and reply codes the engine and the worker share.
use super::sys::{self, Socket};

// Requests.
pub const INIT: u8 = crate::bindings::oscairn_worker_op_OSCAIRN_WORKER_INIT as u8;
pub const SERVICE: u8 = crate::bindings::oscairn_worker_op_OSCAIRN_WORKER_SERVICE as u8;
pub const SET_PARAMETER: u8 = crate::bindings::oscairn_worker_op_OSCAIRN_WORKER_SET_PARAMETER as u8;
pub const GESTURE: u8 = crate::bindings::oscairn_worker_op_OSCAIRN_WORKER_GESTURE as u8;
pub const PARAMETER_TEXT: u8 = crate::bindings::oscairn_worker_op_OSCAIRN_WORKER_PARAMETER_TEXT as u8;
pub const SAVE_STATE: u8 = crate::bindings::oscairn_worker_op_OSCAIRN_WORKER_SAVE_STATE as u8;
pub const LOAD_STATE: u8 = crate::bindings::oscairn_worker_op_OSCAIRN_WORKER_LOAD_STATE as u8;
pub const SHUTDOWN: u8 = crate::bindings::oscairn_worker_op_OSCAIRN_WORKER_SHUTDOWN as u8;
pub const CREATE_EFFECT_CONTEXT: u8 = crate::bindings::oscairn_worker_op_OSCAIRN_WORKER_CREATE_EFFECT_CONTEXT as u8;
pub const DESTROY_NODE: u8 = crate::bindings::oscairn_worker_op_OSCAIRN_WORKER_DESTROY_NODE as u8;
pub const EFFECT_RESOURCES: u8 = crate::bindings::oscairn_worker_op_OSCAIRN_WORKER_EFFECT_RESOURCES as u8;
pub const SOUND_CONTEXTS: u8 = crate::bindings::oscairn_worker_op_OSCAIRN_WORKER_SOUND_CONTEXTS as u8;
pub const PREPARE_SOUND: u8 = crate::bindings::oscairn_worker_op_OSCAIRN_WORKER_PREPARE_SOUND as u8;
pub const SELECT_SOUND: u8 = crate::bindings::oscairn_worker_op_OSCAIRN_WORKER_SELECT_SOUND as u8;
pub const DISCARD_SOUND: u8 = crate::bindings::oscairn_worker_op_OSCAIRN_WORKER_DISCARD_SOUND as u8;
pub const SAVE_SNAPSHOT: u8 = crate::bindings::oscairn_worker_op_OSCAIRN_WORKER_SAVE_SNAPSHOT as u8;
pub const LOAD_SNAPSHOT: u8 = crate::bindings::oscairn_worker_op_OSCAIRN_WORKER_LOAD_SNAPSHOT as u8;
pub const ASSET_DEPENDENCIES: u8 = crate::bindings::oscairn_worker_op_OSCAIRN_WORKER_ASSET_DEPENDENCIES as u8;
pub const LOAD_PRESET: u8 = crate::bindings::oscairn_worker_op_OSCAIRN_WORKER_LOAD_PRESET as u8;
pub const MEMORY: u8 = crate::bindings::oscairn_worker_op_OSCAIRN_WORKER_MEMORY as u8;
pub const SET_MEMORY_ROOM: u8 = crate::bindings::oscairn_worker_op_OSCAIRN_WORKER_SET_MEMORY_ROOM as u8;
pub const WINDOW: u8 = crate::bindings::oscairn_worker_op_OSCAIRN_WORKER_WINDOW as u8;
pub const RESET: u8 = crate::bindings::oscairn_worker_op_OSCAIRN_WORKER_RESET as u8;
pub const PREPARE_SNAPSHOT: u8 = crate::bindings::oscairn_worker_op_OSCAIRN_WORKER_PREPARE_SNAPSHOT as u8;
pub const CHOKE_RETIRING: u8 = crate::bindings::oscairn_worker_op_OSCAIRN_WORKER_CHOKE_RETIRING as u8;
pub const SAVE_SOUND: u8 = crate::bindings::oscairn_worker_op_OSCAIRN_WORKER_SAVE_SOUND as u8;
pub const SOUND_VALUES: u8 = crate::bindings::oscairn_worker_op_OSCAIRN_WORKER_SOUND_VALUES as u8;
pub const RECONFIGURE: u8 = crate::bindings::oscairn_worker_op_OSCAIRN_WORKER_RECONFIGURE as u8;
pub const LOAD: u8 = crate::bindings::oscairn_worker_op_OSCAIRN_WORKER_LOAD as u8;
pub const ACTIVE_OUTPUTS: u8 = crate::bindings::oscairn_worker_op_OSCAIRN_WORKER_ACTIVE_OUTPUTS as u8;
pub const EVENT: u8 = crate::bindings::oscairn_worker_op_OSCAIRN_WORKER_EVENT as u8;
pub const SET_ITEM: u8 = crate::bindings::oscairn_worker_op_OSCAIRN_WORKER_SET_ITEM as u8;
pub const GET_ITEM: u8 = crate::bindings::oscairn_worker_op_OSCAIRN_WORKER_GET_ITEM as u8;
pub const HAS_ITEM_CHOICE: u8 = crate::bindings::oscairn_worker_op_OSCAIRN_WORKER_HAS_ITEM_CHOICE as u8;
pub const WIDGET_FEED: u8 = crate::bindings::oscairn_worker_op_OSCAIRN_WORKER_WIDGET_FEED as u8;
pub const UI_CHANNELS: u8 = crate::bindings::oscairn_worker_op_OSCAIRN_WORKER_UI_CHANNELS as u8;
pub const UI_READ: u8 = crate::bindings::oscairn_worker_op_OSCAIRN_WORKER_UI_READ as u8;
pub const UI_SEND: u8 = crate::bindings::oscairn_worker_op_OSCAIRN_WORKER_UI_SEND as u8;
// Replies, and the worker's requests to the engine (enum oscairn_worker_reply).
pub const FAILED: u8 = crate::bindings::oscairn_worker_reply_OSCAIRN_WORKER_FAILED as u8;
pub const DONE: u8 = crate::bindings::oscairn_worker_reply_OSCAIRN_WORKER_DONE as u8;
pub const RESOLVE_ASSET: u8 = crate::bindings::oscairn_worker_reply_OSCAIRN_WORKER_RESOLVE_ASSET as u8;
pub const RESERVE: u8 = crate::bindings::oscairn_worker_reply_OSCAIRN_WORKER_RESERVE as u8;
pub const INVALID: u8 = crate::bindings::oscairn_worker_reply_OSCAIRN_WORKER_INVALID as u8;
pub const CREATE_ASSET: u8 = crate::bindings::oscairn_worker_reply_OSCAIRN_WORKER_CREATE_ASSET as u8;
pub const LIBRARY_ROOT: u8 = crate::bindings::oscairn_worker_reply_OSCAIRN_WORKER_LIBRARY_ROOT as u8;
pub const RESOLVE_SAMPLE: u8 = crate::bindings::oscairn_worker_reply_OSCAIRN_WORKER_RESOLVE_SAMPLE as u8;
pub const ITEMS: u8 = crate::bindings::oscairn_worker_reply_OSCAIRN_WORKER_ITEMS as u8;

#[derive(Default)]
pub struct Writer(pub Vec<u8>);
impl Writer {
    pub fn u8(&mut self, v: u8) -> &mut Self {
        self.0.push(v);
        self
    }
    pub fn u32(&mut self, v: u32) -> &mut Self {
        self.0.extend_from_slice(&v.to_ne_bytes());
        self
    }
    pub fn u64(&mut self, v: u64) -> &mut Self {
        self.0.extend_from_slice(&v.to_ne_bytes());
        self
    }
    pub fn f64(&mut self, v: f64) -> &mut Self {
        self.0.extend_from_slice(&v.to_ne_bytes());
        self
    }
    pub fn str(&mut self, v: &[u8]) -> &mut Self {
        self.u32(v.len() as u32);
        self.0.extend_from_slice(v);
        self
    }
    pub fn bytes(&mut self, v: &[u8]) -> &mut Self {
        self.0.extend_from_slice(v);
        self
    }
}

/// A message read field by field; a short one fails as Worker.h's Reader throws.
pub struct Reader {
    pub data: Vec<u8>,
    pub at: usize,
}
pub type Wire<T> = Result<T, String>;
impl Reader {
    pub fn new(data: Vec<u8>) -> Reader {
        Reader { data, at: 0 }
    }
    fn take(&mut self, n: usize) -> Wire<&[u8]> {
        if self.data.len() - self.at < n {
            return Err("Truncated worker message".into());
        }
        self.at += n;
        Ok(&self.data[self.at - n..self.at])
    }
    pub fn u8(&mut self) -> Wire<u8> {
        Ok(self.take(1)?[0])
    }
    pub fn u32(&mut self) -> Wire<u32> {
        Ok(u32::from_ne_bytes(self.take(4)?.try_into().unwrap_or_default()))
    }
    pub fn u64(&mut self) -> Wire<u64> {
        Ok(u64::from_ne_bytes(self.take(8)?.try_into().unwrap_or_default()))
    }
    pub fn f64(&mut self) -> Wire<f64> {
        Ok(f64::from_ne_bytes(self.take(8)?.try_into().unwrap_or_default()))
    }
    /// A record count, refused when the rest cannot hold that many records of at least `minimum` bytes.
    pub fn count(&mut self, minimum: usize) -> Wire<u32> {
        let n = self.u32()?;
        if n as usize > (self.data.len() - self.at) / minimum {
            return Err("Worker sent an impossible count".into());
        }
        Ok(n)
    }
    pub fn str(&mut self) -> Wire<String> {
        let n = self.u32()? as usize;
        Ok(String::from_utf8_lossy(self.take(n)?).into_owned())
    }
    pub fn raw(&mut self) -> Wire<Vec<u8>> {
        let n = self.u32()? as usize;
        Ok(self.take(n)?.to_vec())
    }
    pub fn bytes(&mut self, n: usize) -> Wire<&[u8]> {
        self.take(n)
    }
}

/// Throws (Err) on a closed or failed socket.
pub fn send(socket: Socket, message: &[u8]) -> Wire<()> {
    sys::write_all(socket, &(message.len() as u32).to_ne_bytes())?;
    sys::write_all(socket, message)
}
/// As send, the whole message by `deadline` (sys::steady_ns): the engine's, to a worker that may stop reading.
pub fn send_by(socket: Socket, message: &[u8], deadline: i64) -> Wire<()> {
    sys::write_by(socket, &(message.len() as u32).to_ne_bytes(), deadline)?;
    sys::write_by(socket, message, deadline)
}
/// As receive, the whole message by `deadline` (sys::steady_ns), however slowly its bytes come: the engine's, whose
/// per-receive timeout alone a worker sending a byte at a time never meets.
pub fn receive_by(socket: Socket, deadline: i64) -> Wire<Vec<u8>> {
    let read = |mut data: &mut [u8]| -> Wire<()> {
        while !data.is_empty() {
            let left = (deadline - sys::steady_ns() + 999_999) / 1_000_000;
            match if left > 0 { sys::poll_in(socket, left.min(i64::from(i32::MAX)) as _) } else { Ok(0) } {
                Ok(0) => return Err("Plugin worker did not answer in time".into()),
                Err(true) => continue, // EINTR
                _ => {}                // readable, or an error the receive names
            }
            let n = sys::read_some(socket, data)?;
            data = &mut data[n..];
        }
        Ok(())
    };
    let mut n = [0u8; 4];
    read(&mut n)?;
    let n = u32::from_ne_bytes(n) as usize;
    if n > 64 << 20 {
        return Err("Plugin worker message too large".into());
    }
    let mut data = vec![0u8; n];
    read(&mut data)?;
    Ok(data)
}
/// One message, at most 64 MiB.
pub fn receive(socket: Socket) -> Wire<Vec<u8>> {
    let mut n = [0u8; 4];
    sys::read_all(socket, &mut n)?;
    let n = u32::from_ne_bytes(n) as usize;
    if n > 64 << 20 {
        return Err("Plugin worker message too large".into());
    }
    let mut data = vec![0u8; n];
    sys::read_all(socket, &mut data)?;
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A record count the rest of the reply cannot hold is refused before anything is sized by it.
    #[test]
    fn a_count_the_reply_cannot_hold_is_refused() {
        let refused = |n: u32, records: usize| {
            let mut w = Writer(Vec::new());
            w.u32(n);
            w.0.extend(std::iter::repeat_n(b'x', records * 16));
            Reader::new(w.0).count(16).is_err()
        };
        assert!(refused(u32::MAX, 0), "the largest count was accepted");
        assert!(refused(3, 2), "a count past the reply's end was accepted");
        assert!(!refused(2, 2), "a count the reply holds was refused");
    }
}
