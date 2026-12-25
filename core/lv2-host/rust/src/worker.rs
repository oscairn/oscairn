// Copyright 2007-2022 David Robillard <d@drobilla.net>
// SPDX-License-Identifier: ISC
// Adaptation of Jalv's Worker lifecycle; see third_party/jalv/upstream.json.
//
// The original permission notice is in third_party/jalv/ISC.txt.
//
// The LV2 host's Worker (`core/lv2-host/Worker.h`, `Worker.cpp`) in Rust: the same two fixed packet
// queues (a whole packet is published with one release store, never header then body), the same
// schedule and respond status codes, the same offline mode (work runs inside schedule) and online mode
// (a worker thread woken by a semaphore), attach, quiesce, resume, finish, emitResponses, endRun, and
// the drops and errors counts. The plugin's `LV2_Worker_Interface` is taken as raw C function pointers,
// as the C++ does.
//
// schedule, respond and emitResponses run on the audio thread: they allocate nothing (the queues are
// allocated on attach), take no lock (the semaphore's release is one atomic add and one unpark of the
// worker thread) and print nothing.
//
// The LV2 C API's names (`LV2_Worker_Interface`, `work_response`, `end_run`) and the C++'s
// (`emitResponses`, `endRun`) are kept as they are, as the other Rust ports in this repo keep the C
// names they call.
#![allow(non_camel_case_types, non_snake_case)]

use std::cell::UnsafeCell;
use std::os::raw::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::thread::{self, JoinHandle, Thread};

/// `LV2_Worker_Status` (`lv2/worker/worker.h`): a number, not a Rust enum, as a plugin may answer one the header does not name.
#[repr(transparent)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LV2_Worker_Status(pub u32);

#[allow(non_upper_case_globals)]
impl LV2_Worker_Status {
    pub const Success: Self = Self(0);
    pub const ErrUnknown: Self = Self(1);
    pub const ErrNoSpace: Self = Self(2);
}

/// `LV2_Worker_Respond_Function`.
pub type LV2_Worker_Respond_Function = unsafe extern "C" fn(*mut c_void, u32, *const c_void) -> LV2_Worker_Status;

/// `LV2_Worker_Work_Function`.
pub type LV2_Worker_Work_Function =
    unsafe extern "C" fn(*mut c_void, LV2_Worker_Respond_Function, *mut c_void, u32, *const c_void) -> LV2_Worker_Status;

/// `LV2_Worker_Work_Response_Function`.
pub type LV2_Worker_Work_Response_Function = unsafe extern "C" fn(*mut c_void, u32, *const c_void) -> LV2_Worker_Status;

/// `LV2_Worker_End_Run_Function`.
pub type LV2_Worker_End_Run_Function = unsafe extern "C" fn(*mut c_void) -> LV2_Worker_Status;

/// `LV2_Worker_Interface` (`lv2/worker/worker.h`).
#[repr(C)]
pub struct LV2_Worker_Interface {
    // A plugin may hand over null pointers (the C++ checks `work` and `work_response`), so all three are
    // `Option`: a null C function pointer is `None`.
    pub work: Option<LV2_Worker_Work_Function>,
    pub work_response: Option<LV2_Worker_Work_Response_Function>,
    pub end_run: Option<LV2_Worker_End_Run_Function>,
}

/// `LV2_Worker_Schedule_Function`.
pub type LV2_Worker_Schedule_Function = unsafe extern "C" fn(*mut c_void, u32, *const c_void) -> LV2_Worker_Status;

/// `LV2_Worker_Schedule` (`lv2/worker/worker.h`): the feature the host passes to the plugin.
#[repr(C)]
pub struct LV2_Worker_Schedule {
    pub handle: *mut c_void,
    pub schedule_work: LV2_Worker_Schedule_Function,
}

/// The packet size and queue capacity of the C++ Worker (`Worker.h`: packetBytes, queueCapacity).
pub const PACKET_BYTES: u32 = 4096;
pub const QUEUE_CAPACITY: u32 = 32;

/// One queued packet: the size and the bytes, aligned as the C++'s `alignas(std::max_align_t)`.
#[repr(align(16))]
struct Packet {
    size: u32,
    data: [u8; PACKET_BYTES as usize],
}

impl Packet {
    const fn new() -> Self {
        Packet { size: 0, data: [0; PACKET_BYTES as usize] }
    }

    /// The C++ passes a null pointer for an empty packet (`packet.size ? packet.data.data() : nullptr`).
    fn as_ptr(&self) -> *const c_void {
        if self.size == 0 { std::ptr::null() } else { self.data.as_ptr().cast() }
    }
}

