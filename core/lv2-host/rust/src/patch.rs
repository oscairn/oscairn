// SPDX-License-Identifier: AGPL-3.0-or-later
//! The LV2 host's patch channel (`core/lv2-host/Patch.h`) in Rust, except the constructor's lilv
//! reading: `Patch::new` takes the properties as the C++ constructor fills them (uri, name, type,
//! readable, writable) and the crate's `Urids`, so it needs no lilv.
//!
//! The packet queue is single producer, single consumer: `request`, `pending`, `pop` and `clear` run
//! on the control thread, `collect` and `service` on the audio thread. `push` and `pop` allocate
//! nothing, take no lock and never block (issue #23, point 5): a whole packet is published with one
//! release store and taken with one acquire load, as the C++'s `std::atomic` head and tail.
//!
//! A request's packet is the bytes `lv2_atom_forge` writes (`lv2/atom/forge.h`): the same header,
//! key and value writes in the same order, the same 64-bit padding and the same `size` updates, so
//! the packet is byte for byte the C++'s.
#![allow(non_upper_case_globals)]

use crate::Urids;
use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicU32, Ordering};

const LV2_ATOM__Blank: &str = "http://lv2plug.in/ns/ext/atom#Blank";
const LV2_ATOM__Bool: &str = "http://lv2plug.in/ns/ext/atom#Bool";
const LV2_ATOM__Chunk: &str = "http://lv2plug.in/ns/ext/atom#Chunk";
const LV2_ATOM__Double: &str = "http://lv2plug.in/ns/ext/atom#Double";
const LV2_ATOM__Float: &str = "http://lv2plug.in/ns/ext/atom#Float";
const LV2_ATOM__Int: &str = "http://lv2plug.in/ns/ext/atom#Int";
const LV2_ATOM__Long: &str = "http://lv2plug.in/ns/ext/atom#Long";
const LV2_ATOM__Literal: &str = "http://lv2plug.in/ns/ext/atom#Literal";
const LV2_ATOM__Object: &str = "http://lv2plug.in/ns/ext/atom#Object";
const LV2_ATOM__Path: &str = "http://lv2plug.in/ns/ext/atom#Path";
const LV2_ATOM__Property: &str = "http://lv2plug.in/ns/ext/atom#Property";
const LV2_ATOM__Resource: &str = "http://lv2plug.in/ns/ext/atom#Resource";
const LV2_ATOM__Sequence: &str = "http://lv2plug.in/ns/ext/atom#Sequence";
const LV2_ATOM__String: &str = "http://lv2plug.in/ns/ext/atom#String";
const LV2_ATOM__Tuple: &str = "http://lv2plug.in/ns/ext/atom#Tuple";
const LV2_ATOM__URI: &str = "http://lv2plug.in/ns/ext/atom#URI";
const LV2_ATOM__URID: &str = "http://lv2plug.in/ns/ext/atom#URID";
const LV2_ATOM__Vector: &str = "http://lv2plug.in/ns/ext/atom#Vector";
const LV2_PATCH__Get: &str = "http://lv2plug.in/ns/ext/patch#Get";
const LV2_PATCH__Put: &str = "http://lv2plug.in/ns/ext/patch#Put";
const LV2_PATCH__Set: &str = "http://lv2plug.in/ns/ext/patch#Set";
const LV2_PATCH__body: &str = "http://lv2plug.in/ns/ext/patch#body";
const LV2_PATCH__property: &str = "http://lv2plug.in/ns/ext/patch#property";
const LV2_PATCH__value: &str = "http://lv2plug.in/ns/ext/patch#value";

/// `oscairn::PropertyType` (`core/plugin-host/include/oscairn/plugin_host.h:39`), same order.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PropertyType {
    Unknown,
    Bool,
    Int,
    Long,
    Float,
    Double,
    String,
    Path,
}

/// `oscairn::FilePath` (`plugin_host.h:37`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FilePath {
    pub value: String,
}

/// `oscairn::PropertyValue` (`plugin_host.h:38`), same alternatives in the same order.
#[derive(Clone, Debug)]
pub enum PropertyValue {
    Bool(bool),
    Int(i32),
    Long(i64),
    Float(f32),
    Double(f64),
    String(String),
    Path(FilePath),
}

