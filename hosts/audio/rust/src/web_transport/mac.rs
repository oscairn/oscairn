// SPDX-License-Identifier: AGPL-3.0-or-later
//! `WebTransport_mac.mm`: the system's NSURLSession, ephemeral: nothing is kept on disk (no HTTP cache in
//! ~/Library/Caches, no cookie or HSTS store in ~/Library/HTTPStorages). Through the Objective-C runtime's C functions,
//! so the crate keeps no dependency.

use super::{web_address, Limits, TOO_LARGE, TOO_MANY_HEADERS};
use std::collections::VecDeque;
use std::ffi::{c_char, c_void, CStr, CString};
use std::sync::{Arc, Condvar, LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

type Id = *mut c_void;
type Sel = *const c_void;

#[link(name = "objc")]
extern "C" {
    fn objc_getClass(name: *const c_char) -> Id;
    fn sel_registerName(name: *const c_char) -> Sel;
    fn objc_allocateClassPair(superclass: Id, name: *const c_char, extra: usize) -> Id;
    fn objc_registerClassPair(class: Id);
    fn class_addMethod(class: Id, name: Sel, method: *const c_void, types: *const c_char) -> i8;
    fn class_createInstance(class: Id, extra: usize) -> Id;
    fn object_getIndexedIvars(object: Id) -> *mut c_void;
    fn objc_msgSend();
    fn objc_msgSendSuper();
    fn objc_autoreleasePoolPush() -> *mut c_void;
    fn objc_autoreleasePoolPop(pool: *mut c_void);
}

#[link(name = "Foundation", kind = "framework")]
extern "C" {}

/// `[object selector]`, each argument with its C type; unsafe: the types must be the method's own.
macro_rules! send {
    ($object:expr, $selector:literal $(, $argument:expr => $type:ty)* ; $result:ty) => {
        std::mem::transmute::<unsafe extern "C" fn(), unsafe extern "C" fn(Id, Sel $(, $type)*) -> $result>(objc_msgSend)(
            $object, sel_registerName($selector.as_ptr()) $(, $argument)*)
    };
}

/// What the session's delegate hands the fetching thread: the status, the body in chunks (at most 4 MB held: the
/// delegate waits for the reader), and how it ended.
#[derive(Default)]
struct State {
    chunks: VecDeque<Vec<u8>>,
    held: usize,
    status: i32,
    redirects: u32,
    headers: usize,
    body: u64,
    done: bool,
    stopped: bool,
    refused: Option<&'static str>,
    error: String,
}

struct Fetch {
    state: Mutex<State>,
    changed: Condvar,
    from: u64,
    redirects: u32,
    headers: usize,
    /// The most body for this fetch, by status: a 206's and any other's.
    room: [u64; 2],
}

const HELD: usize = 4 << 20;

impl Fetch {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn refuse(&self, state: &mut State, why: &'static str) {
        state.refused.get_or_insert(why);
        self.changed.notify_all();
    }

    /// Counts an answer's headers; false when the fetch has had too many.
    fn count_headers(&self, state: &mut State, response: Id) -> bool {
        // SAFETY: an NSHTTPURLResponse, whose allHeaderFields holds strings by string.
        let size = unsafe {
            let fields = send!(response, c"allHeaderFields"; Id);
            let names = send!(fields, c"allKeys"; Id);
            (0..send!(names, c"count"; usize)).fold(0usize, |sum, i| {
                let name = send!(names, c"objectAtIndex:", i => usize; Id);
                let value = send!(fields, c"objectForKey:", name => Id; Id);
                sum.saturating_add(send!(name, c"length"; usize)).saturating_add(send!(value, c"length"; usize))
            })
        };
        state.headers = state.headers.saturating_add(size);
        if state.headers > self.headers {
            self.refuse(state, TOO_MANY_HEADERS);
            return false;
        }
        true
    }
}

/// The Fetch a delegate holds.
///
/// # Safety
/// `delegate` is an instance of `DELEGATE`, alive while the reference is used.
unsafe fn fetch_of<'a>(delegate: Id) -> &'a Fetch {
    // SAFETY: the caller's; `fetch` stored Arc::into_raw's pointer there, and only `dealloc` gives it back.
    unsafe { &**object_getIndexedIvars(delegate).cast::<*const Fetch>() }
}

/// Calls the block a delegate method was given.
///
/// # Safety
/// `block` is a block of one argument of type T, returning nothing.
unsafe fn answer<T>(block: Id, value: T) {
    #[repr(C)]
    struct Block<T> {
        class: *const c_void,
        flags: i32,
        reserved: i32,
        invoke: unsafe extern "C" fn(Id, T),
    }
    // SAFETY: the caller's; the start of every block is this layout, by the platform's ABI.
    unsafe { ((*block.cast::<Block<T>>()).invoke)(block, value) }
}

/// # Safety
/// `text` is nil or an NSString.
unsafe fn string(text: Id) -> String {
    // SAFETY: the caller's; UTF8String lives as long as the autorelease pool, and is copied here. A nil gives a null.
    unsafe {
        let utf8 = send!(text, c"UTF8String"; *const c_char);
        if utf8.is_null() {
            String::new()
        } else {
            CStr::from_ptr(utf8).to_string_lossy().into_owned()
        }
    }
}

unsafe extern "C" fn did_receive_response(this: Id, _: Sel, _session: Id, _task: Id, response: Id, handler: Id) {
    // SAFETY: NSURLSession's call of its delegate, with the arguments URLSession:dataTask:didReceiveResponse:completionHandler: has.
    unsafe {
        let fetch = fetch_of(this);
        let http = send!(response, c"isKindOfClass:", objc_getClass(c"NSHTTPURLResponse".as_ptr()) => Id; i8) != 0;
        let allow = {
            let mut state = fetch.lock();
            if http {
                state.status = i32::try_from(send!(response, c"statusCode"; isize)).unwrap_or(0);
            }
            !http || fetch.count_headers(&mut state, response)
        };
        answer(handler, isize::from(allow)); // NSURLSessionResponseAllow or Cancel
    }
}

unsafe extern "C" fn did_receive_data(this: Id, _: Sel, _session: Id, _task: Id, data: Id) {
    // SAFETY: as did_receive_response; `bytes` are the NSData's `length`, alive through this call.
    unsafe {
        let fetch = fetch_of(this);
        let length = send!(data, c"length"; usize);
        let bytes = send!(data, c"bytes"; *const u8);
        if length == 0 || bytes.is_null() {
            return;
        }
        let mut state = fetch.changed.wait_while(fetch.lock(), |s| s.held >= HELD && !s.stopped && s.refused.is_none()).unwrap_or_else(PoisonError::into_inner);
        if state.stopped || state.refused.is_some() {
            return;
        }
        state.body = state.body.saturating_add(length as u64);
        if state.body > fetch.room[usize::from(state.status != 206)] {
            return fetch.refuse(&mut state, TOO_LARGE);
        }
        state.chunks.push_back(std::slice::from_raw_parts(bytes, length).to_vec());
        state.held += length;
        fetch.changed.notify_all();
    }
}

/// Up to `redirects` followed, as curl.rs does; the next one's own answer is then the fetch's.
unsafe extern "C" fn will_redirect(this: Id, _: Sel, _session: Id, _task: Id, response: Id, request: Id, handler: Id) {
    // SAFETY: as did_receive_response, for URLSession:task:willPerformHTTPRedirection:newRequest:completionHandler:.
    unsafe {
        let fetch = fetch_of(this);
        let to = string(send!(send!(request, c"URL"; Id), c"absoluteString"; Id));
        let follow = {
            let mut state = fetch.lock();
            state.redirects = state.redirects.saturating_add(1);
            if !web_address(&to) {
                fetch.refuse(&mut state, "it redirects to an address that is not http:// or https://");
            }
            state.redirects <= fetch.redirects && state.refused.is_none() && fetch.count_headers(&mut state, response)
        };
        answer(handler, if follow { request } else { std::ptr::null_mut() });
    }
}

unsafe extern "C" fn did_complete(this: Id, _: Sel, _session: Id, _task: Id, error: Id) {
    // SAFETY: as did_receive_response, for URLSession:task:didCompleteWithError:; the error is nil when there is none.
    unsafe {
        let fetch = fetch_of(this);
        let error = string(send!(error, c"localizedDescription"; Id));
        let mut state = fetch.lock();
        state.done = true;
        state.error = error;
        fetch.changed.notify_all();
    }
}

unsafe extern "C" fn dealloc(this: Id, selector: Sel) {
    #[repr(C)]
    struct Super {
        receiver: Id,
        class: Id,
    }
    // SAFETY: the runtime calls this once, at the last release: the Arc `fetch` stored goes, then NSObject's own dealloc runs.
    unsafe {
        drop(Arc::from_raw(*object_getIndexedIvars(this).cast::<*const Fetch>()));
        let up = Super { receiver: this, class: objc_getClass(c"NSObject".as_ptr()) };
        std::mem::transmute::<unsafe extern "C" fn(), unsafe extern "C" fn(*const Super, Sel)>(objc_msgSendSuper)(&up, selector);
    }
}

/// The delegate's class, made once; 0 when the runtime refuses it.
static DELEGATE: LazyLock<usize> = LazyLock::new(|| {
    let methods: [(&CStr, *const c_void, &CStr); 5] = [
        (c"URLSession:dataTask:didReceiveResponse:completionHandler:", did_receive_response as *const c_void, c"v@:@@@@?"),
        (c"URLSession:dataTask:didReceiveData:", did_receive_data as *const c_void, c"v@:@@@"),
        (c"URLSession:task:willPerformHTTPRedirection:newRequest:completionHandler:", will_redirect as *const c_void, c"v@:@@@@@?"),
        (c"URLSession:task:didCompleteWithError:", did_complete as *const c_void, c"v@:@@@"),
        (c"dealloc", dealloc as *const c_void, c"v@:"),
    ];
    // SAFETY: a new class, registered after its methods are added, each with the signature its type string gives.
    unsafe {
        let class = objc_allocateClassPair(objc_getClass(c"NSObject".as_ptr()), c"OscairnWebTransportDelegate".as_ptr(), 0);
        if class.is_null() || !methods.iter().all(|(name, method, types)| class_addMethod(class, sel_registerName(name.as_ptr()), *method, types.as_ptr()) != 0)
        {
            return 0;
        }
        objc_registerClassPair(class);
        class as usize
    }
});

struct Pool(*mut c_void);

impl Drop for Pool {
    fn drop(&mut self) {
        // SAFETY: the pool this thread pushed last.
        unsafe { objc_autoreleasePoolPop(self.0) };
    }
}

/// However a fetch ends (the sink had enough, or panicked), the delegate waits no longer and the session goes.
struct Session<'a> {
    fetch: &'a Fetch,
    session: Id,
}

