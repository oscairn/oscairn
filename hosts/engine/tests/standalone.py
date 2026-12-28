#!/usr/bin/env python3
"""The Oscairn-shell standalone (RFC 0048 step 11, #402): oscairn-engine --standalone PLUGIN on the null device in fresh
data and home folders opens one part playing that plugin, not the Performance last open; a note on it sounds; Save Sound,
an edit and Open Sound bring the saved value back; a file that is no plugin stops the engine, saying why.

    standalone.py ENGINE PLUGIN (Basic Synth, whose folder stands for the plugins beside the engine)
"""
import json
import os
import socket as sockets
import subprocess
import sys
import tempfile
import time

engine, plugin = sys.argv[1], sys.argv[2]


class Connection:
    """One connection for the whole test: a note sent on a connection ends with it."""

    def __init__(self, path):
        self.s = sockets.socket(sockets.AF_UNIX, sockets.SOCK_STREAM)
        self.s.settimeout(30)
        self.s.connect(path)
        self.data, self.id = b'', 0

    def call(self, method, params=None):
        self.id += 1
        self.s.sendall((json.dumps({'jsonrpc': '2.0', 'id': self.id, 'method': method, 'params': params or {}}) + '\n').encode())
        while True:
            while b'\n' not in self.data:
                chunk = self.s.recv(65536)
                assert chunk, 'the engine closed the connection'
                self.data += chunk
            line, self.data = self.data.split(b'\n', 1)
            reply = json.loads(line)
            if reply.get('id') == self.id:
                return reply

    def rpc(self, method, params=None):
        reply = self.call(method, params)
        assert 'error' not in reply, (method, reply)
        return reply['result']


with tempfile.TemporaryDirectory() as home:
    path = os.path.join(home, 'run', 'engine.sock')
    os.mkdir(os.path.dirname(path), 0o700)
    env = {**os.environ, 'HOME': home, 'OSCAIRN_DATA_HOME': os.path.join(home, 'data'), 'OSCAIRN_CONFIG_HOME': os.path.join(home, 'config')}
    log = open(os.path.join(home, 'engine.log'), 'w+')

    def run(*extra):
        if os.path.exists(path):
            os.remove(path)
        process = subprocess.Popen([engine, '--socket', path, '--audio', 'null', '--buffer-frames', '128', '--plugins', os.path.dirname(plugin), *extra], env=env, stdout=log, stderr=subprocess.STDOUT)
        for _ in range(300):
            if os.path.exists(path) or process.poll() is not None:
                break
            time.sleep(0.1)
        return process

    def said():
        log.seek(0)
        return log.read()

    try:
        process = run('--standalone', plugin)
        try:
            assert os.path.exists(path), 'the engine did not listen: ' + said()
            c = Connection(path)
            end = time.time() + 30
            while time.time() < end and not c.rpc('graph.get')['parts']:
                time.sleep(0.05)
            graph = c.rpc('graph.get')
            [part] = graph['parts']
            [node] = part['chain']
            [plugged] = [n for n in graph['nodes'] if n['id'] == node]
            assert part['name'] and part['name'] == plugged['plugin']['name'], (part, plugged)
            info = c.rpc('performance.info')
            assert (info['id'], info['name'], info['unsaved']) == ('', part['name'], False), info

            c.rpc('notes.send', {'on': True, 'key': 60, 'velocity': 0.9})
            loudest, end = 0, time.time() + 10
            while time.time() < end and loudest <= 0.001:
                loudest = max([loudest] + [m['peak'] for m in c.rpc('parts.meters')['meters']])
                time.sleep(0.02)
            c.rpc('notes.send', {'on': False, 'key': 60})
            assert loudest > 0.001, f'the note sounds: {loudest}'

            # Save Sound, an edit, Open Sound.
            params = c.rpc('params.list', {'node': node})['parameters']
            param = next(p for p in params if p['maximum'] > p['defaultValue'])
            saved = c.rpc('parts.saveSound', {'part': part['id'], 'name': 'Bright', 'new': True})['id']
            c.rpc('params.set', {'values': [{'node': node, 'param': param['id'], 'value': param['maximum']}]})
            c.rpc('parts.loadSound', {'part': part['id'], 'id': saved})
            [part] = c.rpc('graph.get')['parts']
            [node] = part['chain']
            [value] = c.rpc('params.get', {'values': [{'node': node, 'param': param['id']}]})['values']
            assert value['value'] == param['defaultValue'], (value, param)
            assert (part['name'], part['from']['sound']) == ('Bright', saved), part
            c.s.close()
        finally:
            process.terminate()
            assert process.wait(30) == 0, said()

        not_a_plugin = os.path.join(home, 'nothing.clap')
        open(not_a_plugin, 'w').write('not a plugin')
        process = run('--standalone', not_a_plugin)
        assert process.wait(60) != 0, 'a file that is no plugin stops the engine'
        assert "the standalone's plugin" in said(), said()
    except BaseException:
        sys.stderr.write(said())
        raise
print('standalone: one part playing its plugin, Save and Open Sound, a bad plugin refused')