/// One of the Worker's two queues: a fixed array of packets, a head and a tail, and one release store
/// that publishes a whole packet. Single producer, single consumer.
struct Queue {
    packets: UnsafeCell<[Packet; QUEUE_CAPACITY as usize]>,
    head: AtomicU32,
    tail: AtomicU32,
}

// The packets are only touched by the queue's push and pop, which are called by one producer and one
// consumer; the atomics order the packet writes against the index stores.
unsafe impl Sync for Queue {}

impl Queue {
    fn new() -> Self {
        Queue { packets: UnsafeCell::new([const { Packet::new() }; QUEUE_CAPACITY as usize]), head: AtomicU32::new(0), tail: AtomicU32::new(0) }
    }

    fn push(&self, size: u32, data: *const c_void) -> bool {
        let head = self.head.load(Ordering::Relaxed);
        if head.wrapping_sub(self.tail.load(Ordering::Acquire)) == QUEUE_CAPACITY {
            return false;
        }
        crate::tsan::acquire(&self.tail);
        unsafe {
            let packet = &mut (*self.packets.get())[(head % QUEUE_CAPACITY) as usize];
            packet.size = size;
            if size != 0 {
                std::ptr::copy_nonoverlapping(data.cast::<u8>(), packet.data.as_mut_ptr(), size as usize);
            }
        }
        crate::tsan::release(&self.head);
        self.head.store(head.wrapping_add(1), Ordering::Release);
        true
    }

    fn pop(&self, packet: &mut Packet) -> bool {
        let tail = self.tail.load(Ordering::Relaxed);
        if tail == self.head.load(Ordering::Acquire) {
            return false;
        }
        crate::tsan::acquire(&self.head);
        unsafe {
            let source = &(*self.packets.get())[(tail % QUEUE_CAPACITY) as usize];
            packet.size = source.size;
            if packet.size != 0 {
                std::ptr::copy_nonoverlapping(source.data.as_ptr(), packet.data.as_mut_ptr(), packet.size as usize);
            }
        }
        crate::tsan::release(&self.tail);
        self.tail.store(tail.wrapping_add(1), Ordering::Release);
        true
    }

    fn available(&self) -> u32 {
        let head = self.head.load(Ordering::Acquire);
        crate::tsan::acquire(&self.head);
        head.wrapping_sub(self.tail.load(Ordering::Relaxed))
    }
}

/// A counting semaphore with one waiter, the worker thread: `release` (the audio thread) is one atomic
/// add and one unpark, with no lock; `acquire` parks until the count is above zero. An unpark that comes
/// before the park leaves its token, so no release is lost. The C++ uses `std::counting_semaphore`.
struct Semaphore {
    count: AtomicU32,
    /// The worker thread, set when it is started (attach, resume), while rendering is excluded.
    waiter: UnsafeCell<Option<Thread>>,
}

impl Semaphore {
    fn new() -> Self {
        Semaphore { count: AtomicU32::new(0), waiter: UnsafeCell::new(None) }
    }

    fn release(&self) {
        crate::tsan::release(&self.count);
        self.count.fetch_add(1, Ordering::Release);
        if let Some(waiter) = unsafe { &*self.waiter.get() } {
            waiter.unpark();
        }
    }

    fn acquire(&self) {
        loop {
            let count = self.count.load(Ordering::Acquire);
            if count == 0 {
                thread::park();
            } else if self.count.compare_exchange_weak(count, count - 1, Ordering::Acquire, Ordering::Relaxed).is_ok() {
                crate::tsan::acquire(&self.count);
                return;
            }
        }
    }
}

struct Inner {
    requests: Option<Box<Queue>>,
    responses: Option<Box<Queue>>,
    thread: UnsafeCell<Option<JoinHandle<()>>>,
    instance: *mut c_void,
    interface: *const LV2_Worker_Interface,
    accepting: AtomicBool,
    offline: AtomicBool,
    live: AtomicBool,
    stopping: AtomicBool,
    working: AtomicBool,
    delivering: AtomicBool,
    drops: AtomicU64,
    errors: AtomicU64,
}

/// The LV2 host's Worker: the request and response queues and the worker thread's lifecycle.
///
/// A Worker is created in one mode (`new(offline)`), attached to a plugin instance before activation,
/// and finished after rendering stops and before cleanup, as the C++'s `Worker`.
pub struct Worker {
    inner: UnsafeCell<Inner>,
    schedule: UnsafeCell<LV2_Worker_Schedule>,
    semaphore: Semaphore,
}

