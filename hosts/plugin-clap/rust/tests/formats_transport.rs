// SPDX-License-Identifier: AGPL-3.0-or-later
//! A DAW's transport through the built Oscairn.vst3 and Oscairn.component (#305): each opened through its format's own ABI,
//! no SDK between, and told tempo, position, play and stop as that format tells them. The Performance is clap_transport.rs's:
//! the Step Sequencer playing the Basic Synth on each fourth beat, so where its note is heard says what reached the plugins.
//! The VST3 host is a strict one: it gives what the plugin says it needs (IProcessContextRequirements) and nothing else.
//!
//!   formats_transport Oscairn.vst3's-binary|Oscairn.component's-binary basic-synth.clap step-sequencer.clap
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)] // a test: a panic is its failure

use oscairn_control::session::{ChainPlace, PartInput};
use oscairn_control::Session;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::path::Path;
use std::ptr::null_mut;
use std::time::{Duration, Instant};

extern "C" {
    fn dlopen(path: *const c_char, mode: c_int) -> *mut c_void;
    fn dlsym(library: *mut c_void, name: *const c_char) -> *mut c_void;
}

const BLOCK: usize = 512;
const RATE: f64 = 48000.0;

/// What the DAW says at a block's start.
#[derive(Clone, Copy, Default)]
struct Now {
    playing: bool,
    beats: f64,
    tempo: f64,
}
const STOPPED: Now = Now { playing: false, beats: 0.0, tempo: 120.0 };

trait Plugin {
    /// One block's left channel.
    fn block(&mut self, now: Now) -> [f32; BLOCK];

    /// Where the first note begins while the DAW plays `plan`: for so many blocks each, from this beat at this tempo. After a
    /// stop long enough for the last note to end.
    fn heard(&mut self, plan: &[(usize, Now)]) -> Option<usize> {
        (0..240).for_each(|_| _ = self.block(STOPPED));
        assert!((0..8).all(|_| self.block(STOPPED).iter().all(|x| x.abs() < 1e-3)), "silence while stopped");
        let mut sound = Vec::new();
        for &(blocks, from) in plan {
            for n in 0..blocks {
                let beats = from.beats + (n * BLOCK) as f64 / RATE * from.tempo / 60.0;
                sound.extend(self.block(Now { beats, ..from }));
            }
        }
        sound.iter().position(|x| x.abs() >= 0.05)
    }
    fn hears(&mut self, plan: &[(usize, Now)], frame: usize, what: &str) {
        let at = self.heard(plan);
        assert!(at.is_some_and(|at| at.abs_diff(frame) <= 48), "{what}: a note at {frame}, not at {at:?}");
    }
}

fn symbol(library: *mut c_void, name: &CStr) -> *mut c_void {
    // SAFETY: a library `open` loaded, and a NUL-ended name.
    let found = unsafe { dlsym(library, name.as_ptr()) };
    assert!(!found.is_null(), "the module exports {name:?}");
    found
}

/// The COM-like ABI of the VST 3 SDK's interfaces (pluginterfaces/): an object is a pointer to its table of functions.
mod vst3 {
    use super::*;

    type Object = *mut c_void;
    /// An interface's ID: four numbers, big-endian.
    fn iid(parts: [u32; 4]) -> [u8; 16] {
        std::array::from_fn(|i| parts[i / 4].to_be_bytes()[i % 4])
    }
    /// # Safety
    /// `object` implements an interface whose function `at` (its bases' first) has the type F.
    unsafe fn method<F: Copy>(object: Object, at: usize) -> F {
        assert_eq!(size_of::<F>(), size_of::<Object>());
        // SAFETY: the caller's.
        unsafe { (*object.cast::<*const F>()).add(at).read() }
    }

