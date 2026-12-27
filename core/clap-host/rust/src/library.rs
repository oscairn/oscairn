// SPDX-License-Identifier: AGPL-3.0-or-later
//! A CLAP binary, opened once per process however many instances use it (Internal.h's Library and openLibrary).
use clap_sys::entry::clap_plugin_entry;
use clap_sys::factory::plugin_factory::{clap_plugin_factory, CLAP_PLUGIN_FACTORY_ID};
use clap_sys::version::clap_version_is_compatible;
use std::collections::HashMap;
use std::ffi::{c_char, c_int, c_void, CString};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex, Weak};

#[cfg(unix)]
extern "C" {
    fn dlopen(path: *const c_char, mode: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, name: *const c_char) -> *mut c_void;
    fn dlclose(handle: *mut c_void) -> c_int;
}
#[cfg(unix)]
const RTLD_NOW: c_int = 2;
#[cfg(target_vendor = "apple")]
const RTLD_LOCAL: c_int = 4;
#[cfg(all(unix, not(target_vendor = "apple")))]
const RTLD_LOCAL: c_int = 0;

/// The binary loaded, its initializers run (null when it cannot be).
#[cfg(unix)]
fn load(binary: &Path) -> Result<*mut c_void, String> {
    let binary = CString::new(binary.to_string_lossy().into_owned()).map_err(|e| e.to_string())?;
    // SAFETY: a NUL-terminated string; the library's initializers run, as loading a plugin means.
    Ok(unsafe { dlopen(binary.as_ptr(), RTLD_NOW | RTLD_LOCAL) })
}
#[cfg(unix)]
/// SAFETY: `handle` is load's, not yet closed.
unsafe fn symbol(handle: *mut c_void, name: &std::ffi::CStr) -> *mut c_void {
    // SAFETY: as the caller promises.
    unsafe { dlsym(handle, name.as_ptr()) }
}
#[cfg(unix)]
/// SAFETY: `handle` is load's, closed once.
unsafe fn close(handle: *mut c_void) {
    // SAFETY: as the caller promises.
    unsafe { dlclose(handle) };
}

// kernel32's, which every Windows program links (a staticlib carries no #[link]).
#[cfg(windows)]
extern "system" {
    fn LoadLibraryExW(name: *const u16, file: *mut c_void, flags: u32) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, name: *const c_char) -> *mut c_void;
    fn FreeLibrary(module: *mut c_void) -> i32;
}
/// The DLLs the plugin depends on are looked for in its own folder first, as other CLAP hosts load them.
#[cfg(windows)]
const LOAD_WITH_ALTERED_SEARCH_PATH: u32 = 0x8;
#[cfg(windows)]
fn load(binary: &Path) -> Result<*mut c_void, String> {
    use std::os::windows::ffi::OsStrExt;
    let wide: Vec<u16> = binary.as_os_str().encode_wide().chain([0]).collect();
    if wide[..wide.len() - 1].contains(&0) {
        return Err("path holds a NUL".into());
    }
    // SAFETY: a NUL-terminated wide string; the DLL's initializers run, as loading a plugin means.
    Ok(unsafe { LoadLibraryExW(wide.as_ptr(), std::ptr::null_mut(), LOAD_WITH_ALTERED_SEARCH_PATH) })
}
#[cfg(windows)]
/// SAFETY: `handle` is load's, not yet freed.
unsafe fn symbol(handle: *mut c_void, name: &std::ffi::CStr) -> *mut c_void {
    // SAFETY: as the caller promises.
    unsafe { GetProcAddress(handle, name.as_ptr()) }
}
#[cfg(windows)]
/// SAFETY: `handle` is load's, freed once.
unsafe fn close(handle: *mut c_void) {
    // SAFETY: as the caller promises.
    unsafe { FreeLibrary(handle) };
}

pub struct Library {
    handle: *mut c_void,
    pub entry: *const clap_plugin_entry,
    pub path: String,
    pub cpath: CString,
}
// SAFETY: the entry's calls are the plugin's to make thread-safe (CLAP); the handle is only closed on drop.
unsafe impl Send for Library {}
// SAFETY: as Send.
unsafe impl Sync for Library {}

/// A macOS bundle's binary: Contents/MacOS/<its stem>, else the first file there.
fn executable(path: &Path) -> PathBuf {
    if cfg!(target_os = "macos") && path.is_dir() {
        let directory = path.join("Contents/MacOS");
        let conventional = directory.join(path.file_stem().unwrap_or_default());
        if conventional.is_file() {
            return conventional;
        }
        if let Ok(entries) = std::fs::read_dir(&directory) {
            for entry in entries.flatten() {
                if entry.path().is_file() {
                    return entry.path();
                }
            }
        }
    }
    path.to_path_buf()
}

