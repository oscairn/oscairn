# SPDX-License-Identifier: AGPL-3.0-or-later
"""The desktop app is oscairn-ui: it starts the engine beside it, keeps it running and stops it on quit
(ui/src/desktop.rs). Run here as the real program with --no-window (supervision only: no window) against the real
engine, on the null device (--audio null), each run in fresh data, config, home and runtime folders:
  version   --version says the release CMake names, and starts nothing;
  quit      the engine answers session.status on the socket the app made (a private folder), ran on the null device alone
            and opened no MIDI port; SIGTERM ends the app with status 0 and the engine with it;
  restart   the engine killed (SIGKILL): a new one answers, the app stays;
  give up   killed each time it is back, the engine is started again three times and given up the fourth time it ends
            within a minute: the app ends with status 1 and says so, and no fifth engine runs;
  second    a second launch finds the engine running and starts none; it ends, the engine stays; the first one ends,
            the engine ends with it;
  missing   no engine beside the program: status 1, and it says so.
The quit question, the notice in the window and the OS's quit request need a window and are not covered here.
On Windows (RFC 0041) a kill is TerminateProcess, SIGTERM is the program's stop event (Local\\oscairn-stop-PID, as
ui/src/desktop.rs sets the engine's), the processes are the system's snapshot, the socket is Winsock's AF_UNIX through
ctypes (Python has none there), and the runtime folder is made by the program, which owns it (an elevated session would
make the test's owned by Administrators), and private by its DACL, not its mode."""
import ctypes
import json
import os
import re
import shutil
import signal
import socket
import struct
import subprocess
import sys
import tempfile
import time

WINDOWS = os.name == 'nt'
KILL = signal.SIGTERM if WINDOWS else signal.SIGKILL  # TerminateProcess on Windows
EXE = '.exe' if WINDOWS else ''
if WINDOWS:
    from ctypes import wintypes
    kernel32 = ctypes.WinDLL('kernel32', use_last_error=True)
    kernel32.OpenProcess.restype = wintypes.HANDLE
    kernel32.OpenEventW.restype = wintypes.HANDLE
    kernel32.CreateToolhelp32Snapshot.restype = wintypes.HANDLE
    for name in ('CloseHandle', 'SetEvent'):
        getattr(kernel32, name).argtypes = [wintypes.HANDLE]
    kernel32.WaitForSingleObject.argtypes = [wintypes.HANDLE, wintypes.DWORD]
    ws2 = ctypes.WinDLL('ws2_32')  # started by the socket module
    ws2.socket.restype = ctypes.c_size_t
    for name, args in (('connect', [ctypes.c_size_t, ctypes.c_char_p, ctypes.c_int]), ('send', [ctypes.c_size_t, ctypes.c_char_p, ctypes.c_int, ctypes.c_int]),
                       ('recv', [ctypes.c_size_t, ctypes.c_char_p, ctypes.c_int, ctypes.c_int]), ('closesocket', [ctypes.c_size_t]),
                       ('setsockopt', [ctypes.c_size_t, ctypes.c_int, ctypes.c_int, ctypes.c_char_p, ctypes.c_int])):
        getattr(ws2, name).argtypes = args

    class ProcessEntry(ctypes.Structure):
        _fields_ = [('dwSize', wintypes.DWORD), ('cntUsage', wintypes.DWORD), ('th32ProcessID', wintypes.DWORD), ('th32DefaultHeapID', ctypes.c_size_t),
                    ('th32ModuleID', wintypes.DWORD), ('cntThreads', wintypes.DWORD), ('th32ParentProcessID', wintypes.DWORD),
                    ('pcPriClassBase', ctypes.c_long), ('dwFlags', wintypes.DWORD), ('szExeFile', ctypes.c_wchar * 260)]

    kernel32.Process32FirstW.argtypes = kernel32.Process32NextW.argtypes = [wintypes.HANDLE, ctypes.POINTER(ProcessEntry)]


def release():
    """The release as the top-level CMakeLists.txt names it, read as tools/release-macos.sh does."""
    text = open(os.path.join(os.path.dirname(os.path.abspath(__file__)), '..', '..', '..', 'CMakeLists.txt')).read()
    version = re.search(r'^project\(oscairn VERSION ([0-9.]+)', text, re.M).group(1)
    label = re.search(r'^set\(OSCAIRN_PRERELEASE "(.*)"\)$', text, re.M).group(1)
    return version + ('-' + label if label else '')