    #[repr(C)]
    struct ClassInfo {
        id: [u8; 16],
        cardinality: i32,
        category: [c_char; 32],
        name: [c_char; 64],
    }
    #[repr(C)]
    struct Setup {
        mode: i32,
        sample_size: i32,
        most_frames: i32,
        rate: f64,
    }
    #[repr(C)]
    struct Bus {
        channels: i32,
        silent: u64,
        buffers: *mut *mut f32,
    }
    #[repr(C)]
    struct Data {
        mode: i32,
        sample_size: i32,
        frames: i32,
        inputs: i32,
        outputs: i32,
        input: *mut Bus,
        output: *mut Bus,
        changes_and_events: [Object; 4],
        context: *mut Context,
    }
    #[repr(C)]
    #[derive(Default)]
    struct Context {
        state: u32,
        rate: f64,
        samples: i64,
        system_time: i64,
        continuous: i64,
        beats: f64,
        bar: f64,
        cycle: [f64; 2],
        tempo: f64,
        time_signature: [i32; 2],
        chord: u32,
        smpte: i32,
        frame_rate: [u32; 2],
        to_clock: i32,
    }

    // IProcessContextRequirements' bits, and the ProcessContext states each brings.
    const NEEDS_BEATS: u32 = 1 << 2;
    const NEEDS_BAR: u32 = 1 << 3;
    const NEEDS_TEMPO: u32 = 1 << 6;
    const NEEDS_TIME_SIGNATURE: u32 = 1 << 7;
    const NEEDS_PLAYING: u32 = 1 << 10;