/// How the error of a file that does not load as a plugin begins.
pub const NOT_LOADED: &str = "Cannot load a compatible native CLAP binary";

impl Library {
    fn open(source: &str) -> Result<Library, String> {
        let cpath = CString::new(source).map_err(|e| e.to_string())?;
        let handle = load(&executable(Path::new(source)))?;
        // SAFETY: a handle load gave.
        let entry = if handle.is_null() { std::ptr::null() } else { unsafe { symbol(handle, c"clap_entry") }.cast::<clap_plugin_entry>() };
        Library::start(handle, entry, source, cpath)
    }
    /// The entry checked and initialized; the library owns `handle` (null for an entry linked into the app) from here.
    fn start(handle: *mut c_void, entry: *const clap_plugin_entry, source: &str, cpath: CString) -> Result<Library, String> {
        let mut library = Library { handle, entry: std::ptr::null(), path: source.to_owned(), cpath };
        // SAFETY: clap_entry, when found, is the plugin's entry structure.
        let usable = !entry.is_null()
            && unsafe {
                clap_version_is_compatible((*entry).clap_version) && (*entry).init.is_some() && (*entry).deinit.is_some() && (*entry).get_factory.is_some()
            };
        if !usable {
            return Err(format!("{NOT_LOADED}: {source}"));
        }
        // SAFETY: checked above.
        if !unsafe { ((*entry).init.unwrap())(library.cpath.as_ptr()) } {
            return Err(format!("CLAP entry initialization failed: {source}"));
        }
        library.entry = entry;
        Ok(library)
    }
    pub fn factory(&self) -> Option<&clap_plugin_factory> {
        // SAFETY: an initialized entry; the factory it gives lives as long as the library.
        let f = unsafe { ((*self.entry).get_factory.unwrap())(CLAP_PLUGIN_FACTORY_ID.as_ptr()) }.cast::<clap_plugin_factory>();
        // SAFETY: as above.
        let f = unsafe { f.as_ref()? };
        (f.get_plugin_count.is_some() && f.get_plugin_descriptor.is_some() && f.create_plugin.is_some()).then_some(f)
    }
}

impl Drop for Library {
    fn drop(&mut self) {
        if !self.entry.is_null() {
            // SAFETY: initialized; deinit once.
            unsafe { ((*self.entry).deinit.unwrap())() };
        }
        if !self.handle.is_null() {
            // SAFETY: load's handle, closed once.
            unsafe { close(self.handle) };
        }
    }
}

/// The first-party plugins linked into the app (#965): each one's bundle folder, canonical, and its entry. The folder
/// stands in for a `.clap` bundle: it holds the plugin's files (Layouts and the like) but no binary.
static STATIC_ENTRIES: Mutex<Vec<(PathBuf, &'static clap_plugin_entry)>> = Mutex::new(Vec::new());
/// At most this many linked-in entries: the first-party engines, with room to spare.
const MAX_STATIC_ENTRIES: usize = 256;
/// Plugin binaries load from any folder: not on iOS, where App Store Guideline 2.5.2 forbids running downloaded code and
/// only binaries signed with the app, inside its bundle, may load.
static DYNAMIC_LOADING: AtomicBool = AtomicBool::new(!cfg!(target_os = "ios"));
/// Why a plugin binary is refused where only the app's own plugins load.
pub const BUILT_IN_ONLY: &str = "only the plugins built into the app load on this platform";

/// A plugin linked into the app, found and loaded through `bundle` (an existing folder, named like a `.clap` bundle so a
/// scan of its parent finds it) as a plugin binary is through its path: the same scan, load, state and audio.
pub fn register_static_entry(bundle: &Path, entry: &'static clap_plugin_entry) -> Result<(), String> {
    let usable = clap_version_is_compatible(entry.clap_version) && entry.init.is_some() && entry.deinit.is_some() && entry.get_factory.is_some();
    if !usable {
        return Err(format!("{NOT_LOADED}: {}", bundle.display()));
    }
    let bundle = std::fs::canonicalize(bundle).ok().filter(|b| b.is_dir()).ok_or_else(|| format!("{}: not a folder", bundle.display()))?;
    let mut entries = STATIC_ENTRIES.lock().unwrap_or_else(|e| e.into_inner());
    if entries.iter().any(|(b, _)| *b == bundle) {
        return Err(format!("{}: already registered", bundle.display()));
    }
    if entries.len() >= MAX_STATIC_ENTRIES {
        return Err(format!("more than {MAX_STATIC_ENTRIES} built-in plugins"));
    }
    entries.push((bundle, entry));
    Ok(())
}
/// The bundle folders of the plugins linked into the app, canonical.
pub fn static_bundles() -> Vec<PathBuf> {
    STATIC_ENTRIES.lock().unwrap_or_else(|e| e.into_inner()).iter().map(|(b, _)| b.clone()).collect()
}
fn static_entry(bundle: &Path) -> Option<*const clap_plugin_entry> {
    STATIC_ENTRIES.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|(b, _)| b == bundle).map(|(_, e)| *e as *const _)
}
/// Whether plugin binaries load from any folder in this process.
pub fn dynamic_loading_allowed() -> bool {
    DYNAMIC_LOADING.load(Relaxed)
}
/// From now on only the plugins linked into the app, or inside the folder of its program (an iOS app's bundle), load in
/// this process, as on iOS (where it is always so); for good.
pub fn forbid_dynamic_loading() {
    DYNAMIC_LOADING.store(false, Relaxed);
}
/// Whether the binary at `path` may load: anywhere while binaries load from any folder, else only inside the
/// program's own folder (an iOS app's bundle, signed with it).
pub fn binary_may_load(path: &Path) -> bool {
    if dynamic_loading_allowed() {
        return true;
    }
    let Ok(canonical) = std::fs::canonicalize(path) else {
        return false;
    };
    std::env::current_exe().ok().and_then(|exe| std::fs::canonicalize(exe.parent()?).ok()).is_some_and(|app| canonical.starts_with(app))
}

