// SPDX-License-Identifier: AGPL-3.0-or-later
//! The raw MIDI reader (`raw_midi_test.cpp`'s cases) on socket pairs in place of devices: messages split across writes, a
//! source that ends closed once and polled no more, and the engine told once that the inputs changed.
#![cfg(all(unix, feature = "host"))]
#![allow(clippy::unwrap_used)]

use oscairn_audio_host::raw_midi::{RawMidiReader, RawMidiSource};
use std::io::{ErrorKind, Read, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

const SOON: Duration = Duration::from_secs(5);

/// This process's CPU time, user and system.
fn cpu_seconds() -> f64 {
    let mut used = std::mem::MaybeUninit::<libc::rusage>::zeroed();
    // SAFETY: getrusage fills the struct it is given.
    let used = unsafe {
        libc::getrusage(libc::RUSAGE_SELF, used.as_mut_ptr());
        used.assume_init()
    };
    let seconds = |t: libc::timeval| t.tv_sec as f64 + t.tv_usec as f64 / 1e6;
    seconds(used.ru_utime) + seconds(used.ru_stime)
}

/// A device's end, saying when it is closed.
struct Source(UnixStream, usize, mpsc::Sender<usize>);
impl AsRawFd for Source {
    fn as_raw_fd(&self) -> RawFd {
        self.0.as_raw_fd()
    }
}
impl Drop for Source {
    fn drop(&mut self) {
        let _ = self.2.send(self.1);
    }
}

#[test]
fn messages_are_joined_and_an_ended_source_is_closed_once() {
    let (closing, closed) = mpsc::channel();
    let (hearing, heard) = mpsc::channel();
    let changes = Arc::new(AtomicUsize::new(0));
    let (mut a, a_device) = UnixStream::pair().unwrap();
    let (mut b, b_device) = UnixStream::pair().unwrap();
    let source = |device: UnixStream, id| -> RawMidiSource {
        device.set_nonblocking(true).unwrap();
        Box::new(Source(device, id, closing.clone()))
    };
    let reader = RawMidiReader::new(
        vec![source(a_device, 0), source(b_device, 1)],
        move |source, bytes| hearing.send((source, bytes.to_vec())).unwrap(),
        vec!["hw:1,0,0".into()],
        || vec!["hw:1,0,0".into()],
        {
            let changes = changes.clone();
            move || {
                changes.fetch_add(1, SeqCst);
            }
        },
        Duration::from_millis(50),
    )
    .unwrap();
    let next = || heard.recv_timeout(SOON).unwrap();

    a.write_all(&[0x90, 60]).unwrap();
    b.write_all(&[0xB0, 1, 64]).unwrap();
    assert_eq!(next(), (1, vec![0xB0, 1, 64]), "the second source's message, by its index");
    a.write_all(&[100, 62, 0xF8, 90]).unwrap();
    assert_eq!([next(), next(), next()], [(0, vec![0x90, 60, 100]), (0, vec![0xF8]), (0, vec![0x90, 62, 90])], "joined, with running status and a clock inside");
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(changes.load(SeqCst), 0, "nothing changing tells the engine nothing");

    a.write_all(&[0x80, 60]).unwrap(); // cut short by the end
    drop(a);
    assert_eq!(closed.recv_timeout(SOON), Ok(0), "an ended source is closed");
    b.write_all(&[2, 3]).unwrap();
    assert_eq!(next(), (1, vec![0xB0, 2, 3]), "another source still read");
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(changes.load(SeqCst), 1, "told once, not again");
    assert!(closed.try_recv().is_err(), "the other is open");
    let before = cpu_seconds();
    std::thread::sleep(Duration::from_millis(300));
    assert!(cpu_seconds() - before < 0.05, "an ended source is not polled again (no spin): {} s", cpu_seconds() - before);
    drop(reader);
    assert_eq!(closed.try_recv(), Ok(1), "the reader closes the source still open when it stops");
    b.set_nonblocking(true).unwrap();
    assert!(b.read(&mut [0; 1]).map_err(|e| e.kind()) != Err(ErrorKind::WouldBlock), "its end is seen");
}

#[test]
fn an_input_plugged_in_is_told_once() {
    let ports = Arc::new(Mutex::new(vec!["hw:1,0,0".to_owned()]));
    let (telling, told) = mpsc::channel();
    let scan = {
        let ports = ports.clone();
        move || ports.lock().unwrap().clone()
    };
    let _reader = RawMidiReader::new(Vec::new(), |_, _| {}, vec!["hw:1,0,0".into()], scan, move || telling.send(()).unwrap(), Duration::from_millis(30)).unwrap();
    assert_eq!(told.recv_timeout(Duration::from_millis(200)), Err(mpsc::RecvTimeoutError::Timeout), "the same inputs: not told");
    ports.lock().unwrap().push("hw:2,0,0".into());
    assert_eq!(told.recv_timeout(SOON), Ok(()));
    assert!(told.recv_timeout(Duration::from_millis(200)).is_err(), "once");
}

/// A pty's near side is a source that fails mid-read when the far side closes (EIO, as an unplugged device's ENODEV).
struct Pty(RawFd, usize, mpsc::Sender<usize>);
impl AsRawFd for Pty {
    fn as_raw_fd(&self) -> RawFd {
        self.0
    }
}
impl Drop for Pty {
    fn drop(&mut self) {
        // SAFETY: the descriptor is this source's own, closed once.
        unsafe { libc::close(self.0) };
        let _ = self.2.send(self.1);
    }
}

#[test]
fn a_source_that_fails_mid_read_is_closed_once_and_the_engine_told_once() {
    // SAFETY: plain pty calls on descriptors this test owns; the slave's name is copied before anything else is called.
    let (master, slave) = unsafe {
        let master = libc::posix_openpt(libc::O_RDWR | libc::O_NOCTTY);
        assert!(master >= 0 && libc::grantpt(master) == 0 && libc::unlockpt(master) == 0, "a pty");
        let name = std::ffi::CStr::from_ptr(libc::ptsname(master)).to_owned();
        let slave = libc::open(name.as_ptr(), libc::O_RDWR | libc::O_NOCTTY);
        assert!(slave >= 0, "the pty's other side");
        libc::fcntl(master, libc::F_SETFL, libc::O_NONBLOCK);
        (master, slave)
    };
    let (closing, closed) = mpsc::channel();
    let (hearing, heard) = mpsc::channel();
    let changes = Arc::new(AtomicUsize::new(0));
    let reader = RawMidiReader::new(
        vec![Box::new(Pty(master, 2, closing)) as RawMidiSource],
        move |source, bytes| hearing.send((source, bytes.to_vec())).unwrap(),
        vec!["hw:1,0,0".into()],
        || vec!["hw:1,0,0".into()],
        {
            let changes = changes.clone();
            move || {
                changes.fetch_add(1, SeqCst);
            }
        },
        Duration::from_millis(50),
    )
    .unwrap();
    // SAFETY: a byte written to the pty's far side, then it is closed.
    unsafe {
        let byte = [0x90u8, 60, 100];
        assert_eq!(libc::write(slave, byte.as_ptr().cast(), byte.len()), 3);
    }
    assert_eq!(heard.recv_timeout(SOON), Ok((0, vec![0x90, 60, 100])));
    // SAFETY: closes the descriptor opened above, once.
    unsafe { libc::close(slave) };
    assert_eq!(closed.recv_timeout(SOON), Ok(2), "a failing source is closed");
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(changes.load(SeqCst), 1, "told once, not again");
    assert!(closed.try_recv().is_err(), "closed once");
    drop(reader);
}