impl Drop for Session<'_> {
    fn drop(&mut self) {
        self.fetch.lock().stopped = true;
        self.fetch.changed.notify_all();
        // SAFETY: the live session; it lets go of the delegate.
        unsafe { send!(self.session, c"invalidateAndCancel"; ()) };
    }
}

pub(super) fn fetch(url: &str, address: &CStr, from: u64, sink: &mut dyn FnMut(i32, &[u8]) -> bool, limits: &Limits) -> Result<i32, String> {
    let class = *DELEGATE as Id;
    if class.is_null() {
        return Err("cannot start NSURLSession".into());
    }
    let range = CString::new(format!("bytes={from}-")).map_err(|_| "cannot start NSURLSession")?;
    let fetch = Arc::new(Fetch {
        state: Mutex::default(),
        changed: Condvar::new(),
        from,
        redirects: limits.redirects,
        headers: limits.headers,
        room: [limits.room(206, from), limits.room(200, from)],
    });
    // SAFETY: popped by Pool on this thread, after everything below that lives in it.
    let _pool = Pool(unsafe { objc_autoreleasePoolPush() });
    // SAFETY: Foundation's methods, each with its own argument types; the objects made live until the pool goes, but the
    // delegate, which is owned here until the session retains it.
    let session = unsafe {
        let text = |s: &CStr| send!(objc_getClass(c"NSString".as_ptr()), c"stringWithUTF8String:", s.as_ptr() => *const c_char; Id);
        let address = send!(objc_getClass(c"NSURL".as_ptr()), c"URLWithString:", text(address) => Id; Id);
        if address.is_null() {
            return Err(format!("cannot reach {url}"));
        }
        // 1: NSURLRequestReloadIgnoringLocalCacheData
        let request = send!(objc_getClass(c"NSMutableURLRequest".as_ptr()), c"requestWithURL:cachePolicy:timeoutInterval:",
            address => Id, 1 => usize, f64::from(limits.idle) => f64; Id);
        if fetch.from != 0 {
            send!(request, c"setValue:forHTTPHeaderField:", text(&range) => Id, text(c"Range") => Id; ());
        }
        let configuration = send!(objc_getClass(c"NSURLSessionConfiguration".as_ptr()), c"ephemeralSessionConfiguration"; Id);
        send!(configuration, c"setTimeoutIntervalForResource:", f64::from(limits.whole) => f64; ());
        let delegate = class_createInstance(class, size_of::<*const Fetch>());
        if delegate.is_null() {
            return Err("cannot start NSURLSession".into());
        }
        object_getIndexedIvars(delegate).cast::<*const Fetch>().write(Arc::into_raw(fetch.clone()));
        let session = send!(objc_getClass(c"NSURLSession".as_ptr()), c"sessionWithConfiguration:delegate:delegateQueue:",
            configuration => Id, delegate => Id, std::ptr::null_mut() => Id; Id);
        send!(delegate, c"release"; ());
        send!(send!(session, c"dataTaskWithRequest:", request => Id; Id), c"resume"; ());
        Session { fetch: &fetch, session }
    };
    loop {
        let (status, chunk) = {
            let waited = fetch.changed.wait_timeout_while(fetch.lock(), Duration::from_millis(250), |s| s.chunks.is_empty() && !s.done && s.refused.is_none());
            let (mut state, waited) = waited.unwrap_or_else(PoisonError::into_inner);
            if let Some(why) = state.refused {
                return Err(format!("cannot reach {url}: {why}"));
            }
            match state.chunks.pop_front() {
                Some(chunk) => {
                    state.held -= chunk.len();
                    (state.status, chunk)
                }
                None if waited.timed_out() => (state.status, Vec::new()), // the sink is asked whether to go on
                None => {
                    if !state.error.is_empty() {
                        return Err(format!("cannot reach {url}: {}", state.error));
                    }
                    break;
                }
            }
        };
        fetch.changed.notify_all();
        if !sink(status, &chunk) {
            break;
        }
    }
    drop(session);
    let state = fetch.lock();
    // No answer at all (refused, a certificate not trusted): as with libcurl, none.
    if state.status == 0 {
        return Err(if state.error.is_empty() { format!("cannot reach {url}") } else { format!("cannot reach {url}: {}", state.error) });
    }
    Ok(state.status)
}