impl PropertyValue {
    /// `std::variant`'s `index()` (`plugin_host.h:38`): 0 for Bool through 6 for Path.
    fn index(&self) -> usize {
        match self {
            PropertyValue::Bool(_) => 0,
            PropertyValue::Int(_) => 1,
            PropertyValue::Long(_) => 2,
            PropertyValue::Float(_) => 3,
            PropertyValue::Double(_) => 4,
            PropertyValue::String(_) => 5,
            PropertyValue::Path(_) => 6,
        }
    }
}

/// `oscairn::PropertyInfo` (`plugin_host.h:40`).
#[derive(Clone, Debug)]
pub struct PropertyInfo {
    pub uri: String,
    pub name: String,
    pub type_: PropertyType,
    pub readable: bool,
    pub writable: bool,
}

/// `Patch::packetBytes` (`Patch.h:20`).
const PACKET_BYTES: usize = 4096;
/// `Patch::capacity` (`Patch.h:20`).
const CAPACITY: usize = 32;
/// The largest property list the C++ constructor accepts (`Patch.h:104`).
const PROPERTY_LIMIT: usize = 256;

/// `Patch::Packet` (`Patch.h:21`): `size` then the packet's bytes, 8-byte aligned as the C++'s
/// `alignas(8)`.
#[repr(C, align(8))]
pub struct Packet {
    pub size: u32,
    _pad: u32,
    pub bytes: [u8; PACKET_BYTES],
}

impl Default for Packet {
    fn default() -> Self {
        Packet { size: 0, _pad: 0, bytes: [0; PACKET_BYTES] }
    }
}

/// The C++ `Queue` (`Patch.h:23-40`): `capacity` whole packets, one release store to publish and one
/// acquire load to take. The slots are written by the producer and read by the consumer, each in its
/// own slot; the atomics order them, as the C++'s `std::atomic` head and tail do.
struct Queue {
    slots: UnsafeCell<[Packet; CAPACITY]>,
    head: AtomicU32,
    tail: AtomicU32,
}

// `slots` is only touched through `head`/`tail`: the producer writes the slot at `head`, the
// consumer reads the slot at `tail`, and the release store/acquire load publish each slot.
unsafe impl Sync for Queue {}

impl Queue {
    fn new() -> Self {
        Queue { slots: UnsafeCell::new(std::array::from_fn(|_| Packet::default())), head: AtomicU32::new(0), tail: AtomicU32::new(0) }
    }

    fn push(&self, data: &[u8]) -> bool {
        let h = self.head.load(Ordering::Relaxed);
        if data.len() > PACKET_BYTES || h.wrapping_sub(self.tail.load(Ordering::Acquire)) == CAPACITY as u32 {
            return false;
        }
        // The slot's bytes past `size` keep the previous packet, as the C++'s `std::array` does.
        let slot = unsafe { &mut (*self.slots.get())[(h % CAPACITY as u32) as usize] };
        slot.size = data.len() as u32;
        slot.bytes[..data.len()].copy_from_slice(data);
        self.head.store(h.wrapping_add(1), Ordering::Release);
        true
    }

    fn pop(&self, out: &mut Packet) -> bool {
        let t = self.tail.load(Ordering::Relaxed);
        if t == self.head.load(Ordering::Acquire) {
            return false;
        }
        let slot = unsafe { &(*self.slots.get())[(t % CAPACITY as u32) as usize] };
        out.size = slot.size;
        out.bytes[..slot.size as usize].copy_from_slice(&slot.bytes[..slot.size as usize]);
        self.tail.store(t.wrapping_add(1), Ordering::Release);
        true
    }

    fn available(&self) -> u32 {
        self.head.load(Ordering::Acquire).wrapping_sub(self.tail.load(Ordering::Relaxed))
    }
}

/// The URIDs `lv2_atom_forge_init` maps, in its order (`forge.h:152-170`). The host maps its own URIs
/// after them, so the IDs it gets depend on this order.
struct ForgeUris {
    object: u32,
    vector: u32,
    bool_: u32,
    int: u32,
    long: u32,
    float: u32,
    double: u32,
    urid: u32,
}

