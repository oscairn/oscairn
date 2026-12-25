#!/usr/bin/env python3
"""A plugin's own window on X11 (RFC 0019 step 4), with the plugin in a worker and placed in the engine: window.show opens
the fixture effect's editor embedded in a window titled as asked, a click in it changes the gain heard, the window's size
goes to the plugin and back, a killed worker's window opens again, and closing it as a window manager does ends the
editor; all while a take records, in which the sound never stops. On an Xvfb of its own.

    plugin_window.py ENGINE FIXTURE
"""
import json
import os
import shutil
import signal
import socket as sockets
import struct
import subprocess
import sys
import tempfile
import time

engine, fixture = sys.argv[1], sys.argv[2]
INPUT, OUTPUT = 4294967294, 4294967295
if not shutil.which('Xvfb'):
    print('Xvfb is not installed')
    sys.exit(1 if os.environ.get('CI') else 77)


class X11:
    """The few X11 requests the test makes, as the protocol encodes them (little endian)."""

    def __init__(self, display):
        self.s = sockets.socket(sockets.AF_UNIX, sockets.SOCK_STREAM)
        self.s.settimeout(10)
        self.s.connect('/tmp/.X11-unix/X%d' % display)
        self.s.sendall(struct.pack('<BxHHHHxx', ord('l'), 11, 0, 0, 0))
        ok, words = struct.unpack('<BxxxxxH', self.read(8))
        setup = self.read(4 * words)
        assert ok == 1, setup
        vendor, formats = struct.unpack_from('<H', setup, 16)[0], setup[21]
        self.root = struct.unpack_from('<I', setup, 32 + (vendor + 3) // 4 * 4 + 8 * formats)[0]

    def read(self, n):
        data = b''
        while len(data) < n:
            chunk = self.s.recv(n - len(data))
            assert chunk, 'the X server closed the connection'
            data += chunk
        return data

    def send(self, opcode, detail, body):
        body += b'\0' * (-len(body) % 4)
        self.s.sendall(struct.pack('<BBH', opcode, detail, 1 + len(body) // 4) + body)

    def reply(self):
        """The next reply, or None for an error (a window that has gone). No events are selected."""
        head = self.read(32)
        return head + self.read(4 * struct.unpack_from('<I', head, 4)[0]) if head[0] == 1 else None

    def atom(self, name):
        self.send(16, 0, struct.pack('<Hxx', len(name)) + name.encode())
        return struct.unpack_from('<I', self.reply(), 8)[0]

    def children(self, window):
        self.send(15, 0, struct.pack('<I', window))
        r = self.reply()
        return list(struct.unpack_from('<%dI' % struct.unpack_from('<H', r, 16)[0], r, 32)) if r else []

    def name(self, window):
        self.send(20, 0, struct.pack('<IIIII', window, 39, 0, 0, 256))
        r = self.reply()
        return r[32:32 + struct.unpack_from('<I', r, 16)[0]].decode() if r else ''

    def size(self, window):
        self.send(14, 0, struct.pack('<I', window))
        r = self.reply()
        return struct.unpack_from('<HH', r, 16) if r else None

    def shown(self, window):
        self.send(3, 0, struct.pack('<I', window))
        r = self.reply()
        return bool(r) and r[26] == 2

    def resize(self, window, width, height):
        self.send(12, 0, struct.pack('<IHxxII', window, 4 | 8, width, height))

    def click(self, window, x, y):
        self.send(25, 0, struct.pack('<II', window, 4) + struct.pack('<BBHIIIIhhhhHBx', 4, 1, 0, 0, self.root, window, 0, x, y, x, y, 0, 1))

    def close(self, window):
        self.send(25, 0, struct.pack('<II', window, 0) + struct.pack('<BBHII5I', 33, 32, 0, window, self.atom('WM_PROTOCOLS'), self.atom('WM_DELETE_WINDOW'), 0, 0, 0, 0))


def rpc(path, method, params=None):
    with sockets.socket(sockets.AF_UNIX, sockets.SOCK_STREAM) as s:
        s.settimeout(30)
        s.connect(path)
        s.sendall((json.dumps({'jsonrpc': '2.0', 'id': 1, 'method': method, 'params': params or {}}) + '\n').encode())
        data = b''
        while True:
            chunk = s.recv(65536)
            assert chunk, 'the engine closed the connection'
            data += chunk
            while b'\n' in data:
                line, data = data.split(b'\n', 1)
                reply = json.loads(line)
                if reply.get('id') == 1:
                    assert 'error' not in reply, (method, reply)
                    return reply['result']


def play(path):
    """A note held until the connection returned is closed: a client that goes lets go of its notes."""
    s = sockets.socket(sockets.AF_UNIX, sockets.SOCK_STREAM)
    s.settimeout(30)
    s.connect(path)
    s.sendall(b'{"jsonrpc":"2.0","id":1,"method":"notes.send","params":{"on":true,"key":60,"velocity":1.0}}\n')
    reply = s.recv(65536)
    assert b'"accepted":true' in reply, reply
    return s


def until(done, what, seconds=20):
    end = time.time() + seconds
    while time.time() < end:
        value = done()
        if value:
            return value
        time.sleep(0.02)
    raise AssertionError('not in %d s: %s' % (seconds, what))


def samples(wav):
    """A 32-bit float WAV file's first channel."""
    data = open(wav, 'rb').read()
    at, channels = 12, 1
    while at + 8 <= len(data):
        kind, size = data[at:at + 4], struct.unpack('<I', data[at + 4:at + 8])[0]
        if kind == b'fmt ':
            channels = struct.unpack_from('<H', data, at + 10)[0]
        if kind == b'data':
            body = data[at + 8:at + 8 + size]
            return struct.unpack('<%df' % (len(body) // 4), body[:len(body) // 4 * 4])[::channels]
        at += 8 + size + (size & 1)
    raise AssertionError('no data chunk in ' + wav)


def take(path, during):
    number = rpc(path, 'record.start')['take']
    during()
    rpc(path, 'record.stop', {'take': number})
    done = lambda: [t for t in rpc(path, 'record.takes')['takes'] if t['take'] == number and t['state'] in ('done', 'failed')]
    found = until(done, 'the take is written')[0]
    assert found['state'] == 'done', found
    return samples(os.path.join(found['folder'], 'Device outputs.wav'))


def edits(display, placement, worker):
    x = X11(display)
    with tempfile.TemporaryDirectory() as home:
        path = os.path.join(home, 'run', 'engine.sock')
        os.mkdir(os.path.dirname(path), 0o700)
        env = {**os.environ, 'HOME': home, 'OSCAIRN_DATA_HOME': os.path.join(home, 'data'), 'OSCAIRN_CONFIG_HOME': os.path.join(home, 'config'),
               'DISPLAY': ':%d' % display, 'KICK_FIXTURE_X11': '1', 'OSCAIRN_WORKER_BUDGET_US': '50000'}
        env.pop('OSCAIRN_PLUGIN_WORKER', None)
        if worker is not None:
            env['OSCAIRN_PLUGIN_WORKER'] = worker
        log = open(os.path.join(home, 'engine.log'), 'w+')
        # Blocks of 43 ms: a busy machine without real-time threads misses short ones by itself.
        process = subprocess.Popen([engine, '--socket', path, '--audio', 'null', '--buffer-frames', '2048', '--startup-performance'], env=env, stdout=log, stderr=subprocess.STDOUT)
        try:
            until(lambda: os.path.exists(path) or process.poll() is not None, 'the engine listens')
            for n in rpc(path, 'graph.get')['nodes']:  # the startup instrument's
                rpc(path, 'graph.remove', {'node': n['id']})
            source = rpc(path, 'graph.add', {'name': 'source', 'path': fixture, 'pluginId': 'org.kick.test.synth'})['node']
            node = rpc(path, 'graph.add', {'name': 'effect', 'path': fixture, 'pluginId': 'org.kick.test.effect'})['node']
            rpc(path, 'graph.connect', {'kind': 'notes', 'from': INPUT, 'to': source})
            rpc(path, 'graph.connect', {'kind': 'audio', 'from': source, 'to': node})
            rpc(path, 'graph.connect', {'kind': 'audio', 'from': node, 'to': OUTPUT})
            rpc(path, 'graph.commit')
            placed = any(w['node'] == node for w in rpc(path, 'engine.timing')['workers'])
            assert placed == (worker is None), '%s: the plugin is %s a worker' % (placement, 'in' if placed else 'not in')
            gain = lambda: rpc(path, 'params.get', {'values': [{'node': node, 'param': 7}]})['values'][0]['value']
            window = lambda title: next((w for w in x.children(x.root) if x.name(w) == title and x.shown(w)), None)
            editor = lambda w: next(iter(x.children(w)), None)
            assert rpc(path, 'window.info', {'node': node})['available'], placement
            held = play(path)
            time.sleep(0.3)

            def person():
                time.sleep(0.2)  # the take has begun
                rpc(path, 'window.show', {'node': node, 'show': True, 'title': 'Effect · Lead'})
                w = until(lambda: window('Effect · Lead'), 'a window titled as asked')
                e = until(lambda: editor(w), 'the editor in it')
                until(lambda: x.name(e) == 'embedded', "XEMBED's welcome reaches it")
                assert x.size(w) == x.size(e) == (320, 200), (x.size(w), x.size(e))
                x.click(e, 240, 10)
                until(lambda: gain() == 0.75, 'the click is heard of: %s' % gain())
                time.sleep(0.3)
                # Resized by the person: the plugin takes widths in tens, and the window follows it.
                x.resize(w, 405, 300)
                until(lambda: x.size(w) == x.size(e) == (400, 300), 'the plugin fits the new size, and the window it')
                rpc(path, 'window.show', {'node': node, 'show': True, 'title': 'Effect · Bass'})
                assert until(lambda: window('Effect · Bass'), 'titled anew') == w, 'and not a second window'
                x.close(w)
                until(lambda: x.size(w) is None, 'closed by the person, the window goes')
                assert gain() == 0.75, 'and the edit stays'
                rpc(path, 'window.show', {'node': node, 'show': True, 'title': 'Effect'})
                w = until(lambda: window('Effect'), 'it opens again')
                rpc(path, 'window.show', {'node': node, 'show': False})
                until(lambda: x.size(w) is None, 'and closes when asked')
                time.sleep(0.2)

            heard = take(path, person)
            start = next(i for i, v in enumerate(heard) if v)
            gaps = [i for i, v in enumerate(heard[start:], start) if v == 0]
            assert not gaps, '%s: %d silent samples of %d, the first at %d' % (placement, len(gaps), len(heard), gaps[0])
            assert abs(heard[start] - 0.25) < 1e-3 and abs(heard[-1] - 0.375) < 1e-3, '%s: the edit is heard: %g to %g' % (placement, heard[start], heard[-1])

            if worker is None:
                rpc(path, 'window.show', {'node': node, 'show': True, 'title': 'Effect'})
                until(lambda: window('Effect'), 'it opens for the restart')
                workers = lambda: set(subprocess.run(['pgrep', '-P', str(process.pid), '-f', 'oscairn-plugin-worker'], capture_output=True, text=True).stdout.split())
                old = workers()
                for pid in old:
                    os.kill(int(pid), signal.SIGKILL)
                until(lambda: len(workers() - old) == len(old), 'new workers')
                w = until(lambda: window('Effect'), 'the window comes back with the restarted worker')
                e = until(lambda: editor(w), 'its editor too')
                until(lambda: x.name(e) == 'embedded', 'embedded')
                time.sleep(0.3)  # the values restored are played first
                x.click(e, 80, 10)
                until(lambda: gain() == 0.25, 'and edits')
            held.close()
            assert process.poll() is None, 'the engine still runs'
        finally:
            process.terminate()
            process.wait(30)
            log.seek(0)
            output = log.read()
            if sys.exc_info()[0]:
                print(output)


read, write = os.pipe()
server = subprocess.Popen(['Xvfb', '-displayfd', str(write), '-screen', '0', '1024x768x24', '-nolisten', 'tcp', '-noreset'], pass_fds=[write], stderr=subprocess.DEVNULL)
os.close(write)
try:
    number = os.read(read, 16)
    assert number, 'Xvfb did not start'
    edits(int(number), 'in a worker', None)
    edits(int(number), 'in the engine', '')
finally:
    server.terminate()
    server.wait(30)
print("ok: a plugin's own window opens, edits, resizes and closes while it plays, in a worker and in the engine")
