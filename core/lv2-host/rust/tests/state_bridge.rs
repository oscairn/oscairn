// SPDX-License-Identifier: AGPL-3.0-or-later
//
// The StateBridge's Rust port (core/lv2-host/rust/src/state_bridge.rs) against the C++ class it replaced: the same
// script's results, recorded from the C++ (tests/recorded/state_bridge.txt), every one compared.
//
// Every value printed by the two sides is compared: save/restore statuses, bridge state, the keys,
// types, flags and bytes stored and retrieved, feature lists, mapped paths and asset table entries.

use oscairn_lv2_host::state_bridge::{
    AssetError, AssetReference, AssetResolver, LV2_Descriptor, LV2_Feature, LV2_State_Interface, LV2_State_Map_Path, LV2_State_Retrieve_Function,
    LV2_State_Status, LV2_State_Store_Function, LilvInstance, StateBridge, CALLBACKS, LV2_STATE_ERR_UNKNOWN,
};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::ffi::CStr;
use std::os::raw::{c_char, c_void};
use std::path::PathBuf;

#[path = "../../../test-support/recorded.rs"]
mod recorded;
/// What the C++ answered.
static CPP: recorded::Recorded = recorded::Recorded::new(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/recorded/state_bridge.txt"));

fn run_oracle(script: &str) -> String {
    CPP.text(script)
}

const LV2_STATE_MAP_PATH: &[u8] = b"http://lv2plug.in/ns/ext/state#mapPath";

fn hex_bytes(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}
fn hex_token(bytes: &[u8]) -> String {
    if bytes.is_empty() {
        "-".to_string()
    } else {
        hex_bytes(bytes)
    }
}

fn bstr(bytes: &[u8]) -> String {
    format!("{}:{}", bytes.len(), hex_bytes(bytes))
}

fn bstr_opt(bytes: Option<&[u8]>) -> String {
    bytes.map(bstr).unwrap_or_else(|| "null".to_string())
}

fn unhex(hex: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(hex.len() / 2);
    let mut at = 0;
    while at + 1 < hex.len() {
        out.push(u8::from_str_radix(&hex[at..at + 2], 16).expect("hex"));
        at += 2;
    }
    out
}
fn bytes_token(token: &str) -> Vec<u8> {
    if token == "-" {
        Vec::new()
    } else {
        unhex(token)
    }
}

fn flag(value: bool) -> &'static str {
    if value {
        "1"
    } else {
        "0"
    }
}

extern "C" {
    fn malloc(size: usize) -> *mut c_void;
    fn free(ptr: *mut c_void);
}