impl ForgeUris {
    fn new(urids: &Urids) -> Self {
        let map = |uri: &str| urids.urid(uri);
        map(LV2_ATOM__Blank);
        map(LV2_ATOM__Bool);
        map(LV2_ATOM__Chunk);
        map(LV2_ATOM__Double);
        map(LV2_ATOM__Float);
        map(LV2_ATOM__Int);
        map(LV2_ATOM__Long);
        map(LV2_ATOM__Literal);
        let object = map(LV2_ATOM__Object);
        map(LV2_ATOM__Path);
        map(LV2_ATOM__Property);
        map(LV2_ATOM__Resource);
        map(LV2_ATOM__Sequence);
        map(LV2_ATOM__String);
        map(LV2_ATOM__Tuple);
        map(LV2_ATOM__URI);
        map(LV2_ATOM__URID);
        let vector = map(LV2_ATOM__Vector);
        ForgeUris {
            object,
            vector,
            bool_: urids.urid(LV2_ATOM__Bool),
            int: urids.urid(LV2_ATOM__Int),
            long: urids.urid(LV2_ATOM__Long),
            float: urids.urid(LV2_ATOM__Float),
            double: urids.urid(LV2_ATOM__Double),
            urid: urids.urid(LV2_ATOM__URID),
        }
    }
}

/// The bytes of `values` in native order, as the C++ writes its structs with `memcpy`.
fn bytes<T: Copy>(values: &[T]) -> &[u8] {
    unsafe { std::slice::from_raw_parts(values.as_ptr().cast(), std::mem::size_of_val(values)) }
}

/// The bytes of a canonical path, as the C++'s `std::filesystem::path::string()` returns them
/// (`Patch.h:146`): the native narrow encoding, which need not be UTF-8.
#[cfg(unix)]
fn path_bytes(path: &std::path::Path) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt;
    path.as_os_str().as_bytes().to_vec()
}

/// The bytes of a canonical path on a platform whose paths are not a byte string.
#[cfg(not(unix))]
fn path_bytes(path: &std::path::Path) -> Vec<u8> {
    path.to_string_lossy().into_owned().into_bytes()
}

/// `lv2_atom_forge` writing into a fixed buffer (`forge.h`): the same `raw`/`pad`/`write` sequence,
/// the same 64-bit padding and the same `size` updates, so the bytes are the C++'s.
struct Forge<'a> {
    buf: &'a mut [u8],
    offset: usize,
    stack: Option<usize>,
    uris: &'a ForgeUris,
}

impl<'a> Forge<'a> {
    fn new(buf: &'a mut [u8], uris: &'a ForgeUris) -> Self {
        Forge { buf, offset: 0, stack: None, uris }
    }

    /// `lv2_atom_forge_raw`: the written bytes, or `None` when they do not fit (the C++'s null ref).
    fn raw(&mut self, data: &[u8]) -> Option<usize> {
        let out = self.offset;
        if self.offset + data.len() > self.buf.len() {
            return None;
        }
        self.buf[self.offset..self.offset + data.len()].copy_from_slice(data);
        self.offset += data.len();
        if let Some(frame) = self.stack {
            let size = u32::from_ne_bytes(self.buf[frame..frame + 4].try_into().unwrap());
            let next = size.wrapping_add(data.len() as u32);
            self.buf[frame..frame + 4].copy_from_slice(&next.to_ne_bytes());
        }
        Some(out)
    }

    /// `lv2_atom_forge_pad`.
    fn pad(&mut self, written: usize) {
        let pad = [0u8; 8];
        let end = (written + 7) & !7;
        self.raw(&pad[..end - written]);
    }

    /// `lv2_atom_forge_write`: the raw write's ref, then the padding, as the C++ does.
    fn write(&mut self, data: &[u8]) -> Option<usize> {
        let out = self.raw(data);
        self.pad(data.len());
        out
    }