    pub struct Vst3 {
        library: Object,
        component: Object,
        processor: Object,
        buses: i32,
        needs: u32,
        samples: i64,
    }
    impl Vst3 {
        pub fn new(library: Object, file: &Path) -> Vst3 {
            // SAFETY: the module's entry and factory, then the interfaces' own calls in the order a host makes them.
            unsafe {
                enter(library, file);
                let factory = std::mem::transmute::<Object, extern "C" fn() -> Object>(symbol(library, c"GetPluginFactory"))();
                let count = method::<extern "C" fn(Object) -> i32>(factory, 4)(factory);
                let class = (0..count).find_map(|i| {
                    let mut info: ClassInfo = std::mem::zeroed();
                    method::<extern "C" fn(Object, i32, *mut ClassInfo) -> i32>(factory, 5)(factory, i, &mut info);
                    (CStr::from_ptr(info.category.as_ptr()) == c"Audio Module Class").then_some(info.id)
                });
                let (mut component, id) = (null_mut(), iid([0xE831_FF31, 0xF2D5_4301, 0x928E_BBEE, 0x2569_7802]));
                method::<extern "C" fn(Object, *const u8, *const u8, *mut Object) -> i32>(factory, 6)(factory, class.unwrap().as_ptr(), id.as_ptr(), &mut component);
                assert!(!component.is_null(), "an instance is made");
                let interface = |id: [u8; 16]| {
                    let mut found = null_mut();
                    method::<extern "C" fn(Object, *const u8, *mut Object) -> i32>(component, 0)(component, id.as_ptr(), &mut found);
                    found
                };
                assert_eq!(method::<extern "C" fn(Object, Object) -> i32>(component, 3)(component, null_mut()), 0, "initialize");
                let processor = interface(iid([0x4204_3F99, 0xB7DA_453C, 0xA569_E79D, 0x9AAE_C33D]));
                let requirements = interface(iid([0x2A65_4303, 0xEF76_4E3D, 0x95B5_FE83, 0x730E_F6D0]));
                assert!(!processor.is_null() && !requirements.is_null());
                let needs = method::<extern "C" fn(Object) -> u32>(requirements, 3)(requirements);
                method::<extern "C" fn(Object) -> u32>(requirements, 2)(requirements); // release
                let setup = Setup { mode: 0, sample_size: 0, most_frames: BLOCK as i32, rate: RATE };
                assert_eq!(method::<extern "C" fn(Object, *const Setup) -> i32>(processor, 7)(processor, &setup), 0, "setupProcessing");
                let buses = method::<extern "C" fn(Object, i32, i32) -> i32>(component, 7)(component, 0, 1); // audio, output
                method::<extern "C" fn(Object, i32, i32, i32, u8) -> i32>(component, 10)(component, 0, 1, 0, 1);
                assert_eq!(method::<extern "C" fn(Object, u8) -> i32>(component, 11)(component, 1), 0, "setActive");
                method::<extern "C" fn(Object, u8) -> i32>(processor, 8)(processor, 1);
                method::<extern "C" fn(Object) -> u32>(factory, 2)(factory);
                Vst3 { library, component, processor, buses, needs, samples: 0 }
            }
        }
        /// Every part of the transport the plugins of a Performance are given is asked for.
        pub fn asks_for_all(&self) {
            let all = NEEDS_BEATS | NEEDS_BAR | NEEDS_TEMPO | NEEDS_TIME_SIGNATURE | NEEDS_PLAYING;
            assert_eq!(self.needs & all, all, "the VST3 tells its host it needs the tempo, the time signature, the position and the play state");
        }
    }
    impl Plugin for Vst3 {
        fn block(&mut self, now: Now) -> [f32; BLOCK] {
            let mut context = Context { rate: RATE, samples: self.samples, ..Context::default() }; // these two are always there
            self.samples += BLOCK as i64;
            let mut given = |need: u32, state: u32| {
                let asked = self.needs & need != 0;
                context.state |= if asked { state } else { 0 };
                asked
            };
            given(NEEDS_PLAYING, if now.playing { 1 << 1 } else { 0 });
            let (beats, bar, tempo, meter) = (given(NEEDS_BEATS, 1 << 9), given(NEEDS_BAR, 1 << 11), given(NEEDS_TEMPO, 1 << 10), given(NEEDS_TIME_SIGNATURE, 1 << 13));
            context.beats = if beats { now.beats } else { 0.0 };
            context.bar = if bar { (now.beats / 4.0).floor() * 4.0 } else { 0.0 };
            context.tempo = if tempo { now.tempo } else { 0.0 };
            context.time_signature = if meter { [4, 4] } else { [0, 0] };
            let (mut left, mut right) = ([9f32; BLOCK], [9f32; BLOCK]);
            let (mut main, mut none) = ([left.as_mut_ptr(), right.as_mut_ptr()], [null_mut::<f32>(); 2]);
            // Every bus, those not activated without buffers.
            let mut out: Vec<_> = (0..self.buses).map(|i| Bus { channels: 2, silent: 0, buffers: if i == 0 { main.as_mut_ptr() } else { none.as_mut_ptr() } }).collect();
            let mut data = Data {
                mode: 0,
                sample_size: 0,
                frames: BLOCK as i32,
                inputs: 0,
                outputs: self.buses,
                input: null_mut(),
                output: out.as_mut_ptr(),
                changes_and_events: [null_mut(); 4],
                context: &mut context,
            };
            // SAFETY: an active processor, on the one thread that plays it; the block's all outlive the call.
            assert_eq!(unsafe { method::<extern "C" fn(Object, *mut Data) -> i32>(self.processor, 9)(self.processor, &mut data) }, 0, "process");
            left
        }
    }
    impl Drop for Vst3 {
        fn drop(&mut self) {
            // SAFETY: as `new`, the other way around; nothing names them after.
            unsafe {
                method::<extern "C" fn(Object, u8) -> i32>(self.processor, 8)(self.processor, 0);
                method::<extern "C" fn(Object, u8) -> i32>(self.component, 11)(self.component, 0);
                method::<extern "C" fn(Object) -> i32>(self.component, 4)(self.component); // terminate
                for object in [self.processor, self.component] {
                    method::<extern "C" fn(Object) -> u32>(object, 2)(object);
                }
                // The module's own end, which stops its timer's thread on Linux.
                let exit = if cfg!(target_os = "macos") { c"bundleExit" } else { c"ModuleExit" };
                assert!(std::mem::transmute::<Object, extern "C" fn() -> bool>(symbol(self.library, exit))());
            }
        }
    }

