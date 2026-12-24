#!/usr/bin/env python3
"""A factory reset asked for (system.reset, RFC 0038) is done by the engine at its next start, not before:
oscairn-engine on the null device in fresh folders laid out as the FANTOM's bundle, Oscairn's data and
configuration folders under a home, beside other files of that home, SSH keys and the vendor's start script.
"settings" keeps the Performance saved and forgets the choices; "everything" leaves nothing of either folder's;
one taken back does nothing; no other file on the "device" changes.

    factory_reset.py ENGINE
"""
import json
import os
import socket as sockets
import subprocess
import sys
import tempfile
import time

engine = sys.argv[1]


def call(path, method, params=None):
    end = time.time() + 60
    while True:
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
        if reply.get('error', {}).get('code') == -32009 and time.time() < end:  # busy as it opens the last Performance
            time.sleep(0.05)
            continue
        assert 'error' not in reply, reply
        return reply['result']


def put(file, text='x'):
    os.makedirs(os.path.dirname(file), exist_ok=True)
    with open(file, 'w') as f:
        f.write(text)


def files(root, *but):
    found = {}
    for folder, _, names in os.walk(root):
        if any(folder == b or folder.startswith(b + os.sep) for b in but):
            continue
        for name in names:
            with open(os.path.join(folder, name), 'rb') as f:
                found[os.path.join(folder, name)] = f.read()
    return found


with tempfile.TemporaryDirectory() as base, tempfile.TemporaryDirectory() as run:
    base = os.path.realpath(base)
    home = os.path.join(base, 'home/root/oscairn-1/root')
    data, config = os.path.join(home, '.local/share/oscairn'), os.path.join(home, '.config/Oscairn')
    for f in ('home/root/go.sh', 'home/root/.ssh/authorized_keys', 'home/root/oscairn-boot/boot.log', 'etc/ssh/sshd_config'):
        put(os.path.join(base, f))
    for f in ('.ssh/id', '.config/other/settings.json', '.local/share/other/data'):
        put(os.path.join(home, f))
    path = os.path.join(run, 'engine.sock')
    os.chmod(run, 0o700)
    env = {**os.environ, 'HOME': home, 'OSCAIRN_DATA_HOME': data, 'OSCAIRN_CONFIG_HOME': config}
    log = open(os.path.join(run, 'engine.log'), 'w+')

    class Engine:
        def __enter__(self):
            if os.path.exists(path):
                os.remove(path)
            self.process = subprocess.Popen([engine, '--socket', path, '--audio', 'null', '--buffer-frames', '128'], env=env, stdout=log, stderr=subprocess.STDOUT)
            for _ in range(300):
                if os.path.exists(path) or self.process.poll() is not None:
                    break
                time.sleep(0.1)
            assert os.path.exists(path), 'the engine did not listen'

        def __exit__(self, *_):
            self.process.terminate()
            self.process.wait(30)

    def settings():
        put(os.path.join(config, 'appearance.txt'), 'evening-glass')
        put(os.path.join(data, 'audio.json'), '{}')
        put(os.path.join(data, 'capture-buffer'), '10\n')
        return [os.path.join(config, 'appearance.txt'), os.path.join(data, 'audio.json'), os.path.join(data, 'capture-buffer')]

    try:
        theirs = files(base, data, config)
        saved = os.path.join(data, 'Performances', 'Gig')
        chosen = settings()
        with Engine():
            assert call(path, 'capture.buffer')['seconds'] == 10
            call(path, 'performance.setInfo', {'name': 'Gig', 'description': '', 'tags': []})
            call(path, 'performance.save', {'directory': saved})
            assert call(path, 'system.reset', {'set': 'everything'}) == {'pending': 'everything'}
            time.sleep(0.5)
            assert os.path.isdir(saved) and all(map(os.path.isfile, chosen)), 'nothing goes under a running engine'
            assert call(path, 'system.reset', {'set': 'none'}) == {'pending': 'none'}

        performance = files(saved)
        assert performance
        with Engine():
            assert files(saved) == performance and all(map(os.path.isfile, chosen)), 'taken back: nothing is reset'
            assert call(path, 'capture.buffer')['seconds'] == 10 and call(path, 'performance.info')['name'] == 'Gig'
            assert call(path, 'system.reset', {'set': 'settings'}) == {'pending': 'settings'}

        with Engine():
            assert not any(map(os.path.exists, chosen)), 'the settings are gone'
            assert files(saved) == performance, 'the Performance is kept as it was'
            assert call(path, 'capture.buffer')['seconds'] != 10 and call(path, 'performance.info')['name'] == '', 'the engine started without them'
            assert call(path, 'system.reset') == {'pending': 'none'}, 'done once'
            chosen = settings()
            assert call(path, 'system.reset', {'set': 'everything'}) == {'pending': 'everything'}

        with Engine():
            assert not os.path.exists(os.path.join(data, 'Performances', 'Gig')) and not any(map(os.path.exists, chosen)), 'everything is gone'
            assert call(path, 'system.reset') == {'pending': 'none'}
            call(path, 'performance.save', {'directory': saved})

        with Engine():
            assert os.path.isdir(saved), 'what is made after it stays'
        assert files(base, data, config) == theirs, 'no file outside Oscairn\'s two folders changed'
    finally:
        log.seek(0)
        output = log.read()
        if sys.exc_info()[0]:
            print(output)
    assert output.count('factory reset done (settings)') == 1 and output.count('factory reset done (everything)') == 1, output
print('ok: a factory reset is done at the next start, in Oscairn\'s own folders alone')