def alive(pid):
    if WINDOWS:  # os.kill(pid, 0) would end it there
        handle = kernel32.OpenProcess(0x00100000, False, pid)  # SYNCHRONIZE
        if not handle:
            return False
        try:
            return kernel32.WaitForSingleObject(handle, 0) == 0x102  # WAIT_TIMEOUT: still running
        finally:
            kernel32.CloseHandle(handle)
    try:
        os.kill(pid, 0)
        return True
    except ProcessLookupError:
        return False


def processes():
    """(pid, ppid, command) of every process; on Windows the command is the program's file name."""
    rows = []
    if WINDOWS:
        snapshot = kernel32.CreateToolhelp32Snapshot(0x2, 0)  # TH32CS_SNAPPROCESS
        entry = ProcessEntry(dwSize=ctypes.sizeof(ProcessEntry))
        more = kernel32.Process32FirstW(snapshot, ctypes.byref(entry))
        while more:
            rows.append((entry.th32ProcessID, entry.th32ParentProcessID, entry.szExeFile))
            more = kernel32.Process32NextW(snapshot, ctypes.byref(entry))
        kernel32.CloseHandle(snapshot)
        return rows
    for line in subprocess.run(['ps', '-axo', 'pid=,ppid=,command='], capture_output=True, text=True).stdout.splitlines():
        pid, ppid, command = line.split(None, 2)
        rows.append((int(pid), int(ppid), command))
    return rows


def engines_of(parent):
    return [pid for pid, ppid, command in processes() if ppid == parent and 'oscairn-engine' in command]


def until(done, seconds=60):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        value = done()
        if value:
            return value
        time.sleep(.05)
    return None


def ask_to_stop(pid):
    """Windows: sets the process's stop event, as SIGTERM; False until it has made one."""
    event = kernel32.OpenEventW(0x2, False, f'Local\\oscairn-stop-{pid}')  # EVENT_MODIFY_STATE
    if not event:
        return False
    kernel32.SetEvent(event)
    kernel32.CloseHandle(event)
    return True


REQUEST = b'{"jsonrpc":"2.0","id":1,"method":"session.status","params":{}}\n'


def status_windows(path):
    s = ws2.socket(1, 1, 0)  # AF_UNIX, SOCK_STREAM
    if s == ctypes.c_size_t(-1).value:
        return None
    try:
        address = struct.pack('<H108s', 1, os.fsencode(path))
        ws2.setsockopt(s, 0xffff, 0x1006, struct.pack('<I', 10000), 4)  # SOL_SOCKET, SO_RCVTIMEO: 10 s
        if ws2.connect(s, address, len(address)) != 0 or ws2.send(s, REQUEST, len(REQUEST), 0) != len(REQUEST):
            return None
        data, buffer = b'', ctypes.create_string_buffer(65536)
        while b'\n' not in data:
            n = ws2.recv(s, buffer, len(buffer), 0)
            if n <= 0:
                return None
            data += buffer.raw[:n]
        return json.loads(data.split(b'\n', 1)[0]).get('result')
    except ValueError:
        return None
    finally:
        ws2.closesocket(s)


def status(runtime):
    """session.status on the engine's socket: the result, or None while it does not answer."""
    if WINDOWS:
        return status_windows(os.path.join(runtime, 'engine.sock'))
    try:
        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as s:
            s.settimeout(10)
            s.connect(os.path.join(runtime, 'engine.sock'))
            s.sendall(REQUEST)
            data = b''
            while b'\n' not in data:
                chunk = s.recv(65536)
                if not chunk:
                    return None
                data += chunk
            return json.loads(data.split(b'\n', 1)[0]).get('result')
    except (OSError, ValueError):
        return None


