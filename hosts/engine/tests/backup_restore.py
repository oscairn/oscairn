#!/usr/bin/env python3
"""Backup and restore over the engine's socket (RFC 0038): one engine backs its data folder up to a drive, another restores
it onto a fresh one, and its next start has the same library, byte for byte, with the settings and the signing key; a wrong
passphrase, an unreadable backup and a damaged sample pack change nothing else. An encrypted backup shows nothing without its
passphrase and brings the same, and the packages it names that are not there are asked for until they are forgotten.

    backup_restore.py ENGINE
"""
import json
import os
import shutil
import socket as sockets
import subprocess
import sys
import tempfile
import time

engine = sys.argv[1]
PASS = 'correct horse battery'


def files(root):
    out = {}
    for folder, _, names in os.walk(root):
        for name in names:
            path = os.path.join(folder, name)
            with open(path, 'rb') as f:
                out[os.path.relpath(path, root)] = f.read()
    return out


class Engine:
    def __init__(self, home):
        self.path = os.path.join(home, 'run', 'engine.sock')
        self.data = os.path.join(home, 'data')
        os.makedirs(os.path.dirname(self.path), 0o700, exist_ok=True)
        if os.path.exists(self.path):
            os.remove(self.path)
        env = {**os.environ, 'HOME': home, 'OSCAIRN_DATA_HOME': self.data, 'OSCAIRN_CONFIG_HOME': os.path.join(home, 'config')}
        self.log = open(os.path.join(home, 'engine.log'), 'w+')
        self.process = subprocess.Popen([engine, '--socket', self.path, '--audio', 'null', '--startup-performance'], env=env, stdout=self.log, stderr=subprocess.STDOUT)
        end = time.time() + 30
        while not os.path.exists(self.path) and self.process.poll() is None and time.time() < end:
            time.sleep(0.05)
        assert os.path.exists(self.path), self.said()

    def said(self):
        self.log.seek(0)
        return self.log.read()

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.process.terminate()
        self.process.wait(30)

    def call(self, method, params=None):
        with sockets.socket(sockets.AF_UNIX, sockets.SOCK_STREAM) as s:
            s.settimeout(30)
            s.connect(self.path)
            s.sendall((json.dumps({'jsonrpc': '2.0', 'id': 1, 'method': method, 'params': params or {}}) + '\n').encode())
            data = b''
            while b'\n' not in data:
                chunk = s.recv(65536)
                assert chunk, 'the engine closed the connection'
                data += chunk
        return json.loads(data.split(b'\n', 1)[0])

    def rpc(self, method, params=None):
        reply = self.call(method, params)
        assert 'error' not in reply, (method, reply)
        return reply['result']

    def playing(self, on):
        self.rpc('transport.set', {'playing': on})
        end = time.time() + 10
        while self.rpc('transport.get')['playing'] != on:  # the audio thread's word
            assert time.time() < end, 'the transport did not follow'
            time.sleep(0.02)

    def job(self, method, **params):
        job = self.rpc(method, {'profile': 'desktop', **params})['job']
        end = time.time() + 60
        while time.time() < end:
            state = self.rpc('system.backupJob', {'job': job})
            if state['state'] != 'running':
                return state
            time.sleep(0.05)
        raise AssertionError('the job did not end')


