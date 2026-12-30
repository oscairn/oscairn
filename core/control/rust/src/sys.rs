// SPDX-License-Identifier: AGPL-3.0-or-later
//! What the local transport needs from the system beyond std, each behind a safe function: poll() over sockets, the
//! endpoint's privacy (POSIX: owner and mode; Windows: owner and DACL), its identity and its removal; on POSIX this user's
//! ID and no SIGPIPE from a socket, on Windows a connection's peer process. The one module of the crate allowed unsafe
//! code (the crate denies it): std has no poll, no geteuid and no ACLs, and Windows' AF_UNIX sockets come from
//! uds_windows, whose descriptors these calls take.
#![allow(unsafe_code)] // C pointers and strings across the seam

/// A copied oscairn.assets table, sent with a version job. The host-owned context outlives the
/// Session, and the table is read-only while that job's workers use it (Graph does the same).
#[derive(Clone, Copy)]
pub struct Assets(pub Option<oscairn_clap_host::oscairn_clap_assets>);
// SAFETY: the copied table and its host-owned context outlive the job; no field is mutated after
// publication. The item-list context is separately kept alive by Session::item_listing.
unsafe impl Send for Assets {}
unsafe impl Sync for Assets {}

/// An endpoint's identity on its file system, so cleanup removes only the endpoint it made.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Identity {
    pub device: u64,
    pub file: u64,
}

/// One socket for `poll`, laid out as the system's pollfd (WSAPOLLFD on Windows).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PollFd {
    pub fd: Raw,
    pub events: i16,
    pub revents: i16,
}

impl PollFd {
    pub fn new(fd: Raw, events: i16) -> Self {
        PollFd { fd, events, revents: 0 }
    }
}

/// The bytes of whole pages a 64-bit ELF file's loadable segments take; None when it is not one.
#[cfg(any(target_os = "linux", test))]
fn elf_code_bytes(mut f: impl std::io::Read + std::io::Seek, page: u64) -> Option<u64> {
    let mut header = [0u8; 64];
    f.read_exact(&mut header).ok()?;
    let word = |b: &[u8], at: usize| b.get(at..at + 8).and_then(|b| b.try_into().ok()).map(u64::from_ne_bytes);
    let half = |at: usize| header.get(at..at + 2).and_then(|b| b.try_into().ok()).map(u16::from_ne_bytes);
    if !header.starts_with(b"\x7fELF\x02") || half(54)? != 56 || page == 0 {
        return None; // e_ident's class: 64-bit; e_phentsize
    }
    let (table, count) = (word(&header, 32)?, half(56)?); // e_phoff, e_phnum
    let mut bytes = 0u64;
    for i in 0..u64::from(count) {
        let mut segment = [0u8; 56];
        f.seek(std::io::SeekFrom::Start(table.checked_add(i * 56)?)).ok()?;
        f.read_exact(&mut segment).ok()?;
        let (offset, size) = (word(&segment, 8)?, word(&segment, 32)?); // p_offset, p_filesz
        if segment.starts_with(&1u32.to_ne_bytes()) && size != 0 {
            let end = offset.checked_add(size)?.div_ceil(page).checked_mul(page)?;
            bytes = bytes.checked_add(end - offset / page * page)?; // PT_LOAD
        }
    }
    Some(bytes)
}

/// The longest endpoint path, its terminating NUL left out: sun_path's size less one.
pub const MAX_PATH_BYTES: usize = if cfg!(any(target_os = "macos", target_os = "ios", target_os = "freebsd")) { 103 } else { 107 };

#[cfg(unix)]
pub use unix::*;
#[cfg(windows)]
pub use windows::*;