class Run:
    """One launch of the program in folders of its own."""

    def __init__(self, ui, out, name, runtime=None, extra=()):
        self.folder = tempfile.mkdtemp(prefix=name + '-', dir=out)
        for d in ('data', 'config', 'home'):
            os.makedirs(os.path.join(self.folder, d))
        if WINDOWS:  # a folder not there yet: the program makes it, its own
            self.runtime = runtime or os.path.join(tempfile.gettempdir(), f'oscairn-rustui-{name}-{os.getpid()}')
        else:
            self.runtime = runtime or tempfile.mkdtemp(prefix='oscairn-rustui-', dir='/tmp')  # short, for the socket's path
        self.env = {**os.environ, 'HOME': os.path.join(self.folder, 'home'), 'OSCAIRN_DATA_HOME': os.path.join(self.folder, 'data'),
                    'OSCAIRN_CONFIG_HOME': os.path.join(self.folder, 'config'), 'OSCAIRN_RUNTIME_DIR': self.runtime}
        if WINDOWS:  # the user's application data folders there, which the engine's assets would otherwise use
            self.env.update(APPDATA=os.path.join(self.folder, 'home'), LOCALAPPDATA=os.path.join(self.folder, 'home'))
        self.out, self.err = open(os.path.join(self.folder, 'out.txt'), 'w+'), open(os.path.join(self.folder, 'err.txt'), 'w+')
        self.ui = subprocess.Popen([ui, '--no-window', '--audio', 'null', *extra], cwd=self.folder, stdout=self.out, stderr=self.err, env=self.env)

    def text(self, file):
        file.flush()
        file.seek(0)
        return file.read()

    def engine(self):
        found = engines_of(self.ui.pid)
        return found[0] if found else None

    def answering(self):
        """The engine this program started, once it answers."""
        pid = until(self.engine, 60)
        assert pid, f'the program started no engine\n{self.text(self.err)}'
        assert until(lambda: status(self.runtime) is not None, 60), f'the engine does not answer\n{self.text(self.err)}'
        return pid

    def end(self, signum=signal.SIGTERM):
        if WINDOWS:
            assert until(lambda: ask_to_stop(self.ui.pid), 30), 'the program has no stop event'
        else:
            self.ui.send_signal(signum)
        code = None
        try:
            code = self.ui.wait(timeout=30)
        except subprocess.TimeoutExpired:
            pass
        assert code is not None, 'the program did not end'
        return code

    def leftovers(self):
        if WINDOWS:  # no command lines in the snapshot: the engines it started, which keep its pid as their parent's
            return [pid for pid in engines_of(self.ui.pid) if alive(pid)]
        return [pid for pid, _, command in processes() if self.runtime in command]

    def log(self, source='engine'):
        """The ring of a source (core/log/rust), in the runtime folder."""
        text = ''
        for name in (source + '.log.1', source + '.log'):
            try:
                with open(os.path.join(self.runtime, 'log', name), errors='replace') as f:
                    text += f.read()
            except FileNotFoundError:
                pass
        return text

    def kept(self):
        """The warnings and errors on the disk."""
        try:
            with open(os.path.join(self.folder, 'data', 'Logs', 'system.log'), errors='replace') as f:
                return f.read()
        except FileNotFoundError:
            return ''

    def clean(self):
        if self.ui.poll() is None:
            self.ui.kill()
        for pid in self.leftovers():
            try:
                os.kill(pid, KILL)  # an engine of this run
            except ProcessLookupError:
                pass
        shutil.rmtree(self.runtime, ignore_errors=True)


