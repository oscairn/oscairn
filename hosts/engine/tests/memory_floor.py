#!/usr/bin/env python3
"""RFC 0025 step 11: memory filled, apps launched up to the Performances' floor, then a committed Performance loaded, on
oscairn-engine (the null device) with a budget for a small device. Passes when every launch the floor allows is admitted and
its app gets its whole reservation, the next is refused with the reason, an always-available app still opens, the filled
opportunistic data went, and the Performance opens with every app and worker alive.

With OSCAIRN_CGROUP (Linux: a delegated cgroup v2 subtree with no process in it) the kernel holds it to that: a cgroup of the
device's size, without swap, holds the engine, its workers, the apps and a flood of file pages, and must end with no process
killed for memory; and the engine's memory.min and the out-of-memory order (opportunistic workers first) are read back.
Elsewhere those are skipped, and said so.

    memory_floor.py ENGINE GROWING_SYNTH [SCALE]
      the device has SCALE x 768 MiB, and the synth holds and declares SCALE x 16 MiB a sound (os/scripts/memory-floor-qemu.py: 5)
"""
import json
import os
import pathlib
import re
import resource
import socket as sockets
import subprocess
import sys
import tempfile
import time

engine, synth = sys.argv[1], sys.argv[2]
scale = int(sys.argv[3]) if len(sys.argv) > 3 else 1
MiB = 1 << 20
DEVICE, SYSTEM, FLOOR, MARGIN, APP, ALWAYS = (scale * mib for mib in (768, 192, 128, 38, 64, 32))
delegated = os.environ.get('OSCAIRN_CGROUP')


connection = None  # one for the whole test, as the shell's: the engine lets go of the apps a closed one launched


def play(path):
    """A note held until the connection given back is closed: a client that is gone lets go of its notes."""
    s = sockets.socket(sockets.AF_UNIX, sockets.SOCK_STREAM)
    s.settimeout(30)
    s.connect(path)
    s.sendall((json.dumps({'jsonrpc': '2.0', 'id': 1, 'method': 'notes.send', 'params': {'on': True, 'key': 60, 'velocity': 1.0}}) + '\n').encode())
    reply = json.loads(s.makefile('rb').readline())
    assert 'error' not in reply, reply
    return s


def rpc(path, method, params=None):
    global connection
    if not connection:
        s = sockets.socket(sockets.AF_UNIX, sockets.SOCK_STREAM)
        s.settimeout(60)
        s.connect(path)
        connection = s.makefile('rw')
    connection.write(json.dumps({'jsonrpc': '2.0', 'id': 1, 'method': method, 'params': params or {}}) + '\n')
    connection.flush()
    while True:
        line = connection.readline()
        assert line, 'the engine closed the connection'
        reply = json.loads(line)
        if 'id' in reply:
            assert 'error' not in reply, (method, reply)
            return reply['result']


def until(what, seconds, ready):
    end = time.time() + seconds
    while not (got := ready()):
        assert time.time() < end, what
        time.sleep(0.05)
    return got


# An app: takes the memory it is told, every page written, says so and stays.
HOLD = 'import sys, time; b = b"x" * int(sys.argv[1]); print("held", flush=True); time.sleep(600)'