#[cfg(unix)]
mod unix {
    use super::{Identity, PollFd};
    use std::io;
    use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt};
    use std::path::Path;

    pub use std::os::unix::net::{UnixListener, UnixStream};
    pub type Raw = std::os::fd::RawFd;
    pub const POLLIN: i16 = libc::POLLIN;
    pub const POLLOUT: i16 = libc::POLLOUT;
    pub const POLLERR: i16 = libc::POLLERR;
    pub const POLLHUP: i16 = libc::POLLHUP;
    pub const POLLNVAL: i16 = libc::POLLNVAL;
    const _: () = assert!(std::mem::size_of::<PollFd>() == std::mem::size_of::<libc::pollfd>());

    pub fn raw(socket: &impl std::os::fd::AsRawFd) -> Raw {
        socket.as_raw_fd()
    }

    pub fn poll(fds: &mut [PollFd], timeout_ms: i32) -> io::Result<usize> {
        // SAFETY: PollFd is laid out as pollfd (checked above) and the slice holds fds.len() of them.
        let n = unsafe { libc::poll(fds.as_mut_ptr().cast(), fds.len() as libc::nfds_t, timeout_ms) };
        usize::try_from(n).map_err(|_| io::Error::last_os_error())
    }

    fn euid() -> u32 {
        // SAFETY: geteuid has no preconditions and cannot fail.
        unsafe { libc::geteuid() }
    }

    /// Owned by this user and private to it: a folder of mode 0700 (or tighter), not a link.
    pub fn private_folder(path: &Path) -> io::Result<bool> {
        let meta = std::fs::symlink_metadata(path)?;
        Ok(meta.is_dir() && meta.uid() == euid() && meta.mode() & 0o077 == 0)
    }

    /// A folder private to this user (0700, past the umask). One already there is an error.
    pub fn make_private_folder(path: &Path) -> io::Result<()> {
        std::fs::DirBuilder::new().mode(0o700).create(path)?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))
    }

    /// The endpoint just bound made private to this user (0600), and its identity.
    pub fn protect_endpoint(path: &Path) -> io::Result<Identity> {
        let meta = std::fs::symlink_metadata(path)?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
        Ok(Identity { device: meta.dev(), file: meta.ino() })
    }

    /// Removes the endpoint at `path` if it is still the socket `identity` names.
    pub fn remove_endpoint(path: &Path, identity: &Identity) {
        if let Ok(meta) = std::fs::symlink_metadata(path) {
            if meta.file_type().is_socket() && meta.dev() == identity.device && meta.ino() == identity.file {
                let _ = std::fs::remove_file(path);
            }
        }
    }

    /// No SIGPIPE from writing to this socket once its peer is gone: macOS's SO_NOSIGPIPE (Linux's send passes MSG_NOSIGNAL).
    pub fn no_sigpipe(socket: &UnixStream) -> io::Result<()> {
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        {
            let (fd, yes, mut on, mut size) = (raw(socket), 1 as libc::c_int, 0 as libc::c_int, std::mem::size_of::<libc::c_int>() as libc::socklen_t);
            let length = std::mem::size_of::<libc::c_int>() as libc::socklen_t;
            // SAFETY: fd is an open socket; the option values are c_ints of the lengths given.
            let set = unsafe { libc::setsockopt(fd, libc::SOL_SOCKET, libc::SO_NOSIGPIPE, (&yes as *const libc::c_int).cast(), length) };
            // A socket whose client closed before it was accepted refuses it again (EINVAL): what counts is that it is on.
            // SAFETY: as above; `on` and `size` are valid for writing.
            if set < 0
                && (unsafe { libc::getsockopt(fd, libc::SOL_SOCKET, libc::SO_NOSIGPIPE, (&mut on as *mut libc::c_int).cast(), &mut size) } < 0 || on == 0)
            {
                return Err(io::Error::last_os_error());
            }
        }
        #[cfg(not(any(target_os = "macos", target_os = "ios")))]
        let _ = socket;
        Ok(())
    }

    /// send(), with no SIGPIPE on Linux.
    pub fn send(socket: &UnixStream, bytes: &[u8]) -> io::Result<usize> {
        #[cfg(any(target_os = "linux", target_os = "android"))]
        let flags = libc::MSG_NOSIGNAL;
        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        let flags = 0;
        // SAFETY: the socket is open and the buffer valid for its length.
        let n = unsafe { libc::send(raw(socket), bytes.as_ptr().cast(), bytes.len(), flags) };
        usize::try_from(n).map_err(|_| io::Error::last_os_error())
    }

    fn close_on_exec(fd: Raw) {
        // SAFETY: fd is an open descriptor just received via SCM_RIGHTS.
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
        if flags >= 0 {
            // SAFETY: setting FD_CLOEXEC on an open descriptor.
            unsafe { libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC) };
        }
    }

    /// Sends one byte accompanied by a single file descriptor via `SCM_RIGHTS` (local_transport.cpp's `sendDescriptor`).
    pub fn send_fd(socket: &UnixStream, byte: u8, passed: Raw) -> io::Result<usize> {
        use std::mem::{size_of, zeroed};
        #[repr(C)]
        union Control {
            // SAFETY: CMSG_SPACE(size_of::<Raw>()) is at most 64 bytes on all supported Unix targets.
            buf: [u8; 64],
            _align: libc::cmsghdr,
        }
        // SAFETY: CMSG_SPACE is a pure alignment calculation.
        let space = unsafe { libc::CMSG_SPACE(size_of::<Raw>() as u32) } as usize;
        if space > 64 {
            return Err(io::Error::other("SCM_RIGHTS control buffer too small"));
        }
        let mut data = byte;
        let mut io = libc::iovec { iov_base: (&mut data as *mut u8).cast(), iov_len: 1 };
        // SAFETY: zero-initialized control buffer and msghdr are valid; all active fields are set below.
        let mut control: Control = unsafe { zeroed() };
        // SAFETY: msghdr is a plain C struct; zeroing handles platform-specific padding.
        let mut msg: libc::msghdr = unsafe { zeroed() };
        msg.msg_iov = &mut io;
        msg.msg_iovlen = 1;
        // SAFETY: reading the byte-array view of a zero-initialized union.
        msg.msg_control = unsafe { control.buf.as_mut_ptr() }.cast();
        msg.msg_controllen = space as _;
        // SAFETY: msg_control points to `space` bytes aligned for cmsghdr.
        let header = unsafe { libc::CMSG_FIRSTHDR(&msg) };
        if header.is_null() {
            return Err(io::Error::other("SCM_RIGHTS header missing"));
        }
        // SAFETY: header points inside `control.buf` with room for `Raw`.
        unsafe {
            (*header).cmsg_level = libc::SOL_SOCKET;
            (*header).cmsg_type = libc::SCM_RIGHTS;
            (*header).cmsg_len = libc::CMSG_LEN(size_of::<Raw>() as u32) as _;
            std::ptr::copy_nonoverlapping((&passed as *const Raw).cast::<u8>(), libc::CMSG_DATA(header), size_of::<Raw>());
        }
        #[cfg(any(target_os = "linux", target_os = "android"))]
        let flags = libc::MSG_NOSIGNAL;
        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        let flags = 0;
        // SAFETY: `socket` is open and `msg` points to valid stack buffers for the call's duration.
        let n = unsafe { libc::sendmsg(raw(socket), &msg, flags) };
        usize::try_from(n).map_err(|_| io::Error::last_os_error())
    }

    /// Reads bytes and any accompanying `SCM_RIGHTS` descriptors (local_transport.cpp's `Stream::read`).
    /// Sets `FD_CLOEXEC` on every received descriptor; keeps up to 8 when `take` is true, and closes the rest.
    pub fn recv_with_fds(socket: &UnixStream, buf: &mut [u8], received: &mut std::collections::VecDeque<UnixStream>, take: bool) -> io::Result<usize> {
        use std::mem::{size_of, zeroed};
        use std::os::fd::FromRawFd;
        #[repr(C)]
        union Control {
            buf: [u8; 128],
            _align: libc::cmsghdr,
        }
        // SAFETY: CMSG_SPACE is a pure alignment calculation.
        let space = (unsafe { libc::CMSG_SPACE((4 * size_of::<Raw>()) as u32) } as usize).min(128);
        let mut io = libc::iovec { iov_base: buf.as_mut_ptr().cast(), iov_len: buf.len() };
        // SAFETY: zero-initialized control buffer and msghdr.
        let mut control: Control = unsafe { zeroed() };
        // SAFETY: zero-initialized msghdr.
        let mut msg: libc::msghdr = unsafe { zeroed() };
        msg.msg_iov = &mut io;
        msg.msg_iovlen = 1;
        // SAFETY: byte-array view of zero-initialized union.
        msg.msg_control = unsafe { control.buf.as_mut_ptr() }.cast();
        msg.msg_controllen = space as _;
        #[cfg(any(target_os = "linux", target_os = "android"))]
        let flags = libc::MSG_CMSG_CLOEXEC;
        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        let flags = 0;
        // SAFETY: `socket` is open and `msg` points to valid writable buffers.
        let n = unsafe { libc::recvmsg(raw(socket), &mut msg, flags) };
        let count = usize::try_from(n).map_err(|_| io::Error::last_os_error())?;
        #[allow(clippy::useless_conversion)]
        let control_len = usize::try_from(msg.msg_controllen).unwrap_or(0);
        if control_len > 0 {
            // SAFETY: recvmsg populated `msg_controllen` bytes in `msg_control`.
            let base_len = unsafe { libc::CMSG_LEN(0) } as usize;
            // SAFETY: `msg` holds valid control messages returned by the kernel.
            let mut header = unsafe { libc::CMSG_FIRSTHDR(&msg) };
            while !header.is_null() {
                // SAFETY: `header` was returned by CMSG_FIRSTHDR / CMSG_NXTHDR for `msg`.
                let (level, kind, len, data) = unsafe { ((*header).cmsg_level, (*header).cmsg_type, (*header).cmsg_len as usize, libc::CMSG_DATA(header)) };
                if level == libc::SOL_SOCKET && kind == libc::SCM_RIGHTS && len >= base_len {
                    let fds = (len - base_len) / size_of::<Raw>();
                    for i in 0..fds {
                        // SAFETY: `data` has at least `fds` `Raw` descriptors.
                        let fd = unsafe { std::ptr::read_unaligned(data.add(i * size_of::<Raw>()).cast::<Raw>()) };
                        close_on_exec(fd);
                        // SAFETY: `fd` is a newly received, uniquely owned file descriptor from SCM_RIGHTS.
                        let owned = unsafe { UnixStream::from_raw_fd(fd) };
                        if take && received.len() < 8 {
                            received.push_back(owned);
                        }
                    }
                }
                // SAFETY: advancing to the next control message within `msg`.
                header = unsafe { libc::CMSG_NXTHDR(&msg, header) };
            }
        }
        Ok(count)
    }

    /// The network interfaces that are up with an IPv4 address: each one's name and address.
    pub fn interfaces() -> io::Result<Vec<(String, std::net::Ipv4Addr)>> {
        let mut first = std::ptr::null_mut();
        // SAFETY: getifaddrs makes a list, or fails and makes none.
        if unsafe { libc::getifaddrs(&mut first) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let (mut found, mut at) = (Vec::new(), first);
        // SAFETY: a node of the list, which lives until freeifaddrs below; its name is a C string and its address, where it
        // has one, is as long as its family says.
        while let Some(i) = unsafe { at.as_ref() } {
            at = i.ifa_next;
            let running = i.ifa_flags & libc::IFF_RUNNING as libc::c_uint != 0;
            if running && !i.ifa_addr.is_null() && unsafe { i32::from((*i.ifa_addr).sa_family) } == libc::AF_INET {
                let address = unsafe { i.ifa_addr.cast::<libc::sockaddr_in>().read_unaligned() }.sin_addr.s_addr;
                let name = unsafe { std::ffi::CStr::from_ptr(i.ifa_name) };
                found.push((name.to_string_lossy().into_owned(), std::net::Ipv4Addr::from(address.to_ne_bytes())));
            }
        }
        // SAFETY: the list made above, freed once.
        unsafe { libc::freeifaddrs(first) };
        Ok(found)
    }

    fn option(socket: Raw, level: libc::c_int, name: libc::c_int, value: u32) -> io::Result<()> {
        // SAFETY: `socket` is open; every option set here takes four bytes.
        let set = unsafe { libc::setsockopt(socket, level, name, (&value as *const u32).cast(), 4) };
        if set == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
    }

    /// Multicast from `socket` leaves by the interface at `address`.
    pub fn multicast_from(socket: &std::net::UdpSocket, address: std::net::Ipv4Addr) -> io::Result<()> {
        option(raw(socket), libc::IPPROTO_IP, libc::IP_MULTICAST_IF, u32::from_ne_bytes(address.octets()))
    }

    /// A UDP socket at `port` of every address, which other programs may listen at too; of multicast, only of the groups it
    /// joins itself.
    pub fn shared_udp(port: u16) -> io::Result<std::net::UdpSocket> {
        // SAFETY: socket has no preconditions; the descriptor is new and becomes the socket's own.
        let socket: std::net::UdpSocket = unsafe {
            let fd = libc::socket(libc::AF_INET, libc::SOCK_DGRAM, 0);
            if fd < 0 {
                return Err(io::Error::last_os_error());
            }
            std::os::fd::FromRawFd::from_raw_fd(fd)
        };
        close_on_exec(raw(&socket));
        option(raw(&socket), libc::SOL_SOCKET, libc::SO_REUSEADDR, 1)?;
        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        option(raw(&socket), libc::SOL_SOCKET, libc::SO_REUSEPORT, 1)?; // the BSDs' name for the same
        #[cfg(any(target_os = "linux", target_os = "android"))]
        option(raw(&socket), libc::IPPROTO_IP, libc::IP_MULTICAST_ALL, 0)?;
        // SAFETY: all zeros is a sockaddr_in, of any address.
        let mut at: libc::sockaddr_in = unsafe { std::mem::zeroed() };
        (at.sin_family, at.sin_port) = (libc::AF_INET as libc::sa_family_t, port.to_be());
        // SAFETY: the address is a sockaddr_in of the length given.
        let bound = unsafe { libc::bind(raw(&socket), (&at as *const libc::sockaddr_in).cast(), std::mem::size_of::<libc::sockaddr_in>() as libc::socklen_t) };
        if bound == 0 { Ok(socket) } else { Err(io::Error::last_os_error()) }
    }

    /// kill(pid, 0) failing with ESRCH: no process has that ID (removeStaleStaging's check).
    /// Ends the process at once, as C's _Exit: no atexit handlers, no static destructors.
    pub fn exit_now(code: i32) -> ! {
        // SAFETY: _exit takes any status and does not return.
        unsafe { libc::_exit(code) }
    }

    pub fn process_gone(pid: u32) -> bool {
        let Ok(pid) = libc::pid_t::try_from(pid) else { return true };
        // SAFETY: signal 0 only checks the process is there.
        unsafe { libc::kill(pid, 0) != 0 && io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH) }
    }

    /// plugin_host.cpp's residentBytes(pid): its resident memory (macOS: the task's resident size; Linux: statm's
    /// resident pages), 0 when it cannot be read.
    pub fn resident_bytes(pid: u32) -> u64 {
        #[cfg(target_os = "macos")]
        {
            const PROC_PIDTASKINFO: libc::c_int = 4;
            extern "C" {
                fn proc_pidinfo(pid: libc::c_int, flavor: libc::c_int, arg: u64, buffer: *mut libc::c_void, size: libc::c_int) -> libc::c_int;
            }
            let mut info = [0u64; 12]; // proc_taskinfo: pti_virtual_size, pti_resident_size, ... (96 bytes)
            let size = std::mem::size_of_val(&info) as libc::c_int;
            // SAFETY: a buffer of proc_taskinfo's size for PROC_PIDTASKINFO.
            if unsafe { proc_pidinfo(pid as libc::c_int, PROC_PIDTASKINFO, 0, info.as_mut_ptr().cast(), size) } != size {
                return 0;
            }
            info[1]
        }
        #[cfg(not(target_os = "macos"))]
        {
            let statm = std::fs::read_to_string(format!("/proc/{pid}/statm")).unwrap_or_default();
            let resident: u64 = statm.split_whitespace().nth(1).and_then(|r| r.parse().ok()).unwrap_or(0);
            // SAFETY: sysconf has no preconditions.
            resident * u64::try_from(unsafe { libc::sysconf(libc::_SC_PAGESIZE) }).unwrap_or(0)
        }
    }

    /// plugin_host.cpp's workerCodeBytes: on Linux the loadable segments of the worker binary, which every worker holds and
    /// shares; 0 on macOS, whose figure for a process leaves clean code out.
    pub fn worker_code_bytes(program: &std::path::Path) -> u64 {
        #[cfg(target_os = "linux")]
        {
            // SAFETY: sysconf has no preconditions.
            let page = u64::try_from(unsafe { libc::sysconf(libc::_SC_PAGESIZE) }).unwrap_or(0);
            std::fs::File::open(program).ok().and_then(|f| super::elf_code_bytes(f, page)).unwrap_or(0)
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = program;
            0
        }
    }

    /// Available bytes (for an unprivileged caller) and total capacity of the filesystem holding `path`
    /// (`std::filesystem::space`).
    pub fn disk_space(path: &std::path::Path) -> std::io::Result<(u64, u64)> {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        let raw = CString::new(path.as_os_str().as_bytes()).map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "path contains NUL"))?;
        let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
        // SAFETY: `raw` is a valid NUL-terminated path and `stat` is a writable `statvfs` struct.
        if unsafe { libc::statvfs(raw.as_ptr(), &mut stat) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
        #[allow(clippy::useless_conversion)] // `fsblkcnt_t` / `f_frsize` width varies between macOS (u32/u64) and Linux (u64/u64)
        let (unit, avail, blocks) =
            (u64::from(if stat.f_frsize != 0 { stat.f_frsize } else { stat.f_bsize }), u64::from(stat.f_bavail), u64::from(stat.f_blocks));
        Ok((avail.saturating_mul(unit), blocks.saturating_mul(unit)))
    }

    /// `relative`'s file in the folder `base`, for reading: each part opened from the last, no link followed, and without
    /// waiting (a FIFO).
    pub fn open_beneath(base: &Path, relative: &Path) -> io::Result<std::fs::File> {
        use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
        use std::os::unix::ffi::OsStrExt;
        let mut at = std::fs::File::open(base)?;
        let mut parts = relative.components().peekable();
        while let Some(part) = parts.next() {
            let std::path::Component::Normal(name) = part else { return Err(io::ErrorKind::InvalidInput.into()) };
            let name = std::ffi::CString::new(name.as_bytes())?;
            let kind = if parts.peek().is_none() { libc::O_NONBLOCK } else { libc::O_DIRECTORY };
            // SAFETY: an open folder and a NUL-ended name.
            let next = unsafe { libc::openat(at.as_raw_fd(), name.as_ptr(), libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC | kind) };
            if next < 0 {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: just opened, no one else's.
            at = unsafe { OwnedFd::from_raw_fd(next) }.into();
        }
        Ok(at)
    }

    /// A whole file mapped to read (samples.cpp's Mapping): its pages are read as they are touched. Never locked: under the
    /// memory policy's MCL_FUTURE (RFC 0025) a readable mapping is read in whole and locked by the mmap itself, which a 1 GiB
    /// pack cannot afford. On Linux it is mapped unreadable, unlocked, then made readable.
    /// shortcut: a file cut short while it is mapped ends the process (SIGBUS); only this device's own files are mapped.
    pub struct Mapping(*mut libc::c_void, usize);
    impl Mapping {
        pub fn open(file: &Path) -> io::Result<Mapping> {
            use std::os::fd::AsRawFd;
            let file = std::fs::File::open(file)?;
            let size = usize::try_from(file.metadata()?.len()).map_err(io::Error::other)?;
            if size == 0 {
                return Ok(Mapping(std::ptr::null_mut(), 0));
            }
            let access = if cfg!(target_os = "linux") { libc::PROT_NONE } else { libc::PROT_READ };
            // SAFETY: a new mapping of an open file, which keeps it past the close.
            let at = unsafe { libc::mmap(std::ptr::null_mut(), size, access, libc::MAP_SHARED, file.as_raw_fd(), 0) };
            if at == libc::MAP_FAILED {
                return Err(io::Error::last_os_error());
            }
            let map = Mapping(at, size);
            // SAFETY: the whole of the mapping just made.
            if cfg!(target_os = "linux") && unsafe { libc::munlock(at, size) != 0 || libc::mprotect(at, size, libc::PROT_READ) != 0 } {
                return Err(io::Error::last_os_error());
            }
            Ok(map)
        }
    }
    impl std::ops::Deref for Mapping {
        type Target = [u8];
        fn deref(&self) -> &[u8] {
            if self.1 == 0 {
                return &[];
            }
            // SAFETY: mapped readable at this size until the drop.
            unsafe { std::slice::from_raw_parts(self.0.cast(), self.1) }
        }
    }
    impl Drop for Mapping {
        fn drop(&mut self) {
            if self.1 != 0 {
                // SAFETY: this mapping, given back once.
                unsafe { libc::munmap(self.0, self.1) };
            }
        }
    }

    /// Plain-file flag, hard link count, and byte size for `path`, without following symlinks (`lstat`).
    pub fn hard_link_count(path: &Path) -> io::Result<(bool, u64, u64)> {
        let meta = std::fs::symlink_metadata(path)?;
        Ok((meta.is_file(), meta.nlink(), meta.len()))
    }

    /// Current local time formatted as `YYYY-MM-DD HH-MM-SS` (RFC 0020 take folder stamp).
    pub fn local_timestamp() -> String {
        // SAFETY: `libc::time` accepts null and returns the current Unix timestamp.
        let now = unsafe { libc::time(std::ptr::null_mut()) };
        // SAFETY: `libc::tm` is a plain-data struct.
        let mut local: libc::tm = unsafe { std::mem::zeroed() };
        // SAFETY: `now` and `local` are valid pointers; `localtime_r` is thread-safe.
        if unsafe { libc::localtime_r(&now, &mut local) }.is_null() {
            return "1970-01-01 00-00-00".to_owned();
        }
        format!(
            "{:04}-{:02}-{:02} {:02}-{:02}-{:02}",
            local.tm_year + 1900,
            local.tm_mon + 1,
            local.tm_mday,
            local.tm_hour,
            local.tm_min,
            local.tm_sec
        )
    }
}

