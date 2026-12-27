// SPDX-License-Identifier: AGPL-3.0-or-later
//! The LV2 host's state proxy (`core/lv2-host/StateBridge.h`) in Rust.
//!
//! Lilv's restore API returns void, and its snapshot API can retain partial state after a plugin
//! error. This state-only proxy preserves callback status while keeping Lilv responsible for
//! serialization and path mapping. It forwards the plugin's save/restore callbacks, keeps the
//! status Lilv's API drops, and maps paths through the host's original map or, when a sound asset
//! store is attached, through the store's abstract `oscairn-assets/<16 hex>/<file name>` names.
//!
//! The `extern "C"` callbacks never
//! unwind: a panic is caught and turned into the C++ failure value.
#![allow(non_camel_case_types, non_snake_case)]

use std::collections::BTreeMap;
use std::ffi::CStr;
use std::os::raw::{c_char, c_void};
use std::panic::{catch_unwind, AssertUnwindSafe};

/// `LV2_Handle` (`lv2/core/lv2.h`).
pub type LV2_Handle = *mut c_void;
/// `LV2_State_Handle` (`lv2/state/state.h`).
pub type LV2_State_Handle = *mut c_void;

/// `LV2_State_Status` (`lv2/state/state.h`): the C enum's 4-byte value. An `i32` keeps an
/// unknown status a plugin returns without constructing an invalid Rust enum.
pub type LV2_State_Status = i32;
pub const LV2_STATE_SUCCESS: LV2_State_Status = 0;
pub const LV2_STATE_ERR_UNKNOWN: LV2_State_Status = 1;
pub const LV2_STATE_ERR_BAD_TYPE: LV2_State_Status = 2;
pub const LV2_STATE_ERR_BAD_FLAGS: LV2_State_Status = 3;
pub const LV2_STATE_ERR_NO_FEATURE: LV2_State_Status = 4;
pub const LV2_STATE_ERR_NO_PROPERTY: LV2_State_Status = 5;
pub const LV2_STATE_ERR_NO_SPACE: LV2_State_Status = 6;

const LV2_STATE_INTERFACE: &CStr = c"http://lv2plug.in/ns/ext/state#interface";
const LV2_STATE_MAP_PATH: &CStr = c"http://lv2plug.in/ns/ext/state#mapPath";

/// `LV2_Feature` (`lv2/core/lv2.h`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct LV2_Feature {
    pub URI: *const c_char,
    pub data: *mut c_void,
}

pub type LV2_Descriptor_Instantiate_Function =
    unsafe extern "C" fn(descriptor: *const LV2_Descriptor, sample_rate: f64, bundle_path: *const c_char, features: *const *const LV2_Feature) -> LV2_Handle;
pub type LV2_Descriptor_Connect_Port_Function = unsafe extern "C" fn(LV2_Handle, u32, *mut c_void);
pub type LV2_Descriptor_Activate_Function = unsafe extern "C" fn(LV2_Handle);
pub type LV2_Descriptor_Run_Function = unsafe extern "C" fn(LV2_Handle, u32);
pub type LV2_Descriptor_Deactivate_Function = unsafe extern "C" fn(LV2_Handle);
pub type LV2_Descriptor_Cleanup_Function = unsafe extern "C" fn(LV2_Handle);
pub type LV2_Descriptor_Extension_Data_Function = unsafe extern "C" fn(*const c_char) -> *const c_void;

/// `LV2_Descriptor` (`lv2/core/lv2.h`), in the C field order.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct LV2_Descriptor {
    pub URI: *const c_char,
    pub instantiate: Option<LV2_Descriptor_Instantiate_Function>,
    pub connect_port: Option<LV2_Descriptor_Connect_Port_Function>,
    pub activate: Option<LV2_Descriptor_Activate_Function>,
    pub run: Option<LV2_Descriptor_Run_Function>,
    pub deactivate: Option<LV2_Descriptor_Deactivate_Function>,
    pub cleanup: Option<LV2_Descriptor_Cleanup_Function>,
    pub extension_data: Option<LV2_Descriptor_Extension_Data_Function>,
}

/// `LilvInstanceImpl` (`lilv/lilv.h`): the three fields the bridge copies and points at itself.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct LilvInstance {
    pub lv2_descriptor: *const LV2_Descriptor,
    pub lv2_handle: LV2_Handle,
    pub pimpl: *mut c_void,
}