with tempfile.TemporaryDirectory() as root:
    root = os.path.realpath(root)
    drive = os.path.join(root, 'drive')
    one, other = os.path.join(root, 'one'), os.path.join(root, 'other')
    os.mkdir(drive)
    with Engine(one) as e:
        e.rpc('performance.setInfo', {'name': 'Mine', 'description': 'kept', 'tags': ['Live']})
        e.rpc('performance.save', {'directory': os.path.join(e.data, 'Performances', 'Mine.oscairn')})
        key = e.rpc('keys.make', {'name': 'mine'})['id']
        e.rpc('settings.keepTempo', {'keep': True})
        os.makedirs(os.path.join(e.data, 'AppData', 'com.example.gig'))
        with open(os.path.join(e.data, 'AppData', 'com.example.gig', 'state.json'), 'w') as f:
            f.write('{"song":3}')
        os.makedirs(os.path.join(e.data, 'assets', 'samples'), exist_ok=True)
        with open(os.path.join(e.data, 'assets', 'samples', 'pack-000001.osp'), 'w') as f:
            f.write('not a sample pack')
        e.playing(True)
        refused = e.call('system.backup', {'folder': drive, 'profile': 'desktop'})['error']
        assert (refused['code'], refused['data']) == (-32005, {'reason': 'playing'}), refused
        e.playing(False)
        made = e.job('system.backup', folder=drive, passphrase=PASS)
        assert made['state'] == 'done' and made['result']['keys'] == 1 and made['done'] == made['total'] > 0, made
        folder = made['result']['folder']
        with open(os.path.join(e.data, 'packages.json'), 'w') as f:
            json.dump({'format': 'oscairn.packages', 'version': 2, 'packages': [{'id': 'org.example.piano', 'name': 'Piano', 'version': '1.2', 'repository': 'https://example.org/r'}]}, f)
        sealed = e.job('system.backup', folder=root, passphrase=PASS, encrypt=True)
        assert sealed['state'] == 'done', sealed
        sealed = sealed['result']['folder']
        shown = b''.join(files(sealed).values())
        assert b'Mine' not in shown and b'Piano' not in shown and b'keep-tempo' not in shown, 'an encrypted backup shows nothing'
        saved = files(os.path.join(e.data, 'Performances'))
    assert saved and folder == os.path.join(drive, 'Oscairn Backup')

    with Engine(other) as e:
        read = e.job('system.restoreRead', folder=folder)
        assert read['result']['performances'] == 1 and read['result']['secrets'] is True, read
        assert e.job('system.restoreRead', folder=root)['state'] == 'failed', 'a folder that is no backup'
        before = files(e.data)
        wrong = e.job('system.restore', folder=folder, settings=True, passphrase='not the passphrase')
        assert (wrong['state'], wrong['reason']) == ('failed', 'passphrase'), wrong
        assert files(e.data) == before, 'a wrong passphrase writes nothing'
        done = e.job('system.restore', folder=folder, settings=True, passphrase=PASS)
        assert done['state'] == 'done' and done['result']['restart'] is True, done
        assert not os.path.exists(os.path.join(e.data, 'Performances', 'Mine.oscairn')), 'nothing changes under the running engine'

    with Engine(other) as e:
        assert files(os.path.join(e.data, 'Performances')) == saved, 'the library is the same, byte for byte'
        assert [i['name'] for i in e.rpc('library.query')['items']] == ['Mine']
        assert [k['id'] for k in e.rpc('keys.list')['keys']] == [key], 'the signing key is back'
        with open(os.path.join(e.data, 'AppData', 'com.example.gig', 'state.json')) as f:
            assert f.read() == '{"song":3}'
        assert os.path.exists(os.path.join(e.data, 'keep-tempo'))
        assert not os.path.exists(os.path.join(e.data, 'assets', 'samples', 'pack-000001.osp')), 'a damaged pack stops no other sample'
        assert 'restore: the sample pack pack-000001.osp is refused' in e.said(), e.said()
        assert not os.path.exists(os.path.join(e.data, '.restore'))
    third = os.path.join(root, 'third')
    with Engine(third) as e:
        for passphrase, reason in ({}, 'encrypted'), ({'passphrase': 'not the passphrase'}, 'passphrase'):
            for method, more in ('system.restoreRead', {}), ('system.restore', {'settings': True}):
                refused = e.job(method, folder=sealed, **passphrase, **more)
                assert (refused['state'], refused['reason']) == ('failed', reason), (method, refused)
        assert e.job('system.restoreRead', folder=sealed, passphrase=PASS)['result']['performances'] == 1
        assert e.job('system.restore', folder=sealed, settings=True, passphrase=PASS, keys=False)['state'] == 'done'
        assert e.rpc('system.restorePackages')['packages'] == [], 'nothing before the restore is in place'

    with Engine(third) as e:
        assert files(os.path.join(e.data, 'Performances')) == saved
        assert e.rpc('keys.list')['keys'] == [], 'the signing key was left out'
        piano = {'id': 'org.example.piano', 'name': 'Piano', 'version': '1.2', 'repository': 'https://example.org/r'}
        assert e.rpc('system.restorePackages')['packages'] == [piano]
        assert e.rpc('system.restorePackages', {'forget': True})['packages'] == [] == e.rpc('system.restorePackages')['packages']
print('ok: a backup restored onto a fresh data folder is the same library, settings, app data and key, encrypted or not')
