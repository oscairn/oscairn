// SPDX-License-Identifier: AGPL-3.0-or-later
//! Files only this user can read, on Windows, where that is a security descriptor rather than a mode: making one (a signing
//! key's), checking one, and the system's random bytes for a key's seed; and a drive's free space. Moved from the control
//! layer's sys.rs, so that the package reader and oscairn-sign do it the same way. Empty elsewhere: std or rustix does it there.
#![cfg(windows)]
use std::ffi::c_void;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use windows_sys::Win32::Foundation::{CloseHandle, LocalFree, ERROR_SUCCESS, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, GetNamedSecurityInfoW, SDDL_REVISION_1, SE_FILE_OBJECT,
};
use windows_sys::Win32::Security::Cryptography::{BCryptGenRandom, BCRYPT_USE_SYSTEM_PREFERRED_RNG};
use windows_sys::Win32::Security::{
    CreateWellKnownSid, EqualSid, GetAce, GetTokenInformation, TokenUser, WinLocalSystemSid, ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, DACL_SECURITY_INFORMATION,
    OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER,
};
use windows_sys::Win32::Storage::FileSystem::{CreateFileW, FlushFileBuffers, GetDiskFreeSpaceExW, WriteFile, CREATE_NEW, FILE_ATTRIBUTE_NORMAL};
use windows_sys::Win32::System::SystemServices::{ACCESS_ALLOWED_ACE_TYPE, ACCESS_DENIED_ACE_TYPE};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

fn wide(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain(Some(0)).collect()
}

/// What LocalAlloc gave (here a security descriptor or a string), freed when it goes.
pub struct Local(*mut c_void);
impl Local {
    /// Valid while this lives.
    pub fn as_ptr(&self) -> *mut c_void {
        self.0
    }
}
impl Drop for Local {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: the pointer came from a call that allocates with LocalAlloc, and is freed once.
            unsafe { LocalFree(self.0) };
        }
    }
}
struct Handle(HANDLE);
impl Drop for Handle {
    fn drop(&mut self) {
        if self.0 != INVALID_HANDLE_VALUE && !self.0.is_null() {
            // SAFETY: an open handle of ours, closed once.
            unsafe { CloseHandle(self.0) };
        }
    }
}

/// `f` given this process's user's SID.
fn with_user<T>(f: impl FnOnce(PSID) -> io::Result<T>) -> io::Result<T> {
    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: the current process's pseudo-handle, and a place for the token.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let token = Handle(token);
    let mut buffer = [0u64; 128]; // 1 KiB, aligned for TOKEN_USER; a SID is at most 68 bytes
    let mut size = 0u32;
    // SAFETY: the buffer is writable for the length given.
    if unsafe { GetTokenInformation(token.0, TokenUser, buffer.as_mut_ptr().cast(), std::mem::size_of_val(&buffer) as u32, &mut size) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: GetTokenInformation wrote a TOKEN_USER at the buffer's start, which outlives this use of its SID.
    let user = unsafe { &*(buffer.as_ptr() as *const TOKEN_USER) };
    f(user.User.Sid)
}

/// This user's SID in SDDL's string form (S-1-5-21-...).
pub fn user_sddl() -> io::Result<String> {
    with_user(|sid| {
        let mut text: *mut u16 = std::ptr::null_mut();
        // SAFETY: a valid SID; the string is allocated for us and freed by Local.
        if unsafe { ConvertSidToStringSidW(sid, &mut text) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let _free = Local(text.cast());
        // SAFETY: a NUL-terminated string from ConvertSidToStringSidW.
        let length = (0..).take_while(|&i| unsafe { *text.add(i) } != 0).count();
        // SAFETY: `length` u16s are readable there.
        Ok(String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(text, length) }))
    })
}