/// `LV2_State_Store_Function` (`lv2/state/state.h`).
pub type LV2_State_Store_Function = unsafe extern "C" fn(LV2_State_Handle, u32, *const c_void, usize, u32, u32) -> LV2_State_Status;
/// `LV2_State_Retrieve_Function` (`lv2/state/state.h`).
pub type LV2_State_Retrieve_Function = unsafe extern "C" fn(LV2_State_Handle, u32, *mut usize, *mut u32, *mut u32) -> *const c_void;

pub type LV2_State_Save_Function =
    unsafe extern "C" fn(LV2_Handle, LV2_State_Store_Function, LV2_State_Handle, u32, *const *const LV2_Feature) -> LV2_State_Status;
pub type LV2_State_Restore_Function =
    unsafe extern "C" fn(LV2_Handle, LV2_State_Retrieve_Function, LV2_State_Handle, u32, *const *const LV2_Feature) -> LV2_State_Status;

/// `LV2_State_Interface` (`lv2/state/state.h`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct LV2_State_Interface {
    pub save: Option<LV2_State_Save_Function>,
    pub restore: Option<LV2_State_Restore_Function>,
}

/// `LV2_State_Map_Path`'s path function.
pub type LV2_State_Map_Path_Function = unsafe extern "C" fn(*mut c_void, *const c_char) -> *mut c_char;

/// `LV2_State_Map_Path` (`lv2/state/state.h`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct LV2_State_Map_Path {
    pub handle: *mut c_void,
    pub abstract_path: Option<LV2_State_Map_Path_Function>,
    pub absolute_path: Option<LV2_State_Map_Path_Function>,
}

/// A sound asset reference (`kick::clap::AssetReference`, `plugin-host/include/kick_clap/Host.h`).
/// The strings are bytes, as the C++'s `std::string`: a state path may not be UTF-8.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AssetReference {
    pub library: Vec<u8>,
    pub path: Vec<u8>,
    pub sha256: Vec<u8>,
    pub optional: bool,
}

/// The two failures the C++ catches around `AssetResolver`: `Message` is a `std::exception`'s
/// `what()`; `Unknown` is the `catch (...)` arm.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AssetError {
    Message(Vec<u8>),
    Unknown,
}

impl AssetError {
    /// The bytes stored in `assetError`: `e.what()` (a C string, so up to the first NUL), or the
    /// C++'s fixed `catch (...)` message.
    fn message(&self) -> Vec<u8> {
        match self {
            AssetError::Message(message) => {
                let end = message.iter().position(|&byte| byte == 0).unwrap_or(message.len());
                message[..end].to_vec()
            }
            AssetError::Unknown => b"cannot keep a state file as an asset".to_vec(),
        }
    }
}

/// `kick::clap::AssetResolver` (`plugin-host/include/kick_clap/Host.h`): the two methods the state
/// bridge calls. C++ throws `std::exception`; Rust returns `Err(AssetError::Message)` or
/// `Err(AssetError::Unknown)` for the `catch (...)` arm.
pub trait AssetResolver {
    /// A reference for a file a plugin made or chose. The C++ `create`.
    fn create(&mut self, path: &[u8]) -> Result<AssetReference, AssetError>;
    /// The local path of library/path. An empty sha256 is filled in; a given one must match. The
    /// C++ `resolve`.
    fn resolve(&mut self, library: &[u8], path: &[u8], sha256: &mut Vec<u8>) -> Result<Vec<u8>, AssetError>;
}

/// The state proxy. A caller sets `assets`, `table` and `directory` as the C++ host does, then
/// passes the descriptor returned by `proxy()` (or the `CALLBACKS` interface) to Lilv.
pub struct StateBridge {
    pub interface: *const LV2_State_Interface,
    pub handle: LV2_Handle,
    pub status: LV2_State_Status,
    pub missing_path: bool,
    pub descriptor: LV2_Descriptor,
    pub original_paths: *const LV2_State_Map_Path,
    /// `kick::clap::AssetResolver*`: null when no store is attached.
    pub assets: Option<*mut dyn AssetResolver>,
    /// `std::map<std::string, AssetReference>*`: abstract name to reference.
    pub table: Option<*mut BTreeMap<Vec<u8>, AssetReference>>,
    /// The restored state's folder, canonical, ending in '/'.
    pub directory: Vec<u8>,
    pub asset_error: Vec<u8>,
    proxy_pimpl: *mut c_void,
}

extern "C" {
    fn malloc(size: usize) -> *mut c_void;
}