    /// `lv2_atom_forge_top_is`.
    fn top_is(&self, type_: u32) -> bool {
        match self.stack {
            Some(frame) => u32::from_ne_bytes(self.buf[frame + 4..frame + 8].try_into().unwrap()) == type_,
            None => false,
        }
    }

    /// `lv2_atom_forge_primitive`.
    fn primitive(&mut self, atom: &[u8]) -> Option<usize> {
        if self.top_is(self.uris.vector) {
            self.raw(atom)
        } else {
            self.write(atom)
        }
    }

    /// `lv2_atom_forge_object`.
    fn object(&mut self, id: u32, otype: u32) -> Option<usize> {
        let body = [8u32, self.uris.object, id, otype];
        let out = self.raw(bytes(&body));
        self.stack = out;
        out
    }

    /// `lv2_atom_forge_key`.
    fn key(&mut self, key: u32) -> Option<usize> {
        let body = [key, 0];
        self.write(bytes(&body))
    }

    /// `lv2_atom_forge_urid`.
    fn urid(&mut self, id: u32) -> Option<usize> {
        let body = [4u32, self.uris.urid, id];
        self.primitive(bytes(&body))
    }

    /// `lv2_atom_forge_bool`.
    fn bool_(&mut self, value: bool) -> Option<usize> {
        let body = [4u32, self.uris.bool_, if value { 1 } else { 0 }];
        self.primitive(bytes(&body))
    }

    /// `lv2_atom_forge_int`.
    fn int(&mut self, value: i32) -> Option<usize> {
        let body = [4u32, self.uris.int, value as u32];
        self.primitive(bytes(&body))
    }

    /// `lv2_atom_forge_long`.
    fn long(&mut self, value: i64) -> Option<usize> {
        let body = [8u32, self.uris.long, value as u32, (value >> 32) as u32];
        self.primitive(bytes(&body))
    }

    /// `lv2_atom_forge_float`.
    fn float(&mut self, value: f32) -> Option<usize> {
        let body = [4u32, self.uris.float, value.to_bits()];
        self.primitive(bytes(&body))
    }

    /// `lv2_atom_forge_double`.
    fn double(&mut self, value: f64) -> Option<usize> {
        let body = [8u32, self.uris.double, value.to_bits() as u32, (value.to_bits() >> 32) as u32];
        self.primitive(bytes(&body))
    }

    /// `lv2_atom_forge_string_body`.
    fn string_body(&mut self, text: &[u8]) -> Option<usize> {
        let mut out = self.raw(text);
        if out.is_some() {
            out = self.raw(&[0]);
            if out.is_some() {
                self.pad(text.len() + 1);
            }
        }
        out
    }

    /// `lv2_atom_forge_typed_string` for `atom:String` and `atom:Path`.
    fn typed_string(&mut self, type_: u32, text: &[u8]) -> Option<usize> {
        let header = [(text.len() as u32).wrapping_add(1), type_];
        let out = self.raw(bytes(&header));
        if let Some(at) = out {
            if self.string_body(text).is_none() {
                self.buf[at..at + 8].fill(0);
                return None;
            }
        }
        out
    }

    /// `lv2_atom_forge_pop`.
    fn pop(&mut self) {
        self.stack = None;
    }
}

struct Entry {
    info: PropertyInfo,
    id: u32,
    value: Option<PropertyValue>,
}

/// The C++ `Patch` (`Patch.h:17`), without the lilv reading in its constructor.
pub struct Patch {
    entries: Vec<Entry>,
    input: Queue,
    output: Queue,
    set_: u32,
    get_: u32,
    put_: u32,
    property_: u32,
    value_: u32,
    body_: u32,
    object_: u32,
    blank_: u32,
    urid_: u32,
    types_: [u32; 7],
    forge: ForgeUris,
}

// The queues are the only shared state; `entries` is only touched by the control thread, as the C++'s.
unsafe impl Sync for Patch {}

