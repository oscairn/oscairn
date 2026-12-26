// SPDX-License-Identifier: AGPL-3.0-or-later
//! Subnormal numbers flushed to zero on the thread that renders a block (#852): some processors compute them many times
//! slower, so a tail would cost more as it goes quiet, and plugins assume the host sets it. On every architecture that has
//! it, so a tail ends in the same zeros on each. Taken by the graph's block and by a worker's.

use std::arch::asm;
use std::marker::PhantomData;

/// AArch64's FPCR.FZ; x86-64's MXCSR flush-to-zero and denormals-are-zero.
#[cfg(target_arch = "aarch64")]
const FLUSH: u64 = 1 << 24;
#[cfg(target_arch = "x86_64")]
const FLUSH: u32 = 1 << 15 | 1 << 6;

/// Flushes until dropped, on this thread; then its setting is as it was, for a DAW whose thread this is.
pub struct Flush {
    #[cfg(target_arch = "aarch64")]
    before: u64,
    #[cfg(target_arch = "x86_64")]
    before: u32,
    _this_thread: PhantomData<*const ()>,
}

impl Flush {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Flush {
        let before = read();
        write(before | FLUSH);
        Flush { before, _this_thread: PhantomData }
    }
}
impl Drop for Flush {
    fn drop(&mut self) {
        write(self.before);
    }
}

// No `nomem`: memory is not read or written across these, so the block's arithmetic stays between them.
#[cfg(target_arch = "aarch64")]
fn read() -> u64 {
    let v;
    // SAFETY: reads this thread's floating-point control register.
    unsafe { asm!("mrs {}, fpcr", out(reg) v, options(nostack, preserves_flags)) };
    v
}
#[cfg(target_arch = "aarch64")]
fn write(v: u64) {
    // SAFETY: what read() gave, but for the flush bit: rounding and traps are as they were.
    unsafe { asm!("msr fpcr, {}", in(reg) v, options(nostack, preserves_flags)) };
}
#[cfg(target_arch = "x86_64")]
fn read() -> u32 {
    let mut v = 0u32;
    // SAFETY: stores this thread's MXCSR in v.
    unsafe { asm!("stmxcsr [{}]", in(reg) &raw mut v, options(nostack, preserves_flags)) };
    v
}
#[cfg(target_arch = "x86_64")]
fn write(v: u32) {
    // SAFETY: what read() gave, but for the flush bits: rounding and traps are as they were.
    unsafe { asm!("ldmxcsr [{}]", in(reg) &raw const v, options(nostack)) };
}