#[cfg(windows)]
mod windows {
    use super::{Identity, PollFd};
    use oscairn_private_file::{descriptor, user_sddl};
    pub use oscairn_private_file::{disk_space, private_file, random};
    use std::io;
    use std::io::Write;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::fs::MetadataExt;
    use std::path::Path;
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_SUCCESS, HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Networking::WinSock::{WSAIoctl, WSAPoll, SOCKET, WSAPOLLFD};
    use windows_sys::Win32::Security::Authorization::{SetSecurityInfo, SE_FILE_OBJECT};
    use windows_sys::Win32::Security::{
        GetSecurityDescriptorDacl, DACL_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION, SECURITY_ATTRIBUTES,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CreateDirectoryW, CreateFileW, FileAttributeTagInfo, FileDispositionInfo, GetFileInformationByHandle, GetFileInformationByHandleEx,
        GetFinalPathNameByHandleW, SetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, DELETE, FILE_ATTRIBUTE_TAG_INFO, FILE_DISPOSITION_INFO,
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_NAME_NORMALIZED, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
        FILE_SHARE_WRITE, OPEN_EXISTING, READ_CONTROL, WRITE_DAC,
    };
    use windows_sys::Win32::System::Memory::{CreateFileMappingW, MapViewOfFile, UnmapViewOfFile, FILE_MAP_READ, MEMORY_MAPPED_VIEW_ADDRESS, PAGE_READONLY};
    use windows_sys::Win32::System::SystemServices::IO_REPARSE_TAG_AF_UNIX;

