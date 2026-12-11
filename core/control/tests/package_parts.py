# SPDX-License-Identifier: AGPL-3.0-or-later
"""Installing packages with parts (RFC 0050, package format 4), through RPC.

usage: package_parts.py RPC-SERVER PLUGIN OSCAIRN-SIGN-4 BUILD-INDEX.py FIXTURE.clap

Packs packages with the Rust oscairn-sign: an organ with this platform's and another platform's
builds, an asset library, a required init library, an optional example library and a licenses
part. From a file: its parts are listed; it installs whole, or without the examples; the examples
are removed alone; it uninstalls whole. Each install rule refuses what breaks it, nothing
installed: another publisher's asset library ID, the same asset version with other files, a part
kind this device does not know, a tampered blob, a required library needing an optional item.
A shared asset library is never downgraded and stays while another package carries it, and a
failure partway undoes the parts already installed, and an update that fails at any step (each
failure injected in turn) leaves the old version whole: its builds, asset library, libraries and
record as they were, its plugin still loading and playing. From a repository (index version 2): it
installs with the optional parts chosen, and an optional part is added later.
"""
import hashlib
import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
import zipfile
import platform as host
from pathlib import Path

server, plugin, tool, builder, fixture = (Path(a).resolve() for a in sys.argv[1:6])
machine = {'arm64': 'arm64', 'aarch64': 'arm64', 'x86_64': 'x86_64', 'AMD64': 'x86_64'}[host.machine()]
here = ('macos' if sys.platform == 'darwin' else 'windows' if sys.platform == 'win32' else 'linux') + '-' + machine
other = 'linux-arm64' if here != 'linux-arm64' else 'linux-x86_64'
failures = 0


def check(ok, what):
    global failures
    print(('ok   ' if ok else 'FAIL ') + what)
    failures += not ok


def run(*command, ok=True):
    out = subprocess.run([str(c) for c in command], capture_output=True, text=True, timeout=300)
    assert not ok or out.returncode == 0, (command, out.stdout, out.stderr)
    return out


def put(path, data):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(data if isinstance(data, bytes) else data.encode())


