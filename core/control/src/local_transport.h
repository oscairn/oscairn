// SPDX-License-Identifier: AGPL-3.0-or-later
#pragma once
// The platform layer under LocalServer and LocalClient (RFC 0041): a stream socket at a path that only this user's
// processes may connect to, carrying newline-delimited lines. A Unix-domain socket on Linux and macOS; on Windows the
// same, through Winsock's AF_UNIX (Windows 10 1803 and later), so one poll loop, one framing and the same path-based
// endpoint serve every platform. Not on Windows: handing a connection over with its reply (SCM_RIGHTS, apps.connect).
#include <chrono>
#include <cstddef>
#include <cstdint>
#include <deque>
#include <stdexcept>
#include <string>
#include <string_view>
#include <system_error>
#ifdef _WIN32
#ifndef NOMINMAX
#define NOMINMAX
#endif
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <winsock2.h> // pollfd, POLLIN and the rest
#else
#include <poll.h>
#endif

namespace oscairn::local
{
#ifdef _WIN32
    using Socket = SOCKET;
    inline constexpr Socket none = INVALID_SOCKET;
#else
    using Socket = int;
    inline constexpr Socket none = -1;
#endif
    using Clock = std::chrono::steady_clock;
    inline constexpr size_t maxQueuedBytes = 1024 * 1024; // LocalServer::maxQueuedBytes
    struct Timeout : std::runtime_error { Timeout() : std::runtime_error("Local RPC timed out; outcome may be unknown") {} };
    /// bind() itself failed, apart from the path's validation and the steps after; carries the system's error.
    struct BindFailed : std::system_error { using std::system_error::system_error; };

    std::error_code lastError(); // the last socket call's: errno, or WSAGetLastError()
    [[noreturn]] void systemError(const char* operation);
    bool again();       // the last socket call would have blocked
    bool interrupted(); // the last socket call was interrupted by a signal (never on Windows)
    void closeSocket(Socket socket);
    /// Nonblocking, not inherited by child processes, no SIGPIPE.
    void configure(Socket socket);
    /// The endpoint's identity on its file system, so cleanup removes only the endpoint it made.
    struct Identity { std::uint64_t device = 0, file = 0; };
    /// A listening socket at `path`: an absolute path that fits sun_path, in a directory that exists, is not a link, is
    /// owned by this user and is private to it (POSIX: mode 0700; Windows: its DACL allows only this user and SYSTEM).
    /// Never replaces an existing endpoint. The endpoint is made private to this user (0600; the same DACL).
    Socket listen(const std::string& path, int backlog, Identity& identity);
    /// Removes the endpoint at `path` if it is still the one `identity` names.
    void removeEndpoint(const std::string& path, const Identity& identity);
    /// A directory private to this user, as listen() requires of an endpoint's parent.
    void makePrivateDirectory(const std::string& path);
#ifdef _WIN32
    /// Windows' 0600 for a file of secrets (a signing key): a new file whose DACL allows only this user and SYSTEM, holding
    /// `contents`. -1: not made (it exists, or the folder refuses); 0: made, not all written; 1: written.
    int writePrivateFile(const std::wstring& path, std::string_view contents);
    /// Owned by this user, and nobody but it and SYSTEM allowed anything: Windows' "mode & 077 == 0".
    bool privateFile(const std::wstring& path);
#endif
    /// A connected, configured socket to the endpoint at `path`.
    Socket connect(const std::string& path, unsigned timeoutMs);
    /// Two connected, configured sockets. On Windows, which has no socketpair(), through a listener of the moment in
    /// this user's temporary folder whose accepted end is checked to be this process's.
    void socketPair(Socket (&ends)[2]);
#ifdef _WIN32
    /// A connection to a child process, which Windows cannot hand an end of a socket pair to: a listener of the moment at
    /// `path` (made here, in this user's temporary folder) that the child, told the path, connects to. acceptChild takes
    /// only a connection whose peer is `pid`, and gives up when `process` (its handle) exits or `timeoutMs` passes
    /// (Timeout); the listener and its file are gone after it either way.
    Socket listenForChild(std::string& path);
    Socket acceptChild(Socket listener, const std::string& path, unsigned long pid, void* process, unsigned timeoutMs);
#endif
    std::ptrdiff_t sendBytes(Socket socket, const char* bytes, size_t size);
    /// poll() over sockets; entries that are `none` are passed over. With no socket to look at it sleeps `timeoutMs`.
    int poll(pollfd* sockets, size_t count, int timeoutMs);
    /// Until `events` on `socket` or `deadline` (Timeout); a hangup with nothing to read is "Local RPC disconnected".
    void waitFor(Socket socket, short events, Clock::time_point deadline);

    /// One connection's newline framing: lines queued whole, written as the socket takes them, read and split.
    struct Stream
    {
        Socket fd = none;
        std::string input, output;
        size_t sent = 0;
        bool eof = false;
        bool takesDescriptors = false; // a client's: a server's stream closes any sent to it
        std::deque<std::pair<size_t, Socket>> descriptors; // to send, each with output's byte at that offset (not on Windows)
        std::deque<Socket> received;
        explicit Stream(Socket socket, bool takes = false);
        ~Stream() { close(); }
        Stream(const Stream&) = delete;
        Stream& operator=(const Stream&) = delete;
        bool open() const { return fd != none; }
        void close();
        size_t queue(std::string_view line); // where the line starts in output
        void flush();
        /// Reads at most one chunk; limit includes the newline delimiter. Callers consume complete lines before
        /// requesting more bytes.
        bool read(size_t limit);
        bool line(std::string& result);
    };
}