class Device:
    """The cgroup of the device's size, as the image's session and the UI's apps host lay it out; nothing without one."""

    def __init__(self):
        self.root = None
        if delegated:
            parent = pathlib.Path(delegated)
            (parent / 'cgroup.subtree_control').write_text('+memory')
            self.root = parent / f'device-{os.getpid()}'
            (self.root / 'apps').mkdir(parents=True)
            (self.root / 'memory.max').write_text(str(DEVICE * MiB))
            if (self.root / 'memory.swap.max').exists():
                (self.root / 'memory.swap.max').write_text('0')
            for folder in (self.root, self.root / 'apps'):
                (folder / 'memory.min').write_text('max')
                (folder / 'cgroup.subtree_control').write_text('+memory')

    def start(self, app, mib):
        """A process holding `mib`, in a cgroup of its own at that reservation and maximum."""
        enter = None
        if self.root:
            group = self.root / 'apps' / app
            group.mkdir()
            for file in ('memory.min', 'memory.max'):
                (group / file).write_text(str(mib * MiB))
            enter = lambda: (group / 'cgroup.procs').write_text('0')
        # Its interpreter's own memory is in the reservation too.
        process = subprocess.Popen([sys.executable, '-c', HOLD, str((mib - 16) * MiB)], stdout=subprocess.PIPE, text=True, preexec_fn=enter)
        assert process.stdout.readline() == 'held\n', f'{app} got its reservation'
        return process

    def flood(self, folder):
        """More file pages than the device has, read in the device: what is free is filled, and the kernel must reclaim."""
        file = os.path.join(folder, 'flood')
        with open(file, 'wb') as f:
            f.truncate(DEVICE * 5 // 4 * MiB)  # sparse: read, its zeros are cached as any file's (but on tmpfs)
        subprocess.run([sys.executable, '-c', 'import sys\nwith open(sys.argv[1], "rb") as f:\n while f.read(1 << 20): pass', file], check=True,
                       preexec_fn=lambda: ((self.root / 'files').mkdir(exist_ok=True), (self.root / 'files' / 'cgroup.procs').write_text('0')))
        used = int((self.root / 'memory.current').read_text())
        assert used > DEVICE * MiB * 9 // 10, ('the device is full', used >> 20)

    def killed(self):
        return {str(f.parent.relative_to(self.root)): n for f in self.root.rglob('memory.events')
                if (n := int(re.search(r'^oom_kill (\d+)', f.read_text(), re.M)[1]))}

    def remove(self):
        if self.root:
            for folder, _, _ in os.walk(self.root, topdown=False):
                until(f'{folder} is left empty', 10, lambda: not os.path.isdir(folder) or not remove(folder))


def remove(folder):
    try:
        os.rmdir(folder)
    except OSError as e:
        return e


def readable(file):
    try:
        return file.read_text()
    except OSError:  # a process ended meanwhile
        return ''


def scores():
    """The engine's workers' places in the out-of-memory order, by pid."""
    status = {f.parent.name: readable(f) for f in pathlib.Path('/proc').glob('[0-9]*/status')}
    found = {pid: readable(pathlib.Path(f'/proc/{pid}/oom_score_adj')) for pid, text in status.items()
             if re.search(rf'^PPid:\s+{process.pid}$', text, re.M) and text.startswith('Name:\toscairn-plugin-')}
    return {pid: int(score) for pid, score in found.items() if score}


with tempfile.TemporaryDirectory() as home:
    path = os.path.join(home, 'run', 'engine.sock')
    os.mkdir(os.path.dirname(path), 0o700)
    device = Device()
    env = {**os.environ, 'HOME': home, 'OSCAIRN_DATA_HOME': os.path.join(home, 'data'), 'OSCAIRN_CONFIG_HOME': os.path.join(home, 'config')}
    env.pop('OSCAIRN_CGROUP', None)

    def limits():
        try:
            resource.setrlimit(resource.RLIMIT_MEMLOCK, (resource.RLIM_INFINITY,) * 2)  # as the image's session does
        except (ValueError, OSError):
            pass

    if device.root:
        env.update(OSCAIRN_CGROUP=str(device.root), OSCAIRN_RELIABILITY='instrument')
    log = open(os.path.join(home, 'engine.log'), 'w+')
    process = subprocess.Popen([engine, '--socket', path, '--audio', 'null', '--buffer-frames', '1024', '--startup-performance'], env=env, stdout=log, stderr=subprocess.STDOUT,
                               preexec_fn=limits)
    apps = {}
    try:
        until('the engine listens', 30, lambda: os.path.exists(path) or process.poll() is not None)
        assert process.poll() is None, 'the engine runs'
        small = os.path.join(home, 'Small')
        rpc(path, 'performance.save', {'directory': small})
        # One plugin holding several sounds: about the floor's size, and copies of it as other setlist entries.
        for i in range(7):
            rpc(path, 'graph.add', {'name': f'big {i}', 'path': synth})
        rpc(path, 'graph.commit')
        big = [os.path.join(home, f'Big {i}') for i in range(6)]
        for folder in big:
            rpc(path, 'performance.save', {'directory': folder})
        rpc(path, 'budget.set', {'cpu': 64, 'device': DEVICE * MiB, 'system': SYSTEM * MiB, 'floor': FLOOR * MiB, 'margin': MARGIN * MiB})
        # Its plugins measured (every second), so it is estimated at what it holds; then only the small one, all of it let go.
        until('the big Performance is measured', 20, lambda: all(p['measured'] for p in rpc(path, 'budget.estimate', {'directory': big[0]})['plugins']))
        rpc(path, 'performance.load', {'directory': small, 'fresh': True})
        until('it rang out', 20, lambda: rpc(path, 'memory.state')['committed'] < FLOOR * MiB // 2)
        rpc(path, 'memory.release')
        rpc(path, 'memory.alwaysAvailable', {'apps': [{'app': 'library', 'reserve': ALWAYS * MiB}]})
        # Filled: the next entry committed, the further ones as far as they fit.
        held = rpc(path, 'performance.prepare', {'directories': big})['held']
        state = rpc(path, 'memory.state')
        filled = state['opportunistic']
        assert held[0] and held[1] and not held[-1], ('the entries fill the memory and no more', held, state)
        assert filled >= 100 * MiB, state
        if device.root:
            found = until('the opportunistic workers go first, the others after the apps', 10, lambda: (s := scores()) and 1000 in s.values() and 300 in s.values() and s)
            assert set(found.values()) == {300, 1000}, found
            assert pathlib.Path(f'/proc/{process.pid}/oom_score_adj').read_text().strip() == '-999'
            least = int((device.root / 'engine/memory.min').read_text())
            resident = int(re.search(r'VmRSS:\s+(\d+)', pathlib.Path(f'/proc/{process.pid}/status').read_text())[1]) * 1024
            assert 8 * MiB < least < resident + 4 * MiB, ("the engine's memory.min is what it holds", least, resident)
            device.flood(home)  # after the scores: the pressure of it may let the opportunistic data go

        # Apps, each taking its whole reservation, until the next would pass the floor.
        while True:
            app = f'app-{len(apps) + 1}'
            answer = rpc(path, 'memory.launch', {'app': app, 'reserve': APP * MiB})
            if answer['offerNext']:  # only the committed next entry in the way: let it go
                answer = rpc(path, 'memory.launch', {'app': app, 'reserve': APP * MiB, 'dropNext': True})
                assert answer['admitted'], answer
            if not answer['admitted']:
                break
            apps[app] = device.start(app, APP)
            assert len(apps) <= DEVICE // APP, 'no launch is refused'
        # What admission says of the floor, by the RFC's arithmetic with what the engine reports reserved.
        state = rpc(path, 'memory.state')
        reserved, committed = state['reserved'], max(state['committed'], FLOOR * MiB)
        assert reserved + committed + MARGIN * MiB <= DEVICE * MiB < reserved + APP * MiB + committed + MARGIN * MiB, ('up to the floor and no further', state)
        assert len(apps) >= 4, len(apps)
        assert re.fullmatch(rf'needs {APP} MiB, \d+ free for apps; close app-1 \({APP}\) or .*', answer['reason']), answer
        assert state['opportunistic'] < filled and state['opportunistic'] + reserved - ALWAYS * MiB + state['committed'] + MARGIN * MiB <= DEVICE * MiB, ('it made room', state)
        assert rpc(path, 'memory.launch', {'app': 'library', 'reserve': ALWAYS * MiB})['admitted'], 'an always-available app always opens'
        apps['library'] = device.start('library', ALWAYS)

        # A committed Performance of the floor's size, beside every app.
        rpc(path, 'performance.load', {'directory': big[0]})
        state = rpc(path, 'memory.state')
        assert FLOOR * MiB * 3 // 4 <= state['committed'] <= state['share'], state
        if device.root:
            device.flood(home)
            until('its workers are no longer the first to go', 10, lambda: 300 in scores().values())
        note = play(path)
        time.sleep(0.5)
        note.close()
        time.sleep(0.5)
        assert not rpc(path, 'session.status')['failures'], 'every plugin plays'
        assert process.poll() is None, 'the engine runs'
        dead = [a for a, p in apps.items() if p.poll() is not None]
        assert not dead, ('no running app was ended', dead)
        if device.root:
            assert not device.killed(), ('nothing was killed for memory', device.killed())
            for app in apps:
                assert int((device.root / 'apps' / app / 'memory.current').read_text()) >= (ALWAYS if app == 'library' else APP) * MiB // 2, f'{app} keeps its memory'
    finally:
        for p in (*apps.values(), process):
            p.terminate()
            p.wait(30)
        log.seek(0)
        if sys.exc_info()[0]:
            print(log.read())
        device.remove()
print(f'ok: {len(apps) - 1} apps launched up to the floor, the next refused ({answer["reason"]}), the Performance opened')
if not device.root:
    print('skipped: the kernel\'s side (no OSCAIRN_CGROUP): memory.min, the out-of-memory order, no kill with the memory filled')
