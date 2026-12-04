// SPDX-License-Identifier: AGPL-3.0-or-later
//
// RFC 0041: the POSIX file calls the plugin host's sources make, one for one over the Windows CRT and Win32, for MSVC.
// Included in place of <fcntl.h>, <sys/file.h> and <unistd.h> on Windows only; what has no one-for-one counterpart
// (mmap, lstat, mkdtemp) is a Windows branch where it is called.
#pragma once
#ifndef _WIN32
#error "posix_win32.h is for Windows"
#endif
#ifndef NOMINMAX
#define NOMINMAX
#endif
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <windows.h>
#include <cerrno>
#include <cstdint>
#include <fcntl.h>
#include <io.h>
#include <process.h>
#include <sys/stat.h>
#include <sys/types.h>

// Every open here asks for O_CLOEXEC: on Windows that is a descriptor no child inherits, in binary mode (never text mode's
// newline translation).
#ifndef O_CLOEXEC
#define O_CLOEXEC (_O_NOINHERIT | _O_BINARY)
#endif
#define LOCK_EX 2
#define _SC_PAGESIZE 1
using ssize_t = std::intptr_t;

// fs::path::c_str() is wide on Windows.
inline int open(const wchar_t* path, int flags, int mode = 0) { return _wopen(path, flags, mode & (_S_IREAD | _S_IWRITE)); }
inline int fsync(int fd) { return _commit(fd); }
inline long sysconf(int) { SYSTEM_INFO about; GetSystemInfo(&about); return long(about.dwPageSize); } // _SC_PAGESIZE
inline int ftruncate(int fd, int64_t size) { errno = _chsize_s(fd, size); return errno ? -1 : 0; }
namespace oscairn::posix_win32
{
    inline ssize_t positioned(int fd, void* data, size_t size, int64_t at, bool write)
    {
        const auto file = reinterpret_cast<HANDLE>(_get_osfhandle(fd));
        if(file == INVALID_HANDLE_VALUE) { errno = EBADF; return -1; }
        OVERLAPPED where{};
        where.Offset = DWORD(uint64_t(at)); where.OffsetHigh = DWORD(uint64_t(at) >> 32);
        DWORD done = 0;
        const DWORD ask = DWORD(size < 0x40000000u ? size : 0x40000000u);
        const BOOL ok = write ? WriteFile(file, data, ask, &done, &where) : ReadFile(file, data, ask, &done, &where);
        if(!ok && GetLastError() != ERROR_HANDLE_EOF) { errno = EIO; return -1; }
        return ssize_t(done);
    }
}
// Positioned reads and writes, as pread and pwrite (the file's own position is not used by these sources).
inline ssize_t pread(int fd, void* data, size_t size, int64_t at) { return oscairn::posix_win32::positioned(fd, data, size, at, false); }
inline ssize_t pwrite(int fd, const void* data, size_t size, int64_t at) { return oscairn::posix_win32::positioned(fd, const_cast<void*>(data), size, at, true); }
// flock(fd, LOCK_EX): the whole file locked against every other handle, waiting for it; released when the descriptor closes.
inline int flock(int fd, int)
{
    const auto file = reinterpret_cast<HANDLE>(_get_osfhandle(fd));
    OVERLAPPED whole{};
    if(file != INVALID_HANDLE_VALUE && LockFileEx(file, LOCKFILE_EXCLUSIVE_LOCK, 0, MAXDWORD, MAXDWORD, &whole)) return 0;
    errno = EIO;
    return -1;
}
// shortcut: callers pass offsets as off_t, 32 bits under MSVC: right for sample packs (at most SP_PACK_MAX_BYTES, 1 GiB), wrong
// for a source file past 2 GiB; take int64_t in the callers if one can be.