/// entry.init and deinit are per binary, not per instance: every host holds the library it uses, and the next
/// instance of a binary in use shares it.
pub fn open(source: &str) -> Result<Arc<Library>, String> {
    static LIBRARIES: Mutex<Option<HashMap<String, Weak<Library>>>> = Mutex::new(None);
    let mut libraries = LIBRARIES.lock().unwrap_or_else(|e| e.into_inner());
    let path = std::fs::canonicalize(source).map_err(|e| canonical_error(source, &e))?.to_string_lossy().into_owned();
    let map = libraries.get_or_insert_with(HashMap::new);
    if let Some(existing) = map.get(&path).and_then(Weak::upgrade) {
        return Ok(existing);
    }
    let library = match static_entry(Path::new(&path)) {
        Some(entry) => Library::start(std::ptr::null_mut(), entry, &path, CString::new(path.clone()).map_err(|e| e.to_string())?)?,
        None if !binary_may_load(Path::new(&path)) => return Err(format!("{NOT_LOADED}: {source}: {BUILT_IN_ONLY}")),
        None => Library::open(&path)?,
    };
    let library = Arc::new(library);
    map.insert(path, Arc::downgrade(&library));
    Ok(library)
}

/// What std::filesystem::canonical's filesystem_error says: libc++'s words on macOS, libstdc++'s elsewhere (Linux).
fn canonical_error(path: &str, e: &std::io::Error) -> String {
    let what = e.raw_os_error().map_or_else(|| e.to_string(), errno_text);
    if cfg!(target_os = "macos") {
        format!("filesystem error: in canonical: {what} [\"{path}\"] [\"\"]")
    } else {
        format!("filesystem error: cannot make canonical path: {what} [{path}]") // libstdc++'s, as clap-host-rust sees it on Linux
    }
}
/// strerror's words for `n`, taken from std's strerror_r: strerror itself may share one buffer between threads.
#[cfg(unix)]
pub(crate) fn errno_text(n: c_int) -> String {
    let text = std::io::Error::from_raw_os_error(n).to_string();
    text.strip_suffix(&format!(" (os error {n})")).map_or_else(|| text.clone(), str::to_owned)
}

/// strerror's words for `n`: the C runtime's, whose strerror keeps a buffer per thread (std's would be FormatMessage's).
#[cfg(windows)]
pub(crate) fn errno_text(n: c_int) -> String {
    extern "C" {
        fn strerror(n: c_int) -> *const c_char;
    }
    // SAFETY: strerror's string, copied at once.
    unsafe { std::ffi::CStr::from_ptr(strerror(n)) }.to_string_lossy().into_owned()
}

#[cfg(all(test, unix))]
mod tests {
    use std::ffi::{c_char, c_int};
    extern "C" {
        fn strerror(n: c_int) -> *const c_char;
    }

    // std's strerror_r gives strerror's own words, unknown numbers included.
    #[test]
    fn errno_text_is_strerror() {
        for n in 0..200 {
            // SAFETY: strerror's string, copied at once; this test alone calls it.
            let c = unsafe { std::ffi::CStr::from_ptr(strerror(n)) }.to_string_lossy().into_owned();
            assert_eq!(super::errno_text(n), c, "errno {n}");
        }
    }
}
