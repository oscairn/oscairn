// SPDX-License-Identifier: AGPL-3.0-or-later
//! The UI's side of the device's compositor (ui/compositor, docs/rust-ui.md "The device's compositor"): which app's
//! surface is in front, asked and told over a pair of datagram sockets the compositor made (OSCAIRN_COMPOSITOR_FD; the
//! messages are in ui/compositor/src/control.rs). Without it (a desktop, or the UI straight on the display) no app is
//! ever in front and nothing is sent.

use crate::nav::Action;
use serde_json::{json, Value};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::net::UnixDatagram;

/// The socket the compositor handed this program, taken once, before any thread or child starts: no child gets it.
pub fn inherited() -> Option<UnixDatagram> {
    let fd: RawFd = std::env::var("OSCAIRN_COMPOSITOR_FD").ok()?.parse().ok().filter(|&fd| fd > 2)?;
    std::env::remove_var("OSCAIRN_COMPOSITOR_FD");
    // SAFETY: fcntl only marks the descriptor (an error when it is not open).
    if unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) } < 0 {
        return None;
    }
    // SAFETY: open (checked above), and this program's alone: the compositor names it to nobody else.
    Some(unsafe { OwnedFd::from_raw_fd(fd) }.into())
}

#[derive(Default)]
pub struct Compositor {
    socket: Option<UnixDatagram>,
    /// The app surface in front, 0: this UI.
    pub front: u32,
    /// Each app surface open and the process it is of, in the order they came.
    pub windows: Vec<(u32, i32)>,
    /// The height of the top bar as last told, in the display's pixels.
    bar: i32,
}

impl Compositor {
    /// The compositor at the other end of `socket`; `heard` takes each of its messages, on a thread of its own.
    pub fn attach(socket: UnixDatagram, heard: impl Fn(Value) + Send + 'static) -> std::io::Result<Compositor> {
        let reader = socket.try_clone()?;
        std::thread::Builder::new().name("compositor".into()).spawn(move || {
            let mut message = vec![0; 1 << 16];
            while let Ok(n) = reader.recv(&mut message) {
                if n == 0 {
                    return;
                }
                if let Ok(v) = serde_json::from_slice(&message[..n]) {
                    heard(v);
                }
            }
        })?;
        socket.set_nonblocking(false)?;
        Ok(Compositor { socket: Some(socket), ..Compositor::default() })
    }

    /// Whether there is a compositor, so that other programs can be shown.
    pub fn running(&self) -> bool {
        self.socket.is_some()
    }

    /// Never waits: a compositor that reads nothing more drops what is said, the UI thread goes on. (The reader thread's
    /// copy of the socket shares its blocking mode, so this send alone is told not to wait.)
    fn say(&self, message: Value) {
        if let Some(s) = &self.socket {
            let text = message.to_string();
            // SAFETY: the socket's open descriptor, and `text`'s bytes alive for the call.
            if unsafe { libc::send(s.as_raw_fd(), text.as_ptr().cast(), text.len(), libc::MSG_DONTWAIT) } < 0 {
                eprintln!("oscairn-ui: the compositor does not answer: {}", std::io::Error::last_os_error());
            }
        }
    }

    /// The most frames a second, the profile's.
    pub fn frame_rate(&self, fps: u32) {
        self.say(json!({ "fps": fps }));
    }

    /// Where an app's surface starts: below a bar of this many pixels.
    pub fn bar(&mut self, pixels: i32) {
        if self.bar != pixels {
            self.bar = pixels;
            self.say(json!({ "bar": pixels }));
        }
    }

    /// Shows an app's surface (0: none, this UI whole).
    pub fn show(&mut self, id: u32) {
        self.front = id;
        self.say(json!({ "front": id }));
    }

    /// The window opened last by the process group `group`, which an app and what it starts are in (apps/host.rs).
    pub fn window_of(&self, group: i32) -> Option<u32> {
        // SAFETY: getpgid only reads; for a process that is gone it is -1, no app's group.
        self.windows.iter().rev().find(|w| group > 0 && unsafe { libc::getpgid(w.1) } == group).map(|w| w.0)
    }

    /// The panel's navigation while an app is in front: Cancel comes back to this UI (the app stays open, a tile on
    /// Home); the rest are the app's, as keys.
    pub fn act(&mut self, action: Action) {
        let (key, times) = match action {
            Action::Cancel(_) => return self.show(0),
            // The top bar's pane, moved by a panel's left and right buttons.
            Action::Move { pane: Some(2..), by } => (if by < 0 { "left" } else { "right" }, by.unsigned_abs()),
            Action::Move { by, .. } => (if by < 0 { "up" } else { "down" }, by.unsigned_abs()),
            Action::Arrow { dx, dy: 0 } => (if dx < 0 { "left" } else { "right" }, dx.unsigned_abs()),
            Action::Arrow { dy, .. } => (if dy < 0 { "up" } else { "down" }, dy.unsigned_abs()),
            Action::Page(by) => (if by < 0 { "page-prev" } else { "page-next" }, by.unsigned_abs()),
            Action::End(by) => (if by < 0 { "first" } else { "last" }, 1),
            Action::Confirm(_) => ("ok", 1),
            Action::Reset => ("reset", 1),
        };
        // A fast turn of the dial at most; the app would only be behind.
        for _ in 0..times.min(20) {
            self.say(json!({ "key": key }));
        }
    }
}

/// The surfaces a message of the compositor's names, each with its process; none for one whose process is not known.
pub fn windows(message: &Value) -> Vec<(u32, i32)> {
    let list = message["apps"].as_array().into_iter().flatten();
    list.filter_map(|a| Some((u32::try_from(a["id"].as_u64()?).ok().filter(|&id| id != 0)?, i32::try_from(a["pid"].as_u64()?).ok().filter(|&pid| pid != 0)?))).collect()
}

/// The apps a message of the compositor's names: each surface's number and title.
pub fn apps(message: &Value) -> Vec<(u32, String)> {
    let list = message["apps"].as_array().into_iter().flatten();
    list.filter_map(|a| Some((u32::try_from(a["id"].as_u64()?).ok().filter(|&id| id != 0)?, a["title"].as_str()?.to_string()))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A compositor that reads nothing more never holds the UI thread up.
    #[test]
    fn saying_never_waits_for_the_compositor() {
        let (ours, _theirs) = UnixDatagram::pair().unwrap();
        let c = Compositor::attach(ours, |_| {}).unwrap();
        let (done, said) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for _ in 0..100_000 {
                c.frame_rate(60);
            }
            let _ = done.send(());
        });
        assert!(said.recv_timeout(std::time::Duration::from_secs(10)).is_ok(), "the sends waited for a full queue");
    }
}
