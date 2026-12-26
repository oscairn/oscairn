// SPDX-License-Identifier: AGPL-3.0-or-later
//! `RawMidi.h`'s `RawMidiReader`.

use crate::midi_stream::MidiStream;
use std::io::{pipe, Error, ErrorKind, PipeReader, PipeWriter, Result};
use std::os::fd::{AsRawFd, RawFd};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// An open input, non-blocking: poll() and read() on its descriptor. Dropping it closes it.
pub type RawMidiSource = Box<dyn AsRawFd + Send>;

/// Reads raw MIDI sources on a thread of its own, so the audio and control threads never wait on a device, and cuts each
/// one's bytes into messages (`MidiStream`). A source that ends or fails (a device unplugged) is closed and read no more.
/// Devices coming and going: every `rescan` it lists the inputs with `scan` and calls `changed`, once ever, when the list
/// differs from `seen` (the inputs when it started) or a source ended, so the engine looks at them again; a device that
/// keeps failing cannot spin. ALSA's raw MIDI has no notification of devices, and opening the cards' control devices once a
/// second is cheap. Dropping it stops the thread and closes the sources still open.
pub struct RawMidiReader {
    stop: Option<PipeWriter>,
    thread: Option<JoinHandle<()>>,
}

impl RawMidiReader {
    pub fn new(
        sources: Vec<RawMidiSource>,
        message: impl FnMut(usize, &[u8]) + Send + 'static,
        seen: Vec<String>,
        scan: impl FnMut() -> Vec<String> + Send + 'static,
        changed: impl FnOnce() + Send + 'static,
        rescan: Duration,
    ) -> Result<Self> {
        let (stopping, stop) = pipe()?;
        let sources = sources.into_iter().map(|source| Some((source, MidiStream::new()))).collect();
        let run = move || run(&stopping, sources, message, &seen, scan, changed, rescan);
        let thread = std::thread::Builder::new().name("oscairn-raw-midi".into()).stack_size(512 << 10).spawn(run)?;
        Ok(RawMidiReader { stop: Some(stop), thread: Some(thread) })
    }
}

impl Drop for RawMidiReader {
    fn drop(&mut self) {
        self.stop = None; // the pipe's end wakes the thread's poll
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn run(
    stopping: &PipeReader,
    mut sources: Vec<Option<(RawMidiSource, MidiStream)>>,
    mut message: impl FnMut(usize, &[u8]),
    seen: &[String],
    mut scan: impl FnMut() -> Vec<String>,
    changed: impl FnOnce(),
    rescan: Duration,
) {
    let mut changed = Some(changed);
    let mut lost = false;
    let mut next = Instant::now() + rescan;
    let mut polls = Vec::with_capacity(sources.len() + 1);
    loop {
        let wanted = |fd: RawFd| libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
        polls.clear();
        polls.push(wanted(stopping.as_raw_fd()));
        polls.extend(sources.iter().map(|source| wanted(source.as_ref().map_or(-1, |(source, _)| source.as_raw_fd())))); // -1: passed over
        let wait = next.saturating_duration_since(Instant::now()).as_millis();
        // SAFETY: as many entries as it is told, each an open descriptor or -1.
        let ready = unsafe { libc::poll(polls.as_mut_ptr(), polls.len() as libc::nfds_t, i32::try_from(wait).unwrap_or(i32::MAX)) };
        if ready < 0 && Error::last_os_error().kind() == ErrorKind::Interrupted {
            continue;
        }
        let answered = if ready > 0 { &polls[..] } else { &[] };
        if answered.first().is_some_and(|stop| stop.revents != 0) {
            return;
        }
        for (index, (slot, poll)) in sources.iter_mut().zip(answered.iter().skip(1)).enumerate() {
            let Some((_, stream)) = slot.as_mut().filter(|_| poll.revents != 0) else { continue };
            let mut buffer = [0u8; 256];
            // SAFETY: an open descriptor, and the buffer's own size.
            let read = unsafe { libc::read(poll.fd, buffer.as_mut_ptr().cast(), buffer.len()) };
            if let Some(bytes) = usize::try_from(read).ok().filter(|&n| n > 0).and_then(|n| buffer.get(..n)) {
                stream.feed(bytes, |bytes| message(index, bytes));
                continue;
            }
            let waiting = read < 0 && matches!(Error::last_os_error().kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted);
            if waiting && poll.revents & (libc::POLLERR | libc::POLLNVAL) == 0 {
                continue;
            }
            *slot = None; // ended (unplugged: ENODEV) or failing: read no more, so it cannot spin
            lost = true;
        }
        if Instant::now() >= next {
            next = Instant::now() + rescan;
            if changed.is_some() && (lost || scan() != seen) {
                if let Some(changed) = changed.take() {
                    changed();
                }
            }
        }
    }
}