fn empty_descriptor() -> LV2_Descriptor {
    LV2_Descriptor {
        URI: std::ptr::null(),
        instantiate: None,
        connect_port: None,
        activate: None,
        run: None,
        deactivate: None,
        cleanup: None,
        extension_data: None,
    }
}

/// The C++ `::strdup`: the caller frees the returned path with `free`.
fn dup_bytes(bytes: &[u8]) -> *mut c_char {
    let size = match bytes.len().checked_add(1) {
        Some(size) => size,
        None => return std::ptr::null_mut(),
    };
    let raw = unsafe { malloc(size) };
    if raw.is_null() {
        return std::ptr::null_mut();
    }
    let out = raw.cast::<u8>();
    if !bytes.is_empty() {
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), out, bytes.len()) };
    }
    unsafe { *out.add(bytes.len()) = 0 };
    out.cast::<c_char>()
}

/// `std::filesystem::path(path).filename().string()` on POSIX: the component after the last '/',
/// or empty when the path is empty or ends in a separator (`path_test.cpp` checked the cases).
fn filename(path: &[u8]) -> &[u8] {
    if path.is_empty() || *path.last().unwrap() == b'/' {
        return b"";
    }
    match path.iter().rposition(|&byte| byte == b'/') {
        Some(at) => &path[at + 1..],
        None => path,
    }
}

fn uri_equals(uri: *const c_char, expected: &CStr) -> bool {
    if uri.is_null() {
        return false;
    }
    unsafe { CStr::from_ptr(uri).to_bytes() == expected.to_bytes() }
}

fn path_exists(path: *const c_char) -> bool {
    if path.is_null() {
        return false;
    }
    let bytes = unsafe { CStr::from_ptr(path).to_bytes() };
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        std::path::Path::new(std::ffi::OsStr::from_bytes(bytes)).exists()
    }
    #[cfg(not(unix))]
    {
        std::path::Path::new(&String::from_utf8_lossy(bytes).into_owned()).exists()
    }
}

impl StateBridge {
    /// The C++ constructor: copies the instance's handle and descriptor, points the descriptor's
    /// `extension_data` at the state interface callbacks, and remembers the instance's `pimpl` for
    /// `proxy()`.
    ///
    /// # Safety
    /// `instance` must be null or point to a live `LilvInstance`; `state` must be null or point to
    /// a live `LV2_State_Interface` that outlives the bridge.
    pub unsafe fn new(instance: *const LilvInstance, state: *const LV2_State_Interface) -> Self {
        let (mut descriptor, handle, pimpl) = if instance.is_null() {
            (empty_descriptor(), std::ptr::null_mut(), std::ptr::null_mut())
        } else {
            let descriptor = if (*instance).lv2_descriptor.is_null() { empty_descriptor() } else { *(*instance).lv2_descriptor };
            (descriptor, (*instance).lv2_handle, (*instance).pimpl)
        };
        descriptor.extension_data = Some(extension_data);
        StateBridge {
            interface: state,
            handle,
            status: LV2_STATE_SUCCESS,
            missing_path: false,
            descriptor,
            original_paths: std::ptr::null(),
            assets: None,
            table: None,
            directory: Vec::new(),
            asset_error: Vec::new(),
            proxy_pimpl: pimpl,
        }
    }

    /// The C++ `proxy`: the copied instance with its descriptor pointing at the bridge's descriptor
    /// and its handle pointing at the bridge itself. Call it while the bridge is in its final
    /// location, as the C++ uses `&bridge.proxy` on the stack.
    pub fn proxy(&mut self) -> LilvInstance {
        LilvInstance { lv2_descriptor: &self.descriptor as *const LV2_Descriptor, lv2_handle: self as *mut StateBridge as LV2_Handle, pimpl: self.proxy_pimpl }
    }
}

/// The descriptor's `extension_data`: the state interface callbacks for `LV2_STATE__interface`,
/// null for every other URI (C++ `StateBridge` constructor's lambda).
///
/// # Safety
/// `uri` must be null or a valid NUL-terminated C string.
pub unsafe extern "C" fn extension_data(uri: *const c_char) -> *const c_void {
    if uri.is_null() {
        return std::ptr::null();
    }
    if CStr::from_ptr(uri).to_bytes() == LV2_STATE_INTERFACE.to_bytes() {
        &CALLBACKS as *const LV2_State_Interface as *const c_void
    } else {
        std::ptr::null()
    }
}

