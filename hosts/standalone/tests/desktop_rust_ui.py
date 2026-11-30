# SPDX-License-Identifier: AGPL-3.0-or-later
"""The desktop app is a windowless host: it starts its engine and the Rust UI as a child and quits when the
Rust UI ends (Application::startRustUi, rustUiEnded), against the real app executable and its real
engine helper, with no window (the app has none) and no device (--audio null). OSCAIRN_UI_PROGRAM names a
stub in place of oscairn-ui. Runs:
  version   --version says the release CMake names, and starts nothing;
  quit      the stub exits 0, its window closed: the app quits at once with status 0;
  crash     the stub exits 4: the app quits with status 4;
  missing   no Rust UI to start: the app quits with status 1 and says so;
  killed    the stub stays and the app stays with it; the stub killed, the app quits with status 1.
Each run has fresh data, config and runtime folders, and its engine helper is stopped at the end. The child
is given --socket and --child, and a cleared OSCAIRN_PROFILE (a profile forces its scale); the helper's log
says it ran on the null device alone, and the app opened no MIDI port of its own.
The quit signal's bounded wait (SIGUSR1 from systemRequestedQuit, then SIGTERM after five seconds) is not
covered here: the OS's quit request cannot be raised without a window system."""
import fcntl
import glob
import json
import os
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import time

STUB = '''#!%s
import json, os, sys, time
with open(os.environ['STUB_LOG'], 'w') as f:
    json.dump({'args': sys.argv[1:], 'profile': os.environ.get('OSCAIRN_PROFILE'), 'pid': os.getpid()}, f)
mode = os.environ['STUB_MODE']
if mode == 'quit':
    sys.exit(0)
if mode == 'crash':
    sys.exit(4)
time.sleep(120)
''' % sys.executable


def alive(pid):
    try:
        os.kill(pid, 0)
        return True
    except ProcessLookupError:
        return False


