#!/usr/bin/env python3
"""The engine on the Rust Session opens a Performance shaped like a library's (#23): a Sampler part (the tests' sampler,
org.oscairn.sampler) whose sound names a file of a registered asset library, the part from a library Sound. The saved
document lists the asset; it loads, the part keeps its Sound, and a note is heard in a take. With the file gone the load
is refused, saying which asset is missing, and the Performance that was open stays.

    rust_sounds.py ENGINE TEST_SAMPLER
"""
import json
import math
import os
import socket as sockets
import struct
import subprocess
import sys
import tempfile
import time
import wave

engine, sampler = sys.argv[1], sys.argv[2]


def call(path, method, params=None):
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
                    return reply


def rpc(path, method, params=None):
    reply = call(path, method, params)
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


def take(path):
    """A take of a held note, and its loudest sample."""
    number = rpc(path, 'record.start')['take']
    with play(path):
        time.sleep(0.5)
    rpc(path, 'record.stop', {'take': number})
    end = time.time() + 30
    while True:
        found = [t for t in rpc(path, 'record.takes')['takes'] if t['take'] == number]
        if found and found[0]['state'] in ('done', 'failed') or time.time() > end:
            break
        time.sleep(0.05)
    assert found and found[0]['state'] == 'done', found
    wavs = [f for f in os.listdir(found[0]['folder']) if f.endswith('.wav')]
    assert wavs, 'the take has a file'
    return peak(os.path.join(found[0]['folder'], wavs[0]))


with tempfile.TemporaryDirectory() as home:
    data = os.path.join(home, 'data')
    library = os.path.join(home, 'Tones')
    os.makedirs(os.path.join(data, 'assets'))
    os.makedirs(library)
    tone = os.path.join(library, 'tone.wav')
    with wave.open(tone, 'wb') as w: # a second of a 440 Hz sine, 16-bit mono
        w.setnchannels(1)
        w.setsampwidth(2)
        w.setframerate(48000)
        w.writeframes(b''.join(struct.pack('<h', int(16000 * math.sin(2 * math.pi * 440 * i / 48000))) for i in range(48000)))
    with open(os.path.join(data, 'assets', 'libraries.tsv'), 'w') as f:
        f.write('sampler-test\t\t%s\tTones\n' % library)
    path = os.path.join(home, 'run', 'engine.sock')
    os.mkdir(os.path.dirname(path), 0o700)
    env = {**os.environ, 'HOME': home, 'OSCAIRN_DATA_HOME': data, 'OSCAIRN_CONFIG_HOME': os.path.join(home, 'config')}
    log = open(os.path.join(home, 'engine.log'), 'w+')
    process = subprocess.Popen([engine, '--socket', path, '--audio', 'null', '--buffer-frames', '128', '--startup-performance'], env=env, stdout=log, stderr=subprocess.STDOUT)
    try:
        for _ in range(300):
            if os.path.exists(path) or process.poll() is not None:
                break
            time.sleep(0.1)
        assert os.path.exists(path), 'the engine did not listen'
        node = rpc(path, 'graph.add', {'name': 'Sampler', 'path': sampler})['node']
        context = rpc(path, 'sounds.prepare', {'node': node, 'name': 'Tone', 'sfz': '<region> sample=tone.wav', 'library': 'sampler-test', 'directory': ''})['context']
        rpc(path, 'sounds.select', {'node': node, 'context': context})
        part = rpc(path, 'parts.add', {'name': 'Tines'})['part']
        rpc(path, 'parts.insert', {'part': part, 'index': 0, 'node': node})
        rpc(path, 'graph.commit')
        saved = os.path.join(home, 'Tines')
        rpc(path, 'performance.save', {'directory': saved})
        document = os.path.join(saved, 'performance.json')
        doc = json.load(open(document))
        sampled = [n for n in doc['nodes'] if n['name'] == 'Sampler']
        assert sampled and any(a['library'] == 'sampler-test' and a['path'] == 'tone.wav' for a in sampled[0]['assets']), sampled
        # The part came from a library Sound, as each part of the owner's Performances does.
        source = {'sound': 'a1b2c3d4e5f60718', 'revision': '0f1e2d3c4b5a6978', 'name': 'Tines', 'modified': False}
        for p in doc['parts']:
            p['from'] = source
        json.dump(doc, open(document, 'w'))
        rpc(path, 'performance.load', {'directory': saved})
        parts = rpc(path, 'graph.get')['parts']
        assert [p['from'] for p in parts if p['name'] == 'Tines'] == [source], parts
        loudest = take(path)
        assert loudest > 0.1, 'the Sampler part is heard: peak %g' % loudest
        # The sample gone: the load is refused before any plugin loads, and what was open stays.
        os.rename(tone, tone + '.away')
        reply = call(path, 'performance.load', {'directory': saved})
        assert reply.get('error', {}).get('code') == -32005 and 'missing sound assets: Sampler: 1 of 1 files' in reply['error']['message'], reply
        assert take(path) > 0.1, 'the open Performance still plays'
        assert process.poll() is None, 'the engine still runs'
    finally:
        process.terminate()
        process.wait(30)
        log.seek(0)
        output = log.read()
        if sys.exc_info()[0]:
            print(output)

print('ok: the engine on the Rust Session opens a Performance whose Sampler part came from a Sound, and plays it')