// The audio thread calls schedule, respond and emitResponses through the feature's raw handle while the
// control thread calls attach, quiesce, resume and finish: every field is either atomic, written only by
// attach before the worker thread exists, or owned by the control thread (the join handle).
unsafe impl Sync for Worker {}

impl Worker {
    /// A new worker in the given mode. `offline` is the mode `attach` starts in.
    pub fn new(offline: bool) -> Self {
        Worker {
            inner: UnsafeCell::new(Inner {
                requests: None,
                responses: None,
                thread: UnsafeCell::new(None),
                instance: std::ptr::null_mut(),
                interface: std::ptr::null(),
                accepting: AtomicBool::new(false),
                offline: AtomicBool::new(offline),
                live: AtomicBool::new(false),
                stopping: AtomicBool::new(false),
                working: AtomicBool::new(false),
                delivering: AtomicBool::new(false),
                drops: AtomicU64::new(0),
                errors: AtomicU64::new(0),
            }),
            schedule: UnsafeCell::new(LV2_Worker_Schedule { handle: std::ptr::null_mut(), schedule_work: schedule }),
            semaphore: Semaphore::new(),
        }
    }

    /// The `LV2_Worker_Schedule` feature for the plugin. The handle is this Worker's address, so the
    /// Worker must stay put once the feature is handed out, as the C++'s `Worker` does.
    pub fn feature(&self) -> *mut LV2_Worker_Schedule {
        unsafe {
            (*self.schedule.get()).handle = self as *const Worker as *mut c_void;
        }
        self.schedule.get()
    }