    pub use uds_windows::{UnixListener, UnixStream};
    pub type Raw = SOCKET;
    pub const POLLIN: i16 = windows_sys::Win32::Networking::WinSock::POLLIN;
    pub const POLLOUT: i16 = windows_sys::Win32::Networking::WinSock::POLLOUT;
    pub const POLLERR: i16 = windows_sys::Win32::Networking::WinSock::POLLERR;
    pub const POLLHUP: i16 = windows_sys::Win32::Networking::WinSock::POLLHUP;
    pub const POLLNVAL: i16 = windows_sys::Win32::Networking::WinSock::POLLNVAL;
    const _: () = assert!(std::mem::size_of::<PollFd>() == std::mem::size_of::<WSAPOLLFD>());
    // The peer's process ID of an AF_UNIX connection: _WSAIOR(IOC_VENDOR, 256), from afunix.h.
    const SIO_AF_UNIX_GETPEERPID: u32 = 0x5800_0100;
    const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;

    pub fn raw(socket: &impl std::os::windows::io::AsRawSocket) -> Raw {
        socket.as_raw_socket() as Raw
    }

    pub fn poll(fds: &mut [PollFd], timeout_ms: i32) -> io::Result<usize> {
        // WSAPoll refuses an empty set at once rather than waiting.
        if fds.is_empty() {
            std::thread::sleep(std::time::Duration::from_millis(u64::try_from(timeout_ms).unwrap_or(0)));
            return Ok(0);
        }
        // SAFETY: PollFd is laid out as WSAPOLLFD (checked above) and the slice holds fds.len() of them.
        let n = unsafe { WSAPoll(fds.as_mut_ptr().cast(), fds.len() as u32, timeout_ms) };
        usize::try_from(n).map_err(|_| io::Error::last_os_error())
    }