/// A security descriptor from SDDL text, freed when it goes.
pub fn descriptor(sddl: &str) -> io::Result<Local> {
    let text: Vec<u16> = sddl.encode_utf16().chain(Some(0)).collect();
    let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    // SAFETY: NUL-terminated text, and a place for the descriptor.
    if unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(text.as_ptr(), SDDL_REVISION_1, &mut sd, std::ptr::null_mut()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(Local(sd))
}

/// Owned by this user, and nobody but it and SYSTEM allowed anything (inherit-only entries too: they reach the endpoint).
pub fn private_file(path: &Path) -> bool {
    let (mut owner, mut dacl, mut sd): (PSID, *mut ACL, PSECURITY_DESCRIPTOR) = (std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
    let name = wide(path);
    // SAFETY: a NUL-terminated path and places for what it returns; the descriptor is freed by Local.
    let status = unsafe {
        GetNamedSecurityInfoW(
            name.as_ptr(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            std::ptr::null_mut(),
            &mut dacl,
            std::ptr::null_mut(),
            &mut sd,
        )
    };
    let _free = Local(sd);
    if status != ERROR_SUCCESS || owner.is_null() || dacl.is_null() {
        return false; // no DACL: everyone has every right
    }
    let mut system = [0u64; 9]; // SECURITY_MAX_SID_SIZE (68 bytes), aligned
    let mut size = std::mem::size_of_val(&system) as u32;
    // SAFETY: the buffer is writable for the size given.
    if unsafe { CreateWellKnownSid(WinLocalSystemSid, std::ptr::null_mut(), system.as_mut_ptr().cast(), &mut size) } == 0 {
        return false;
    }
    with_user(|user| {
        // SAFETY: owner and user are valid SIDs.
        if unsafe { EqualSid(owner, user) } == 0 {
            return Ok(false);
        }
        // SAFETY: dacl points into the descriptor, alive until _free goes.
        let count = unsafe { (*dacl).AceCount };
        for i in 0..u32::from(count) {
            let mut entry: *mut c_void = std::ptr::null_mut();
            // SAFETY: i is below the ACL's count.
            if unsafe { GetAce(dacl, i, &mut entry) } == 0 {
                return Ok(false);
            }
            // SAFETY: every ACE starts with its header.
            let kind = u32::from(unsafe { (*(entry as *const ACE_HEADER)).AceType });
            if kind == ACCESS_DENIED_ACE_TYPE {
                continue;
            }
            if kind != ACCESS_ALLOWED_ACE_TYPE {
                return Ok(false); // object, callback and the rest: not ours to judge
            }
            // SAFETY: an allowed ACE's SID starts at its SidStart.
            let who: PSID = unsafe { std::ptr::addr_of_mut!((*(entry as *mut ACCESS_ALLOWED_ACE)).SidStart) }.cast();
            // SAFETY: valid SIDs.
            if unsafe { EqualSid(who, user) } == 0 && unsafe { EqualSid(who, system.as_mut_ptr().cast()) } == 0 {
                return Ok(false);
            }
        }
        Ok(true)
    })
    .unwrap_or(false)
}

/// local_transport.cpp's writePrivateFile: a new file whose DACL allows only this user and SYSTEM, `bytes` in it and
/// flushed. None when it cannot be made (it may exist), else whether everything was written.
pub fn write_private_file(path: &Path, bytes: &[u8]) -> Option<bool> {
    let user = user_sddl().ok()?;
    let sd = descriptor(&format!("O:{user}D:P(A;;FA;;;{user})(A;;FA;;;SY)")).ok()?;
    let attributes = SECURITY_ATTRIBUTES { nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: sd.0, bInheritHandle: 0 };
    // SAFETY: a NUL-terminated path, and attributes whose descriptor lives until the call returns; the handle is closed by Handle.
    let file = Handle(unsafe { CreateFileW(wide(path).as_ptr(), GENERIC_WRITE, 0, &attributes, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, std::ptr::null_mut()) });
    if file.0 == INVALID_HANDLE_VALUE {
        return None;
    }
    let length = u32::try_from(bytes.len()).ok()?;
    let mut written = 0u32;
    // SAFETY: an open handle, and `length` readable bytes.
    let wrote = unsafe { WriteFile(file.0, bytes.as_ptr(), length, &mut written, std::ptr::null_mut()) } != 0 && written == length;
    // SAFETY: an open handle.
    Some(wrote && unsafe { FlushFileBuffers(file.0) } != 0)
}

/// The bytes this user may still write on the drive holding the folder `path`, and the drive's size (`std::filesystem::space`).
pub fn disk_space(path: &Path) -> io::Result<(u64, u64)> {
    let (mut available, mut capacity) = (0u64, 0u64);
    // SAFETY: a NUL-terminated path, and writable places for the two numbers.
    if unsafe { GetDiskFreeSpaceExW(wide(path).as_ptr(), &mut available, &mut capacity, std::ptr::null_mut()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((available, capacity))
}

/// Bytes from the system's random number generator, for a key's seed (signing.cpp's BCryptGenRandom).
pub fn random(bytes: &mut [u8]) -> io::Result<()> {
    let length = u32::try_from(bytes.len()).map_err(|_| io::Error::other("too many bytes"))?;
    // SAFETY: no algorithm handle (the system's preferred generator), and `length` writable bytes.
    if unsafe { BCryptGenRandom(std::ptr::null_mut(), bytes.as_mut_ptr(), length, BCRYPT_USE_SYSTEM_PREFERRED_RNG) } != 0 {
        return Err(io::Error::other("BCryptGenRandom failed"));
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// A new file whose security descriptor is `sddl`.
    fn file_with(path: &Path, sddl: &str) {
        let sd = descriptor(sddl).unwrap();
        let attributes = SECURITY_ATTRIBUTES { nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: sd.0, bInheritHandle: 0 };
        // SAFETY: a NUL-terminated path, and attributes whose descriptor lives until the call returns; closed by Handle.
        let file = Handle(unsafe { CreateFileW(wide(path).as_ptr(), GENERIC_WRITE, 0, &attributes, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, std::ptr::null_mut()) });
        assert!(file.0 != INVALID_HANDLE_VALUE, "{}", io::Error::last_os_error());
    }

    #[test]
    fn a_file_only_the_owner_and_system_can_use_is_private_and_one_users_can_read_is_not() {
        let folder = std::env::temp_dir().join(format!("oscairn-private-file-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let user = user_sddl().unwrap();
        let made = folder.join("made.key");
        assert_eq!(write_private_file(&made, b"x"), Some(true));
        assert!(private_file(&made), "write_private_file's own file");
        let only = folder.join("only.key");
        file_with(&only, &format!("O:{user}D:P(A;;FA;;;{user})(A;;FA;;;SY)"));
        assert!(private_file(&only), "the owner and SYSTEM");
        for (name, other) in [("users", "BU"), ("everyone", "WD"), ("authenticated", "AU"), ("administrators", "BA")] {
            let file = folder.join(format!("{name}.key"));
            file_with(&file, &format!("O:{user}D:P(A;;FA;;;{user})(A;;FA;;;SY)(A;;FR;;;{other})"));
            assert!(!private_file(&file), "{name} can read it");
        }
        let _ = std::fs::remove_dir_all(&folder);
    }
}
