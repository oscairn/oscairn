// SPDX-License-Identifier: AGPL-3.0-or-later
//! MIDI from Android's MidiManager to the audio thread. midir's AMidi backend (through oscairn-audio-device) reads
//! each open port on a thread of its own and hands over raw packets: a packet may hold several messages, half of
//! one, running status or SysEx. Each port cuts its bytes into whole messages and queues the short ones; the audio
//! callback takes them without a lock or an allocation.
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering::*};
use std::sync::Arc;

// The engine's own byte-stream parser (hosts/audio), shared as a file: that crate does not build for Android.
#[path = "../../../audio/rust/src/midi_stream.rs"]
mod midi_stream;
use midi_stream::MidiStream;

/// The messages queued for the audio thread at most; more are dropped until it takes them.
pub const MIDI_MESSAGES: usize = 1024;

/// One short MIDI message (1 to 3 bytes, unused ones 0) and its time in microseconds, as midir gives it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Short {
    pub time: u64,
    pub bytes: [u8; 3],
    pub len: u8,
}

/// One port's messages: its midir thread writes, the audio thread reads. One writer (the [`Port`] that made it, which
/// is not `Clone`) and one reader, so atomics alone keep it whole.
pub struct Queue {
    slots: [(AtomicU64, AtomicU32); MIDI_MESSAGES],
    written: AtomicUsize,
    read: AtomicUsize,
    dropped: AtomicU64,
}

impl Queue {
    /// Queues one short message; false (and counted as dropped) for SysEx, of any length, or when the queue is full.
    fn push(&self, time: u64, message: &[u8]) -> bool {
        let written = self.written.load(Relaxed);
        if !(1..=3).contains(&message.len()) || message[0] == 0xF0 || written.wrapping_sub(self.read.load(Acquire)) >= MIDI_MESSAGES {
            self.dropped.fetch_add(1, Relaxed);
            return false;
        }
        let packed = message.iter().enumerate().fold(u32::from(message.len() as u8) << 24, |word, (i, &b)| word | u32::from(b) << (8 * i));
        let (slot_time, slot) = &self.slots[written % MIDI_MESSAGES];
        slot_time.store(time, Relaxed);
        slot.store(packed, Relaxed);
        self.written.store(written.wrapping_add(1), Release);
        true
    }

    /// The messages waiting, at most `out.len()`: how many were taken. The audio thread's, allocating nothing.
    pub fn take(&self, out: &mut [Short]) -> usize {
        let read = self.read.load(Relaxed);
        let count = self.written.load(Acquire).wrapping_sub(read).min(out.len());
        for (i, short) in out[..count].iter_mut().enumerate() {
            let (time, word) = &self.slots[read.wrapping_add(i) % MIDI_MESSAGES];
            let word = word.load(Relaxed);
            *short = Short { time: time.load(Relaxed), bytes: [word as u8, (word >> 8) as u8, (word >> 16) as u8], len: (word >> 24) as u8 };
        }
        self.read.store(read.wrapping_add(count), Release);
        count
    }

    /// Messages dropped so far: too long (SysEx), or the audio thread behind.
    pub fn dropped(&self) -> u64 {
        self.dropped.load(Relaxed)
    }
}

/// One open port's writer, owned by its midir thread: a message may arrive across any number of packets. Its queue
/// is made with it and goes when both ends are dropped, so a Stop leaves no held note for the next Start.
pub struct Port {
    stream: MidiStream,
    queue: Arc<Queue>,
}

impl Port {
    /// The writer and the audio thread's end. Off the audio thread: the queue is allocated here.
    pub fn new() -> (Port, Arc<Queue>) {
        #[allow(clippy::declare_interior_mutable_const)]
        const SLOT: (AtomicU64, AtomicU32) = (AtomicU64::new(0), AtomicU32::new(0));
        let queue = Arc::new(Queue { slots: [SLOT; MIDI_MESSAGES], written: AtomicUsize::new(0), read: AtomicUsize::new(0), dropped: AtomicU64::new(0) });
        (Port { stream: MidiStream::new(), queue: queue.clone() }, queue)
    }