    fn wide(path: &Path) -> Vec<u16> {
        path.as_os_str().encode_wide().chain(Some(0)).collect()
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

    /// A whole file mapped to read (samples.cpp's Mapping): its pages are read as they are touched, and nothing locks them.
    pub struct Mapping(MEMORY_MAPPED_VIEW_ADDRESS, usize);
    impl Mapping {
        pub fn open(file: &Path) -> io::Result<Mapping> {
            use std::os::windows::io::AsRawHandle;
            let file = std::fs::File::open(file)?;
            let size = usize::try_from(file.metadata()?.len()).map_err(io::Error::other)?;
            if size == 0 {
                return Ok(Mapping(MEMORY_MAPPED_VIEW_ADDRESS { Value: std::ptr::null_mut() }, 0));
            }
            // SAFETY: an open file and no name.
            let mapping = Handle(unsafe { CreateFileMappingW(file.as_raw_handle(), std::ptr::null(), PAGE_READONLY, 0, 0, std::ptr::null()) });
            if mapping.0.is_null() {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: the mapping just made, which the view keeps past its handle's close.
            let view = unsafe { MapViewOfFile(mapping.0, FILE_MAP_READ, 0, 0, size) };
            if view.Value.is_null() {
                return Err(io::Error::last_os_error());
            }
            Ok(Mapping(view, size))
        }
    }
    impl std::ops::Deref for Mapping {
        type Target = [u8];
        fn deref(&self) -> &[u8] {
            if self.1 == 0 {
                return &[];
            }
            // SAFETY: mapped readable at this size until the drop.
            unsafe { std::slice::from_raw_parts(self.0.Value.cast(), self.1) }
        }
    }
    impl Drop for Mapping {
        fn drop(&mut self) {
            if self.1 != 0 {
                // SAFETY: this view, given back once.
                unsafe { UnmapViewOfFile(self.0) };
            }
        }
    }

    /// A folder, not a reparse point, owned by this user, whose DACL allows only it and SYSTEM.
    pub fn private_folder(path: &Path) -> io::Result<bool> {
        let attributes = std::fs::symlink_metadata(path)?.file_attributes();
        Ok(attributes & FILE_ATTRIBUTE_DIRECTORY != 0 && attributes & FILE_ATTRIBUTE_REPARSE_POINT == 0 && private_file(path))
    }

    /// A folder this user owns (named owner: in an elevated session the default would be Administrators), that only the
    /// user and SYSTEM may use, and that passes the same on to what is made in it.
    pub fn make_private_folder(path: &Path) -> io::Result<()> {
        let user = user_sddl()?;
        let sd = descriptor(&format!("O:{user}D:P(A;OICI;FA;;;{user})(A;OICI;FA;;;SY)"))?;
        let attributes = SECURITY_ATTRIBUTES { nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: sd.as_ptr(), bInheritHandle: 0 };
        // SAFETY: a NUL-terminated path, and attributes whose descriptor lives until the call returns.
        if unsafe { CreateDirectoryW(wide(path).as_ptr(), &attributes) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// The endpoint itself, not what its reparse point would lead to.
    fn open_endpoint(path: &Path, access: u32) -> Handle {
        // SAFETY: a NUL-terminated path; the handle is closed by Handle.
        Handle(unsafe {
            CreateFileW(
                wide(path).as_ptr(),
                access,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS,
                std::ptr::null_mut(),
            )
        })
    }

    fn identity_of(file: &Handle) -> io::Result<Identity> {
        // SAFETY: BY_HANDLE_FILE_INFORMATION is plain data; an open handle and a place for its information.
        let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: as above.
        if unsafe { GetFileInformationByHandle(file.0, &mut info) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Identity { device: u64::from(info.dwVolumeSerialNumber), file: (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow) })
    }

    /// Whether both paths lead to one file, links followed. Both are open while they are compared, so neither's index is reused.
    pub fn same_file(a: &Path, b: &Path) -> bool {
        use std::os::windows::{fs::OpenOptionsExt, io::IntoRawHandle};
        let open = |path: &Path| {
            let file = std::fs::OpenOptions::new().access_mode(FILE_READ_ATTRIBUTES).custom_flags(FILE_FLAG_BACKUP_SEMANTICS).open(path)?;
            Ok::<_, io::Error>(Handle(file.into_raw_handle()))
        };
        let (Ok(a), Ok(b)) = (open(a), open(b)) else { return false };
        matches!((identity_of(&a), identity_of(&b)), (Ok(a), Ok(b)) if a == b)
    }

    /// As chmod 0600: the endpoint just bound gets a DACL of its own, the user and SYSTEM only, whatever its folder would
    /// pass on; and its identity.
    pub fn protect_endpoint(path: &Path) -> io::Result<Identity> {
        let endpoint = open_endpoint(path, READ_CONTROL | WRITE_DAC | FILE_READ_ATTRIBUTES);
        if endpoint.0 == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        let identity = identity_of(&endpoint)?;
        let sd = descriptor(&format!("D:P(A;;FA;;;{})(A;;FA;;;SY)", user_sddl()?))?;
        let (mut present, mut defaulted, mut dacl) = (0, 0, std::ptr::null_mut());
        // SAFETY: a descriptor from SDDL and places for its DACL, which lives as long as `sd`.
        if unsafe { GetSecurityDescriptorDacl(sd.as_ptr(), &mut present, &mut dacl, &mut defaulted) } == 0 || present == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: an open handle with WRITE_DAC and a valid DACL.
        let status = unsafe {
            SetSecurityInfo(
                endpoint.0,
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                dacl,
                std::ptr::null(),
            )
        };
        if status != ERROR_SUCCESS {
            return Err(io::Error::from_raw_os_error(status as i32));
        }
        Ok(identity)
    }

    /// Removes the endpoint at `path` if it is still the one `identity` names, checked and deleted through one handle:
    /// nothing put in its place meanwhile is removed.
    pub fn remove_endpoint(path: &Path, identity: &Identity) {
        let endpoint = open_endpoint(path, DELETE | FILE_READ_ATTRIBUTES);
        if endpoint.0 == INVALID_HANDLE_VALUE {
            return;
        }
        let mut tag = FILE_ATTRIBUTE_TAG_INFO { FileAttributes: 0, ReparseTag: 0 };
        // SAFETY: an open handle and a place of the size given.
        let tagged = unsafe {
            GetFileInformationByHandleEx(
                endpoint.0,
                FileAttributeTagInfo,
                (&mut tag as *mut FILE_ATTRIBUTE_TAG_INFO).cast(),
                std::mem::size_of_val(&tag) as u32,
            )
        };
        if tagged == 0 || tag.ReparseTag != IO_REPARSE_TAG_AF_UNIX || identity_of(&endpoint).ok() != Some(*identity) {
            return;
        }
        let gone = FILE_DISPOSITION_INFO { DeleteFile: true };
        // SAFETY: an open handle with DELETE, and the information of the size given.
        unsafe {
            SetFileInformationByHandle(endpoint.0, FileDispositionInfo, (&gone as *const FILE_DISPOSITION_INFO).cast(), std::mem::size_of_val(&gone) as u32)
        };
    }

    /// Nothing to do: Windows has no SIGPIPE.
    pub fn no_sigpipe(_socket: &UnixStream) -> io::Result<()> {
        Ok(())
    }

    pub fn send(socket: &UnixStream, bytes: &[u8]) -> io::Result<usize> {
        let mut socket = socket;
        socket.write(bytes)
    }

    /// The process at the other end of an AF_UNIX connection.
    pub fn peer_pid(socket: &UnixStream) -> io::Result<u32> {
        let (mut pid, mut bytes) = (0u32, 0u32);
        // SAFETY: an open socket, and an output buffer of the size given.
        let status = unsafe {
            WSAIoctl(raw(socket), SIO_AF_UNIX_GETPEERPID, std::ptr::null(), 0, (&mut pid as *mut u32).cast(), 4, &mut bytes, std::ptr::null_mut(), None)
        };
        if status != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(pid)
    }

    /// The network interfaces that are up with an IPv4 address: each one's name and address.
    pub fn interfaces() -> io::Result<Vec<(String, std::net::Ipv4Addr)>> {
        use windows_sys::Win32::NetworkManagement::IpHelper::{GetAdaptersAddresses, IP_ADAPTER_ADDRESSES_LH};
        use windows_sys::Win32::NetworkManagement::Ndis::IfOperStatusUp;
        use windows_sys::Win32::Networking::WinSock::{AF_INET, SOCKADDR_IN};
        const ERROR_BUFFER_OVERFLOW: u32 = 111;
        const ERROR_NO_DATA: u32 = 232;
        let mut size = 16 * 1024u32;
        for _ in 0..4 {
            let mut buffer = vec![0u64; size as usize / 8 + 1]; // aligned for the structures
            let first = buffer.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
            // SAFETY: the buffer is at least `size` bytes; on success it holds a list of adapters, all of it inside the buffer.
            match unsafe { GetAdaptersAddresses(u32::from(AF_INET), 0, std::ptr::null(), first, &mut size) } {
                ERROR_SUCCESS => {
                    let (mut found, mut at) = (Vec::new(), first.cast_const());
                    // SAFETY: a node of the list, in the buffer; the name ends in a NUL and the address is of the family asked for.
                    while let Some(i) = unsafe { at.as_ref() } {
                        at = i.Next;
                        if i.OperStatus != IfOperStatusUp {
                            continue;
                        }
                        let name = unsafe {
                            let length = (0..).take_while(|&n| *i.FriendlyName.add(n) != 0).count();
                            String::from_utf16_lossy(std::slice::from_raw_parts(i.FriendlyName, length))
                        };
                        let mut address = i.FirstUnicastAddress.cast_const();
                        while let Some(a) = unsafe { address.as_ref() } {
                            address = a.Next;
                            let ip = unsafe { a.Address.lpSockaddr.cast::<SOCKADDR_IN>().read_unaligned().sin_addr.S_un.S_addr };
                            found.push((name.clone(), std::net::Ipv4Addr::from(ip.to_ne_bytes())));
                        }
                    }
                    return Ok(found);
                }
                ERROR_NO_DATA => return Ok(Vec::new()),
                ERROR_BUFFER_OVERFLOW => {} // `size` is what it needs now
                error => return Err(io::Error::from_raw_os_error(error as i32)),
            }
        }
        Err(io::ErrorKind::OutOfMemory.into())
    }

    fn option(socket: Raw, level: i32, name: i32, value: u32) -> io::Result<()> {
        use windows_sys::Win32::Networking::WinSock::{setsockopt, WSAGetLastError};
        // SAFETY: `socket` is open; every option set here takes four bytes.
        if unsafe { setsockopt(socket, level, name, (&value as *const u32).cast(), 4) } == 0 {
            return Ok(());
        }
        // SAFETY: the calling thread's last error.
        Err(io::Error::from_raw_os_error(unsafe { WSAGetLastError() }))
    }

    /// Multicast from `socket` leaves by the interface at `address`.
    pub fn multicast_from(socket: &std::net::UdpSocket, address: std::net::Ipv4Addr) -> io::Result<()> {
        use windows_sys::Win32::Networking::WinSock::{IPPROTO_IP, IP_MULTICAST_IF};
        option(raw(socket), IPPROTO_IP, IP_MULTICAST_IF, u32::from_ne_bytes(address.octets()))
    }

    /// A UDP socket at `port` of every address, which other programs may listen at too.
    pub fn shared_udp(port: u16) -> io::Result<std::net::UdpSocket> {
        use windows_sys::Win32::Networking::WinSock::{bind, WSAGetLastError, WSASocketW, AF_INET, INVALID_SOCKET, SOCKADDR, SOCKADDR_IN, SOCK_DGRAM, SOL_SOCKET, SO_REUSEADDR, WSA_FLAG_NO_HANDLE_INHERIT, WSA_FLAG_OVERLAPPED};
        // Winsock is started by std's first socket.
        drop(std::net::UdpSocket::bind((std::net::Ipv4Addr::LOCALHOST, 0))?);
        // SAFETY: no protocol structure is given; the socket is new and becomes the UdpSocket's own.
        let socket: std::net::UdpSocket = unsafe {
            let socket = WSASocketW(i32::from(AF_INET), SOCK_DGRAM, 0, std::ptr::null(), 0, WSA_FLAG_OVERLAPPED | WSA_FLAG_NO_HANDLE_INHERIT);
            if socket == INVALID_SOCKET {
                return Err(io::Error::from_raw_os_error(WSAGetLastError()));
            }
            std::os::windows::io::FromRawSocket::from_raw_socket(socket as std::os::windows::io::RawSocket)
        };
        option(raw(&socket), SOL_SOCKET, SO_REUSEADDR, 1)?;
        // SAFETY: all zeros is a SOCKADDR_IN, of any address.
        let mut at: SOCKADDR_IN = unsafe { std::mem::zeroed() };
        (at.sin_family, at.sin_port) = (AF_INET, port.to_be());
        // SAFETY: the address is a SOCKADDR_IN of the length given.
        if unsafe { bind(raw(&socket), (&at as *const SOCKADDR_IN).cast::<SOCKADDR>(), std::mem::size_of::<SOCKADDR_IN>() as i32) } == 0 {
            return Ok(socket);
        }
        // SAFETY: the calling thread's last error.
        Err(io::Error::from_raw_os_error(unsafe { WSAGetLastError() }))
    }

    /// posix_win32.h's kill(pid, 0) failing with ESRCH: no process has that ID, or it has ended.
    /// Ends the process at once, as the C runtime's _Exit does on Windows.
    pub fn exit_now(code: i32) -> ! {
        // SAFETY: TerminateProcess on the current process's pseudo-handle ends it; it does not return.
        unsafe { windows_sys::Win32::System::Threading::TerminateProcess(windows_sys::Win32::System::Threading::GetCurrentProcess(), code as u32) };
        std::process::abort()
    }

    pub fn process_gone(pid: u32) -> bool {
        use windows_sys::Win32::Foundation::{GetLastError, ERROR_ACCESS_DENIED, WAIT_TIMEOUT};
        use windows_sys::Win32::System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE};
        // SAFETY: a handle opened here and closed by Handle.
        let process = Handle(unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) });
        if process.0.is_null() {
            // SAFETY: no preconditions.
            return unsafe { GetLastError() } != ERROR_ACCESS_DENIED;
        }
        // SAFETY: an open handle.
        unsafe { WaitForSingleObject(process.0, 0) != WAIT_TIMEOUT }
    }

    /// Its working set, as the C++ residentBytes; 0 when it cannot be read.
    pub fn resident_bytes(pid: u32) -> u64 {
        use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
        use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
        // SAFETY: a handle opened here and closed by Handle.
        let process = Handle(unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) });
        let mut counters = PROCESS_MEMORY_COUNTERS::default();
        let size = std::mem::size_of_val(&counters) as u32;
        // SAFETY: an open handle; our structure and its size.
        if process.0.is_null() || unsafe { K32GetProcessMemoryInfo(process.0, &mut counters, size) } == 0 {
            return 0;
        }
        counters.WorkingSetSize as u64
    }

    /// As on macOS: 0 (plugin_host.cpp).
    pub fn worker_code_bytes(_program: &Path) -> u64 {
        0
    }

    /// The plain file `asked`, for reading, if it is in the folder `base`: where the opened file is decides, not its name.
    /// Shared for reading only, so while it is open no one writes, renames or deletes it.
    pub fn open_beneath(base: &Path, asked: &Path) -> io::Result<std::fs::File> {
        use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
        let place = |file: &std::fs::File| -> io::Result<Vec<u16>> {
            let mut path = vec![0u16; 32768];
            // SAFETY: an open handle and a buffer of the size given.
            let length = unsafe { GetFinalPathNameByHandleW(file.as_raw_handle(), path.as_mut_ptr(), path.len() as u32, FILE_NAME_NORMALIZED) } as usize;
            if length == 0 || length >= path.len() {
                return Err(io::Error::last_os_error());
            }
            path.truncate(length);
            Ok(path)
        };
        let folder = std::fs::OpenOptions::new().access_mode(FILE_READ_ATTRIBUTES).custom_flags(FILE_FLAG_BACKUP_SEMANTICS).open(base)?;
        let mut inside = place(&folder)?;
        if inside.last() != Some(&u16::from(b'\\')) {
            inside.push(u16::from(b'\\'));
        }
        let file = std::fs::OpenOptions::new().read(true).share_mode(FILE_SHARE_READ).custom_flags(FILE_FLAG_OPEN_REPARSE_POINT).open(asked)?;
        let at = place(&file)?;
        let plain = file.metadata()?.file_attributes() & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT) == 0;
        // Both are the file system's own spelling of the name, so equal text is the same folder.
        if !plain || !at.starts_with(&inside) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(file)
    }

    /// Plain-file flag (not a directory or reparse point), hard link count, and byte size, without following links.
    pub fn hard_link_count(path: &Path) -> io::Result<(bool, u64, u64)> {
        use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
        use windows_sys::Win32::Storage::FileSystem::{
            CreateFileW, GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
            FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
            OPEN_EXISTING,
        };
        let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
        wide.push(0);
        // SAFETY: `wide` is NUL-terminated; handle is closed by `Handle`.
        let file = Handle(unsafe {
            CreateFileW(
                wide.as_ptr(),
                FILE_READ_ATTRIBUTES,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS,
                std::ptr::null_mut(),
            )
        });
        if file.0 == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `BY_HANDLE_FILE_INFORMATION` is a plain-data Windows struct.
        let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: `file.0` is a valid handle and `info` is writable.
        if unsafe { GetFileInformationByHandle(file.0, &mut info) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let plain = info.dwFileAttributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT) == 0;
        let size = (u64::from(info.nFileSizeHigh) << 32) | u64::from(info.nFileSizeLow);
        Ok((plain, u64::from(info.nNumberOfLinks), size))
    }

    /// Current local time formatted as `YYYY-MM-DD HH-MM-SS` (RFC 0020 take folder stamp).
    pub fn local_timestamp() -> String {
        #[repr(C)]
        struct SystemTime {
            w_year: u16,
            w_month: u16,
            w_day_of_week: u16,
            w_day: u16,
            w_hour: u16,
            w_minute: u16,
            w_second: u16,
            w_milliseconds: u16,
        }
        extern "system" {
            fn GetLocalTime(lp_system_time: *mut SystemTime);
        }
        let mut st = SystemTime { w_year: 1970, w_month: 1, w_day_of_week: 0, w_day: 1, w_hour: 0, w_minute: 0, w_second: 0, w_milliseconds: 0 };
        // SAFETY: `st` is a valid writable `SYSTEMTIME` struct.
        unsafe { GetLocalTime(&mut st) };
        format!("{:04}-{:02}-{:02} {:02}-{:02}-{:02}", st.w_year, st.w_month, st.w_day, st.w_hour, st.w_minute, st.w_second)
    }

}

