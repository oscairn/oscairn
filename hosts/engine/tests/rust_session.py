#!/usr/bin/env python3
"""The engine runs the Session: oscairn-engine on the null device in
fresh data and home folders saves its startup Performance, loads it, and plays a note into a take; the take's Device outputs.wav holds
the note and Notes.mid its events, and engine.timing the synth's worker's load guard.

    rust_session.py ENGINE
"""
import json
import os
import socket as sockets
import struct
import subprocess
import sys
import tempfile
import time

engine = sys.argv[1]


def rpc(path, method, params=None):
    with sockets.socket(sockets.AF_UNIX, sockets.SOCK_STREAM) as s:
        s.settimeout(30)
        s.connect(path)
        s.sendall((json.dumps({'jsonrpc': '2.0', 'id': 1, 'method': method, 'params': params or {}}) + '\n').encode())
        data = b''
        while b'\n' not in data:
            chunk = s.recv(65536)
            assert chunk, 'the engine closed the connection'
            data += chunk
    reply = json.loads(data.split(b'\n', 1)[0])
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


def peak(wav):
    """The largest magnitude in a 32-bit float WAV file's data chunk."""
    data = open(wav, 'rb').read()
    at = 12
    while at + 8 <= len(data):
        kind, size = data[at:at + 4], struct.unpack('<I', data[at + 4:at + 8])[0]
        if kind == b'data':
            body = data[at + 8:at + 8 + size]
            return max((abs(x) for x in struct.unpack('<%df' % (len(body) // 4), body[:len(body) // 4 * 4])), default=0.0)
        at += 8 + size + (size & 1)
    raise AssertionError('no data chunk in ' + wav)


with tempfile.TemporaryDirectory() as home:
    path = os.path.join(home, 'run', 'engine.sock')
    os.mkdir(os.path.dirname(path), 0o700)
    env = {**os.environ, 'HOME': home, 'OSCAIRN_DATA_HOME': os.path.join(home, 'data'), 'OSCAIRN_CONFIG_HOME': os.path.join(home, 'config')}
    log = open(os.path.join(home, 'engine.log'), 'w+')
    process = subprocess.Popen([engine, '--socket', path, '--audio', 'null', '--buffer-frames', '128', '--startup-performance'], env=env, stdout=log, stderr=subprocess.STDOUT)
    try:
        for _ in range(300):
            if os.path.exists(path) or process.poll() is not None:
                break
            time.sleep(0.1)
        assert os.path.exists(path), 'the engine did not listen'
        saved = os.path.join(home, 'Saved')
        rpc(path, 'performance.setInfo', {'name': 'Rust', 'description': '', 'tags': []})
        rpc(path, 'performance.save', {'directory': saved})
        rpc(path, 'performance.load', {'directory': saved})
        assert rpc(path, 'performance.info')['name'] == 'Rust', 'the saved Performance is open'
        graph = rpc(path, 'graph.get')
        names = {n['name'] for n in graph['nodes']}
        assert {'synth'} <= names, names
        assert graph['audioOutputs'][0]['name'] == 'Device outputs', graph['audioOutputs']

        take = rpc(path, 'record.start')['take']
        held = play(path)
        time.sleep(0.5)
        # The load guard on the synth's worker's lane, as engine.timing reads the graph's note costs (worker_timing.cpp's check).
        guard = [w['guard'] for w in rpc(path, 'engine.timing')['workers'] if w['name'] == 'synth']
        assert guard and guard[0]['limit'] > 0 and guard[0]['took'] > 0, guard
        held.close()
        time.sleep(0.2)
        rpc(path, 'record.stop', {'take': take})
        end = time.time() + 30
        while True:
            found = [t for t in rpc(path, 'record.takes')['takes'] if t['take'] == take]
            if found and found[0]['state'] in ('done', 'failed') or time.time() > end:
                break
            time.sleep(0.05)
        assert found and found[0]['state'] == 'done', found
        folder = found[0]['folder']
        loudest = peak(os.path.join(folder, 'Device outputs.wav'))
        assert loudest > 0.01, 'the note is heard: peak %g' % loudest
        assert os.path.getsize(os.path.join(folder, 'Notes.mid')) > 0, 'and its events recorded'
        assert process.poll() is None, 'the engine still runs'
    finally:
        process.terminate()
        process.wait(30)
        log.seek(0)
        output = log.read()
        if sys.exc_info()[0]:
            print(output)
# Its output a log reader's pipe (RFC 0038) and the reader gone before the first line: the engine starts, plays and stops all the same.
with tempfile.TemporaryDirectory() as home:
    path = os.path.join(home, 'engine.sock')
    env = {**os.environ, 'HOME': home, 'OSCAIRN_DATA_HOME': os.path.join(home, 'data'), 'OSCAIRN_CONFIG_HOME': os.path.join(home, 'config'), 'OSCAIRN_WORKERS': 'none such'}
    reader, writer = os.pipe()
    os.close(reader)
    process = subprocess.Popen([engine, '--socket', path, '--audio', 'null', '--buffer-frames', '128', '--startup-performance'], env=env, stdout=writer, stderr=writer)
    os.close(writer)
    try:
        for _ in range(300):
            if os.path.exists(path) or process.poll() is not None:
                break
            time.sleep(0.1)
        assert process.poll() is None, 'the engine ended with its log reader gone: %s' % process.poll()
        assert 'synth' in {n['name'] for n in rpc(path, 'graph.get')['nodes']}, 'the engine answers with its log reader gone'
    finally:
        process.terminate()
        code = process.wait(30)
    assert code == 0, 'the engine stops cleanly with its log reader gone: %s' % code
print('ok: the engine on the Rust Session saves, loads and plays a Performance over its socket')