fn dup_bytes(bytes: &[u8]) -> *mut c_char {
    unsafe {
        let raw = malloc(bytes.len() + 1) as *mut u8;
        if raw.is_null() {
            return std::ptr::null_mut();
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), raw, bytes.len());
        *raw.add(bytes.len()) = 0;
        raw as *mut c_char
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum OrigMode {
    Prefix,
    Null,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CreateMode {
    Ok,
    Echo,
    Fail,
    FailUnknown,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ResolveMode {
    Ok,
    Mut,
    Fail,
    FailUnknown,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum OpKind {
    Store,
    Retrieve,
    Abstract,
    Absolute,
}

#[derive(Clone)]
struct Op {
    kind: OpKind,
    key: u32,
    type_: u32,
    flags: u32,
    mask: u32,
    bytes: Vec<u8>,
    null: bool,
}

struct Runtime {
    out: String,
    ops: Vec<Op>,
    plugin_save_status: i32,
    plugin_restore_status: i32,
    orig_abstract_mode: OrigMode,
    orig_abstract_prefix: Vec<u8>,
    orig_absolute_mode: OrigMode,
    orig_absolute_prefix: Vec<u8>,
    create_mode: CreateMode,
    create_lib: Vec<u8>,
    create_path: Vec<u8>,
    create_sha: Vec<u8>,
    create_msg: Vec<u8>,
    create_optional: bool,
    resolve_mode: ResolveMode,
    resolve_path: Vec<u8>,
    resolve_sha: Vec<u8>,
    resolve_msg: Vec<u8>,
    original_map_ptr: *const LV2_State_Map_Path,
    sentinel_ptr: *mut c_void,
    marker_ptr: *mut c_void,
}

impl Runtime {
    fn new() -> Self {
        Runtime {
            out: String::new(),
            ops: Vec::new(),
            plugin_save_status: 0,
            plugin_restore_status: 0,
            orig_abstract_mode: OrigMode::Prefix,
            orig_abstract_prefix: Vec::new(),
            orig_absolute_mode: OrigMode::Prefix,
            orig_absolute_prefix: Vec::new(),
            create_mode: CreateMode::Echo,
            create_lib: b"lib".to_vec(),
            create_path: Vec::new(),
            create_sha: b"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".to_vec(),
            create_msg: Vec::new(),
            create_optional: false,
            resolve_mode: ResolveMode::Ok,
            resolve_path: Vec::new(),
            resolve_sha: Vec::new(),
            resolve_msg: Vec::new(),
            original_map_ptr: std::ptr::null(),
            sentinel_ptr: std::ptr::null_mut(),
            marker_ptr: std::ptr::null_mut(),
        }
    }

    fn reset_modes(&mut self) {
        self.ops.clear();
        self.plugin_save_status = 0;
        self.plugin_restore_status = 0;
        self.orig_abstract_mode = OrigMode::Prefix;
        self.orig_abstract_prefix.clear();
        self.orig_absolute_mode = OrigMode::Prefix;
        self.orig_absolute_prefix.clear();
        self.create_mode = CreateMode::Echo;
        self.create_lib = b"lib".to_vec();
        self.create_path.clear();
        self.create_sha = b"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".to_vec();
        self.create_msg.clear();
        self.create_optional = false;
        self.resolve_mode = ResolveMode::Ok;
        self.resolve_path.clear();
        self.resolve_sha.clear();
        self.resolve_msg.clear();
    }
}

thread_local! {
    static RUNTIME: RefCell<Runtime> = RefCell::new(Runtime::new());
}

fn rt<R>(f: impl FnOnce(&mut Runtime) -> R) -> R {
    RUNTIME.with(|cell| f(&mut cell.borrow_mut()))
}

fn emit(line: &str) {
    RUNTIME.with(|cell| {
        let mut runtime = cell.borrow_mut();
        runtime.out.push_str(line);
        runtime.out.push('\n');
    });
}

struct TestResolver;

impl AssetResolver for TestResolver {
    fn create(&mut self, path: &[u8]) -> Result<AssetReference, AssetError> {
        match rt(|r| r.create_mode) {
            CreateMode::Ok => {
                let (library, reference_path, sha256, optional) =
                    rt(|r| (r.create_lib.clone(), r.create_path.clone(), r.create_sha.clone(), r.create_optional));
                let reference = AssetReference { library, path: reference_path, sha256, optional };
                emit(&format!(
                    "resolver create path={} -> ok library={} path={} sha256={} optional={}",
                    bstr(path),
                    bstr(&reference.library),
                    bstr(&reference.path),
                    bstr(&reference.sha256),
                    flag(reference.optional)
                ));
                Ok(reference)
            }
            CreateMode::Echo => {
                let (library, sha256, optional) = rt(|r| (r.create_lib.clone(), r.create_sha.clone(), r.create_optional));
                let reference = AssetReference { library, path: path.to_vec(), sha256, optional };
                emit(&format!(
                    "resolver create path={} -> ok library={} path={} sha256={} optional={}",
                    bstr(path),
                    bstr(&reference.library),
                    bstr(&reference.path),
                    bstr(&reference.sha256),
                    flag(reference.optional)
                ));
                Ok(reference)
            }
            CreateMode::Fail => {
                let message = rt(|r| r.create_msg.clone());
                emit(&format!("resolver create path={} -> fail msg={}", bstr(path), bstr(&message)));
                Err(AssetError::Message(message))
            }
            CreateMode::FailUnknown => {
                emit(&format!("resolver create path={} -> fail-unknown", bstr(path)));
                Err(AssetError::Unknown)
            }
        }
    }

    fn resolve(&mut self, library: &[u8], path: &[u8], sha256: &mut Vec<u8>) -> Result<Vec<u8>, AssetError> {
        let before = sha256.clone();
        let prefix = format!("resolver resolve library={} path={} sha256={}", bstr(library), bstr(path), bstr(&before));
        match rt(|r| r.resolve_mode) {
            ResolveMode::Ok => {
                let result = rt(|r| r.resolve_path.clone());
                emit(&format!("{prefix} -> ok path={}", bstr(&result)));
                Ok(result)
            }
            ResolveMode::Mut => {
                let (result, after) = rt(|r| (r.resolve_path.clone(), r.resolve_sha.clone()));
                *sha256 = after;
                emit(&format!("{prefix} -> ok path={} sha256={}", bstr(&result), bstr(sha256)));
                Ok(result)
            }
            ResolveMode::Fail => {
                let message = rt(|r| r.resolve_msg.clone());
                emit(&format!("{prefix} -> fail msg={}", bstr(&message)));
                Err(AssetError::Message(message))
            }
            ResolveMode::FailUnknown => {
                emit(&format!("{prefix} -> fail-unknown"));
                Err(AssetError::Unknown)
            }
        }
    }
}

unsafe extern "C" fn original_abstract(_handle: *mut c_void, path: *const c_char) -> *mut c_char {
    let path_bytes = if path.is_null() { None } else { Some(unsafe { CStr::from_ptr(path).to_bytes().to_vec() }) };
    let (mode, prefix) = rt(|r| (r.orig_abstract_mode, r.orig_abstract_prefix.clone()));
    if path_bytes.is_none() || mode == OrigMode::Null {
        emit(&format!("orig abstract input={} -> null", bstr_opt(path_bytes.as_deref())));
        return std::ptr::null_mut();
    }
    let input = path_bytes.unwrap();
    let mut result = prefix;
    result.extend_from_slice(&input);
    emit(&format!("orig abstract input={} -> {}", bstr(&input), bstr(&result)));
    dup_bytes(&result)
}

unsafe extern "C" fn original_absolute(_handle: *mut c_void, path: *const c_char) -> *mut c_char {
    let path_bytes = if path.is_null() { None } else { Some(unsafe { CStr::from_ptr(path).to_bytes().to_vec() }) };
    let (mode, prefix) = rt(|r| (r.orig_absolute_mode, r.orig_absolute_prefix.clone()));
    if path_bytes.is_none() || mode == OrigMode::Null {
        emit(&format!("orig absolute input={} -> null", bstr_opt(path_bytes.as_deref())));
        return std::ptr::null_mut();
    }
    let input = path_bytes.unwrap();
    let mut result = prefix;
    result.extend_from_slice(&input);
    emit(&format!("orig absolute input={} -> {}", bstr(&input), bstr(&result)));
    dup_bytes(&result)
}

struct Stored {
    bytes: Vec<u8>,
    type_: u32,
    flags: u32,
}

struct HostState {
    values: BTreeMap<u32, Stored>,
    store_status: i32,
}

unsafe extern "C" fn host_store(context: *mut c_void, key: u32, value: *const c_void, size: usize, type_: u32, flags: u32) -> LV2_State_Status {
    if context.is_null() {
        return LV2_STATE_ERR_UNKNOWN;
    }
    let host = unsafe { &mut *(context as *mut HostState) };
    let bytes = if value.is_null() { Vec::new() } else { unsafe { std::slice::from_raw_parts(value as *const u8, size) }.to_vec() };
    let status = host.store_status;
    let value_text = if value.is_null() { "null".to_string() } else { bstr(&bytes) };
    emit(&format!("host-store key={key} type={type_} flags={flags} value={value_text} status={status}"));
    host.values.insert(key, Stored { bytes, type_, flags });
    status
}

unsafe extern "C" fn host_retrieve(context: *mut c_void, key: u32, size: *mut usize, type_: *mut u32, flags: *mut u32) -> *const c_void {
    if context.is_null() {
        return std::ptr::null();
    }
    let host = unsafe { &mut *(context as *mut HostState) };
    let found = host.values.get(&key);
    emit(&format!("host-retrieve key={key} found={}", flag(found.is_some())));
    let Some(stored) = found else {
        return std::ptr::null();
    };
    if !size.is_null() {
        unsafe { *size = stored.bytes.len() };
    }
    if !type_.is_null() {
        unsafe { *type_ = stored.type_ };
    }
    if !flags.is_null() {
        unsafe { *flags = stored.flags };
    }
    static EMPTY: u8 = 0;
    if stored.bytes.is_empty() {
        &EMPTY as *const u8 as *const c_void
    } else {
        stored.bytes.as_ptr() as *const c_void
    }
}

fn find_map_feature(features: *const *const LV2_Feature) -> Option<*const LV2_Feature> {
    if features.is_null() {
        return None;
    }
    let mut f = features;
    unsafe {
        while !(*f).is_null() {
            let feature = *f;
            if !(*feature).URI.is_null() && CStr::from_ptr((*feature).URI).to_bytes() == LV2_STATE_MAP_PATH {
                return Some(feature);
            }
            f = f.add(1);
        }
    }
    None
}

unsafe fn print_features(features: *const *const LV2_Feature) {
    if features.is_null() {
        return;
    }
    let (original_map, sentinel) = rt(|r| (r.original_map_ptr, r.sentinel_ptr));
    let mut f = features;
    let mut index = 0u64;
    unsafe {
        while !(*f).is_null() {
            let feature = *f;
            let uri = if (*feature).URI.is_null() { None } else { Some(CStr::from_ptr((*feature).URI).to_bytes().to_vec()) };
            let data = (*feature).data;
            let kind = if data.is_null() {
                "null"
            } else if data as *const LV2_State_Map_Path == original_map {
                "original-map"
            } else if data == sentinel {
                "sentinel"
            } else if uri.as_deref() == Some(LV2_STATE_MAP_PATH) {
                "replacement"
            } else {
                "other"
            };
            emit(&format!("feature idx={index} uri={} data={kind}", bstr_opt(uri.as_deref())));
            index += 1;
            f = f.add(1);
        }
    }
}

unsafe fn execute_op(
    op: &Op,
    features: *const *const LV2_Feature,
    store: Option<LV2_State_Store_Function>,
    retrieve: Option<LV2_State_Retrieve_Function>,
    context: *mut c_void,
) {
    match op.kind {
        OpKind::Store => {
            let Some(store_fn) = store else {
                emit("op store no-callback");
                return;
            };
            let value_ptr = if op.null {
                std::ptr::null()
            } else if op.bytes.is_empty() {
                c"".as_ptr() as *const c_void
            } else {
                op.bytes.as_ptr() as *const c_void
            };
            let status = unsafe { store_fn(context, op.key, value_ptr, op.bytes.len(), op.type_, op.flags) };
            emit(&format!("op store key={} -> {status}", op.key));
        }
        OpKind::Retrieve => {
            let Some(retrieve_fn) = retrieve else {
                emit("op retrieve no-callback");
                return;
            };
            let mut size: usize = 0xdeadbeef;
            let mut type_: u32 = 0xfeedface;
            let mut flags: u32 = 0xcafebabe;
            let size_ptr = if op.mask & 1 != 0 { &mut size as *mut usize } else { std::ptr::null_mut() };
            let type_ptr = if op.mask & 2 != 0 { &mut type_ as *mut u32 } else { std::ptr::null_mut() };
            let flags_ptr = if op.mask & 4 != 0 { &mut flags as *mut u32 } else { std::ptr::null_mut() };
            let value = unsafe { retrieve_fn(context, op.key, size_ptr, type_ptr, flags_ptr) };
            let value_text = if value.is_null() {
                "null".to_string()
            } else if !size_ptr.is_null() {
                let bytes = unsafe { std::slice::from_raw_parts(value as *const u8, size) };
                bstr(bytes)
            } else {
                "nonnull".to_string()
            };
            let size_text = if size_ptr.is_null() { "-".to_string() } else { size.to_string() };
            let type_text = if type_ptr.is_null() { "-".to_string() } else { type_.to_string() };
            let flags_text = if flags_ptr.is_null() { "-".to_string() } else { flags.to_string() };
            emit(&format!("op retrieve key={} mask={} -> {value_text} size={size_text} type={type_text} flags={flags_text}", op.key, op.mask));
        }
        OpKind::Abstract | OpKind::Absolute => {
            let is_abstract = op.kind == OpKind::Abstract;
            let name = if is_abstract { "abstract" } else { "absolute" };
            let path_text = if op.null { "null".to_string() } else { bstr(&op.bytes) };
            let Some(feature) = find_map_feature(features) else {
                emit(&format!("op {name} path={path_text} -> nofeature"));
                return;
            };
            let map = unsafe { (*feature).data as *const LV2_State_Map_Path };
            if map.is_null() {
                emit(&format!("op {name} path={path_text} -> nomap"));
                return;
            }
            let callback = unsafe {
                if is_abstract {
                    (*map).abstract_path
                } else {
                    (*map).absolute_path
                }
            };
            let Some(callback) = callback else {
                emit(&format!("op {name} path={path_text} -> nocallback"));
                return;
            };
            let mut path_c = op.bytes.clone();
            path_c.push(0);
            let path_ptr = if op.null { std::ptr::null() } else { path_c.as_ptr() as *const c_char };
            let result = unsafe { callback((*map).handle, path_ptr) };
            let result_text = if result.is_null() {
                "null".to_string()
            } else {
                let bytes = unsafe { CStr::from_ptr(result).to_bytes().to_vec() };
                unsafe { free(result as *mut c_void) };
                bstr(&bytes)
            };
            emit(&format!("op {name} path={path_text} -> {result_text}"));
        }
    }
}

unsafe extern "C" fn plugin_save(
    handle: *mut c_void,
    store: LV2_State_Store_Function,
    context: *mut c_void,
    flags: u32,
    features: *const *const LV2_Feature,
) -> LV2_State_Status {
    let marker = rt(|r| r.marker_ptr);
    emit(&format!("plugin-save handle={} flags={flags} features-null={}", flag(handle == marker), flag(features.is_null())));
    unsafe { print_features(features) };
    let ops = rt(|r| std::mem::take(&mut r.ops));
    for op in &ops {
        unsafe { execute_op(op, features, Some(store), None, context) };
    }
    rt(|r| r.plugin_save_status)
}

unsafe extern "C" fn plugin_restore(
    handle: *mut c_void,
    retrieve: LV2_State_Retrieve_Function,
    context: *mut c_void,
    flags: u32,
    features: *const *const LV2_Feature,
) -> LV2_State_Status {
    let marker = rt(|r| r.marker_ptr);
    emit(&format!("plugin-restore handle={} flags={flags} features-null={}", flag(handle == marker), flag(features.is_null())));
    unsafe { print_features(features) };
    let ops = rt(|r| std::mem::take(&mut r.ops));
    for op in &ops {
        unsafe { execute_op(op, features, None, Some(retrieve), context) };
    }
    rt(|r| r.plugin_restore_status)
}

unsafe extern "C" fn original_extension(_uri: *const c_char) -> *const c_void {
    static VALUE: u8 = 0;
    &VALUE as *const u8 as *const c_void
}

fn parse_u32(token: &str) -> u32 {
    token.parse().expect("a u32")
}

fn parse_i32(token: &str) -> i32 {
    token.parse().expect("an i32")
}

fn run_rust(script: &str) -> String {
    let marker = Box::new(0u32);
    let pimpl_marker = Box::new(0u32);
    let sentinel = Box::new(0u32);
    let marker_ptr = marker.as_ref() as *const u32 as *mut c_void;
    let pimpl_ptr = pimpl_marker.as_ref() as *const u32 as *mut c_void;
    let sentinel_ptr = sentinel.as_ref() as *const u32 as *mut c_void;
    let original_map = LV2_State_Map_Path { handle: std::ptr::null_mut(), abstract_path: Some(original_abstract), absolute_path: Some(original_absolute) };
    let original_map_ptr = &original_map as *const LV2_State_Map_Path;
    let mut resolver = TestResolver;
    let resolver_ptr: *mut dyn AssetResolver = &mut resolver as &mut dyn AssetResolver as *mut dyn AssetResolver;
    let mut table: BTreeMap<Vec<u8>, AssetReference> = BTreeMap::new();
    let table_ptr = &mut table as *mut BTreeMap<Vec<u8>, AssetReference>;
    let mut host = HostState { values: BTreeMap::new(), store_status: 0 };
    let host_ptr = &mut host as *mut HostState as *mut c_void;
    let base_descriptor = LV2_Descriptor {
        URI: c"urn:oscairn:test:plugin".as_ptr(),
        instantiate: None,
        connect_port: None,
        activate: None,
        run: None,
        deactivate: None,
        cleanup: None,
        extension_data: Some(original_extension),
    };
    let instance = LilvInstance { lv2_descriptor: &base_descriptor, lv2_handle: marker_ptr, pimpl: pimpl_ptr };
    let plugin_interface = LV2_State_Interface { save: Some(plugin_save), restore: Some(plugin_restore) };
    RUNTIME.with(|cell| {
        let mut runtime = cell.borrow_mut();
        *runtime = Runtime::new();
        runtime.original_map_ptr = original_map_ptr;
        runtime.sentinel_ptr = sentinel_ptr;
        runtime.marker_ptr = marker_ptr;
    });
    let mut bridge = unsafe { StateBridge::new(&instance, &plugin_interface) };
    let map_uri = c"http://lv2plug.in/ns/ext/state#mapPath".as_ptr();
    let unknown_uri = c"urn:oscairn:test:unknown".as_ptr();

    for line in script.lines() {
        let tokens: Vec<&str> = line.split_whitespace().collect();
        let Some(&command) = tokens.first() else { continue };
        match command {
            "reset" => {
                bridge = unsafe { StateBridge::new(&instance, &plugin_interface) };
                table.clear();
                host.values.clear();
                host.store_status = 0;
                rt(|r| r.reset_modes());
            }
            "directory" => bridge.directory = bytes_token(tokens[1]),
            "assets" => match tokens[1] {
                "none" => {
                    bridge.assets = None;
                    bridge.table = None;
                }
                "both" => {
                    bridge.assets = Some(resolver_ptr);
                    bridge.table = Some(table_ptr);
                }
                "resolver" => {
                    bridge.assets = Some(resolver_ptr);
                    bridge.table = None;
                }
                "table" => {
                    bridge.assets = None;
                    bridge.table = Some(table_ptr);
                }
                other => panic!("unknown assets mode {other}"),
            },
            "asset-table" => {
                let reference = AssetReference {
                    library: bytes_token(tokens[2]),
                    path: bytes_token(tokens[3]),
                    sha256: bytes_token(tokens[4]),
                    optional: tokens[5] == "1",
                };
                table.insert(bytes_token(tokens[1]), reference);
            }
            "asset-table-clear" => table.clear(),
            "resolver-create" => match tokens[1] {
                "ok" => rt(|r| {
                    r.create_mode = CreateMode::Ok;
                    r.create_lib = bytes_token(tokens[2]);
                    r.create_path = bytes_token(tokens[3]);
                    r.create_sha = bytes_token(tokens[4]);
                    r.create_optional = tokens[5] == "1";
                }),
                "echo" => rt(|r| {
                    r.create_mode = CreateMode::Echo;
                    r.create_lib = bytes_token(tokens[2]);
                    r.create_sha = bytes_token(tokens[3]);
                    r.create_optional = tokens[4] == "1";
                }),
                "fail" => rt(|r| {
                    r.create_mode = CreateMode::Fail;
                    r.create_msg = bytes_token(tokens[2]);
                }),
                "fail-unknown" => rt(|r| r.create_mode = CreateMode::FailUnknown),
                other => panic!("unknown create mode {other}"),
            },
            "resolver-resolve" => match tokens[1] {
                "ok" => rt(|r| {
                    r.resolve_mode = ResolveMode::Ok;
                    r.resolve_path = bytes_token(tokens[2]);
                }),
                "mut" => rt(|r| {
                    r.resolve_mode = ResolveMode::Mut;
                    r.resolve_path = bytes_token(tokens[2]);
                    r.resolve_sha = bytes_token(tokens[3]);
                }),
                "fail" => rt(|r| {
                    r.resolve_mode = ResolveMode::Fail;
                    r.resolve_msg = bytes_token(tokens[2]);
                }),
                "fail-unknown" => rt(|r| r.resolve_mode = ResolveMode::FailUnknown),
                other => panic!("unknown resolve mode {other}"),
            },
            "orig-abstract" => match tokens[1] {
                "prefix" => rt(|r| {
                    r.orig_abstract_mode = OrigMode::Prefix;
                    r.orig_abstract_prefix = bytes_token(tokens[2]);
                }),
                "null" => rt(|r| r.orig_abstract_mode = OrigMode::Null),
                other => panic!("unknown orig-abstract mode {other}"),
            },
            "orig-absolute" => match tokens[1] {
                "prefix" => rt(|r| {
                    r.orig_absolute_mode = OrigMode::Prefix;
                    r.orig_absolute_prefix = bytes_token(tokens[2]);
                }),
                "null" => rt(|r| r.orig_absolute_mode = OrigMode::Null),
                other => panic!("unknown orig-absolute mode {other}"),
            },
            "op" => {
                let mut op = Op { kind: OpKind::Store, key: 0, type_: 0, flags: 0, mask: 0, bytes: Vec::new(), null: false };
                match tokens[1] {
                    "store" => {
                        op.kind = OpKind::Store;
                        op.key = parse_u32(tokens[2]);
                        op.type_ = parse_u32(tokens[3]);
                        op.flags = parse_u32(tokens[4]);
                        if tokens[5] == "null" {
                            op.null = true;
                        } else {
                            op.bytes = bytes_token(tokens[5]);
                        }
                    }
                    "retrieve" => {
                        op.kind = OpKind::Retrieve;
                        op.key = parse_u32(tokens[2]);
                        op.mask = parse_u32(tokens[3]);
                    }
                    "abstract" => {
                        op.kind = OpKind::Abstract;
                        op.bytes = bytes_token(tokens[2]);
                    }
                    "abstract-null" => {
                        op.kind = OpKind::Abstract;
                        op.null = true;
                    }
                    "absolute" => {
                        op.kind = OpKind::Absolute;
                        op.bytes = bytes_token(tokens[2]);
                    }
                    "absolute-null" => {
                        op.kind = OpKind::Absolute;
                        op.null = true;
                    }
                    other => panic!("unknown op {other}"),
                }
                rt(|r| r.ops.push(op));
            }
            "ops-clear" => rt(|r| r.ops.clear()),
            "plugin-save-status" => rt(|r| r.plugin_save_status = parse_i32(tokens[1])),
            "plugin-restore-status" => rt(|r| r.plugin_restore_status = parse_i32(tokens[1])),
            "store-status" => host.store_status = parse_i32(tokens[1]),
            "save" | "restore" => {
                let flags = parse_u32(tokens[1]);
                let spec = tokens[2];
                let mut feature_storage: Vec<LV2_Feature> = Vec::new();
                let mut feature_pointers: Vec<*const LV2_Feature> = Vec::new();
                let null_features = spec == "null";
                if spec != "null" && spec != "none" {
                    for part in spec.split(',') {
                        let feature = match part {
                            "map" => LV2_Feature { URI: map_uri, data: original_map_ptr as *mut c_void },
                            "mapnull" => LV2_Feature { URI: map_uri, data: std::ptr::null_mut() },
                            "unknown" => LV2_Feature { URI: unknown_uri, data: sentinel_ptr },
                            "unknownnull" => LV2_Feature { URI: unknown_uri, data: std::ptr::null_mut() },
                            other => panic!("unknown feature {other}"),
                        };
                        feature_storage.push(feature);
                    }
                }
                if !null_features {
                    for feature in &feature_storage {
                        feature_pointers.push(feature as *const LV2_Feature);
                    }
                    feature_pointers.push(std::ptr::null());
                }
                let features_ptr = if null_features { std::ptr::null() } else { feature_pointers.as_ptr() };
                let bridge_ptr = &mut bridge as *mut StateBridge as *mut c_void;
                if command == "save" {
                    let result = unsafe { oscairn_lv2_host::state_bridge::save(bridge_ptr, host_store, host_ptr, flags, features_ptr) };
                    emit(&format!("save result={result}"));
                } else {
                    let result = unsafe { oscairn_lv2_host::state_bridge::restore(bridge_ptr, host_retrieve, host_ptr, flags, features_ptr) };
                    emit(&format!("restore result={result}"));
                }
            }
            "host" => {
                for (key, stored) in &host.values {
                    emit(&format!("host key={key} type={} flags={} value={}", stored.type_, stored.flags, bstr(&stored.bytes)));
                }
            }
            "host-clear" => host.values.clear(),
            "report" => emit(&format!(
                "report status={} missing={} assetError={} originalPaths={} directory={} assets={} table={}",
                bridge.status,
                flag(bridge.missing_path),
                bstr(&bridge.asset_error),
                flag(!bridge.original_paths.is_null()),
                bstr(&bridge.directory),
                flag(bridge.assets.is_some()),
                flag(bridge.table.is_some())
            )),
            "table" => {
                for (name, reference) in &table {
                    emit(&format!(
                        "table name={} library={} path={} sha256={} optional={}",
                        bstr(name),
                        bstr(&reference.library),
                        bstr(&reference.path),
                        bstr(&reference.sha256),
                        flag(reference.optional)
                    ));
                }
            }
            "proxy" => {
                let bridge_ptr = &mut bridge as *mut StateBridge as *mut c_void;
                let proxy = bridge.proxy();
                let uri = if proxy.lv2_descriptor.is_null() {
                    None
                } else {
                    let uri = unsafe { (*proxy.lv2_descriptor).URI };
                    if uri.is_null() {
                        None
                    } else {
                        Some(unsafe { CStr::from_ptr(uri).to_bytes().to_vec() })
                    }
                };
                emit(&format!(
                    "proxy handle={} descriptor={} pimpl={} uri={}",
                    flag(proxy.lv2_handle == bridge_ptr),
                    flag(std::ptr::eq(proxy.lv2_descriptor, &bridge.descriptor)),
                    flag(proxy.pimpl == pimpl_ptr),
                    bstr_opt(uri.as_deref())
                ));
            }
            "ext" => {
                let uri = bytes_token(tokens[1]);
                let mut uri_c = uri.clone();
                uri_c.push(0);
                let uri_ptr = uri_c.as_ptr() as *const c_char;
                let from_descriptor = match bridge.descriptor.extension_data {
                    Some(extension) => unsafe { extension(uri_ptr) },
                    None => std::ptr::null(),
                };
                let proxy = bridge.proxy();
                let from_proxy = if proxy.lv2_descriptor.is_null() {
                    std::ptr::null()
                } else {
                    match unsafe { (*proxy.lv2_descriptor).extension_data } {
                        Some(extension) => unsafe { extension(uri_ptr) },
                        None => std::ptr::null(),
                    }
                };
                let callbacks = &CALLBACKS as *const LV2_State_Interface as *const c_void;
                emit(&format!(
                    "ext uri={} descriptor={} proxy={} callbacks={}",
                    bstr(&uri),
                    flag(!from_descriptor.is_null()),
                    flag(!from_proxy.is_null()),
                    flag(from_descriptor == callbacks && from_proxy == callbacks)
                ));
            }
            other => panic!("unknown command {other}"),
        }
    }
    RUNTIME.with(|cell| cell.borrow().out.clone())
}

fn compare(script: &str) -> String {
    let expected = run_oracle(script);
    let actual = run_rust(script);
    assert!(expected == actual, "the StateBridge:\n--- C++\n{expected}\n--- Rust\n{actual}");
    assert!(!expected.is_empty(), "the script produced no output");
    expected
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = recorded::folder(&format!("state-bridge-{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("the temp directory");
    dir
}

#[test]
fn the_bridge_matches_the_cpp_for_save_and_restore() {
    let interface = hex_bytes(b"http://lv2plug.in/ns/ext/state#interface");
    let map_path = hex_bytes(b"http://lv2plug.in/ns/ext/state#mapPath");
    let script = format!(
        "reset\n\
         proxy\n\
         ext {interface}\n\
         ext {map_path}\n\
         ext -\n\
         report\n\
         plugin-save-status 0\n\
         op store 7 99 1 68656c6c6f\n\
         op store 8 3 6 -\n\
         op store 9 2 2 null\n\
         save 5 map,unknown\n\
         report\n\
         table\n\
         host\n\
         plugin-restore-status 0\n\
         op retrieve 7 7\n\
         op retrieve 8 7\n\
         op retrieve 9 7\n\
         op retrieve 10 7\n\
         op retrieve 7 0\n\
         op retrieve 8 5\n\
         restore 9 map,unknownnull\n\
         report\n\
         host\n\
         reset\n\
         plugin-save-status 5\n\
         op store 1 1 1 0102\n\
         op store 2 2 2 0304\n\
         save 0 map\n\
         report\n\
         host\n\
         plugin-save-status 0\n\
         op store 3 1 1 05\n\
         save 0 map\n\
         report\n\
         reset\n\
         plugin-restore-status 2\n\
         op retrieve 1 7\n\
         restore 0 map\n\
         report\n\
         plugin-restore-status 0\n\
         op retrieve 1 7\n\
         restore 0 map\n\
         report\n\
         plugin-restore-status 4\n\
         restore 0 map\n\
         report\n\
         plugin-save-status 0\n\
         save 0 map\n\
         report\n\
         reset\n\
         save 4294967295 none\n\
         restore 4294967295 null\n\
         report\n\
         reset\n\
         op abstract 61\n\
         op absolute 62\n\
         save 0 mapnull\n\
         restore 0 mapnull\n\
         report\n"
    );
    let output = compare(&script);
    assert!(output.contains("save result=5"), "plugin save error:\n{output}");
    assert!(output.contains("restore result=4"), "restore error overwrites:\n{output}");
    assert!(output.contains("proxy handle=1 descriptor=1 pimpl=1 uri=23:75726e3a6f73636169726e3a746573743a706c7567696e"), "proxy:\n{output}");
    assert!(output.contains("callbacks=1"), "extension data callbacks:\n{output}");
    assert!(output.contains("op retrieve key=10 mask=7 -> null size=3735928559 type=4277009102 flags=3405691582"), "missing key keeps outputs:\n{output}");
    assert!(output.contains("host key=7 type=99 flags=1 value=5:68656c6c6f"), "stored bytes:\n{output}");
}

#[test]
fn the_bridge_matches_the_cpp_for_paths_and_assets() {
    let dir = temp_dir("paths");
    let exists = dir.join("exists.txt");
    std::fs::write(&exists, b"x").expect("writes the existing file");
    let dir_prefix = format!("{}/", dir.to_str().expect("a UTF-8 temp path"));
    let dir_hex = hex_bytes(dir_prefix.as_bytes());
    let long_sha = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    let long_sha_hex = hex_bytes(long_sha.as_bytes());
    let short_sha = hex_bytes(b"abc");
    let abstract_name = b"oscairn-assets/0123456789abcdef/file.txt";
    let mut prefixed_abstract = dir_prefix.as_bytes().to_vec();
    prefixed_abstract.extend_from_slice(abstract_name);
    let invalid_path = vec![0x80, 0xff, 0x2f, 0xfe, 0x00, 0x41];
    let invalid_path = invalid_path.into_iter().filter(|&b| b != 0).collect::<Vec<u8>>();
    let script = format!(
        "reset\n\
         orig-abstract prefix 6162733a\n\
         orig-absolute prefix {dir_hex}\n\
         op abstract 66696c652e747874\n\
         op absolute 6578697374732e747874\n\
         restore 0 map\n\
         report\n\
         op absolute 6d697373696e672e747874\n\
         restore 0 map\n\
         report\n\
         orig-absolute null\n\
         op absolute 61\n\
         restore 0 map\n\
         report\n\
         orig-abstract null\n\
         op abstract 61\n\
         restore 0 map\n\
         report\n\
         reset\n\
         assets resolver\n\
         op abstract 61\n\
         save 0 map\n\
         report\n\
         reset\n\
         assets table\n\
         op absolute 61\n\
         save 0 map\n\
         report\n\
         reset\n\
         assets both\n\
         directory {dir_hex}\n\
         orig-abstract prefix 6162733a\n\
         orig-absolute prefix {dir_hex}\n\
         resolver-create ok 6c6962 7375622f6469722f66696c652e747874 {long_sha_hex} 0\n\
         op abstract 2f746d702f666f6f2e747874\n\
         op abstract -\n\
         op abstract-null\n\
         save 7 map,unknown\n\
         report\n\
         table\n\
         asset-table {abstract_name_hex} 6c6962 7375622f6469722f66696c652e747874 {long_sha_hex} 1\n\
         resolver-resolve mut {exists_hex} {short_sha}\n\
         op absolute {prefixed_abstract_hex}\n\
         op absolute {abstract_name_hex}\n\
         save 0 map\n\
         report\n\
         table\n\
         resolver-resolve fail 626f6f6d\n\
         op absolute {prefixed_abstract_hex}\n\
         save 0 map\n\
         report\n\
         table\n\
         reset\n\
         assets both\n\
         directory {dir_hex}\n\
         orig-absolute prefix {dir_hex}\n\
         resolver-create echo 6c6962 {short_sha} 1\n\
         op abstract {invalid_path_hex}\n\
         save 0 map\n\
         report\n\
         table\n\
         reset\n\
         assets both\n\
         resolver-create echo 6c6962 0123456789abcdef0123456789abcdef 0\n\
         op abstract 612f622f\n\
         save 0 map\n\
         report\n\
         table\n\
         reset\n\
         assets both\n\
         resolver-create fail 6e6f2073746f7265\n\
         op abstract 61\n\
         save 0 map\n\
         report\n\
         table\n\
         reset\n\
         assets both\n\
         resolver-create fail-unknown\n\
         op abstract 61\n\
         save 0 map\n\
         report\n\
         table\n\
         reset\n\
         assets both\n\
         asset-table {abstract_name_hex} 6c6962 7375622f6469722f66696c652e747874 {long_sha_hex} 0\n\
         resolver-resolve fail 6e6f2066696c65\n\
         op absolute {abstract_name_hex}\n\
         restore 0 map\n\
         report\n\
         reset\n\
         assets both\n\
         asset-table {abstract_name_hex} 6c6962 7375622f6469722f66696c652e747874 {long_sha_hex} 0\n\
         resolver-resolve fail-unknown\n\
         op absolute {abstract_name_hex}\n\
         restore 0 map\n\
         report\n\
         reset\n\
         assets both\n\
         asset-table {abstract_name_hex} 6c6962 7375622f6469722f66696c652e747874 {long_sha_hex} 0\n\
         resolver-resolve fail 6e6f0066696c65\n\
         op absolute {abstract_name_hex}\n\
         restore 0 map\n\
         report\n",
        abstract_name_hex = hex_bytes(abstract_name),
        exists_hex = hex_bytes(exists.to_str().expect("UTF-8 path").as_bytes()),
        prefixed_abstract_hex = hex_bytes(&prefixed_abstract),
        invalid_path_hex = hex_bytes(&invalid_path),
    );
    let output = compare(&script);
    assert!(output.contains("orig absolute input=10:6578697374732e747874 ->"), "original absolute mapping:\n{output}");
    assert!(output.contains("table name=40:6f73636169726e2d6173736574732f303132333435363738396162636465662f66696c652e747874"), "asset name:\n{output}");
    assert!(
        output.contains("op absolute path=40:6f73636169726e2d6173736574732f303132333435363738396162636465662f66696c652e747874 ->"),
        "directory prefix stripped:\n{output}"
    );
    assert!(output.contains("-> fail msg=7:6e6f0066696c65"), "resolver error with an embedded NUL:\n{output}");
    assert!(output.contains("assetError=2:6e6f"), "resolver error stops at the embedded NUL:\n{output}");
    let _ = std::fs::remove_dir_all(&dir);
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn below(&mut self, limit: u32) -> u32 {
        self.next() as u32 % limit
    }

    fn byte(&mut self) -> u8 {
        self.next() as u8
    }
}

fn hostile_bytes(rng: &mut Rng, max: usize) -> Vec<u8> {
    let length = rng.below(max as u32 + 1) as usize;
    let mut out = Vec::with_capacity(length);
    for _ in 0..length {
        let byte = match rng.below(10) {
            0 => b'/',
            1 => b'.',
            2 => b'\\',
            3 => rng.byte().wrapping_add(0x80),
            4 => b' ',
            5 => 0x7f,
            6 => 0x01 + (rng.byte() % 0x1f),
            _ => 0x20 + (rng.byte() % 0x5f),
        };
        out.push(if byte == 0 { 1 } else { byte });
    }
    out
}

fn value_bytes(rng: &mut Rng, max: usize) -> Vec<u8> {
    let length = rng.below(max as u32 + 1) as usize;
    (0..length).map(|_| rng.byte()).collect()
}

fn hostile_script(seed: u64, cases: usize) -> String {
    let mut rng = Rng(seed);
    let mut lines: Vec<String> = Vec::new();
    let specs = ["none", "null", "map", "map,unknown", "unknown,map", "map,map", "unknownnull,map", "unknown"];
    let statuses = [0, 0, 0, 1, 2, 3, 4, 5, 6, 7, 99];
    for case in 0..cases {
        lines.push("reset".into());
        let directory = if case % 5 == 0 { Vec::new() } else { hostile_bytes(&mut rng, 24) };
        lines.push(format!("directory {}", if directory.is_empty() { "-".into() } else { hex_bytes(&directory) }));
        let assets = match rng.below(10) {
            0 | 1 => "none",
            2 => "resolver",
            3 => "table",
            _ => "both",
        };
        lines.push(format!("assets {assets}"));
        let mut table_keys: Vec<Vec<u8>> = Vec::new();
        if assets == "both" || assets == "table" {
            let count = rng.below(3);
            for _ in 0..count {
                let key = hostile_bytes(&mut rng, 20);
                let library = hostile_bytes(&mut rng, 12);
                let path = hostile_bytes(&mut rng, 20);
                let sha = value_bytes(&mut rng, 40);
                let optional = rng.below(2) == 1;
                let token = |bytes: &[u8]| if bytes.is_empty() { "-".to_string() } else { hex_bytes(bytes) };
                lines.push(format!("asset-table {} {} {} {} {}", token(&key), token(&library), token(&path), token(&sha), flag(optional)));
                table_keys.push(key);
            }
        }
        match rng.below(9) {
            0 | 1 => lines.push("resolver-create ok 6c6962 7375622f6469722f66696c652e747874 0123456789abcdef0123456789abcdef 0".into()),
            2 => lines.push("resolver-create fail 6e6f2073746f7265".into()),
            3 => lines.push("resolver-create fail-unknown".into()),
            _ => {
                let lib = hostile_bytes(&mut rng, 10);
                let sha = value_bytes(&mut rng, 40);
                let optional = rng.below(2) == 1;
                let token = |bytes: &[u8]| if bytes.is_empty() { "-".to_string() } else { hex_bytes(bytes) };
                lines.push(format!("resolver-create echo {} {} {}", token(&lib), token(&sha), flag(optional)));
            }
        }
        match rng.below(8) {
            0 | 1 => {
                let path = hostile_bytes(&mut rng, 24);
                lines.push(format!("resolver-resolve ok {}", if path.is_empty() { "-".into() } else { hex_bytes(&path) }));
            }
            2 => {
                let path = hostile_bytes(&mut rng, 24);
                let sha = value_bytes(&mut rng, 40);
                let token = |bytes: &[u8]| if bytes.is_empty() { "-".to_string() } else { hex_bytes(bytes) };
                lines.push(format!("resolver-resolve mut {} {}", token(&path), token(&sha)));
            }
            3 => lines.push("resolver-resolve fail 6e6f2066696c65".into()),
            4 => lines.push("resolver-resolve fail-unknown".into()),
            _ => {
                let path = hostile_bytes(&mut rng, 24);
                lines.push(format!("resolver-resolve ok {}", if path.is_empty() { "-".into() } else { hex_bytes(&path) }));
            }
        }
        for command in ["orig-abstract", "orig-absolute"] {
            if rng.below(6) == 0 {
                lines.push(format!("{command} null"));
            } else {
                let prefix = hostile_bytes(&mut rng, 16);
                lines.push(format!("{command} prefix {}", if prefix.is_empty() { "-".into() } else { hex_bytes(&prefix) }));
            }
        }
        lines.push(format!("plugin-save-status {}", statuses[rng.below(statuses.len() as u32) as usize]));
        lines.push(format!("plugin-restore-status {}", statuses[rng.below(statuses.len() as u32) as usize]));
        lines.push(format!("store-status {}", [0, 0, 0, 1, 5, 6][rng.below(6) as usize]));
        let spec = specs[rng.below(specs.len() as u32) as usize];
        let mut stored_keys: Vec<u32> = Vec::new();
        let mut save_ops: Vec<String> = Vec::new();
        for _ in 0..1 + rng.below(4) {
            match rng.below(10) {
                0..=5 => {
                    let key = rng.below(16);
                    let type_ = if rng.below(3) == 0 { 0xdeadbeef } else { rng.below(1000) };
                    let flags = if rng.below(3) == 0 { 0xffffffff } else { rng.below(16) };
                    let value = match rng.below(10) {
                        0 => "null".to_string(),
                        1 => "-".to_string(),
                        2 => hex_token(&value_bytes(&mut rng, 32)),
                        3 => hex_token(&value_bytes(&mut rng, 96)),
                        4 if case % 37 == 0 => hex_token(&vec![case as u8; 2048]),
                        _ => {
                            let bytes = value_bytes(&mut rng, 32);
                            if bytes.is_empty() {
                                "-".to_string()
                            } else {
                                hex_bytes(&bytes)
                            }
                        }
                    };
                    save_ops.push(format!("op store {key} {type_} {flags} {value}"));
                    stored_keys.push(key);
                }
                6 | 7 => {
                    let key = rng.below(16);
                    let mask = rng.below(8);
                    save_ops.push(format!("op retrieve {key} {mask}"));
                }
                _ => {
                    let mut path = if rng.below(3) == 0 && !table_keys.is_empty() {
                        let key = &table_keys[rng.below(table_keys.len() as u32) as usize];
                        if rng.below(2) == 0 && !directory.is_empty() {
                            let mut prefixed = directory.clone();
                            prefixed.extend_from_slice(key);
                            prefixed
                        } else {
                            key.clone()
                        }
                    } else {
                        hostile_bytes(&mut rng, 32)
                    };
                    if rng.below(5) == 0 {
                        let kind = if rng.below(2) == 0 { "abstract-null" } else { "absolute-null" };
                        lines.push(format!("op {kind}"));
                    } else {
                        if rng.below(4) == 0 && !path.is_empty() {
                            path.push(b'/');
                        }
                        lines.push(format!(
                            "op {} {}",
                            if rng.below(2) == 0 { "abstract" } else { "absolute" },
                            if path.is_empty() { "-".into() } else { hex_bytes(&path) }
                        ));
                    }
                }
            }
        }
        for op in &save_ops {
            lines.push(op.clone());
        }
        let flags = if rng.below(3) == 0 { 0xffffffff } else { rng.below(16) };
        lines.push(format!("save {flags} {spec}"));
        lines.push("report".into());
        lines.push("table".into());
        lines.push("host".into());
        for _ in 0..1 + rng.below(4) {
            match rng.below(10) {
                0..=5 => {
                    let key =
                        if !stored_keys.is_empty() && rng.below(2) == 0 { stored_keys[rng.below(stored_keys.len() as u32) as usize] } else { rng.below(16) };
                    let mask = rng.below(8);
                    lines.push(format!("op retrieve {key} {mask}"));
                }
                6..=8 => {
                    let mut path = if rng.below(3) == 0 && !table_keys.is_empty() {
                        let key = &table_keys[rng.below(table_keys.len() as u32) as usize];
                        if rng.below(2) == 0 && !directory.is_empty() {
                            let mut prefixed = directory.clone();
                            prefixed.extend_from_slice(key);
                            prefixed
                        } else {
                            key.clone()
                        }
                    } else {
                        hostile_bytes(&mut rng, 32)
                    };
                    if rng.below(5) == 0 {
                        let kind = if rng.below(2) == 0 { "abstract-null" } else { "absolute-null" };
                        lines.push(format!("op {kind}"));
                    } else {
                        if rng.below(4) == 0 && !path.is_empty() {
                            path.push(b'/');
                        }
                        lines.push(format!(
                            "op {} {}",
                            if rng.below(2) == 0 { "abstract" } else { "absolute" },
                            if path.is_empty() { "-".into() } else { hex_bytes(&path) }
                        ));
                    }
                }
                _ => {
                    let key = rng.below(16);
                    let value = value_bytes(&mut rng, 8);
                    lines.push(format!("op store {key} 1 1 {}", hex_token(&value)));
                }
            }
        }
        let flags = if rng.below(3) == 0 { 0xffffffff } else { rng.below(16) };
        lines.push(format!("restore {flags} {spec}"));
        lines.push("report".into());
        lines.push("table".into());
        lines.push("host".into());
    }
    let mut script = lines.join("\n");
    script.push('\n');
    script
}

#[test]
fn the_bridge_matches_the_cpp_for_hostile_inputs() {
    let cases = 240usize;
    let script = hostile_script(0x9e3779b97f4a7c15, cases);
    assert_eq!(script.lines().filter(|line| *line == "reset").count(), cases, "the generated cases");
    let output = compare(&script);
    let reports = output.lines().filter(|line| line.starts_with("report ")).count();
    assert!(reports >= cases * 2, "every save and restore reported: {reports}");
    assert!(output.contains("0:") || output.contains("value=0:"), "empty values were exercised");
    assert!(output.contains("status=99") || output.contains("-> 99"), "unknown statuses were exercised");
}

#[test]
fn null_callbacks_do_not_panic() {
    let instance = LilvInstance { lv2_descriptor: std::ptr::null(), lv2_handle: std::ptr::null_mut(), pimpl: std::ptr::null_mut() };
    let state = LV2_State_Interface { save: None, restore: None };
    let mut bridge = unsafe { StateBridge::new(&instance, &state) };
    let features = [std::ptr::null::<LV2_Feature>(); 1];
    unsafe extern "C" fn store(_: *mut c_void, _: u32, _: *const c_void, _: usize, _: u32, _: u32) -> LV2_State_Status {
        0
    }
    unsafe extern "C" fn retrieve(_: *mut c_void, _: u32, _: *mut usize, _: *mut u32, _: *mut u32) -> *const c_void {
        std::ptr::null()
    }
    let bridge_ptr = &mut bridge as *mut StateBridge as *mut c_void;
    let result = unsafe { oscairn_lv2_host::state_bridge::abstract_path(bridge_ptr, std::ptr::null()) };
    assert!(result.is_null());
    assert_eq!(bridge.status, LV2_STATE_ERR_UNKNOWN, "a null original map sets the status");
    let save_status = unsafe { oscairn_lv2_host::state_bridge::save(bridge_ptr, store, std::ptr::null_mut(), 0, features.as_ptr()) };
    let restore_status = unsafe { oscairn_lv2_host::state_bridge::restore(bridge_ptr, retrieve, std::ptr::null_mut(), 0, features.as_ptr()) };
    assert_eq!(save_status, LV2_STATE_ERR_UNKNOWN);
    assert_eq!(restore_status, LV2_STATE_ERR_UNKNOWN);
    let result = unsafe { oscairn_lv2_host::state_bridge::asset_path(bridge_ptr, std::ptr::null()) };
    assert!(!result.is_null());
    unsafe { free(result as *mut c_void) };
    let result = unsafe { oscairn_lv2_host::state_bridge::absolute_path(bridge_ptr, std::ptr::null()) };
    assert!(result.is_null());
    let mut proxy = bridge.proxy();
    assert_eq!(proxy.lv2_handle, bridge_ptr);
    assert_eq!(proxy.lv2_descriptor, &bridge.descriptor as *const LV2_Descriptor);
    let _ = &mut proxy;
}