/// The operating system's memory-pressure notification, armed on the control thread.
/// Linux uses PSI; macOS uses a dispatch source whose callback only increments an atomic count.
pub struct MemoryPressure {
    #[cfg(target_os = "linux")]
    fd: std::os::fd::OwnedFd,
    #[cfg(target_os = "macos")]
    source: usize,
}

impl MemoryPressure {
    /// `Session::armPressure`: `None` means no trigger is armed.
    pub fn arm(on: bool) -> Option<Self> {
        if !on {
            return None;
        }
        #[cfg(target_os = "linux")]
        {
            use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
            let path = c"/proc/pressure/memory";
            // budget.cpp:497: the two PSI trigger windows, including their terminating NUL.
            for trigger in [&b"some 100000 1000000\0"[..], &b"some 150000 2000000\0"[..]] {
                // SAFETY: `path` is NUL-terminated and the flags are those of budget.cpp:499.
                let fd = unsafe { libc::open(path.as_ptr(), libc::O_RDWR | libc::O_NONBLOCK | libc::O_CLOEXEC) };
                if fd < 0 {
                    break;
                }
                // SAFETY: `fd` is a new descriptor owned by this value.
                let owned = unsafe { OwnedFd::from_raw_fd(fd) };
                // SAFETY: `trigger` is a live byte string of the length passed.
                let written = unsafe { libc::write(owned.as_raw_fd(), trigger.as_ptr().cast(), trigger.len()) };
                if written > 0 {
                    return Some(Self { fd: owned });
                }
            }
            #[allow(clippy::needless_return)] // one of the cfg branches; others follow
            return None;
        }
        #[cfg(target_os = "macos")]
        {
            use std::sync::atomic::AtomicU32;
            let count = Box::new(AtomicU32::new(0));
            let count_ptr = Box::into_raw(count);
            // libdispatch's source.h: warning | critical; qos.h: QOS_CLASS_UTILITY (0x11).
            let source = unsafe {
                dispatch_source_create(
                    &_dispatch_source_type_memorypressure as *const u8 as *const std::ffi::c_void,
                    0,
                    0x02 | 0x04,
                    dispatch_get_global_queue(0x11, 0),
                )
            };
            if source.is_null() {
                // SAFETY: creation failed, so the cancellation handler will not run.
                drop(unsafe { Box::from_raw(count_ptr) });
                return None;
            }
            unsafe {
                dispatch_set_context(source, count_ptr.cast());
                dispatch_source_set_event_handler_f(source, pressure_event);
                dispatch_source_set_cancel_handler_f(source, pressure_cancel);
                dispatch_resume(source);
            }
            Some(Self { source: source as usize })
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        {
            None
        }
    }

    /// The number of pressure reports to apply at the next control tick.
    pub fn poll(&self) -> u32 {
        #[cfg(target_os = "linux")]
        {
            use std::os::fd::AsRawFd;
            let mut p = PollFd::new(self.fd.as_raw_fd(), libc::POLLPRI);
            #[allow(clippy::needless_return)] // one of the cfg branches; others follow
            return match poll(std::slice::from_mut(&mut p), 0) {
                Ok(n) if n > 0 && p.revents & libc::POLLPRI != 0 => 1,
                _ => 0,
            };
        }
        #[cfg(target_os = "macos")]
        {
            use std::sync::atomic::Ordering::Relaxed;
            let count = unsafe { dispatch_get_context(self.source as *mut std::ffi::c_void) }.cast::<std::sync::atomic::AtomicU32>();
            if count.is_null() {
                return 0;
            }
            // SAFETY: the dispatch context owns this count until its cancellation handler.
            #[allow(clippy::needless_return)] // one of three cfg branches; the others follow it
            return unsafe { (*count).swap(0, Relaxed) };
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        {
            0
        }
    }
}

#[cfg(target_os = "macos")]
unsafe extern "C" fn pressure_event(count: *mut std::ffi::c_void) {
    use std::sync::atomic::Ordering::Relaxed;
    // SAFETY: the dispatch context is a live AtomicU32 until pressure_cancel.
    unsafe { &*count.cast::<std::sync::atomic::AtomicU32>() }.fetch_add(1, Relaxed);
}

#[cfg(target_os = "macos")]
unsafe extern "C" fn pressure_cancel(count: *mut std::ffi::c_void) {
    if !count.is_null() {
        // SAFETY: the count was made by Box::into_raw in arm and freed once here.
        drop(unsafe { Box::from_raw(count.cast::<std::sync::atomic::AtomicU32>()) });
    }
}

#[cfg(target_os = "macos")]
impl Drop for MemoryPressure {
    fn drop(&mut self) {
        // SAFETY: this is the source created in arm; cancellation frees its count.
        unsafe {
            dispatch_source_cancel(self.source as *mut std::ffi::c_void);
            dispatch_release(self.source as *mut std::ffi::c_void);
        }
    }
}

#[cfg(target_os = "macos")]
extern "C" {
    static _dispatch_source_type_memorypressure: u8;
    fn dispatch_source_create(
        kind: *const std::ffi::c_void,
        handle: usize,
        mask: usize,
        queue: *mut std::ffi::c_void,
    ) -> *mut std::ffi::c_void;
    fn dispatch_get_global_queue(identifier: usize, flags: usize) -> *mut std::ffi::c_void;
    fn dispatch_set_context(object: *mut std::ffi::c_void, context: *mut std::ffi::c_void);
    fn dispatch_get_context(object: *mut std::ffi::c_void) -> *mut std::ffi::c_void;
    fn dispatch_source_set_event_handler_f(source: *mut std::ffi::c_void, handler: unsafe extern "C" fn(*mut std::ffi::c_void));
    fn dispatch_source_set_cancel_handler_f(source: *mut std::ffi::c_void, handler: unsafe extern "C" fn(*mut std::ffi::c_void));
    fn dispatch_resume(source: *mut std::ffi::c_void);
    fn dispatch_source_cancel(source: *mut std::ffi::c_void);
    fn dispatch_release(source: *mut std::ffi::c_void);
}

/// A file-backed shared-memory mapping for low-latency inter-process audio rings (#985).
/// Accessors expose only aligned atomic views so concurrent access from an untrusted peer
/// process cannot introduce Rust data-race UB.
pub struct SharedMemory {
    ptr: *mut u8,
    len: usize,
    path: std::path::PathBuf,
    unlink_on_drop: bool,
    #[cfg(windows)]
    mapping: windows_sys::Win32::Foundation::HANDLE,
}

// SAFETY: The mapped region is process-wide memory accessed exclusively through atomic operations.
unsafe impl Send for SharedMemory {}
unsafe impl Sync for SharedMemory {}

impl SharedMemory {
    /// Write `len` zero bytes before `mmap` so backing blocks are allocated and `ENOSPC` returns `Err` instead of `SIGBUS`.
    #[cfg(unix)]
    fn write_zeroes(file: &mut std::fs::File, len: usize) -> std::io::Result<()> {
        use std::io::Write;
        let zeroes = [0u8; 8192];
        let mut remaining = len;
        while remaining > 0 {
            let chunk = zeroes.get(..remaining.min(zeroes.len())).unwrap_or(&zeroes);
            file.write_all(chunk)?;
            remaining -= chunk.len();
        }
        Ok(())
    }

    /// Create a new private (0600) file at `path`, size it to `len` zeroed bytes, and map it read/write.
    /// Fails if `path` already exists (`O_EXCL`), preventing symlink or pre-existing-file attacks.
    #[cfg(unix)]
    pub fn create(path: std::path::PathBuf, len: usize) -> std::io::Result<Self> {
        use std::os::unix::fs::OpenOptionsExt;
        use std::os::unix::io::AsRawFd;
        if len == 0 {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "shared memory size must be positive"));
        }
        let mut file = std::fs::OpenOptions::new().read(true).write(true).create_new(true).mode(0o600).open(&path)?;
        if let Err(e) = Self::write_zeroes(&mut file, len) {
            let _ = std::fs::remove_file(&path);
            return Err(e);
        }
        // SAFETY: `file` is an open file descriptor of length `len`; mapping `len` bytes MAP_SHARED is valid.
        let ptr = unsafe { libc::mmap(std::ptr::null_mut(), len, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_SHARED, file.as_raw_fd(), 0) };
        if ptr == libc::MAP_FAILED {
            let err = std::io::Error::last_os_error();
            let _ = std::fs::remove_file(&path);
            return Err(err);
        }
        Ok(SharedMemory { ptr: ptr.cast(), len, path, unlink_on_drop: true })
    }