/// `LV2_State_Interface callbacks{save, restore}` (`StateBridge.h:118`).
pub static CALLBACKS: LV2_State_Interface = LV2_State_Interface { save: Some(save), restore: Some(restore) };

/// `StateBridge::abstractPath`: delegate to the original host's `abstract_path`; an exception sets
/// `status` to `LV2_STATE_ERR_UNKNOWN` and returns null.
///
/// # Safety
/// `h` must be null or a live `StateBridge`; `path` must be null or a NUL-terminated C string.
pub unsafe extern "C" fn abstract_path(h: *mut c_void, path: *const c_char) -> *mut c_char {
    if h.is_null() {
        return std::ptr::null_mut();
    }
    let bridge = h.cast::<StateBridge>();
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        let bridge = &mut *bridge;
        let inner = catch_unwind(AssertUnwindSafe(|| -> Option<*mut c_char> {
            let original = bridge.original_paths.as_ref()?;
            let abstract_path = original.abstract_path?;
            Some(abstract_path(original.handle, path))
        }));
        match inner {
            Ok(Some(result)) => result,
            Ok(None) | Err(_) => {
                bridge.status = LV2_STATE_ERR_UNKNOWN;
                std::ptr::null_mut()
            }
        }
    }));
    outcome.unwrap_or(std::ptr::null_mut())
}

/// `StateBridge::assetPath`: null or empty paths stay empty; a store creates a reference and the
/// table gets `oscairn-assets/<first 16 sha256 hex>/<file name>`. A failure sets `assetError`,
/// sets `status` to `LV2_STATE_ERR_UNKNOWN`, and returns an empty string.
///
/// # Safety
/// `h` must be null or a live `StateBridge`; `path` must be null or a NUL-terminated C string.
pub unsafe extern "C" fn asset_path(h: *mut c_void, path: *const c_char) -> *mut c_char {
    if h.is_null() {
        return std::ptr::null_mut();
    }
    let bridge = h.cast::<StateBridge>();
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        let bridge = &mut *bridge;
        let inner = catch_unwind(AssertUnwindSafe(|| -> Result<Vec<u8>, AssetError> {
            if path.is_null() || *path == 0 {
                return Ok(Vec::new());
            }
            let bytes = CStr::from_ptr(path).to_bytes();
            let assets = match bridge.assets {
                Some(assets) => assets,
                None => return Err(AssetError::Unknown),
            };
            let reference = {
                let resolver = &mut *assets;
                resolver.create(bytes)?
            };
            let name = {
                let mut name = Vec::with_capacity(b"oscairn-assets/".len() + 16 + 1 + filename(&reference.path).len());
                name.extend_from_slice(b"oscairn-assets/");
                let sha = &reference.sha256;
                name.extend_from_slice(&sha[..sha.len().min(16)]);
                name.push(b'/');
                name.extend_from_slice(filename(&reference.path));
                name
            };
            let table = match bridge.table {
                Some(table) => table,
                None => return Err(AssetError::Unknown),
            };
            let table = &mut *table;
            table.insert(name.clone(), reference);
            Ok(name)
        }));
        match inner {
            Ok(Ok(name)) => dup_bytes(&name),
            Ok(Err(error)) => {
                bridge.asset_error = error.message();
                bridge.status = LV2_STATE_ERR_UNKNOWN;
                dup_bytes(b"")
            }
            Err(_) => {
                bridge.asset_error = b"cannot keep a state file as an asset".to_vec();
                bridge.status = LV2_STATE_ERR_UNKNOWN;
                dup_bytes(b"")
            }
        }
    }));
    outcome.unwrap_or(std::ptr::null_mut())
}