    /// Attach before activation. Call `finish` after rendering stops, before cleanup. The worker thread
    /// holds this Worker's address, so the Worker must not move once attached (keep it boxed or in place).
    pub fn attach(&self, instance: *mut c_void, interface: &LV2_Worker_Interface) -> Result<(), &'static str> {
        let inner = unsafe { &mut *self.inner.get() };
        if !inner.interface.is_null() || instance.is_null() || interface.work.is_none() || interface.work_response.is_none() {
            return Err("Invalid LV2 Worker interface");
        }
        let offline = inner.offline.load(Ordering::Acquire);
        inner.responses = Some(Box::new(Queue::new()));
        inner.requests = if offline { None } else { Some(Box::new(Queue::new())) };
        inner.instance = instance;
        inner.interface = interface;
        inner.accepting.store(true, Ordering::Release);
        inner.live.store(!offline, Ordering::Release);
        if !offline {
            self.start();
        }
        Ok(())
    }

    /// Rendering must be excluded. Drain and join, then allow synchronous state work.
    pub fn quiesce(&self) {
        let inner = unsafe { &*self.inner.get() };
        if !inner.accepting.load(Ordering::Acquire) {
            return;
        }
        // Rendering is quiescent. Drain every accepted request before joining.
        if let Some(thread) = unsafe { (*inner.thread.get()).take() } {
            crate::tsan::release(&inner.stopping);
            inner.stopping.store(true, Ordering::Release);
            self.semaphore.release();
            let _ = thread.join();
        }
        // Deliver successful responses before cleanup. Follow-up cleanup work from work_response is
        // synchronous here, with no live audio or worker to race it.
        inner.offline.store(true, Ordering::Release);
        let pending = inner.responses.as_ref().is_some_and(|responses| responses.available() != 0);
        while inner.responses.as_ref().is_some_and(|responses| responses.available() != 0) {
            self.emitResponses();
        }
        if pending {
            self.endRun();
        }
    }

    pub fn resume(&self) {
        let inner = unsafe { &*self.inner.get() };
        if inner.accepting.load(Ordering::Acquire) && inner.live.load(Ordering::Acquire) && unsafe { (*inner.thread.get()).is_none() } {
            inner.stopping.store(false, Ordering::Release);
            self.start();
            inner.offline.store(false, Ordering::Release);
        }
    }

    /// Starts the worker thread and makes it the semaphore's waiter (attach, resume: rendering excluded).
    fn start(&self) {
        // A raw pointer is not `Send`, so the thread carries the address as a `usize`.
        let pointer = self as *const Worker as usize;
        let thread = thread::spawn(move || unsafe { run(pointer as *mut c_void) });
        unsafe {
            *self.semaphore.waiter.get() = Some(thread.thread().clone());
            *(*self.inner.get()).thread.get() = Some(thread);
        }
    }

    pub fn finish(&self) {
        self.quiesce();
        unsafe { (*self.inner.get()).accepting.store(false, Ordering::Release) };
    }

    pub fn emitResponses(&self) {
        let inner = unsafe { &*self.inner.get() };
        if inner.interface.is_null() || inner.delivering.load(Ordering::Acquire) {
            return;
        }
        inner.delivering.store(true, Ordering::Release);
        // Snapshot bounds render work even while the worker produces more responses.
        let count = inner.responses.as_ref().map_or(0, |responses| responses.available());
        let mut packet = Packet::new();
        let mut index = 0;
        while (inner.offline.load(Ordering::Acquire) || index < count)
            && inner.responses.as_ref().is_some_and(|responses| responses.pop(&mut packet))
        {
            let interface = unsafe { &*inner.interface };
            // `attach` refused an interface without work_response.
            let work_response = interface.work_response.expect("work_response");
            if unsafe { work_response(inner.instance, packet.size, packet.as_ptr()) } != LV2_Worker_Status::Success {
                inner.errors.fetch_add(1, Ordering::Relaxed);
            }
            index += 1;
        }
        inner.delivering.store(false, Ordering::Release);
    }

    pub fn endRun(&self) {
        let inner = unsafe { &*self.inner.get() };
        if inner.interface.is_null() {
            return;
        }
        let interface = unsafe { &*inner.interface };
        if let Some(end_run) = interface.end_run {
            if unsafe { end_run(inner.instance) } != LV2_Worker_Status::Success {
                inner.errors.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    pub fn drops(&self) -> u64 {
        unsafe { (*self.inner.get()).drops.load(Ordering::Relaxed) }
    }

    pub fn errors(&self) -> u64 {
        unsafe { (*self.inner.get()).errors.load(Ordering::Relaxed) }
    }

    unsafe fn work(&self, size: u32, data: *const c_void) {
        let inner = &*self.inner.get();
        // `attach` refused an interface without work.
        let work = (*inner.interface).work.expect("work");
        if work(inner.instance, respond, self as *const Worker as *mut c_void, size, data) != LV2_Worker_Status::Success {
            inner.errors.fetch_add(1, Ordering::Relaxed);
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.finish();
    }
}

unsafe extern "C" fn schedule(handle: *mut c_void, size: u32, data: *const c_void) -> LV2_Worker_Status {
    let this = &*(handle as *const Worker);
    let inner = &*this.inner.get();
    if !inner.accepting.load(Ordering::Acquire) || (size != 0 && data.is_null()) || inner.working.load(Ordering::Acquire) {
        inner.errors.fetch_add(1, Ordering::Relaxed);
        return LV2_Worker_Status::ErrUnknown;
    }
    if size > PACKET_BYTES {
        inner.drops.fetch_add(1, Ordering::Relaxed);
        return LV2_Worker_Status::ErrNoSpace;
    }
    if inner.offline.load(Ordering::Acquire) {
        inner.working.store(true, Ordering::Release);
        this.work(size, data);
        inner.working.store(false, Ordering::Release);
        // Deliver before schedule_work returns, but only after work has returned.
        // A response can schedule another work call (eg-sampler frees its old sample).
        this.emitResponses();
    } else {
        let requests = inner.requests.as_ref().expect("online requests");
        if !requests.push(size, data) {
            inner.drops.fetch_add(1, Ordering::Relaxed);
            return LV2_Worker_Status::ErrNoSpace;
        }
        this.semaphore.release();
    }
    LV2_Worker_Status::Success
}

unsafe extern "C" fn respond(handle: *mut c_void, size: u32, data: *const c_void) -> LV2_Worker_Status {
    let this = &*(handle as *const Worker);
    let inner = &*this.inner.get();
    if size != 0 && data.is_null() {
        inner.errors.fetch_add(1, Ordering::Relaxed);
        return LV2_Worker_Status::ErrUnknown;
    }
    let responses = inner.responses.as_ref().expect("responses after attach");
    if size > PACKET_BYTES || !responses.push(size, data) {
        inner.drops.fetch_add(1, Ordering::Relaxed);
        return LV2_Worker_Status::ErrNoSpace;
    }
    LV2_Worker_Status::Success
}

unsafe fn run(pointer: *mut c_void) {
    let this = &*(pointer as *const Worker);
    let inner = &*this.inner.get();
    let mut packet = Packet::new();
    loop {
        this.semaphore.acquire();
        let requests = inner.requests.as_ref().expect("online requests");
        if requests.pop(&mut packet) {
            this.work(packet.size, packet.as_ptr());
        } else if inner.stopping.load(Ordering::Acquire) {
            crate::tsan::acquire(&inner.stopping);
            break;
        }
    }
}