impl Patch {
    /// The C++ constructor (`Patch.h:86`) without lilv: `properties` is the list the constructor
    /// fills (uri, name, type, readable, writable), in the order it fills it, and `urids` is the
    /// crate's map. Panics with the C++'s message past 256 properties.
    pub fn new(properties: Vec<PropertyInfo>, urids: &Urids) -> Patch {
        let forge = ForgeUris::new(urids);
        let set_ = urids.urid(LV2_PATCH__Set);
        let get_ = urids.urid(LV2_PATCH__Get);
        let put_ = urids.urid(LV2_PATCH__Put);
        let property_ = urids.urid(LV2_PATCH__property);
        let value_ = urids.urid(LV2_PATCH__value);
        let body_ = urids.urid(LV2_PATCH__body);
        let object_ = urids.urid(LV2_ATOM__Object);
        let blank_ = urids.urid(LV2_ATOM__Blank);
        let urid_ = urids.urid(LV2_ATOM__URID);
        let mut types_ = [0u32; 7];
        for (i, uri) in
            [LV2_ATOM__Bool, LV2_ATOM__Int, LV2_ATOM__Long, LV2_ATOM__Float, LV2_ATOM__Double, LV2_ATOM__String, LV2_ATOM__Path].into_iter().enumerate()
        {
            types_[i] = urids.urid(uri);
        }
        let mut entries = Vec::with_capacity(properties.len());
        for info in properties {
            if entries.len() == PROPERTY_LIMIT {
                panic!("LV2 property limit exceeded");
            }
            let id = urids.urid(&info.uri);
            entries.push(Entry { info, id, value: None });
        }
        Patch { entries, input: Queue::new(), output: Queue::new(), set_, get_, put_, property_, value_, body_, object_, blank_, urid_, types_, forge }
    }

    /// `Patch::properties` (`Patch.h:118`).
    pub fn properties(&self) -> Vec<PropertyInfo> {
        self.entries.iter().map(|e| e.info.clone()).collect()
    }

    /// `Patch::value` (`Patch.h:119`).
    pub fn value(&self, uri: &str) -> Option<PropertyValue> {
        self.entries.iter().find(|e| e.info.uri == uri).and_then(|e| e.value.clone())
    }

    fn find(&self, uri: &str) -> Option<&Entry> {
        self.entries.iter().find(|e| e.info.uri == uri)
    }

    /// `Patch::update` (`Patch.h:63`).
    fn update(&mut self, id: u32, value: &[u8]) -> bool {
        let entry = match self.entries.iter_mut().find(|e| e.id == id) {
            Some(entry) => entry,
            None => return true, // Unadvertised property, not a generic UI channel.
        };
        let size = u32::from_ne_bytes(value[0..4].try_into().unwrap()) as usize;
        let type_ = u32::from_ne_bytes(value[4..8].try_into().unwrap());
        let data = &value[8..];
        if type_ == self.types_[0] && size == 4 {
            entry.value = Some(PropertyValue::Bool(i32::from_ne_bytes(data[..4].try_into().unwrap()) != 0));
        } else if type_ == self.types_[1] && size == 4 {
            entry.value = Some(PropertyValue::Int(i32::from_ne_bytes(data[..4].try_into().unwrap())));
        } else if type_ == self.types_[2] && size == 8 {
            entry.value = Some(PropertyValue::Long(i64::from_ne_bytes(data[..8].try_into().unwrap())));
        } else if type_ == self.types_[3] && size == 4 {
            let v = f32::from_bits(u32::from_ne_bytes(data[..4].try_into().unwrap()));
            if !v.is_finite() {
                return false;
            }
            entry.value = Some(PropertyValue::Float(v));
        } else if type_ == self.types_[4] && size == 8 {
            let v = f64::from_bits(u64::from_ne_bytes(data[..8].try_into().unwrap()));
            if !v.is_finite() {
                return false;
            }
            entry.value = Some(PropertyValue::Double(v));
        } else if (type_ == self.types_[5] || type_ == self.types_[6]) && size != 0 && data[size - 1] == 0 {
            // Some production plugins include an extra terminator in forge's
            // length argument. Accept trailing zero padding, never hidden text.
            let text = &data[..size];
            let length = text.iter().position(|&b| b == 0).unwrap();
            for &b in &text[length + 1..] {
                if b != 0 {
                    return false;
                }
            }
            let text = String::from_utf8_lossy(&text[..length]).into_owned();
            entry.value = Some(if type_ == self.types_[6] { PropertyValue::Path(FilePath { value: text }) } else { PropertyValue::String(text) });
        } else {
            return false;
        }
        true
    }