/// `StateBridge::absolutePath`: an asset table hit resolves through the store; otherwise the
/// original host maps the path. A null or nonexistent result sets `missingPath`.
///
/// # Safety
/// `h` must be null or a live `StateBridge`; `path` must be null or a NUL-terminated C string.
pub unsafe extern "C" fn absolute_path(h: *mut c_void, path: *const c_char) -> *mut c_char {
    if h.is_null() {
        return std::ptr::null_mut();
    }
    let bridge = h.cast::<StateBridge>();
    let outcome = catch_unwind(AssertUnwindSafe(|| -> *mut c_char {
        let bridge = &mut *bridge;
        let mut result: *mut c_char = std::ptr::null_mut();
        let inner = catch_unwind(AssertUnwindSafe(|| {
            let path_bytes = if path.is_null() { None } else { Some(CStr::from_ptr(path).to_bytes()) };
            if let (Some(assets), Some(table), Some(bytes)) = (bridge.assets, bridge.table, path_bytes) {
                let mut key = bytes.to_vec();
                if !bridge.directory.is_empty() && key.starts_with(&bridge.directory) {
                    key.drain(..bridge.directory.len());
                }
                let found = {
                    let table = &*table;
                    table.get(&key).cloned()
                };
                if let Some(reference) = found {
                    let mut hash = reference.sha256.clone();
                    let resolved = {
                        let resolver = &mut *assets;
                        catch_unwind(AssertUnwindSafe(|| resolver.resolve(&reference.library, &reference.path, &mut hash)))
                    };
                    match resolved {
                        Ok(Ok(resolved_path)) => {
                            result = dup_bytes(&resolved_path);
                            return;
                        }
                        Ok(Err(AssetError::Message(message))) => {
                            let end = message.iter().position(|&byte| byte == 0).unwrap_or(message.len());
                            bridge.asset_error = message[..end].to_vec();
                            bridge.missing_path = true;
                            result = dup_bytes(bytes);
                            return;
                        }
                        Ok(Err(AssetError::Unknown)) | Err(_) => {
                            bridge.missing_path = true;
                            result = std::ptr::null_mut();
                            return;
                        }
                    }
                }
            }
            if let Some(original) = bridge.original_paths.as_ref() {
                if let Some(absolute_path) = original.absolute_path {
                    result = absolute_path(original.handle, path);
                }
            }
            if result.is_null() || !path_exists(result) {
                bridge.missing_path = true;
            }
        }));
        if inner.is_err() {
            bridge.missing_path = true;
            result = std::ptr::null_mut();
        }
        result
    }));
    outcome.unwrap_or(std::ptr::null_mut())
}

/// `StateBridge::save`: replaces the `state:mapPath` feature with the asset paths when a store and
/// table are attached, forwards the plugin's save, and keeps the first non-success status.
///
/// # Safety
/// `h` must be null or a live `StateBridge`; `features` must be null or a null-terminated array of
/// feature pointers valid for the call.
pub unsafe extern "C" fn save(
    h: *mut c_void,
    store: LV2_State_Store_Function,
    context: LV2_State_Handle,
    flags: u32,
    features: *const *const LV2_Feature,
) -> LV2_State_Status {
    if h.is_null() {
        return LV2_STATE_ERR_UNKNOWN;
    }
    let bridge = h.cast::<StateBridge>();
    let outcome = catch_unwind(AssertUnwindSafe(|| -> LV2_State_Status {
        let bridge = &mut *bridge;
        let asset_paths = LV2_State_Map_Path { handle: h, abstract_path: Some(asset_path), absolute_path: Some(absolute_path) };
        let paths = LV2_Feature { URI: LV2_STATE_MAP_PATH.as_ptr(), data: &asset_paths as *const LV2_State_Map_Path as *mut c_void };
        let mut mapped: Vec<*const LV2_Feature> = Vec::new();
        if !features.is_null() {
            let mut f = features;
            while !(*f).is_null() {
                let feature = *f;
                if bridge.assets.is_some() && bridge.table.is_some() && uri_equals((*feature).URI, LV2_STATE_MAP_PATH) {
                    bridge.original_paths = (*feature).data as *const LV2_State_Map_Path;
                    mapped.push(&paths as *const LV2_Feature);
                } else {
                    mapped.push(feature);
                }
                f = f.add(1);
            }
        }
        mapped.push(std::ptr::null());
        let (save, handle) = (bridge.interface.as_ref().and_then(|interface| interface.save), bridge.handle);
        // The plugin's save calls back into the bridge (asset_path), which borrows it again: none held across the call.
        let result = match save {
            Some(save) => save(handle, store, context, flags, mapped.as_ptr()),
            None => LV2_STATE_ERR_UNKNOWN,
        };
        let bridge = &mut *h.cast::<StateBridge>();
        bridge.status = if bridge.status != LV2_STATE_SUCCESS { bridge.status } else { result };
        bridge.status
    }));
    match outcome {
        Ok(status) => status,
        Err(_) => {
            let bridge = &mut *bridge;
            bridge.status = LV2_STATE_ERR_UNKNOWN;
            LV2_STATE_ERR_UNKNOWN
        }
    }
}