    /// Open an existing shared-memory file at `path` and map its bytes read/write, enforcing `min_len..=max_len`.
    #[cfg(unix)]
    pub fn open(path: &std::path::Path, min_len: usize, max_len: usize) -> std::io::Result<Self> {
        use std::os::unix::io::AsRawFd;
        let file = std::fs::OpenOptions::new().read(true).write(true).open(path)?;
        let len = usize::try_from(file.metadata()?.len()).map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidData, "file too large"))?;
        if len == 0 || len < min_len || len > max_len {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "shared memory file size out of range"));
        }
        // SAFETY: `file` is an open file descriptor of length `len`; mapping `len` bytes MAP_SHARED is valid.
        let ptr = unsafe { libc::mmap(std::ptr::null_mut(), len, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_SHARED, file.as_raw_fd(), 0) };
        if ptr == libc::MAP_FAILED {
            return Err(std::io::Error::last_os_error());
        }
        Ok(SharedMemory { ptr: ptr.cast(), len, path: path.to_path_buf(), unlink_on_drop: false })
    }

    #[cfg(windows)]
    pub fn create(path: std::path::PathBuf, len: usize) -> std::io::Result<Self> {
        use std::os::windows::fs::OpenOptionsExt;
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
        use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE};
        use windows_sys::Win32::System::Memory::{CreateFileMappingW, MapViewOfFile, FILE_MAP_ALL_ACCESS, PAGE_READWRITE};
        if len == 0 {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "shared memory size must be positive"));
        }
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
            .open(&path)?;
        if let Err(e) = file.set_len(len as u64) {
            let _ = std::fs::remove_file(&path);
            return Err(e);
        }
        let size = len as u64;
        // SAFETY: `file` is a valid file handle sized to `len`.
        let mapping = unsafe { CreateFileMappingW(file.as_raw_handle(), std::ptr::null(), PAGE_READWRITE, (size >> 32) as u32, size as u32, std::ptr::null()) };
        if mapping.is_null() || mapping == INVALID_HANDLE_VALUE {
            let err = std::io::Error::last_os_error();
            let _ = std::fs::remove_file(&path);
            return Err(err);
        }
        // SAFETY: `mapping` is a valid file mapping of size `len`.
        let view = unsafe { MapViewOfFile(mapping, FILE_MAP_ALL_ACCESS, 0, 0, len) };
        if view.Value.is_null() {
            let err = std::io::Error::last_os_error();
            // SAFETY: `mapping` was returned by `CreateFileMappingW` and has not been closed.
            unsafe { CloseHandle(mapping) };
            let _ = std::fs::remove_file(&path);
            return Err(err);
        }
        Ok(SharedMemory { ptr: view.Value.cast(), len, path, unlink_on_drop: true, mapping })
    }

    #[cfg(windows)]
    pub fn open(path: &std::path::Path, min_len: usize, max_len: usize) -> std::io::Result<Self> {
        use std::os::windows::fs::OpenOptionsExt;
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
        use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE};
        use windows_sys::Win32::System::Memory::{CreateFileMappingW, MapViewOfFile, FILE_MAP_ALL_ACCESS, PAGE_READWRITE};
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
            .open(path)?;
        let len = usize::try_from(file.metadata()?.len()).map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidData, "file too large"))?;
        if len == 0 || len < min_len || len > max_len {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "shared memory file size out of range"));
        }
        let size = len as u64;
        // SAFETY: `file` is a valid file handle sized to `len`.
        let mapping = unsafe { CreateFileMappingW(file.as_raw_handle(), std::ptr::null(), PAGE_READWRITE, (size >> 32) as u32, size as u32, std::ptr::null()) };
        if mapping.is_null() || mapping == INVALID_HANDLE_VALUE {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: `mapping` is a valid file mapping of size `len`.
        let view = unsafe { MapViewOfFile(mapping, FILE_MAP_ALL_ACCESS, 0, 0, len) };
        if view.Value.is_null() {
            let err = std::io::Error::last_os_error();
            // SAFETY: `mapping` was returned by `CreateFileMappingW` and has not been closed.
            unsafe { CloseHandle(mapping) };
            return Err(err);
        }
        Ok(SharedMemory { ptr: view.Value.cast(), len, path: path.to_path_buf(), unlink_on_drop: false, mapping })
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn path(&self) -> &std::path::Path {
        &self.path
    }

    pub fn atomic_u32_at(&self, byte_offset: usize) -> Option<&std::sync::atomic::AtomicU32> {
        if !byte_offset.is_multiple_of(std::mem::align_of::<std::sync::atomic::AtomicU32>()) || byte_offset.checked_add(4)? > self.len {
            return None;
        }
        // SAFETY: page-aligned base + aligned in-bounds offset, valid for `&self`'s lifetime.
        Some(unsafe { &*self.ptr.add(byte_offset).cast::<std::sync::atomic::AtomicU32>() })
    }

    pub fn atomic_u64_at(&self, byte_offset: usize) -> Option<&std::sync::atomic::AtomicU64> {
        if !byte_offset.is_multiple_of(std::mem::align_of::<std::sync::atomic::AtomicU64>()) || byte_offset.checked_add(8)? > self.len {
            return None;
        }
        // SAFETY: page-aligned base + aligned in-bounds offset, valid for `&self`'s lifetime.
        Some(unsafe { &*self.ptr.add(byte_offset).cast::<std::sync::atomic::AtomicU64>() })
    }

    pub fn atomic_u32_slice_at(&self, byte_offset: usize, count: usize) -> Option<&[std::sync::atomic::AtomicU32]> {
        if !byte_offset.is_multiple_of(std::mem::align_of::<std::sync::atomic::AtomicU32>()) {
            return None;
        }
        let bytes = count.checked_mul(4)?;
        if byte_offset.checked_add(bytes)? > self.len {
            return None;
        }
        // SAFETY: page-aligned base + aligned in-bounds slice of `count` AtomicU32s.
        Some(unsafe { std::slice::from_raw_parts(self.ptr.add(byte_offset).cast::<std::sync::atomic::AtomicU32>(), count) })
    }
}

