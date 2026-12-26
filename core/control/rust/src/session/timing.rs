// SPDX-License-Identifier: AGPL-3.0-or-later
//! The branch's timing names, backed by the engine's shared timing implementation.
//! The worker/report types live in `workers.rs`; this module keeps the session API stable.

use std::time::Instant;

pub use oscairn_engine_core::timing::{BlockTiming, Histogram, Snapshot, BUCKETS, WARMUP_BLOCKS};
pub(crate) use super::workers::Open;

pub fn now() -> i64 {
    static START: std::sync::LazyLock<Instant> = std::sync::LazyLock::new(Instant::now);
    i64::try_from(START.elapsed().as_nanos()).unwrap_or(i64::MAX) + 1
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::Ordering::Relaxed;
    use std::sync::Arc;
    type TimingShared = super::super::workers::CallbackTiming;

    #[test]
    fn buckets_and_reset_match_the_cpp() {
        assert_eq!(Histogram::bucket(-5), 0);
        assert_eq!(Histogram::bucket(15_999), 0);
        assert_eq!(Histogram::bucket(16_000), 1);
        assert_eq!(Histogram::bucket(31_999), 1);
        assert_eq!(Histogram::bucket(32_000), 2);
        assert_eq!(Histogram::bucket(65_536_000), 13);
        let timing = BlockTiming::default();
        timing.record(300_000, 1_000, 0);
        assert_eq!(timing.read().startup.count(), 1);
        timing.reset();
        assert_eq!(timing.read().startup.count(), 0);
        timing.record(50_000, 2_000, 0);
        assert_eq!(timing.read().startup.count(), 1);
    }

    #[test]
    fn open_phase_tracks_callback_maxima() {
        let shared = Arc::new(TimingShared::default());
        {
            let _phase = shared.begin_open();
            shared.block_times(0, 100, 10);
            shared.open_publishing();
            shared.block_times(100, 220, 10);
            shared.open_published();
            shared.block_times(220, 320, 10);
        }
        let max = shared.open_callback_max();
        assert_eq!((max.read, max.publish, max.after), (100.0 / 1e3, 120.0 / 1e3, 100.0 / 1e3));
        for i in 0..WARMUP_BLOCKS {
            shared.block_times(320 + i as i64 * 100, 420 + i as i64 * 100, 100);
        }
        assert_eq!(shared.open_phase.load(Relaxed), 0, "the after phase ends after the C++ warm-up window");
    }

    // Issue 865: session.status's sums are since each worker loaded and fall when one ends.
    #[test]
    fn an_opens_lost_blocks_count_from_its_publish_by_side_and_never_fall() {
        use super::super::workers::{Lost, OpenLoss};
        let lost = |late, silent| Lost { late, silent, busy: silent, control_silences: 0 };
        // 1: an instance taken over with 40 silent blocks behind it; 2: the last Performance's, ringing out.
        let mut open = OpenLoss::begin([(1, false, lost(3, 40)), (2, true, lost(0, 7)), (1, true, lost(9, 9))]);
        assert_eq!(open.sides(), [Lost::default(); 2], "nothing lost before the change is the change's");
        open.tally([(1, false, lost(4, 42)), (2, true, lost(5, 10)), (3, false, lost(100, 100))]);
        assert_eq!(open.sides(), [lost(1, 2), lost(5, 3)], "each side's own, without the plugin added since");
        open.tally([(1, false, lost(0, 1))]); // 1 restarted, 2 ended
        assert_eq!(open.sides(), [lost(1, 2), lost(5, 3)], "an ended worker's losses stay, a restarted one's do not fall");
        open.tally([(1, false, lost(4, 45)), (2, false, lost(50, 50))]); // another instance at 2's address
        assert_eq!(open.sides(), [lost(1, 5), lost(5, 3)]);
    }

    // performance.cpp:1133-1138 resets only phaseMaxNs_; session.cpp:689 carries afterBlocks_ across opens.
    #[test]
    fn begin_open_keeps_the_after_block_window() {
        let shared = Arc::new(TimingShared::default());
        {
            let _phase = shared.begin_open();
            shared.open_publishing();
            shared.open_published();
            for i in 0..(WARMUP_BLOCKS - 1) {
                let at = i as i64 * 100;
                shared.block_times(at, at + 100, 100);
            }
        }
        assert_eq!(shared.after_blocks.load(Relaxed), WARMUP_BLOCKS - 1);
        assert_eq!(shared.open_phase.load(Relaxed), 3);
        {
            let _phase = shared.begin_open();
            shared.open_publishing();
            shared.open_published();
            shared.block_times(100_000, 100_100, 100);
        }
        assert_eq!(shared.open_phase.load(Relaxed), 0, "the stale afterBlocks_ count ends this window");
    }
}