def engines(runtime):
    """The engine helpers still holding their lease in this runtime folder (EngineLease), by PID."""
    held = []
    for path in glob.glob(os.path.join(runtime, 'engine-*.sock.lock')):
        with open(path) as lease:
            try:
                fcntl.flock(lease, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                held.append(int(lease.read().strip() or 0))
    return [pid for pid in held if pid > 0]


def stop(pid, runtime):
    """Stops a helper of this run (its command names the runtime folder) and its workers, its group."""
    command = subprocess.run(['ps', '-o', 'command=', '-p', str(pid)], capture_output=True, text=True).stdout
    if runtime not in command:
        return
    group = os.getpgid(pid) == pid
    for sig, wait in ((signal.SIGTERM, 5), (signal.SIGKILL, 5)):
        try:
            os.killpg(pid, sig) if group else os.kill(pid, sig)
        except ProcessLookupError:
            return
        deadline = time.monotonic() + wait
        while time.monotonic() < deadline:
            try:
                os.kill(pid, 0)
            except ProcessLookupError:
                return
            time.sleep(.05)


def release():
    """The release as the top-level CMakeLists.txt names it, read as tools/release-macos.sh does."""
    text = open(os.path.join(os.path.dirname(os.path.abspath(__file__)), '..', '..', '..', 'CMakeLists.txt')).read()
    version = re.search(r'^project\(oscairn VERSION ([0-9.]+)', text, re.M).group(1)
    label = re.search(r'^set\(OSCAIRN_PRERELEASE "(.*)"\)$', text, re.M).group(1)
    return version + ('-' + label if label else '')


def main():
    app, out = sys.argv[1], sys.argv[2]
    shutil.rmtree(out, ignore_errors=True)  # only this run's folders
    os.makedirs(out)
    said = subprocess.run([app, '--version'], capture_output=True, text=True, timeout=60)
    assert said.returncode == 0 and said.stdout.strip() == 'Oscairn ' + release(), f'--version said {said.stdout!r} {said.stderr!r}, not Oscairn {release()}'
    print('version: ok ' + said.stdout.strip())
    stub = os.path.join(out, 'oscairn-ui-stub')
    with open(stub, 'w') as f:
        f.write(STUB)
    os.chmod(stub, 0o755)
    for mode in ('quit', 'crash', 'missing', 'killed'):
        folder = tempfile.mkdtemp(prefix=mode + '-', dir=out)
        os.makedirs(os.path.join(folder, 'data'))
        os.makedirs(os.path.join(folder, 'config'))
        runtime = tempfile.mkdtemp(prefix='oscairn-rustui-', dir='/tmp')  # short, for the socket's path
        log = os.path.join(folder, 'stub.json')
        child = None
        try:
            started = time.monotonic()
            program = os.path.join(folder, 'no-such-ui') if mode == 'missing' else stub
            run = subprocess.Popen([app, '--audio', 'null'], cwd=folder, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
                                   env={**os.environ, 'OSCAIRN_DATA_HOME': os.path.join(folder, 'data'),
                                        'OSCAIRN_CONFIG_HOME': os.path.join(folder, 'config'), 'OSCAIRN_RUNTIME_DIR': runtime,
                                        'OSCAIRN_UI_PROGRAM': program, 'STUB_MODE': mode, 'STUB_LOG': log, 'OSCAIRN_PROFILE': 'kick'})
            try:
                if mode == 'killed':
                    deadline = time.monotonic() + 60
                    while not os.path.isfile(log) and time.monotonic() < deadline and run.poll() is None:
                        time.sleep(.1)
                    assert run.poll() is None, f'{mode}: the app ended with the Rust UI still running'
                    time.sleep(2)
                    assert run.poll() is None, f'{mode}: the app ended with the Rust UI still running'
                    with open(log) as f:
                        os.kill(json.load(f)['pid'], signal.SIGKILL)
                stdout, stderr = run.communicate(timeout=120)
            except BaseException:
                run.kill()
                raise
            took = time.monotonic() - started
            want = {'quit': 0, 'crash': 4, 'missing': 1, 'killed': 1}[mode]
            assert run.returncode == want, f'{mode}: the app exited with {run.returncode}, not {want}\n{stderr}'
            if mode == 'missing':
                assert 'no Rust UI at' in stderr, f'{mode}: the app did not say so\n{stderr}'
                assert not os.path.exists(log)
            else:
                assert os.path.isfile(log), f'{mode}: the app never started the Rust UI\n{stderr}'
                with open(log) as f:
                    seen = json.load(f)
                child = seen['pid']
                args = seen['args']
                assert args[0] == '--socket' and args[1] and args[2:] == ['--child'], f'{mode}: the child was given {args}'
                assert seen['profile'] == '', f"{mode}: the child's profile is {seen['profile']!r}, not cleared (a profile forces its scale)"
                deadline = time.monotonic() + 5
                while alive(child) and time.monotonic() < deadline:
                    time.sleep(.1)
                assert not alive(child), f'{mode}: the Rust UI outlived the app'
            deadline = time.monotonic() + 10
            while engines(runtime) and time.monotonic() < deadline:
                time.sleep(.1)
            assert not engines(runtime), f'{mode}: the engine helper outlived the app'
            # The helper ran on the null device alone, and the app opened no MIDI port of its own.
            logs = ''.join(open(path).read() for path in glob.glob(os.path.join(runtime, '*.log')))
            assert 'oscairn: audio output "null"' in logs and 'oscairn: 0 MIDI inputs open' in logs and \
                'audio output "' not in logs.replace('audio output "null"', '') and \
                not re.search(r'oscairn: [1-9][0-9]* MIDI inputs open', logs), f'{mode}: the helper did not run on the null device alone\n{logs}'
            assert not re.search(r'MIDI ports open in the app|MIDI (input|output) "', stderr), f'{mode}: the app opened a MIDI port of its own\n{stderr}'
            print(f'{mode}: ok ({took:.1f} s)')
        finally:
            for pid in engines(runtime):
                stop(pid, runtime)
            if child and alive(child):
                os.kill(child, 9)  # a stub of this run
            shutil.rmtree(runtime, ignore_errors=True)


if __name__ == '__main__':
    main()