    /// One packet as AMidi gave it, of any length or content.
    // shortcut: SysEx is dropped (counted), the engine is not in this build; queue it whole once the engine plays here.
    pub fn feed(&mut self, time: u64, packet: &[u8]) {
        let queue = &self.queue;
        self.stream.feed(packet, |message| {
            queue.push(time, message);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(queue: &Queue) -> Vec<Vec<u8>> {
        let mut out = [Short::default(); MIDI_MESSAGES];
        let n = queue.take(&mut out);
        out[..n].iter().map(|s| s.bytes[..s.len as usize].to_vec()).collect()
    }

    #[test]
    fn packets_become_whole_messages_across_any_split() {
        let (mut port, queue) = Port::new();
        // A note on cut in two, running status, a clock inside a message, a program change.
        port.feed(1, &[0x90, 0x3C]);
        port.feed(2, &[0x64, 0x40, 0xF8, 0x50, 0xC1, 0x05]);
        assert_eq!(all(&queue), vec![vec![0x90, 0x3C, 0x64], vec![0xF8], vec![0x90, 0x40, 0x50], vec![0xC1, 0x05]]);
    }

    #[test]
    fn hostile_packets_queue_nothing_wrong() {
        let (mut port, queue) = Port::new();
        port.feed(0, &[]);
        port.feed(0, &[0x3C, 0x64, 0x7F]); // data with no status
        port.feed(0, &[0xF4, 0xF5, 0xF7]); // undefined statuses, an end with no start
        port.feed(0, &[0x90, 0x3C, 0x80, 0x3C]); // a note on cut short by a note off that is itself left unfinished
        assert_eq!(all(&queue), Vec::<Vec<u8>>::new());
        let mut sysex = vec![0xF0];
        sysex.resize(5000, 0x11); // longer than any SysEx kept: dropped inside the parser
        sysex.push(0xF7);
        port.feed(0, &sysex);
        port.feed(0, &[0xF0, 0x7E, 0xF7]); // a whole SysEx, but not a short message
        assert_eq!(all(&queue), Vec::<Vec<u8>>::new());
        assert_eq!(queue.dropped(), 1);
        port.feed(0, &[0x3C, 0x00]); // no running status survives SysEx
        port.feed(0, &[0x80, 0x3C, 0x00]);
        assert_eq!(all(&queue), vec![vec![0x80, 0x3C, 0x00]]);
    }

    #[test]
    fn a_full_queue_drops_and_counts_until_the_audio_thread_takes() {
        let (mut port, queue) = Port::new();
        for _ in 0..MIDI_MESSAGES + 10 {
            port.feed(0, &[0xFE]);
        }
        assert_eq!(queue.dropped(), 10);
        let mut few = [Short::default(); 4];
        assert_eq!(queue.take(&mut few), 4);
        port.feed(7, &[0xFA]);
        let rest = all(&queue);
        assert_eq!((rest.len(), rest.last()), (MIDI_MESSAGES - 4 + 1, Some(&vec![0xFA])));
        assert_eq!(all(&queue).len(), 0);
    }

    #[test]
    fn a_closed_port_leaves_what_it_queued_then_its_queue_goes() {
        let (mut port, queue) = Port::new();
        port.feed(0, &[0x90, 0x3C, 0x64]);
        drop(port); // midir's connection closed: its thread and the writer gone
        assert_eq!(all(&queue), vec![vec![0x90, 0x3C, 0x64]]);
        assert_eq!(all(&queue).len(), 0);
        let gone = Arc::downgrade(&queue);
        drop(queue); // the stream closed
        assert!(gone.upgrade().is_none(), "the queue outlived both ends");
        let (_, fresh) = Port::new(); // the next Start
        assert_eq!(all(&fresh).len(), 0);
    }

    #[test]
    fn the_writer_on_its_own_thread_loses_and_tears_nothing() {
        let (mut port, queue) = Port::new();
        let each = 100_000usize;
        let failed = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|s| {
            let failed = &failed;
            s.spawn(move || {
                let mut sent = 0;
                while sent < each && !failed.load(Relaxed) {
                    let before = port.queue.dropped();
                    port.feed(sent as u64, &[0x90 | (sent % 16) as u8, (sent % 128) as u8, (sent % 127) as u8 + 1]);
                    if port.queue.dropped() == before {
                        sent += 1;
                    } else {
                        std::thread::yield_now(); // full: the same message again
                    }
                }
            });
            let (mut out, mut seen) = ([Short::default(); 64], 0usize);
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
            while seen < each && !failed.load(Relaxed) {
                if std::time::Instant::now() > deadline {
                    failed.store(true, Relaxed); // stops the writer, so a failure is not a hang
                }
                let n = queue.take(&mut out);
                for s in &out[..n] {
                    let want = Short { time: seen as u64, bytes: [0x90 | (seen % 16) as u8, (seen % 128) as u8, (seen % 127) as u8 + 1], len: 3 };
                    if *s != want {
                        failed.store(true, Relaxed);
                        break;
                    }
                    seen += 1;
                }
            }
        });
        assert!(!failed.load(Relaxed), "a torn, lost or reordered message, or no progress");
    }
}