impl Drop for SharedMemory {
    fn drop(&mut self) {
        #[cfg(unix)]
        // SAFETY: `self.ptr` was returned by `mmap` with length `self.len`.
        unsafe {
            let _ = libc::munmap(self.ptr.cast(), self.len);
        }
        #[cfg(windows)]
        // SAFETY: `self.ptr` and `self.mapping` were returned by `MapViewOfFile` and `CreateFileMappingW`.
        unsafe {
            windows_sys::Win32::System::Memory::UnmapViewOfFile(windows_sys::Win32::System::Memory::MEMORY_MAPPED_VIEW_ADDRESS { Value: self.ptr.cast() });
            windows_sys::Win32::Foundation::CloseHandle(self.mapping);
        }
        if self.unlink_on_drop {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// Lock-free single-producer single-consumer bounded queue (power-of-two capacity `N`),
/// used to hand slot updates from the control thread to the real-time audio thread with
/// zero locks and zero allocations.
pub struct SpscQueue<T, const N: usize> {
    slots: [std::cell::UnsafeCell<std::mem::MaybeUninit<T>>; N],
    head: std::sync::atomic::AtomicUsize,
    tail: std::sync::atomic::AtomicUsize,
}

// SAFETY: Single producer writes only at `head`, single consumer reads only at `tail`, synchronized via Acquire/Release.
unsafe impl<T: Send, const N: usize> Send for SpscQueue<T, N> {}
unsafe impl<T: Send, const N: usize> Sync for SpscQueue<T, N> {}

impl<T, const N: usize> SpscQueue<T, N> {
    pub fn new() -> Self {
        const { assert!(N.is_power_of_two(), "SpscQueue capacity must be a power of two"); }
        SpscQueue {
            slots: std::array::from_fn(|_| std::cell::UnsafeCell::new(std::mem::MaybeUninit::uninit())),
            head: std::sync::atomic::AtomicUsize::new(0),
            tail: std::sync::atomic::AtomicUsize::new(0),
        }
    }

    pub fn push(&self, value: T) -> Result<(), T> {
        use std::sync::atomic::Ordering::{Acquire, Relaxed, Release};
        let head = self.head.load(Relaxed);
        let tail = self.tail.load(Acquire);
        if head.wrapping_sub(tail) >= N {
            return Err(value);
        }
        let idx = head & (N - 1);
        // SAFETY: `head - tail < N` guarantees the consumer is not accessing `slots[idx]`.
        if let Some(cell) = self.slots.get(idx) {
            unsafe { (*cell.get()).write(value) };
        }
        self.head.store(head.wrapping_add(1), Release);
        Ok(())
    }

    pub fn pop(&self) -> Option<T> {
        use std::sync::atomic::Ordering::{Acquire, Relaxed, Release};
        let tail = self.tail.load(Relaxed);
        let head = self.head.load(Acquire);
        if tail == head {
            return None;
        }
        let idx = tail & (N - 1);
        // SAFETY: `tail != head` with Acquire guarantees the producer initialized `slots[idx]` and won't touch it until `tail` advances.
        let value = self.slots.get(idx).map(|cell| unsafe { (*cell.get()).assume_init_read() });
        self.tail.store(tail.wrapping_add(1), Release);
        value
    }
}

impl<T, const N: usize> Default for SpscQueue<T, N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T, const N: usize> Drop for SpscQueue<T, N> {
    fn drop(&mut self) {
        while self.pop().is_some() {}
    }
}

/// Safely borrow up to the first two non-null, non-aliased Main Output channel buffers from
/// `SessionAudio::process_with`'s raw output pointers so direct-to-Main mixing needs no unsafe outside `sys.rs`.
pub fn with_main_outputs(outputs: &[*mut f32], frames: usize, f: impl FnOnce(&mut [&mut [f32]])) {
    if frames == 0 || outputs.is_empty() {
        return;
    }
    let Some(&p0) = outputs.first() else { return };
    if p0.is_null() {
        return;
    }
    if let Some(&p1) = outputs.get(1) {
        if !p1.is_null() && p1 != p0 {
            // SAFETY: caller (`SessionAudio::process_with`) validated `outputs` are valid for `frames`, and `p0 != p1`.
            let (l, r) = unsafe { (std::slice::from_raw_parts_mut(p0, frames), std::slice::from_raw_parts_mut(p1, frames)) };
            let mut pair = [l, r];
            f(&mut pair);
            return;
        }
    }
    // SAFETY: caller validated `p0` is valid for `frames`.
    let l = unsafe { std::slice::from_raw_parts_mut(p0, frames) };
    let mut single = [l];
    f(&mut single);
}

#[cfg(test)]
mod tests {
    /// An extractor's memory limit reads this of another process; 0 would switch the limit off.
    #[test]
    fn a_process_has_resident_bytes() {
        assert!(super::resident_bytes(std::process::id()) > 1 << 20);
    }

    // plugin_host.cpp's workerCodeBytes: whole pages of the loadable segments, other segments left out.
    #[test]
    fn an_elf_binarys_code_is_its_loadable_segments_pages() {
        let file = |count: u16| {
            let mut f = b"\x7fELF\x02".to_vec();
            f.resize(32, 0);
            f.extend(64u64.to_ne_bytes()); // e_phoff
            f.resize(54, 0);
            f.extend(56u16.to_ne_bytes()); // e_phentsize
            f.extend(count.to_ne_bytes()); // e_phnum
            f.resize(64, 0);
            for (kind, offset, size) in [(1u64, 0u64, 5000u64), (6, 0, 9000), (1, 0x2100, 0x1000), (1, 0x5000, 0)] {
                // p_type and p_flags, p_offset, p_vaddr, p_paddr, p_filesz, p_memsz, p_align
                f.extend([kind, offset, 0, 0, size, size, 0].iter().flat_map(|v| v.to_ne_bytes()));
            }
            std::io::Cursor::new(f)
        };
        // 0 to 5000 is two pages; 0x2100 to 0x3100 touches two; a segment of another kind, or with nothing in the file, none.
        assert_eq!(super::elf_code_bytes(file(4), 4096), Some(4 * 4096));
        assert_eq!(super::elf_code_bytes(file(5), 4096), None, "a table past the end of the file");
        assert_eq!(super::elf_code_bytes(std::io::Cursor::new(b"#!/bin/sh".repeat(20)), 4096), None);
    }

    #[cfg(unix)]
    #[test]
    #[allow(clippy::unwrap_used, clippy::expect_used)]
    fn shared_memory_create_preallocates_backing_blocks() {
        use std::os::unix::fs::MetadataExt;
        let path = std::env::temp_dir().join(format!("oscairn-shm-prealloc-test-{}.bin", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let len = 16 * 1024;
        let shm = super::SharedMemory::create(path.clone(), len).expect("create shared memory");
        let meta = std::fs::metadata(&path).expect("metadata");
        assert_eq!(meta.len(), len as u64);
        assert!(meta.blocks() > 0, "backing blocks should be allocated before mmap");
        assert_eq!(shm.atomic_u32_at(len - 4).unwrap().load(std::sync::atomic::Ordering::Relaxed), 0);
        drop(shm);
        assert!(!path.exists(), "shared memory file should be unlinked on drop");
    }
}