with tempfile.TemporaryDirectory(prefix='oscairn-parts-') as temporary:
    temp = Path(temporary)
    keys = {}
    for name in ('publisher', 'other', 'root', 'index'):
        key = temp / f'{name}.key'
        key.write_bytes(b'oscairn-key-1\n' + os.urandom(32).hex().encode() + b'\n')
        key.chmod(0o600)
        put(temp / 'probe', 'probe')
        run(tool, 'file', key, temp / 'probe', temp / 'probe.sig')
        _, key_id, public = run(tool, 'verify-file', temp / 'probe', temp / 'probe.sig').stdout.split()
        keys[name] = (key_id, public)

    def item(folder, kind, item_id, name, extra=None):
        version = {'sound': 8, 'performance': 13}[kind]  # the built-in types' document versions
        put(folder / f'{kind.capitalize()}s' / name / f'{kind}.json', json.dumps({'format': f'oscairn.{kind}', 'version': version, 'info': {'id': item_id, 'name': name, 'description': '', 'tags': [], 'color': '', 'revision': item_id, 'parent': '', 'hash': '', 'origin': None}, **(extra or {})}, separators=(',', ':')))

    def package(out, package_id='com.example.organ', release='2.1.0', plugin_id='com.example.organ', voicings='{"drawbars":"888000000"}', voicings_version='1.0.0',
                assets_id='com.example.organ.voicings', key='publisher', init=None, sign=True, real=False, plugin_version='2.1.0'):
        src = temp / 'src' / out.stem
        for platform in (here, other):
            build = src / platform / 'Organ.clap'
            if real and platform == here:  # a plugin that loads: the test fixture
                build.parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(fixture, build)
            else:
                put(build, f'not really a plugin for {platform}')
            run(tool, 'build', temp / f'{key}.key', 'clap', plugin_id, plugin_version, platform, build)
        put(src / 'COPYING', 'GNU GENERAL PUBLIC LICENSE\n')
        put(src / 'voicings' / 'Voicings' / 'b3.json', voicings)
        (init or (lambda f: item(f, 'sound', 'init', 'Init')))(src / 'init')
        item(src / 'examples', 'sound', 'demo-sound', 'Demo')
        out.unlink(missing_ok=True)
        return run(tool, 'package', *(['--key', temp / f'{key}.key'] if sign else []), '--id', package_id, '--name', 'Example Organ', '--release', release,
                   '--license', 'GPL-3.0-or-later', '--license-file', src / 'COPYING', '--source', 'https://example.com/organ.git', 'v2.1.0',
                   '--plugin', f'{plugin_id}@{plugin_version}', 'Example Organ', *(['--allow-outside-libraries'] if real else []), '--build', f'{here}={src / here / "Organ.clap"}', '--build', f'{other}={src / other / "Organ.clap"}',
                   '--assets', assets_id, voicings_version, 'Organ voicings', src / 'voicings',
                   '--library', f'{package_id}.init', release, 'Init', src / 'init',
                   '--library', f'{package_id}.examples', release, 'Examples', src / 'examples', '--optional', out)

    organ = temp / 'organ.olib'
    package(organ)

    p = None
    home = None

    def start(fault=None, same_home=False):
        global p, home
        if p:
            p.stdin.close()
            p.wait(timeout=30)
        if not same_home:
            home = Path(tempfile.mkdtemp(prefix='home-', dir=temp))
        env = {**os.environ, 'OSCAIRN_DATA_HOME': str(home)}
        env.pop('OSCAIRN_INSTALL_FAULT', None)
        if fault:
            env['OSCAIRN_INSTALL_FAULT'] = fault
        p = subprocess.Popen([server, plugin, '--stdio'], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, encoding='utf-8', env=env)
        rpc('trust.set', {'key': keys['publisher'][1], 'name': 'Example', 'scope': ['plugins']})
        rpc('trust.set', {'key': keys['other'][1], 'name': 'Other', 'scope': ['plugins']})

    def rpc(method, params=None, expect_error=False):
        p.stdin.write(json.dumps({'jsonrpc': '2.0', 'id': 1, 'method': method, 'params': params or {}}) + '\n')
        p.stdin.flush()
        response = json.loads(p.stdout.readline())
        assert ('error' in response) == expect_error, (method, response)
        return response.get('error') if expect_error else response.get('result')

    def installed():
        return {r['id']: r for r in rpc('packages.installed')['packages']}

    def libraries():
        return sorted(l['id'] for l in rpc('library.libraries')['libraries'])

    def asset_libraries():  # each installed from a package, at its version (AssetLibraries/<id>/<version>)
        root = home / 'AssetLibraries'
        return {d.name: v.name for d in (root.iterdir() if root.is_dir() else []) if not d.name.startswith('.') for v in d.iterdir() if v.is_dir() and not v.name.startswith('.')}

    def stored(plugin_id='com.example.organ'):
        return (home / 'Plugins' / 'clap' / f'{plugin_id}@2.1.0' / here / 'Organ.clap').is_file()

    def nothing_from(what):
        return 'com.example.organ' not in installed() and libraries() == [] and asset_libraries() == {} and not stored(), what

    try:
        start()
        contents = rpc('library.contents', {'file': str(organ)})
        roles = [(q['kind'], q['role'], q['id'] or q['platform']) for q in contents['parts']]
        check(contents['format'] == 4 and contents['release'] == '2.1.0' and contents['kind'] == 'package' and
              sorted(roles) == sorted([('build', 'required', here), ('build', 'required', other), ('assets', 'required', 'com.example.organ.voicings'),
                                       ('library', 'required', 'com.example.organ.init'), ('library', 'optional', 'com.example.organ.examples'), ('licenses', 'required', '')]),
              'library.contents lists a package\'s parts with their roles: ' + json.dumps(roles))

        # From a file, every part: this platform's build, the asset library, both libraries, the licenses beside the build.
        result = rpc('library.install', {'file': str(organ), 'asLibrary': True})
        record = installed().get('com.example.organ', {})
        check(record.get('kind') == 'package' and record.get('version') == '2.1.0' and stored() and
              libraries() == ['com.example.organ.examples', 'com.example.organ.init'] and asset_libraries() == {'com.example.organ.voicings': '1.0.0'},
              'a package installs its required parts and, from a file, its optional ones: ' + json.dumps(result) + json.dumps(record))
        check((home / 'Plugins' / 'clap' / 'com.example.organ@2.1.0' / other / 'Organ.clap').is_file(), 'from a file, every platform\'s build it holds goes into the store, as an archive\'s do')
        check((home / 'Plugins' / 'clap' / 'com.example.organ@2.1.0' / 'Licenses' / 'COPYING').is_file(), 'its licenses part is beside the build')
        check((home / 'Plugins' / 'clap' / 'com.example.organ@2.1.0' / 'assets.tsv').read_text() == 'com.example.organ.voicings\t1.0.0\n', 'the plugin\'s asset libraries are its assets.tsv')
        check(not [k for k in installed() if k != 'com.example.organ'], 'its parts are listed under the package, not as packages of their own: ' + json.dumps(list(installed())))
        check(sorted((q['kind'], q['role']) for q in record.get('parts', [])) == sorted([('build', 'required'), ('assets', 'required'), ('library', 'required'), ('library', 'optional'), ('licenses', 'required')]),
              'packages.installed lists the parts it holds: ' + json.dumps(record.get('parts')))
        again = rpc('library.install', {'file': str(organ), 'asLibrary': True})
        check(again['added'] == 0 and stored(), 'installing it again changes nothing: ' + json.dumps(again))
        kept = list((home / 'Parts').glob('*.json'))
        check(len(kept) >= 5, f'each part\'s listing is kept in Parts/ ({len(kept)})')

        # The optional part removed alone; a required one is not.
        error = rpc('packages.removePart', {'id': 'com.example.organ', 'part': 'com.example.organ.init'}, expect_error=True)
        check('not an optional part' in error['message'], 'a required part cannot be removed alone: ' + error['message'])
        rpc('packages.removePart', {'id': 'com.example.organ', 'part': 'com.example.organ.examples'})
        record = installed()['com.example.organ']
        check(libraries() == ['com.example.organ.init'] and stored() and all(q['id'] != 'com.example.organ.examples' for q in record['parts']),
              'removing the optional part removes only its library')
        rpc('packages.uninstall', {'id': 'com.example.organ', 'withUnused': True})
        check(*nothing_from('uninstalling the package removes its libraries, builds and asset library'))

        # Without the optional part.
        rpc('library.install', {'file': str(organ), 'asLibrary': True, 'optional': []})
        check(libraries() == ['com.example.organ.init'] and stored(), 'an optional part left out is not installed')
        rpc('packages.uninstall', {'id': 'com.example.organ', 'withUnused': True})

        # Refusals, each with nothing installed.
        def refused(olib, needle, what):
            error = rpc('library.install', {'file': str(olib), 'asLibrary': True}, expect_error=True)
            check(needle in error['message'] and nothing_from(what)[0], what + ': ' + error['message'])

        theirs = temp / 'theirs.olib'
        package(theirs, package_id='org.other.organ', plugin_id='org.other.organ', key='other')
        rpc('library.install', {'file': str(organ), 'asLibrary': True})
        error = rpc('library.install', {'file': str(theirs), 'asLibrary': True}, expect_error=True)
        check(keys['publisher'][0] in error['message'] and keys['other'][0] in error['message'] and not stored('org.other.organ') and 'org.other.organ' not in installed(),
              'another publisher\'s asset library of the same ID is refused, naming both keys: ' + error['message'])
        changed = temp / 'changed.olib'
        package(changed, package_id='com.example.organ2', plugin_id='com.example.organ2', voicings='{"drawbars":"000000008"}')
        error = rpc('library.install', {'file': str(changed), 'asLibrary': True}, expect_error=True)
        check('one version has one set of files' in error['message'] and not stored('com.example.organ2'), 'the same asset version with other files is refused: ' + error['message'])
        newer = temp / 'newer.olib'
        package(newer, package_id='com.example.organ3', plugin_id='com.example.organ3', voicings='{"drawbars":"000000080"}', voicings_version='1.0.1')
        rpc('library.install', {'file': str(newer), 'asLibrary': True})
        result = rpc('library.install', {'file': str(organ), 'asLibrary': True})
        check(asset_libraries() == {'com.example.organ.voicings': '1.0.1'} and any('the newer 1.0.1 here is kept' in n for n in result['notes']),
              'a shared asset library is never downgraded: ' + json.dumps(result['notes']))
        rpc('packages.uninstall', {'id': 'com.example.organ', 'withUnused': True})
        check(asset_libraries() == {'com.example.organ.voicings': '1.0.1'}, 'it stays while another package carries it')
        rpc('packages.uninstall', {'id': 'com.example.organ3', 'withUnused': True})
        check(asset_libraries() == {} and installed() == {}, 'and goes with the last one: ' + json.dumps(list(installed())))

        # A part kind this device does not know: the whole package refused.
        unknown = temp / 'unknown.olib'
        package(unknown, sign=False)
        with zipfile.ZipFile(unknown) as z:
            entries = {n: z.read(n) for n in z.namelist()}
        manifest = json.loads(entries['library.json'])
        lic = next(q for q in manifest['parts'] if q['kind'] == 'licenses')
        manifest['parts'].append({**lic, 'kind': 'widget', 'role': 'required'})
        entries['library.json'] = json.dumps(manifest).encode()
        with zipfile.ZipFile(unknown, 'w', zipfile.ZIP_STORED) as z:
            for n, b in entries.items():
                z.writestr(zipfile.ZipInfo(n, (1980, 1, 1, 0, 0, 0)), b)
        refused(unknown, 'widget', 'a part of a kind this device does not know refuses the whole package')

        tampered = temp / 'tampered.olib'
        package(tampered)
        with zipfile.ZipFile(tampered) as z:
            entries = {n: z.read(n) for n in z.namelist()}
        big = max((n for n in entries if n.startswith('blobs/')), key=lambda n: len(entries[n]))
        entries[big] = entries[big][:-1] + bytes([entries[big][-1] ^ 1])
        with zipfile.ZipFile(tampered, 'w', zipfile.ZIP_STORED) as z:
            for n, b in entries.items():
                z.writestr(zipfile.ZipInfo(n, (1980, 1, 1, 0, 0, 0)), b)
        refused(tampered, 'not what its listing says', 'a tampered blob refuses the package')

        needy = temp / 'needy.olib'
        out = package(needy, init=lambda f: (item(f, 'sound', 'init', 'Init'), item(f, 'performance', 'init-performance', 'Init Performance', {'parts': [{'sound': 'demo-sound'}]})))
        refused(needy, 'from an optional part', 'a required library needing an optional part\'s item is refused')

        # A failure partway: the parts already moved into place are undone.
        put(home / 'Libraries' / 'com.example.organ.init', 'a file where the init library\'s folder goes')
        rpc('library.install', {'file': str(organ), 'asLibrary': True}, expect_error=True)
        (home / 'Libraries' / 'com.example.organ.init').unlink()
        check(asset_libraries() == {} and not stored() and 'com.example.organ' not in installed(), 'a failure in a later part undoes the asset library and builds it installed')

        # An update that fails at any step leaves the old version whole (#220): each failure injected in turn.
        start()
        old, new = temp / 'old.olib', temp / 'new.olib'
        synth = 'org.kick.test.synth'
        package(old, plugin_id=synth, plugin_version='1', real=True)  # the fixture says it is version 1
        package(new, release='2.2.0', plugin_id=synth, plugin_version='1', real=True, voicings='{"drawbars":"000000088"}', voicings_version='1.0.1',
                init=lambda f: (item(f, 'sound', 'init', 'Init renamed'), item(f, 'sound', 'second', 'Second')))
        rpc('library.install', {'file': str(old), 'asLibrary': True})

        def state():  # every file the package installed, by its SHA-256, and the record
            out = {}
            for top in ('Plugins', 'AssetLibraries', 'Libraries'):
                for f in sorted((home / top).rglob('*')):
                    if f.is_file() and not any(part.startswith('.') and part not in ('.signer', '.terms') for part in f.relative_to(home).parts):
                        out[str(f.relative_to(home))] = hashlib.sha256(f.read_bytes()).hexdigest()
            out['packages.json'] = (home / 'packages.json').read_text()
            return out

        before = state()
        build = home / 'Plugins' / 'clap' / f'{synth}@1' / here / 'Organ.clap'
        for fault in ('assets', 'builds', 'libraries', 'record'):
            start(fault, same_home=True)
            error = rpc('library.install', {'file': str(new), 'asLibrary': True}, expect_error=True)
            after = state()
            changed = sorted(k for k in set(before) | set(after) if before.get(k) != after.get(k))
            check('injected after the ' + fault in error['message'] and not changed and installed()['com.example.organ']['version'] == '2.1.0',
                  f'an update failing after its {fault} leaves the old version as it was: ' + error['message'] + ' ' + json.dumps(changed))
            start(same_home=True)
            node = rpc('graph.add', {'path': str(build), 'pluginId': synth, 'name': 'keys'})['node']
            rpc('graph.commit')
            played = rpc('notes.send', {'on': True, 'key': 60})['accepted'] and rpc('notes.send', {'on': False, 'key': 60})['accepted']
            check(played and rpc('session.status')['failures'] == [], f'and its plugin still loads and plays (after {fault})')
            rpc('graph.remove', {'node': node})
            rpc('graph.commit')
        rpc('library.install', {'file': str(new), 'asLibrary': True})
        check(installed()['com.example.organ']['version'] == '2.2.0' and asset_libraries() == {'com.example.organ.voicings': '1.0.1'} and
              (home / 'Libraries' / 'com.example.organ.init' / 'Sounds' / 'Second').is_dir(), 'with no failure, the update installs')

        # Exports (RFC 0050, "Exports"): a Performance playing the package's plugin, exported: its own library, the plugin's
        # builds, the package's init library as published, and never its examples or its asset library.
        node = rpc('graph.add', {'path': str(build), 'pluginId': synth, 'name': 'keys'})['node']
        rpc('graph.commit')
        song = rpc('library.save', {'name': 'Song'})['id']
        export = temp / 'Song.olib'
        notes = rpc('library.export', {'id': song, 'file': str(export)})['notes']
        rpc('graph.remove', {'node': node})
        rpc('graph.commit')
        contents = rpc('library.contents', {'file': str(export)})
        manifest = json.loads(zipfile.ZipFile(export).read('library.json'))
        # The server's own plugin plays in the open Performance too: its build goes as well; the package's are what is checked here.
        kinds = sorted((q['kind'], q.get('id') or q.get('platform')) for q in manifest['parts'] if q['kind'] != 'build' or q['builds'][0]['id'] == synth)
        source = json.loads(zipfile.ZipFile(new).read('library.json'))
        init_listing = {q['id']: q['listing']['sha256'] for q in source['parts'] if q['kind'] == 'library'}['com.example.organ.init']
        check(contents['format'] == 4 and contents['kind'] == 'performance' and
              kinds == sorted([('library', song), ('library', 'com.example.organ.init'), ('build', here), ('build', other), ('licenses', None)]),
              'an export carries its items, the plugin\'s builds, the init library and the licenses, no examples or asset library: ' + json.dumps(kinds) + json.dumps(notes))
        check(any(q['kind'] == 'library' and q['id'] == 'com.example.organ.init' and q['listing']['sha256'] == init_listing for q in manifest['parts']),
              'the init library goes as published: its listing is the package\'s')
        check(manifest['dependencies']['packages'] == [{'id': 'com.example.organ', 'version': '2.2.0'}], 'it names the package it came from: ' + json.dumps(manifest.get('dependencies')))
        listed = {q['platform']: q['listing']['sha256'] for q in source['parts'] if q['kind'] == 'build'}
        check(all(q['listing']['sha256'] == listed[q['platform']] for q in manifest['parts'] if q['kind'] == 'build' and q['builds'][0]['id'] == synth), 'its build parts are the package\'s, listing for listing')
        # Where the package is installed: only the items go in; the build and the init library are left as they are.
        start()
        rpc('library.install', {'file': str(new), 'asLibrary': True})
        result = rpc('library.install', {'file': str(export), 'asLibrary': False, 'acceptUnsignedCode': True})  # the server's own synth is unsigned
        check(result['added'] == 1 and all(c['name'] != 'Example Organ' for c in result['code']) and not [n for n in result['notes'] if 'one version has one set of files' in n],
              'on a device with the package, an export adds only its items: ' + json.dumps(result))
        # Where it is not: the plugin's build and the init library come with it, locked, and the Performance plays.
        start()
        result = rpc('library.install', {'file': str(export), 'asLibrary': False, 'acceptUnsignedCode': True})
        build_b = home / 'Plugins' / 'clap' / f'{synth}@1' / here / 'Organ.clap'
        check(result['added'] >= 1 and build_b.is_file() and libraries() == ['com.example.organ.init'] and asset_libraries() == {},
              'on a fresh device, an export brings the plugin\'s build and the init library, no asset library: ' + json.dumps(result) + json.dumps(libraries()))
        rpc('library.load', {'id': next(i['id'] for i in rpc('library.query', {'kind': 'performance'})['items'])})
        played = rpc('notes.send', {'on': True, 'key': 60})['accepted'] and rpc('notes.send', {'on': False, 'key': 60})['accepted']
        check(played and rpc('session.status')['failures'] == [], 'and its Performance loads and plays there')

        # From a repository (index version 2): the optional part chosen off, then added.
        repo = temp / 'repository'
        shutil.copytree(builder.parents[1], repo)
        (temp / 'index-key.pub').write_bytes((keys['index'][1] + '\n').encode())  # exactly LF, as build-index.py writes it (#557)
        run(tool, 'file', temp / 'root.key', temp / 'index-key.pub', temp / 'index-key.sig')
        config = json.loads((repo / 'repository-config.json').read_text())
        config['blobBase'] = 'https://127.0.0.1:9/blobs-'  # refused at once: blobs come from the site itself, nothing from the network
        config.update(repository='org.example.parts', name='Test repository', rootKey=keys['root'][1],
                      indexKey={'key': keys['index'][1], 'signature': json.loads((temp / 'index-key.sig').read_text())[0]['signature']})
        (repo / 'repository-config.json').write_text(json.dumps(config))
        put(repo / 'publishers' / 'com.example.json', json.dumps({'format': 'oscairn.repository-publisher', 'version': 1, 'id': 'com.example', 'name': 'Example Audio',
                                                                  'key': keys['publisher'][1], 'verification': 'https://example.com/.well-known/oscairn-publisher.json'}))
        folder = repo / 'packages' / 'com.example.organ'
        folder.mkdir(parents=True)
        shutil.copyfile(organ, folder / '2.1.0.olib')
        data = organ.read_bytes()
        put(folder / '2.1.0.json', json.dumps({'format': 'oscairn.repository-release', 'version': 1, 'id': 'com.example.organ', 'release': '2.1.0', 'publisher': 'com.example',
                                               'summary': 'An organ', 'license': 'GPL-3.0-or-later', 'tags': [], 'platforms': sorted([here, other]),
                                               'source': {'url': 'https://example.com/organ.git', 'revision': 'v2.1.0'},
                                               'archive': {'path': '2.1.0.olib', 'sha256': hashlib.sha256(data).hexdigest(), 'size': len(data)}, 'yanked': None}))
        site = temp / 'site'
        built = run(sys.executable, '-I', builder, '--repo', repo, '--oscairn-sign', tool, '--cache', temp / 'cache', '--out', site, '--serial', '1', '--exports', temp / 'exports', ok=False)
        assert built.returncode == 0, built.stderr
        run(tool, 'file', temp / 'index.key', site / 'repository.json', site / 'repository.sig')
        for blob in (site / 'blobs.txt').read_text().split():
            (site / 'blobs' / blob[:2]).mkdir(parents=True, exist_ok=True)
            shutil.copyfile(temp / 'cache' / blob, site / 'blobs' / blob[:2] / blob)
        start()
        rpc('trust.set', {'key': keys['root'][1], 'name': 'Test repository', 'scope': ['repositories']})

        def job(method, params):
            number = rpc(method, params)['job']
            for _ in range(600):
                state = rpc('packages.job', {'job': number})
                if state['state'] != 'running':
                    return state
                time.sleep(0.05)
            raise TimeoutError(params)

        listing = job('packages.list', {'source': str(site)})
        parts = listing['packages'][0]['versions'][0]['parts'] if listing['state'] == 'done' else []
        check([(q['id'], q['role'], q['items']) for q in parts if q['kind'] == 'library'] == [('com.example.organ.init', 'required', 1), ('com.example.organ.examples', 'optional', 1)],
              'a listing names each version\'s parts, roles and item counts: ' + json.dumps(listing)[:400])
        state = job('packages.install', {'source': str(site), 'id': 'com.example.organ', 'optional': []})
        check(state['state'] == 'done' and stored() and libraries() == ['com.example.organ.init'] and asset_libraries() == {'com.example.organ.voicings': '1.0.0'},
              'a repository install takes its required parts and the optional ones chosen: ' + json.dumps(state)[:400])
        check(not (home / 'Plugins' / 'clap' / 'com.example.organ@2.1.0' / other).exists(), 'and only this device\'s builds')
        check(not (home / '.download').exists(), 'its download cache is cleared once it installs')
        state = job('packages.addPart', {'id': 'com.example.organ', 'part': 'com.example.organ.examples'})
        check(state['state'] == 'done' and libraries() == ['com.example.organ.examples', 'com.example.organ.init'] and state['installed']['code'] == [],
              'an optional part is added later, the parts it has left as they are: ' + json.dumps(state)[:400])
        state = job('packages.install', {'source': str(site), 'id': 'com.example.organ'})
        check(state['state'] == 'done' and libraries() == ['com.example.organ.examples', 'com.example.organ.init'], 'an update keeps the optional parts chosen')

        # Preinstalled (the device image's snapshot, RFC 0031): tools/preinstall-fetch.py takes this platform's parts from a
        # version 2 index, checks them with the Rust oscairn-sign, and a first start installs them through the same installer.
        snapshot = temp / 'Preinstalled'
        (temp / 'preinstalled.txt').write_text('com.example.organ 2.1.0\n')
        fetched = run(sys.executable, '-I', builder.parents[3] / 'preinstall-fetch.py', '--oscairn-sign', tool, '--out', snapshot, '--platform', here,
                      '--list', temp / 'preinstalled.txt', '--repository', site.as_uri(), '--root-key', keys['root'][1], '--licenses', temp / 'licenses', ok=False)
        listings = {q['platform']: q['listing']['sha256'] for q in json.loads(zipfile.ZipFile(organ).read('library.json'))['parts'] if q['kind'] == 'build'}
        check(fetched.returncode == 0 and (temp / 'licenses' / 'com.example.organ' / 'COPYING').is_file() and
              (snapshot / 'blobs' / listings[here][:2] / listings[here]).is_file() and not (snapshot / 'blobs' / listings[other][:2] / listings[other]).exists(),
              'preinstall-fetch.py takes a package with parts, this platform\'s builds only, and its license texts: ' + fetched.stdout + fetched.stderr[-1000:])
        if p:
            p.stdin.close()
            p.wait(timeout=30)
        home = Path(tempfile.mkdtemp(prefix='home-', dir=temp))
        p = subprocess.Popen([str(c) for c in (server, plugin, '--stdio', snapshot, 'https://packages.example.org', keys['root'][1])], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                             text=True, encoding='utf-8', env={**os.environ, 'OSCAIRN_DATA_HOME': str(home)})
        rpc('trust.set', {'key': keys['publisher'][1], 'name': 'Example', 'scope': ['plugins']})
        for _ in range(1200):
            pre = rpc('packages.preinstalled')
            if pre['state'] != 'running':
                break
            time.sleep(0.05)
        check(pre['state'] == 'done' and [q['state'] for q in pre['packages']] == ['installed'] and stored() and
              libraries() == ['com.example.organ.examples', 'com.example.organ.init'] and installed()['com.example.organ']['repository'] == 'https://packages.example.org',
              'a first start installs it from the snapshot, recorded as the shipped repository\'s: ' + json.dumps(pre))
    finally:
        if p:
            p.stdin.close()
            p.wait(timeout=30)
sys.exit(1 if failures else 0)