    /// `Patch::request` (`Patch.h:120`).
    pub fn request(&mut self, uri: &str, value: Option<&PropertyValue>, port_bytes: u32) -> bool {
        let entry = match self.find(uri) {
            Some(entry) => entry,
            None => return false,
        };
        if value.is_some() && !entry.info.writable {
            return false;
        }
        if let Some(value) = value {
            if entry.info.type_ != PropertyType::Unknown && entry.info.type_ as usize != value.index() + 1 {
                return false;
            }
        }
        let id = entry.id;
        let mut packet = Packet::default();
        let mut forge = Forge::new(&mut packet.bytes, &self.forge);
        forge.object(0, if value.is_some() { self.set_ } else { self.get_ });
        forge.key(self.property_);
        forge.urid(id);
        if let Some(value) = value {
            forge.key(self.value_);
            let mut valid = true;
            match value {
                PropertyValue::Bool(v) => {
                    forge.bool_(*v);
                }
                PropertyValue::Int(v) => {
                    forge.int(*v);
                }
                PropertyValue::Long(v) => {
                    forge.long(*v);
                }
                PropertyValue::Float(v) => {
                    valid = v.is_finite();
                    forge.float(*v);
                }
                PropertyValue::Double(v) => {
                    valid = v.is_finite();
                    forge.double(*v);
                }
                PropertyValue::String(v) => {
                    valid = v.len() <= 2048 && !v.as_bytes().contains(&0);
                    if valid {
                        forge.typed_string(self.types_[5], v.as_bytes());
                    }
                }
                PropertyValue::Path(v) => {
                    let text = v.value.clone();
                    valid = text.len() <= 2048 && !text.as_bytes().contains(&0);
                    if valid {
                        match std::fs::metadata(&text) {
                            Ok(metadata) if metadata.is_file() => {}
                            _ => valid = false,
                        }
                    }
                    let mut bytes = Vec::new();
                    if valid {
                        match std::fs::canonicalize(&text) {
                            Ok(path) => {
                                bytes = path_bytes(&path);
                                valid = bytes.len() <= 2048;
                            }
                            Err(_) => valid = false,
                        }
                    }
                    if valid {
                        forge.typed_string(self.types_[6], &bytes);
                    }
                }
            }
            if !valid {
                return false;
            }
        }
        forge.pop();
        let size = u32::from_ne_bytes(forge.buf[0..4].try_into().unwrap());
        packet.size = size.wrapping_add(8);
        // The C++ compares `packet.size + sizeof(LV2_Atom_Sequence) + sizeof(int64_t)` (Patch.h:157).
        if packet.size > PACKET_BYTES as u32 || packet.size.wrapping_add(24) > port_bytes {
            return false;
        }
        self.input.push(&packet.bytes[..packet.size as usize])
    }

    /// `Patch::pending` (`Patch.h:160`).
    pub fn pending(&self) -> u32 {
        self.input.available()
    }

    /// `Patch::pop` (`Patch.h:161`).
    pub fn pop(&self, packet: &mut Packet) -> bool {
        self.input.pop(packet)
    }

    /// `Patch::clear` (`Patch.h:162`).
    pub fn clear(&mut self) {
        let mut packet = Packet::default();
        while self.input.pop(&mut packet) {}
        while self.output.pop(&mut packet) {}
        for entry in &mut self.entries {
            entry.value = None;
        }
    }

    /// `Patch::collect` (`Patch.h:163`).
    ///
    /// The C++ reads `atom->size` and pushes `size + 8` bytes unconditionally; a slice that does not
    /// hold them ends the push instead, so a short buffer is refused rather than panicking. The
    /// caller (`Host.cpp:338-349`) always passes a whole packet, so the two agree there.
    pub fn collect(&self, atom: &[u8]) -> bool {
        let size = match atom.get(0..4) {
            Some(size) => u32::from_ne_bytes(size.try_into().unwrap()) as usize,
            None => return false,
        };
        match atom.get(..size + 8) {
            Some(packet) => self.output.push(packet),
            None => false,
        }
    }