/// `StateBridge::restore`: replaces the `state:mapPath` feature with the checked paths, forwards
/// the plugin's restore, and keeps a non-success result or the previous status.
///
/// # Safety
/// `h` must be null or a live `StateBridge`; `features` must be null or a null-terminated array of
/// feature pointers valid for the call.
pub unsafe extern "C" fn restore(
    h: *mut c_void,
    retrieve: LV2_State_Retrieve_Function,
    context: LV2_State_Handle,
    flags: u32,
    features: *const *const LV2_Feature,
) -> LV2_State_Status {
    if h.is_null() {
        return LV2_STATE_ERR_UNKNOWN;
    }
    let bridge = h.cast::<StateBridge>();
    let outcome = catch_unwind(AssertUnwindSafe(|| -> LV2_State_Status {
        let bridge = &mut *bridge;
        let checked_paths = LV2_State_Map_Path { handle: h, abstract_path: Some(abstract_path), absolute_path: Some(absolute_path) };
        let paths = LV2_Feature { URI: LV2_STATE_MAP_PATH.as_ptr(), data: &checked_paths as *const LV2_State_Map_Path as *mut c_void };
        let mut checked: Vec<*const LV2_Feature> = Vec::new();
        if !features.is_null() {
            let mut f = features;
            while !(*f).is_null() {
                let feature = *f;
                if uri_equals((*feature).URI, LV2_STATE_MAP_PATH) {
                    bridge.original_paths = (*feature).data as *const LV2_State_Map_Path;
                    checked.push(&paths as *const LV2_Feature);
                } else {
                    checked.push(feature);
                }
                f = f.add(1);
            }
        }
        checked.push(std::ptr::null());
        let (restore, handle) = (bridge.interface.as_ref().and_then(|interface| interface.restore), bridge.handle);
        // As save's: the plugin's restore calls back into the bridge (abstract_path, absolute_path).
        let result = match restore {
            Some(restore) => restore(handle, retrieve, context, flags, checked.as_ptr()),
            None => LV2_STATE_ERR_UNKNOWN,
        };
        let bridge = &mut *h.cast::<StateBridge>();
        if result != LV2_STATE_SUCCESS {
            bridge.status = result;
        }
        bridge.status
    }));
    match outcome {
        Ok(status) => status,
        Err(_) => {
            let bridge = &mut *bridge;
            bridge.status = LV2_STATE_ERR_UNKNOWN;
            LV2_STATE_ERR_UNKNOWN
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe extern "C" fn original(_: *mut c_void, _: *const c_char) -> *mut c_char {
        std::ptr::null_mut()
    }
    /// A plugin's restore that maps a path through the bridge, as one with files does: a call back into it.
    unsafe extern "C" fn plugin_restore(
        _: LV2_Handle,
        _: LV2_State_Retrieve_Function,
        _: LV2_State_Handle,
        _: u32,
        features: *const *const LV2_Feature,
    ) -> LV2_State_Status {
        let map = &*(**features).data.cast::<LV2_State_Map_Path>();
        (map.abstract_path.unwrap())(map.handle, c"x".as_ptr());
        LV2_STATE_ERR_NO_PROPERTY
    }
    unsafe extern "C" fn retrieve(_: LV2_State_Handle, _: u32, _: *mut usize, _: *mut u32, _: *mut u32) -> *const c_void {
        std::ptr::null()
    }

    /// The plugin's restore re-enters the bridge, which holds no borrow of itself across the call (Miri checks it).
    #[test]
    fn restore_lets_the_plugin_call_back() {
        let interface = LV2_State_Interface { save: None, restore: Some(plugin_restore) };
        // SAFETY: no instance; the interface outlives the bridge.
        let mut bridge = unsafe { StateBridge::new(std::ptr::null(), &interface) };
        let host = LV2_State_Map_Path { handle: std::ptr::null_mut(), abstract_path: Some(original), absolute_path: Some(original) };
        let feature = LV2_Feature { URI: LV2_STATE_MAP_PATH.as_ptr(), data: std::ptr::from_ref(&host).cast_mut().cast() };
        let features = [std::ptr::from_ref(&feature), std::ptr::null()];
        // SAFETY: the bridge is live; the features null-terminated.
        let status = unsafe { restore(std::ptr::from_mut(&mut bridge).cast(), retrieve, std::ptr::null_mut(), 0, features.as_ptr()) };
        assert_eq!((status, bridge.status), (LV2_STATE_ERR_NO_PROPERTY, LV2_STATE_ERR_NO_PROPERTY));
    }
}