    /// The module's own start, which on macOS takes its bundle.
    /// # Safety
    /// `library` is the VST3's, from `file`.
    #[cfg(target_os = "macos")]
    unsafe fn enter(library: Object, file: &Path) {
        #[link(name = "CoreFoundation", kind = "framework")]
        extern "C" {
            fn CFURLCreateFromFileSystemRepresentation(allocator: Object, path: *const u8, size: isize, folder: u8) -> Object;
            fn CFBundleCreate(allocator: Object, url: Object) -> Object;
        }
        let bundle = file.ancestors().nth(3).unwrap().to_str().unwrap();
        // SAFETY: a path of its size, and the module's own function; the bundle is never released: the plugin's code.
        unsafe {
            let bundle = CFBundleCreate(null_mut(), CFURLCreateFromFileSystemRepresentation(null_mut(), bundle.as_ptr(), bundle.len() as isize, 1));
            assert!(std::mem::transmute::<Object, extern "C" fn(Object) -> bool>(symbol(library, c"bundleEntry"))(bundle), "bundleEntry");
        }
    }
    /// # Safety
    /// As above.
    #[cfg(not(target_os = "macos"))]
    unsafe fn enter(library: Object, _: &Path) {
        // SAFETY: the module's own function.
        assert!(unsafe { std::mem::transmute::<Object, extern "C" fn(Object) -> bool>(symbol(library, c"ModuleEntry"))(library) }, "ModuleEntry");
    }
}

/// An Audio Unit (v2), registered in this process alone, whose host tells its transport when asked in a render.
#[cfg(target_os = "macos")]
mod au {
    use super::*;

    type Unit = *mut c_void;
    #[repr(C)]
    struct Description([u32; 5]);
    #[repr(C)]
    struct Callbacks {
        host: *const Now,
        beat_and_tempo: extern "C" fn(&Now, Option<&mut f64>, Option<&mut f64>) -> i32,
        musical_time: extern "C" fn(&Now, Option<&mut u32>, Option<&mut f32>, Option<&mut u32>, Option<&mut f64>) -> i32,
        transport: extern "C" fn(&Now, Option<&mut u8>, Option<&mut u8>, Option<&mut f64>, Option<&mut u8>, Option<&mut f64>, Option<&mut f64>) -> i32,
        transport2: *const c_void,
    }
    #[repr(C)]
    struct Buffer {
        channels: u32,
        bytes: u32,
        data: *mut f32,
    }
    #[repr(C)]
    struct Buffers {
        count: u32,
        buffers: [Buffer; 2],
    }
    #[repr(C)]
    #[derive(Default)]
    struct TimeStamp {
        sample: f64,
        host: u64,
        rate: f64,
        word: u64,
        smpte: [u64; 3],
        flags: u32,
        reserved: u32,
    }
    #[link(name = "AudioToolbox", kind = "framework")] // CoreFoundation comes with `vst3`
    extern "C" {
        fn CFStringCreateWithCString(allocator: *mut c_void, text: *const c_char, encoding: u32) -> *mut c_void;
        fn AudioComponentRegister(description: *const Description, name: *mut c_void, version: u32, factory: *mut c_void) -> *mut c_void;
        fn AudioComponentInstanceNew(component: *mut c_void, unit: *mut Unit) -> i32;
        fn AudioComponentInstanceDispose(unit: Unit) -> i32;
        fn AudioUnitInitialize(unit: Unit) -> i32;
        fn AudioUnitUninitialize(unit: Unit) -> i32;
        fn AudioUnitSetProperty(unit: Unit, id: u32, scope: u32, element: u32, data: *const c_void, size: u32) -> i32;
        fn AudioUnitRender(unit: Unit, flags: *mut u32, time: *const TimeStamp, bus: u32, frames: u32, data: *mut Buffers) -> i32;
    }