    /// `Patch::service` (`Patch.h:164`).
    pub fn service(&mut self) -> u32 {
        let mut errors = 0;
        let count = self.output.available();
        for _ in 0..count {
            let mut packet = Packet::default();
            if !self.output.pop(&mut packet) {
                break;
            }
            let atom = &packet.bytes;
            let size = u32::from_ne_bytes(atom[0..4].try_into().unwrap());
            if size < 8 {
                errors += 1;
                continue;
            }
            let otype = u32::from_ne_bytes(atom[12..16].try_into().unwrap());
            let mut property: Option<&[u8]> = None;
            let mut value: Option<&[u8]> = None;
            let mut body: Option<&[u8]> = None;
            if !fields(atom, |key, v| {
                if key == self.property_ {
                    property = Some(v);
                } else if key == self.value_ {
                    value = Some(v);
                } else if key == self.body_ {
                    body = Some(v);
                }
            }) {
                errors += 1;
                continue;
            }
            if otype == self.set_ {
                let property = match property {
                    Some(property) => property,
                    None => {
                        errors += 1;
                        continue;
                    }
                };
                let value = match value {
                    Some(value) => value,
                    None => {
                        errors += 1;
                        continue;
                    }
                };
                if u32::from_ne_bytes(property[4..8].try_into().unwrap()) != self.urid_ || u32::from_ne_bytes(property[0..4].try_into().unwrap()) != 4 {
                    errors += 1;
                    continue;
                }
                let id = u32::from_ne_bytes(property[8..12].try_into().unwrap());
                if !self.update(id, value) {
                    errors += 1;
                }
            } else if otype == self.put_
                && body.is_some()
                && (u32::from_ne_bytes(body.unwrap()[4..8].try_into().unwrap()) == self.object_
                    || u32::from_ne_bytes(body.unwrap()[4..8].try_into().unwrap()) == self.blank_)
            {
                let body = body.unwrap();
                if !fields(body, |key, v| {
                    if !self.update(key, v) {
                        errors += 1;
                    }
                }) {
                    errors += 1;
                }
            }
        }
        errors
    }
}

/// `Patch::fields` (`Patch.h:48`): the object's property bodies, each `key` and value atom.
///
/// The C++ reads a declared size past the 4096-byte packet into the next slot; a slice is used here,
/// so a nested atom that declares more than the packet holds ends the walk instead.
fn fields<'a>(atom: &'a [u8], mut visit: impl FnMut(u32, &'a [u8])) -> bool {
    let size = match atom.get(0..4) {
        Some(size) => u32::from_ne_bytes(size.try_into().unwrap()) as usize,
        None => return false,
    };
    if size < 8 {
        return false;
    }
    let mut at = 16;
    let mut remaining = size - 8;
    while remaining != 0 {
        if remaining < 16 {
            return false;
        }
        let key = match atom.get(at..at + 4) {
            Some(key) => u32::from_ne_bytes(key.try_into().unwrap()),
            None => return false,
        };
        let value_size = match atom.get(at + 8..at + 12) {
            Some(size) => u32::from_ne_bytes(size.try_into().unwrap()) as usize,
            None => return false,
        };
        let total = 16 + ((value_size as u64 + 7) & !7) as usize;
        if total > remaining {
            return false;
        }
        visit(key, &atom[at + 8..]);
        at += total;
        remaining -= total;
    }
    true
}
#[cfg(test)]
mod tests {
    use super::*;

    /// The C++'s `path.string()` (`Patch.h:146`) keeps a canonical path's native bytes, which need
    /// not be UTF-8; `to_string_lossy` would replace them.
    #[cfg(unix)]
    #[test]
    fn path_bytes_keeps_a_non_utf8_path() {
        use std::os::unix::ffi::OsStrExt;
        let path = std::path::PathBuf::from(std::ffi::OsStr::from_bytes(b"a\xffb"));
        assert_eq!(path_bytes(&path), b"a\xffb");
        assert_ne!(path_bytes(&path), path.to_string_lossy().as_bytes());
    }
}
