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
The quit question, the notice in the window and the OS's quit request need a window and are not covered here."""
import json
import os
import re
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import time


def release():
    """The release as the top-level CMakeLists.txt names it, read as tools/release-macos.sh does."""
    text = open(os.path.join(os.path.dirname(os.path.abspath(__file__)), '..', '..', '..', 'CMakeLists.txt')).read()
    version = re.search(r'^project\(oscairn VERSION ([0-9.]+)', text, re.M).group(1)
    label = re.search(r'^set\(OSCAIRN_PRERELEASE "(.*)"\)$', text, re.M).group(1)
    return version + ('-' + label if label else '')


def alive(pid):
    try:
        os.kill(pid, 0)
        return True
    except ProcessLookupError:
        return False


def processes():
    """(pid, ppid, command) of every process."""
    rows = []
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


def status(runtime):
    """session.status on the engine's socket: the result, or None while it does not answer."""
    try:
        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as s:
            s.settimeout(10)
            s.connect(os.path.join(runtime, 'engine.sock'))
            s.sendall(b'{"jsonrpc":"2.0","id":1,"method":"session.status","params":{}}\n')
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
        self.runtime = runtime or tempfile.mkdtemp(prefix='oscairn-rustui-', dir='/tmp')  # short, for the socket's path
        self.env = {**os.environ, 'HOME': os.path.join(self.folder, 'home'), 'OSCAIRN_DATA_HOME': os.path.join(self.folder, 'data'),
                    'OSCAIRN_CONFIG_HOME': os.path.join(self.folder, 'config'), 'OSCAIRN_RUNTIME_DIR': self.runtime}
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
        self.ui.send_signal(signum)
        code = None
        try:
            code = self.ui.wait(timeout=30)
        except subprocess.TimeoutExpired:
            pass
        assert code is not None, 'the program did not end'
        return code

    def leftovers(self):
        return [pid for pid, _, command in processes() if self.runtime in command]

    def clean(self):
        if self.ui.poll() is None:
            self.ui.kill()
        for pid in self.leftovers():
            try:
                os.kill(pid, signal.SIGKILL)  # an engine of this run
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
        assert mode == 0o700, f'the runtime folder is {oct(mode)}, not private'
        # The engine ran on the null device alone, and no MIDI port is open (--audio null).
        log = open(os.path.join(run.runtime, 'engine.log')).read()
        assert 'oscairn: audio output "null"' in log and 'oscairn: 0 MIDI inputs open' in log and \
            'audio output "' not in log.replace('audio output "null"', '') and not re.search(r'oscairn: [1-9][0-9]* MIDI inputs open', log), \
            f'the engine did not run on the null device alone\n{log}'
        code = run.end()
        assert code == 0, f'SIGTERM: the program ended with {code}\n{run.text(run.err)}'
        assert until(lambda: not alive(engine), 10), 'the engine outlived the program'
        assert not run.leftovers(), f'processes of the run are left: {run.leftovers()}'
        print('quit: ok')
    finally:
        run.clean()

    run = Run(ui, out, 'restart')
    try:
        first = run.answering()
        os.kill(first, signal.SIGKILL)
        second = until(lambda: (p := run.engine()) and p != first and p, 30)
        assert second, f'the engine was not started again\n{run.text(run.err)}'
        assert until(lambda: status(run.runtime) is not None, 60), 'the second engine does not answer'
        assert run.ui.poll() is None, 'the program ended with its engine'
        assert 'the engine ended' in run.text(run.err), 'the program did not say the engine ended'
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
            os.kill(pid, signal.SIGKILL)
        code = run.ui.wait(timeout=30)
        assert code == 1, f'given up: the program ended with {code}, not 1\n{run.text(run.err)}'
        assert 'would not stay up' in run.text(run.err), 'the program did not say so'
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
    shutil.copy(ui, os.path.join(alone, 'oscairn-ui'))
    run = Run(os.path.join(alone, 'oscairn-ui'), out, 'missing')
    try:
        code = run.ui.wait(timeout=30)
        assert code == 1 and 'no engine at' in run.text(run.err), f'no engine: status {code}\n{run.text(run.err)}'
        print('missing: ok')
    finally:
        run.clean()


if __name__ == '__main__':
    main()