    fn put<T>(to: Option<&mut T>, value: T) {
        if let Some(to) = to {
            *to = value;
        }
    }
    extern "C" fn beat_and_tempo(now: &Now, beat: Option<&mut f64>, tempo: Option<&mut f64>) -> i32 {
        put(beat, now.beats);
        put(tempo, now.tempo);
        0
    }
    extern "C" fn musical_time(now: &Now, to_beat: Option<&mut u32>, numerator: Option<&mut f32>, denominator: Option<&mut u32>, bar: Option<&mut f64>) -> i32 {
        put(to_beat, 0);
        put(numerator, 4.0);
        put(denominator, 4);
        put(bar, (now.beats / 4.0).floor() * 4.0);
        0
    }
    extern "C" fn transport(now: &Now, playing: Option<&mut u8>, changed: Option<&mut u8>, sample: Option<&mut f64>, cycling: Option<&mut u8>, start: Option<&mut f64>, end: Option<&mut f64>) -> i32 {
        put(playing, u8::from(now.playing));
        put(changed, 0);
        put(sample, 0.0);
        put(cycling, 0);
        put(start, 0.0);
        put(end, 0.0);
        0
    }

    pub struct Au {
        unit: Unit,
        now: *mut Now, // the callbacks'
        at: f64,
    }
    impl Au {
        pub fn new(library: *mut c_void) -> Au {
            let now = Box::into_raw(Box::new(STOPPED));
            let callbacks = Callbacks { host: now, beat_and_tempo, musical_time, transport, transport2: std::ptr::null() };
            let description = Description([u32::from_be_bytes(*b"aumu"), u32::from_be_bytes(*b"Oscr"), u32::from_be_bytes(*b"Oscn"), 0, 0]);
            let (mut unit, rate, most) = (null_mut(), RATE, BLOCK as u32);
            // SAFETY: the component's factory, and the unit it makes; each property is of the type its ID has.
            unsafe {
                let name = CFStringCreateWithCString(null_mut(), c"Oscairn: Oscairn".as_ptr(), 0x0800_0100);
                let component = AudioComponentRegister(&description, name, 0x100, symbol(library, c"wrapAsAUV2_inst0Factory"));
                assert_eq!(AudioComponentInstanceNew(component, &mut unit), 0, "an instance is made");
                let set = |id, scope, data: *const c_void, size: usize| assert_eq!(AudioUnitSetProperty(unit, id, scope, 0, data, size as u32), 0, "property {id}");
                set(2, 2, (&raw const rate).cast(), size_of::<f64>()); // SampleRate, of the output
                set(14, 0, (&raw const most).cast(), size_of::<u32>()); // MaximumFramesPerSlice
                set(27, 0, (&raw const callbacks).cast(), size_of::<Callbacks>()); // HostCallbacks
                assert_eq!(AudioUnitInitialize(unit), 0, "it starts");
            }
            Au { unit, now, at: 0.0 }
        }
    }
    impl Plugin for Au {
        fn block(&mut self, now: Now) -> [f32; BLOCK] {
            let (mut left, mut right, mut flags) = ([9f32; BLOCK], [9f32; BLOCK], 0);
            let buffer = |c: &mut [f32; BLOCK]| Buffer { channels: 1, bytes: size_of_val(c) as u32, data: c.as_mut_ptr() };
            let mut data = Buffers { count: 2, buffers: [buffer(&mut left), buffer(&mut right)] };
            let time = TimeStamp { sample: self.at, flags: 1, ..TimeStamp::default() }; // the sample time alone
            self.at += BLOCK as f64;
            // SAFETY: a started unit, on the one thread that plays it and is called back; the block's all outlive the call.
            unsafe {
                *self.now = now;
                assert_eq!(AudioUnitRender(self.unit, &mut flags, &time, 0, BLOCK as u32, &mut data), 0, "render");
            }
            left
        }
    }
    impl Drop for Au {
        fn drop(&mut self) {
            // SAFETY: as `new`; the callbacks are gone with the unit.
            unsafe {
                AudioUnitUninitialize(self.unit);
                AudioComponentInstanceDispose(self.unit);
                drop(Box::from_raw(self.now));
            }
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [module, synth, sequencer] = args.as_slice() else { panic!("usage: formats_transport Oscairn.vst3's-binary|Oscairn.component's-binary basic-synth.clap step-sequencer.clap") };
    let home = std::env::temp_dir().join(format!("oscairn-formats-transport-test-{}", std::process::id()));
    let bundled = home.join("bundled");
    std::fs::create_dir_all(&bundled).unwrap();
    std::env::set_var("OSCAIRN_DATA_HOME", &home); // the library the test builds, not the user's
    std::env::set_var("OSCAIRN_CONFIG_HOME", &home);
    std::env::set_var("OSCAIRN_BUNDLED_PLUGINS", &bundled);
    let mut s = Session::new(RATE, BLOCK as u32).unwrap();
    let part = s.add_part("Sequence", PartInput::default(), None).unwrap();
    for (at, from, name) in [(0, sequencer, "sequencer.clap"), (1, synth, "synth.clap")] {
        std::fs::copy(from, bundled.join(name)).unwrap();
        let node = s.add(name, from, "").unwrap();
        s.insert_into_part(part, at, node, ChainPlace::default()).unwrap();
        if at == 0 {
            // As in clap_transport.rs: track 1's steps 2 to 16 off, and track 2 muted.
            assert!((101..116).all(|step| s.set_parameter(node, step, 0.0).unwrap()) && s.set_parameter(node, 21, 1.0).unwrap());
        }
    }
    s.commit().unwrap();
    std::env::set_var("OSCAIRN_CLAP_PERFORMANCE", s.save_performance_to_library("Transport", true).unwrap());
    drop(s);

    let path = CString::new(module.as_str()).unwrap();
    // SAFETY: a NUL-ended path of the plugin's binary, never closed.
    let library = unsafe { dlopen(path.as_ptr(), 2) }; // RTLD_NOW
    assert!(!library.is_null(), "{module} loads");
    #[cfg(target_os = "macos")]
    if module.contains(".component/") {
        follows(&mut au::Au::new(library));
        std::fs::remove_dir_all(&home).unwrap();
        println!("Oscairn.component follows the DAW's transport");
        return;
    }
    let mut p = vst3::Vst3::new(library, Path::new(module));
    p.asks_for_all();
    follows(&mut p);
    drop(p);
    std::fs::remove_dir_all(&home).unwrap();
    println!("Oscairn.vst3 follows the DAW's transport");
}

fn follows(p: &mut dyn Plugin) {
    let play = |beats, tempo| Now { playing: true, beats, tempo };
    let until = Instant::now() + Duration::from_secs(60);
    while p.block(play(0.0, 120.0)).iter().all(|x| x.abs() < 0.05) {
        assert!(Instant::now() < until, "the Performance loads, and plays with the DAW");
        p.block(STOPPED);
        std::thread::sleep(Duration::from_millis(2));
    }
    // 24000 frames a beat at 120.
    p.hears(&[(16, play(3.9, 120.0))], 2400, "beat 4 after a tenth of a beat");
    p.hears(&[(16, play(3.9, 240.0))], 1200, "and sooner at twice the tempo");
    // 1024 frames at 120 are 0.04267 of a beat, and what is left to beat 4 plays at 60.
    p.hears(&[(2, play(3.9, 120.0)), (16, play(3.9 + 1024.0 / 24000.0, 60.0))], 3776, "a tempo change while it plays");
    p.hears(&[(4, play(5.0, 120.0)), (4, play(4.0, 120.0))], 2048, "a loop jump back to beat 4");
    assert_eq!(p.heard(&[(4, play(3.9, 120.0)), (16, STOPPED)]), None, "a stop before the beat");
    p.hears(&[(4, play(3.9, 120.0)), (4, STOPPED), (8, play(4.0, 120.0))], 4096, "and a start after it");
}