def main():
    ui, out = sys.argv[1], sys.argv[2]
    shutil.rmtree(out, ignore_errors=True)  # only this run's folders
    os.makedirs(out)
    said = subprocess.run([ui, '--version'], capture_output=True, text=True, timeout=60)
    assert said.returncode == 0 and said.stdout.strip() == 'Oscairn ' + release(), f'--version said {said.stdout!r} {said.stderr!r}, not Oscairn {release()}'
    print('version: ok ' + said.stdout.strip())

    run = Run(ui, out, 'quit')
    try:
        engine = run.answering()
        assert 'started here' in until(lambda: run.text(run.out) or None, 10), 'the program did not say it started the engine'
        mode = os.stat(run.runtime).st_mode & 0o777
        assert WINDOWS or mode == 0o700, f'the runtime folder is {oct(mode)}, not private'  # Windows: its DACL, which the engine checks
        # The engine ran on the null device alone, and no MIDI port is open (--audio null).
        until(lambda: 'MIDI inputs open' in run.log(), 10)
        log = run.log()
        assert 'oscairn: audio output "null"' in log and 'oscairn: 0 MIDI inputs open' in log and \
            'audio output "' not in log.replace('audio output "null"', '') and not re.search(r'oscairn: [1-9][0-9]* MIDI inputs open', log), \
            f'the engine did not run on the null device alone\n{log}'
        code = run.end()
        assert code == 0, f'SIGTERM: the program ended with {code}\n{run.text(run.err)}'
        assert until(lambda: not alive(engine), 10), 'the engine outlived the program'
        assert until(lambda: not run.leftovers(), 10), f'processes of the run are left: {run.leftovers()}'
        # The end of the engine's log is on the disk, for the support file (RFC 0038).
        boots = os.path.join(run.folder, 'data', 'Logs', 'boots')
        tails = [os.path.join(boots, b, 'engine.log') for b in os.listdir(boots)]
        assert len(tails) == 1 and 'audio output "null"' in open(tails[0], errors='replace').read(), f'the log is not kept: {tails}'
        print('quit: ok')
    finally:
        run.clean()

    # Its log readers killed: the program and the engine go on, whatever they write after.
    if not WINDOWS:
        run = Run(ui, out, 'readers')
        try:
            engine = run.answering()
            readers = until(lambda: len(r := [pid for pid, _, command in processes() if ' --log ' in command and run.runtime in command]) == 2 and r, 10)
            assert readers, 'the program does not keep two logs'
            for pid in readers:
                os.kill(pid, KILL)
            assert until(lambda: not [pid for pid in readers if alive(pid)], 10)
            os.kill(engine, KILL)
            second = until(lambda: (p := run.engine()) and p != engine and p, 30)
            assert second and until(lambda: status(run.runtime) is not None, 60), f'no engine after the readers\n{run.text(run.err)}'
            assert until(lambda: 'the engine ended' in run.text(run.err), 10), 'the program has lost its stderr with its reader'
            assert until(lambda: re.search(rf'engine\[{second}\]', run.log()), 10), 'the second engine has no log'
            assert run.end() == 0
            print('readers: ok')
        finally:
            run.clean()

    run = Run(ui, out, 'restart')
    try:
        first = run.answering()
        os.kill(first, KILL)
        second = until(lambda: (p := run.engine()) and p != first and p, 30)
        assert second, f'the engine was not started again\n{run.text(run.err)}'
        assert until(lambda: status(run.runtime) is not None, 60), 'the second engine does not answer'
        assert run.ui.poll() is None, 'the program ended with its engine'
        assert until(lambda: 'the engine ended' in run.text(run.err), 10), 'the program did not say the engine ended'
        if not WINDOWS:  # its own stderr is not taken over there (ui/src/logs.rs)
            assert until(lambda: ' E shell[' in run.log('shell'), 10), f'the program does not keep its own log\n{run.log("shell")}'
            assert until(lambda: re.search(r'\+[0-9.]+ E shell\[[0-9]+\]: oscairn: the engine ended', run.kept()), 30), f'the error is not on the disk within seconds\n{run.kept()}'
        assert re.search(rf'engine\[{first}\]', run.log()) and until(lambda: re.search(rf'engine\[{second}\]', run.log()), 10), 'both engines are in the log'
        assert run.end() == 0
        assert until(lambda: not alive(second), 10), 'the second engine outlived the program'
        print('restart: ok')
    finally:
        run.clean()

    run = Run(ui, out, 'give-up')
    try:
        seen = []
        for _ in range(4):
            pid = until(lambda: (p := run.engine()) and p not in seen and p, 30)
            assert pid, f'engine {len(seen) + 1} was not started\n{run.text(run.err)}'
            seen.append(pid)
            os.kill(pid, KILL)
        code = run.ui.wait(timeout=30)
        assert code == 1, f'given up: the program ended with {code}, not 1\n{run.text(run.err)}'
        assert until(lambda: 'would not stay up' in run.text(run.err), 10), 'the program did not say so'
        assert len(set(seen)) == 4 and not run.engine(), 'a fifth engine ran'
        print('give up: ok')
    finally:
        run.clean()

    first = Run(ui, out, 'second')
    try:
        engine = first.answering()
        second = Run(ui, out, 'second-launch', runtime=first.runtime)
        try:
            assert until(lambda: 'found running' in second.text(second.out) or None, 30), f'the second launch did not find the engine\n{second.text(second.err)}'
            assert not engines_of(second.ui.pid) and first.engine() == engine, 'a second engine was started'
            assert second.end() == 0
            assert alive(engine) and status(first.runtime) is not None, 'the engine ended with the second launch'
        finally:
            second.ui.kill()
        assert first.end() == 0
        assert until(lambda: not alive(engine), 10), 'the engine outlived the program that started it'
        print('second: ok')
    finally:
        first.clean()

    alone = os.path.join(out, 'alone')
    os.makedirs(alone)
    shutil.copy(ui, os.path.join(alone, 'oscairn-ui' + EXE))
    run = Run(os.path.join(alone, 'oscairn-ui' + EXE), out, 'missing')
    try:
        code = run.ui.wait(timeout=30)
        assert code == 1 and until(lambda: 'no engine at' in run.text(run.err), 10), f'no engine: status {code}\n{run.text(run.err)}'
        print('missing: ok')
    finally:
        run.clean()


if __name__ == '__main__':
    main()
