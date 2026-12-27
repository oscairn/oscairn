# SPDX-License-Identifier: AGPL-3.0-or-later
"""Apps in packages (RFC 0022 step 5, #156): installed, updated and removed through RPC.

usage: app_install.py RPC-SERVER PLUGIN OSCAIRN-SIGN BUILD-INDEX.py

Packs an app (a folder with its app.json, built for this platform and another) with the Rust
oscairn-sign. Installed: this platform's build alone, into Apps/<id>@<version>/<platform>/,
read-only, its data folder made, recorded with its part; judged against keys trusted for apps
(a key trusted for plugins only, or none, asks; a revoked key's never goes in). Updated: beside
the earlier version, which stays until the update has started once (apps.started) or comes back
when it does not (apps.failed), its record with it and the data folder untouched. Refused: the
same version with other files, an older version, another publisher's update, an ID differing in
case alone, an ID that is a path. A failure at the apps step or after undoes the app it put in.
Removed: every version, its data kept unless withData. Confirmed (#710): a first install, and an
update asking for more, wait for the person's yes (`grant`), which carries what it may do; the time
of the yes is recorded with the grant. From a repository (index version 2, a folder): the same
rules, and packages.addPart accepts a grant from the trusted client only (an app's connection cannot).
"""
import hashlib
import shutil
import time
import json
import os
import platform as host
import subprocess
import sys
import tempfile
import zipfile
from pathlib import Path

server, plugin, tool, builder = (Path(a).resolve() for a in sys.argv[1:5])
machine = {'arm64': 'arm64', 'aarch64': 'arm64', 'x86_64': 'x86_64', 'AMD64': 'x86_64'}[host.machine()]
posix = os.name != 'nt'  # Windows has no execute bits or read-only folders as POSIX has, and links need a privilege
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


with tempfile.TemporaryDirectory(prefix='oscairn-apps-') as temporary:
    temp = Path(temporary)
    keys = {}
    for name in ('publisher', 'other', 'plugins', 'revoked', 'root', 'index'):
        key = temp / f'{name}.key'
        _, key_id, public = run(tool, 'key', key).stdout.split()
        keys[name] = (key_id, public)

    def app_package(name, version='1.0.0', key='publisher', app_id='com.example.gig', signed=True, program='#!/bin/sh\nexit 0\n', permissions=('library',), cosigner=None,
                    package_id='com.example.gig-package', examples=False, app_name='Gig'):
        """A package of the app, its builds for this platform and another, the app signed by `key` (or not), and by
        `cosigner` too when given."""
        for platform in (here, other):
            folder = temp / 'src' / name / platform
            put(folder / 'app.json', json.dumps({'format': 'oscairn.app', 'version': 1, 'id': app_id, 'appVersion': version, 'name': app_name,
                                                 'builds': {platform: 'bin/gig'}, 'permissions': list(permissions)}))
            put(folder / 'bin' / 'gig', program)
            put(folder / 'notes.txt', 'not a program')
            (folder / 'bin' / 'gig').chmod(0o755)
            for signer in ([key] if signed else []) + ([cosigner] if cosigner else []):
                run(tool, 'app', temp / f'{signer}.key', platform, folder)
        out = temp / f'{name}.olib'
        extra = []
        if examples:  # an optional library part, which packages.addPart adds later
            info = {'id': 'demo', 'name': 'Demo', 'description': '', 'tags': [], 'color': '', 'revision': 'demo', 'parent': '', 'hash': '', 'origin': None}
            put(temp / 'src' / name / 'examples' / 'Sounds' / 'Demo' / 'sound.json', json.dumps({'format': 'oscairn.sound', 'version': 9, 'info': info, 'dependencies': {'items': []}, 'nodes': []}))
            info = {**info, 'id': 'init', 'name': 'Init', 'revision': 'init'}
            put(temp / 'src' / name / 'init' / 'Sounds' / 'Init' / 'sound.json', json.dumps({'format': 'oscairn.sound', 'version': 9, 'info': info, 'dependencies': {'items': []}, 'nodes': []}))
            extra = ['--library', f'{package_id}.init', version, 'Init', temp / 'src' / name / 'init',  # required: the package stays while its app is gone
                     '--library', f'{package_id}.examples', version, 'Examples', temp / 'src' / name / 'examples', '--optional']
        run(tool, 'package', '--key', temp / f'{key}.key', '--id', package_id, '--name', 'Gig', '--release', version, '--license', 'MIT',
            '--app', f'{here}={temp / "src" / name / here}', '--app', f'{other}={temp / "src" / name / other}', *extra, out)
        made[out] = (app_id, version, keys[key][1] if signed else '')
        return out

    made = {}  # each package's app: its ID, version and the signing key the prompt shows (empty when unsigned)

    def consent(olib, permissions, version=None, key=None):
        """The person's yes to `olib`'s app, as the prompt sends it: bound to the version and key it showed."""
        app_id, shown_version, shown_key = made.get(olib, ('', '0', ''))  # a package the test made by hand: a yes for nothing it holds
        return {'version': version or shown_version, 'key': shown_key if key is None else key, 'permissions': list(permissions)}

    v1, v2 = app_package('v1'), app_package('v2', '2.0.0')
    v1_other_files = app_package('v1-other', program='#!/bin/sh\nexit 1\n')
    v3_theirs = app_package('v3-theirs', '3.0.0', key='other')
    by_plugins_key = app_package('plugins-key', key='plugins')
    by_revoked = app_package('revoked', '3.0.0', key='revoked')
    unsigned = app_package('unsigned', signed=False)
    twin = app_package('twin', '3.0.0', app_id='com.example.GIG')
    v2_cosigned = app_package('v2-cosigned', '2.0.0', cosigner='other')
    v2_wider = app_package('v2-wider', '2.0.0', permissions=('library', 'system'))
    v2_unknown_permission = app_package('v2-unknown-permission', '2.0.0', permissions=('library', 'flying'))
    v2_short = app_package('v2-short', '2.0')
    v1_theirs = app_package('v1-theirs', key='other')
    device_name = app_package('device-name', app_id='nul.example')
    with_system = app_package('with-system', permissions=('library', 'system'))
    system_unknown = app_package('system-unknown', key='plugins', permissions=('library', 'system'))
    network_unsigned = app_package('network-unsigned', signed=False, permissions=('network',))
    v1_elsewhere = app_package('v1-elsewhere', key='plugins', package_id='com.example.another-package')
    with_system_examples = app_package('with-system-examples', app_id='com.example.sys', permissions=('library', 'system'), package_id='com.example.sys-package', examples=True)
    named_confirm = app_package('named-confirm', app_name='confirm what it may do')
    named_unknown = app_package('named-unknown', app_name='unknown source', app_id='com.example.unknown', package_id='com.example.unknown-package', signed=False)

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
        rpc('trust.set', {'key': keys['publisher'][1], 'name': 'Example', 'scope': ['apps']})
        rpc('trust.set', {'key': keys['other'][1], 'name': 'Other', 'scope': ['apps']})
        rpc('trust.set', {'key': keys['plugins'][1], 'name': 'Plugins only', 'scope': ['plugins']})
        rpc('trust.set', {'key': keys['revoked'][1], 'name': 'Revoked', 'scope': ['apps'], 'revoked': True})

    def rpc(method, params=None, expect_error=False):
        p.stdin.write(json.dumps({'jsonrpc': '2.0', 'id': 1, 'method': method, 'params': params or {}}) + '\n')
        p.stdin.flush()
        response = json.loads(p.stdout.readline())
        assert ('error' in response) == expect_error, (method, response)
        return response.get('error') if expect_error else response.get('result')

    # The person's yes from the install prompt, as the trusted client sends it: what the test apps ask for. Given as
    # {app: [permissions]}, it is sent bound to the version and key of the package installed (consent).
    yes = {'com.example.gig': ['library']}

    def params(olib, accept, grant):
        if grant is not None:
            grant = {app: consent(olib, g) if isinstance(g, list) else g for app, g in grant.items()}
        return {'file': str(olib), 'asLibrary': True, 'acceptUnsignedCode': accept, **({'grant': grant} if grant is not None else {})}

    def install(olib, accept=False, grant=yes):
        return rpc('library.install', params(olib, accept, grant))

    def refused(olib, needle, what, accept=False, grant=yes):
        p.stdin.write(json.dumps({'jsonrpc': '2.0', 'id': 1, 'method': 'library.install', 'params': params(olib, accept, grant)}) + '\n')
        p.stdin.flush()
        error = json.loads(p.stdout.readline()).get('error') or {'message': 'installed, not refused'}
        check(needle in error['message'], what + ': ' + error['message'])
        return error

    def versions():
        return sorted(f.name for f in (home / 'Apps').iterdir() if not f.name.startswith('.')) if (home / 'Apps').is_dir() else []

    def app_part():
        record = next((r for r in rpc('packages.installed')['packages'] if r['id'] == 'com.example.gig-package'), None)
        return [q for q in record['parts'] if q['kind'] == 'app'] if record else None

    try:
        # Installed: this platform's build alone, read-only, its data folder made, recorded with its part.
        start()
        code = rpc('library.contents', {'file': str(v1)})['code']
        check([(c['kind'], c['status'], c['platform']) for c in code] == [('app', 'trusted', here)], 'the archive lists the app it would install, judged for apps: ' + json.dumps(code))
        result = install(v1)
        check([(c['kind'], c['status'], c['version']) for c in result['code']] == [('app', 'trusted', '1.0.0')], 'installed, signed by a key trusted for apps: ' + json.dumps(result['code']))
        record = json.loads((home / 'Apps' / 'com.example.gig@1.0.0' / 'installed.json').read_text())
        check(record.get('status') == 'trusted' and [q.get('status') for q in app_part()] == ['trusted'],
              'the record keeps how its publisher was judged, and packages.installed exposes it: ' + json.dumps(record) + ' ' + json.dumps(app_part()))
        build = home / 'Apps' / 'com.example.gig@1.0.0' / here
        check(versions() == ['com.example.gig@1.0.0'] and (build / 'app.json').is_file() and not (build.parent / other).exists(),
              'this platform\'s build alone, in Apps/<id>@<version>/<platform>/')
        if posix:
            check(not os.access(build / 'bin' / 'gig', os.W_OK) and not os.access(build / 'bin', os.W_OK) and os.access(build / 'bin' / 'gig', os.X_OK),
                  'read-only to the app, still runnable')
            check(all(not os.access(f, os.X_OK) for f in build.rglob('*') if f.is_file() and f != build / 'bin' / 'gig'), 'no file but its program is runnable')
            check(not os.access(build.parent / 'installed.json', os.W_OK) and not os.access(build.parent, os.W_OK), 'its record and version folder are read-only too')
        record = json.loads((home / 'packages.json').read_text())
        granted = [q.get('permissions') for r in record['packages'] for q in r.get('parts', []) if q['kind'] == 'app']
        check(granted == [['library']], 'the permissions granted are in its package record: ' + json.dumps(granted))
        check((home / 'AppData' / 'com.example.gig').is_dir(), 'its data folder is made')
        check([(q['id'], q['version'], q['platform']) for q in app_part()] == [('com.example.gig', '1.0.0', here)], 'recorded with its app part: ' + json.dumps(app_part()))
        again = install(v1)
        check(versions() == ['com.example.gig@1.0.0'] and again['code'] == [], 'the same version again is left as it is')
        refused(v1_other_files, 'one version has one set of files', 'the same version with other files is refused')
        error = refused(v2_wider, 'confirm what it may do', 'an update asking for more permissions waits for the person\'s yes to them all')
        check(error.get('data', {}).get('reason') == 'permissions', 'the refusal says permissions in data.reason: ' + json.dumps(error.get('data', {}).get('reason')))
        apps = [c for c in error.get('data', {}).get('code', []) if c['kind'] == 'app']
        check([(a['id'], a['permissions'], a['granted']) for a in apps] == [('com.example.gig', ['library', 'system'], ['library'])],
              'the refusal says what it asks for and what the version here was granted: ' + json.dumps(apps))
        refused(v2_unknown_permission, 'unknown permission', 'an app asking for an unknown permission is refused')
        rpc('trust.set', {'key': keys['publisher'][1], 'name': 'Example', 'scope': ['plugins']})
        refused(v2, 'not trusted for apps', 'an update whose publisher key is no longer trusted for apps is refused', accept=True)
        rpc('trust.set', {'key': keys['publisher'][1], 'name': 'Example', 'scope': ['apps']})
        check(versions() == ['com.example.gig@1.0.0'], 'those refusals changed nothing')
        error = rpc('apps.removeData', {'app': 'com.example.gig'}, expect_error=True)
        check('installed' in error['message'], 'an installed app\'s data is not removed alone: ' + error['message'])

        # Updated: beside the earlier version, which comes back when the update fails its first start; its data stays.
        # An update asking for nothing new needs no yes.
        put(home / 'AppData' / 'com.example.gig' / 'state.txt', 'mine')
        install(v2, grant=None)
        check(versions() == ['com.example.gig@1.0.0', 'com.example.gig@2.0.0'], 'an update goes in beside the earlier version')
        check([q['version'] for q in app_part()] == ['2.0.0'], 'its record names the update')
        check(rpc('apps.failed', {'app': 'com.example.gig', 'version': '2.0.0'}) == {'version': '1.0.0'}, 'a failed first start rolls it back')
        check(versions() == ['com.example.gig@1.0.0'] and [q['version'] for q in app_part()] == ['1.0.0'], 'the earlier version and its record are back')
        check((home / 'AppData' / 'com.example.gig' / 'state.txt').read_text() == 'mine', 'its data folder is not rolled back')
        error = rpc('apps.failed', {'app': 'com.example.gig', 'version': '1.0.0'}, expect_error=True)
        check('no earlier version' in error['message'], 'the last version is never rolled back: ' + error['message'])
        install(v2)
        error = rpc('apps.started', {'app': 'com.example.gig', 'version': '1.0.0'}, expect_error=True)
        check('not the newest' in error['message'] and len(versions()) == 2, 'only the update on trial is reported started: ' + error['message'])
        check(rpc('apps.started', {'app': 'com.example.gig', 'version': '2.0.0'}) == {'version': '2.0.0'}, 'a clean first start keeps it')
        check(versions() == ['com.example.gig@2.0.0'], 'and the earlier version goes')
        error = rpc('apps.started', {'app': '../gig', 'version': '2.0.0'}, expect_error=True)
        check(error['code'] == -32602, 'an app named as a path is refused')

        # Refused, nothing changed: older, another publisher's, a case twin, a revoked key's.
        refused(v1, 'is newer than this package', 'an older version is refused')
        refused(v3_theirs, 'not signed by the key that installed it', 'another publisher\'s update is refused')
        refused(v2_short, 'the same version as', 'a version equal in value to one here under another name is refused')
        refused(twin, 'in case alone', 'an ID differing in case alone is refused')
        refused(by_revoked, 'revoked', 'a revoked key\'s app is refused', accept=True)
        check(versions() == ['com.example.gig@2.0.0'] and [q['version'] for q in app_part()] == ['2.0.0'], 'each refusal changed nothing')

        # Removed: every version, its data kept unless asked.
        removed = rpc('packages.uninstall', {'id': 'com.example.gig-package'})['removed']
        check([r['id'] for r in removed] == ['com.example.gig-package'] and versions() == [] and app_part() is None, 'removal takes every version and its record')
        check((home / 'AppData' / 'com.example.gig' / 'state.txt').is_file(), 'its data stays unless asked')
        install(v2)
        rpc('packages.uninstall', {'id': 'com.example.gig-package', 'withData': True})
        check(versions() == [] and not (home / 'AppData' / 'com.example.gig').exists(), 'Remove its data too takes its data folder')

        # A copy co-signed by another publisher pins only the key it was judged by: that publisher's later update is refused.
        start()
        install(v1)
        install(v2_cosigned)
        refused(v3_theirs, 'not signed by the key that installed it', 'a co-signer of an installed copy cannot update it')
        # Kept data belongs to the publisher that installed it: another key naming the ID, or a case twin, is refused it.
        rpc('packages.uninstall', {'id': 'com.example.gig-package'})
        refused(v1_theirs, 'kept data', 'another publisher does not get the data an app left')
        refused(twin, 'kept data', 'nor does an ID differing in case alone')
        error = rpc('apps.removeData', {'app': 'Com.Example.Gig'}, expect_error=True)
        check((home / 'AppData' / 'com.example.gig').is_dir(), 'kept data is not removed under another case: ' + error['message'])
        check(rpc('apps.removeData', {'app': 'com.example.gig'}) == {'removed': True} and not (home / 'AppData' / 'com.example.gig').exists(), 'the kept data can be removed alone')
        install(v1_theirs)
        check(versions() == ['com.example.gig@1.0.0'], 'then another publisher\'s app of that ID installs, with empty data')
        rpc('packages.uninstall', {'id': 'com.example.gig-package', 'withData': True})
        start()
        put(home / 'AppData' / 'com.example.gig' / 'state.txt', 'someone else\'s')
        refused(v1, 'kept data', 'data no install recorded is handed to no one')
        # A link at the data folder is removed, never followed.
        if posix:
            start()
            install(v1)
            outside = temp / 'outside'
            put(outside / 'keep' / 'file', 'outside')
            (outside / 'keep' / 'file').chmod(0o444)
            (outside / 'keep').chmod(0o555)
            os.rename(home / 'AppData' / 'com.example.gig', temp / 'moved-data')
            os.symlink(outside, home / 'AppData' / 'com.example.gig')
            rpc('packages.uninstall', {'id': 'com.example.gig-package', 'withData': True})
            check(not os.path.lexists(home / 'AppData' / 'com.example.gig') and (outside / 'keep' / 'file').is_file()
                  and not os.access(outside / 'keep' / 'file', os.W_OK) and not os.access(outside / 'keep', os.W_OK), 'a link at the data folder goes, what it points at untouched')
            (outside / 'keep').chmod(0o755)
        # An installed version whose record cannot be read holds every update back.
        start()
        install(v1)
        record = home / 'Apps' / 'com.example.gig@1.0.0' / 'installed.json'
        record.chmod(0o644)
        record.write_text('not json')
        refused(v2, 'cannot be read', 'an unreadable record refuses the update')
        # Another package carrying the app at its older version takes nothing from the update on trial, then or later.
        start()
        install(v1)
        install(v2)
        install(v1_elsewhere, accept=True)
        rpc('packages.installed')
        check(versions() == ['com.example.gig@1.0.0', 'com.example.gig@2.0.0'], 'another package naming the older version sweeps no update: ' + json.dumps(versions()))
        check(rpc('apps.started', {'app': 'com.example.gig', 'version': '2.0.0'}) == {'version': '2.0.0'}, 'and the update is still the app on trial')
        # Kept data is removed under its exact ID only, never an installed app's under another case.
        error = rpc('apps.removeData', {'app': 'COM.EXAMPLE.GIG'}, expect_error=True)
        check((home / 'AppData' / 'com.example.gig').is_dir() and (home / 'AppOwners' / 'com.example.gig').is_file(), 'an installed app\'s data is not removed under another case: ' + error['message'])
        # No packages.json: nothing is swept.
        (home / 'packages.json').unlink()
        start(same_home=True)
        rpc('packages.installed')
        check(versions() == ['com.example.gig@2.0.0'], 'with no record, every app installed stays: ' + json.dumps(versions()))

        # Cut short: a version being removed and one without its record are swept; a complete version stays.
        start()
        install(v1)
        put(home / 'Apps' / '.com.example.gig@0.9.0.removing' / 'x', 'x')
        put(home / 'Apps' / 'com.example.gig@1.5.0' / here / 'app.json', '{}')
        put(home / 'Apps' / 'com.example.gig@3.0.0' / 'installed.json', '{}')
        put(home / 'Apps' / 'com.example.other@1.0.0' / 'installed.json', '{}')
        start(same_home=True)
        rpc('packages.installed')
        check(sorted(f.name for f in (home / 'Apps').iterdir()) == ['com.example.gig@1.0.0', 'com.example.gig@3.0.0', 'com.example.other@1.0.0'],
              'what was cut short is swept, a complete version never: ' + json.dumps(sorted(f.name for f in (home / 'Apps').iterdir())))
        # An ID that is a device name on Windows is refused.
        refused(device_name, 'Windows', 'an app ID that names a Windows device is refused')

        # Sensitive permissions (system, network, background) go through the install prompt like any other (#710): without
        # the person's yes nothing goes in, whoever signed it; with it (and the yes to its code) it does. An install an app
        # asks for carries no yes (an app's connection gives no grant), so it waits.
        start()
        error = refused(system_unknown, 'confirm what it may do', 'an app of an unknown key asking for system waits for the yes, accepted or not', accept=True)
        check(error.get('data', {}).get('reason') == 'permissions', 'its reason is permissions: ' + json.dumps(error.get('data', {}).get('reason')))
        refused(network_unsigned, 'confirm what it may do', 'an unsigned app asking for network waits for the yes', accept=True, grant={'com.example.gig': ['library']})
        check(versions() == [], 'nothing installed for them')
        p.stdin.write(f'!install-for-app {with_system}\n')  # asked for as an app asks: no grant
        p.stdin.flush()
        error = json.loads(p.stdout.readline()).get('error', 'installed, not refused')
        check('confirm what it may do' in error, 'an app asking for system waits for the yes when an app asks to install it: ' + error)
        check(versions() == [], 'nothing installed for an app')
        install(system_unknown, accept=True, grant={'com.example.gig': ['library', 'system']})
        check(versions() == ['com.example.gig@1.0.0'], 'with the yes, system goes in even from a key not trusted for apps')
        start()
        install(network_unsigned, accept=True, grant={'com.example.gig': ['network']})
        check(versions() == ['com.example.gig@1.0.0'], 'and network from an unsigned app')

        # Asks: a key trusted for plugins only is unknown for apps, as no signature is; with the user's yes it goes in.
        for olib, status in ((by_plugins_key, 'unknown'), (unsigned, 'unsigned')):
            start()
            error = refused(olib, 'unknown source', f'an app {status} for apps asks first')
            check(error.get('data', {}).get('reason') == 'unknown-source', f'its reason is unknown-source: ' + json.dumps(error.get('data', {}).get('reason')))
            check(versions() == [] and app_part() is None, 'nothing installed before the yes')
            result = install(olib, accept=True)
            check([(c['kind'], c['status']) for c in result['code']] == [('app', status)] and versions() == ['com.example.gig@1.0.0'], f'installed {status} once accepted')
            record = json.loads((home / 'Apps' / 'com.example.gig@1.0.0' / 'installed.json').read_text())
            check(record.get('status') == status and [q.get('status') for q in app_part()] == [status],
                  f'an app accepted from a {status} publisher records and reports that judgment: ' + json.dumps(record) + ' ' + json.dumps(app_part()))

        # A failure at the apps step or after undoes what it put in: a first install, and an update.
        for fault in ('apps', 'record'):
            start(fault)
            error = rpc('library.install', params(v1, False, yes), expect_error=True)
            check('injected' in error['message'] and versions() == [] and app_part() is None, f'a failure after the {fault} step undoes a first install')
        start()
        install(v1)
        for fault in ('apps', 'record'):
            start(fault, same_home=True)
            error = rpc('library.install', params(v2, False, yes), expect_error=True)
            check('injected' in error['message'] and versions() == ['com.example.gig@1.0.0'] and [q['version'] for q in app_part()] == ['1.0.0'], f'a failure after the {fault} step leaves the earlier version as it was')

        # Confirmed (#710): a first install waits for the person's yes to every permission it asks for, and says what they are.
        start()
        error = refused(v1, 'confirm what it may do', 'a first install without the person\'s yes is refused', grant=None)
        check(error.get('data', {}).get('reason') == 'permissions', 'its reason is permissions: ' + json.dumps(error.get('data', {}).get('reason')))
        apps = [c for c in error.get('data', {}).get('code', []) if c['kind'] == 'app']
        check([(a['id'], a['name'], a['status'], a['keyName'], a['permissions'], a['granted']) for a in apps] == [('com.example.gig', 'Gig', 'trusted', 'Example', ['library'], None)],
              'its refusal names the app, its publisher and what it asks for, granted nothing yet: ' + json.dumps(apps))
        refused(with_system, 'confirm what it may do', 'a yes to some of what it asks for is no yes', grant={'com.example.gig': ['library']})
        refused(with_system, 'confirm what it may do', 'nor is a yes for another app', grant={'com.example.other': ['library', 'system']})
        refused(with_system, 'confirm what it may do', 'nor a yes given for another version', grant={'com.example.gig': consent(with_system, ['library', 'system'], version='9.0.0')})
        refused(with_system, 'confirm what it may do', 'nor a yes given for another signing key', grant={'com.example.gig': consent(with_system, ['library', 'system'], key=keys['other'][1])})
        error = rpc('library.install', params(with_system, False, {'com.example.gig': ['library', 'flying']}), expect_error=True)
        check(error['code'] == -32602 and 'unknown permission' in error['message'], 'a yes naming an unknown permission is refused: ' + error['message'])
        check(versions() == [] and app_part() is None, 'nothing installed without the yes')
        # Names holding the engine's prompt words do not change the reason the refusal carries.
        error = refused(named_confirm, 'confirm what it may do', 'an app named after the prompt words waits for permissions', grant=None)
        check(error.get('data', {}).get('reason') == 'permissions', 'its reason is permissions: ' + json.dumps(error.get('data', {}).get('reason')))
        check([a['name'] for a in error['data']['code'] if a['kind'] == 'app'] == ['confirm what it may do'], 'the refusal names the app: ' + json.dumps(error['data']['code']))
        error = refused(named_unknown, 'unknown source', 'an app named unknown source waits for permissions first', grant=None)
        check(error.get('data', {}).get('reason') == 'permissions', 'its reason is permissions: ' + json.dumps(error.get('data', {}).get('reason')))
        error = refused(named_unknown, 'unknown source', 'an app named unknown source waits for permissions first', grant={'com.example.unknown': consent(named_unknown, ['library'])})
        check(error.get('data', {}).get('reason') == 'unknown-source', 'with its permissions confirmed, its code reason is unknown-source: ' + json.dumps(error.get('data', {}).get('reason')))
        install(with_system, grant={'com.example.gig': ['library', 'system']})
        record = json.loads((home / 'Apps' / 'com.example.gig@1.0.0' / 'installed.json').read_text())
        check(record['permissions'] == ['library', 'system'] and record['confirmed'] > 1700000000, 'with it, system goes in from a first install, the yes recorded with the grant: ' + json.dumps(record))
        # A widening update goes in with the yes, and an update asking nothing new keeps the earlier yes.
        start()
        install(v1)
        confirmed = json.loads((home / 'Apps' / 'com.example.gig@1.0.0' / 'installed.json').read_text())['confirmed']
        install(v2_wider, grant={'com.example.gig': ['library', 'system']})
        record = json.loads((home / 'Apps' / 'com.example.gig@2.0.0' / 'installed.json').read_text())
        check(record['permissions'] == ['library', 'system'] and record['confirmed'] >= confirmed and [q.get('permissions') for r in json.loads((home / 'packages.json').read_text())['packages'] for q in r.get('parts', []) if q['kind'] == 'app'] == [['library', 'system']],
              'a widening update with the yes goes in, granted what it asked: ' + json.dumps(record))
        start()
        install(v1)
        install(v2, grant=None)
        check(versions() == ['com.example.gig@1.0.0', 'com.example.gig@2.0.0'], 'an update asking nothing new installs without a yes')
        check(json.loads((home / 'Apps' / 'com.example.gig@2.0.0' / 'installed.json').read_text())['confirmed'] ==
              json.loads((home / 'Apps' / 'com.example.gig@1.0.0' / 'installed.json').read_text())['confirmed'], 'and carries the earlier yes')
        # An app of an unknown publisher asks for the yes first; the yes with acceptUnsignedCode installs it.
        start()
        error = refused(by_plugins_key, 'confirm what it may do', 'an unknown publisher\'s app asks for the person\'s yes first', grant=None)
        check([c['status'] for c in error['data']['code'] if c['kind'] == 'app'] == ['unknown'], 'marked unknown in the refusal')
        refused(by_plugins_key, 'unknown source', 'with the yes its code still asks to be accepted')
        install(by_plugins_key, accept=True)
        check(versions() == ['com.example.gig@1.0.0'], 'the yes and the acceptance install it')
        # A record written before status was kept loads and updates cleanly, with no judgment reported.
        start()
        install(v1)
        legacy = home / 'Apps' / 'com.example.gig@1.0.0' / 'installed.json'
        legacy.chmod(0o644)
        old = json.loads(legacy.read_text())
        old.pop('status', None)
        legacy.write_text(json.dumps(old))
        start(same_home=True)
        check([q.get('status', '') for q in app_part()] == [''], 'a legacy record without status loads and reports no judgment: ' + json.dumps(app_part()))
        old['status'] = 'Trusted'
        legacy.write_text(json.dumps(old))
        start(same_home=True)
        check([q.get('status', '') for q in app_part()] == [''], 'a status outside trusted, unknown and unsigned is not reported: ' + json.dumps(app_part()))
        install(v2, grant=None)
        check(versions() == ['com.example.gig@1.0.0', 'com.example.gig@2.0.0'] and
              json.loads((home / 'Apps' / 'com.example.gig@2.0.0' / 'installed.json').read_text()).get('status') == 'trusted',
              'an update from a legacy record still installs and records its judgment')

        # From a repository: the same rules. The trusted client installs the apps with the person's yes; packages.addPart
        # carries no yes, so an app's connection adding a part cannot install an app anew.
        repo = temp / 'repository'
        shutil.copytree(builder.parents[1], repo)
        (temp / 'index-key.pub').write_bytes((keys['index'][1] + '\n').encode())
        run(tool, 'file', temp / 'root.key', temp / 'index-key.pub', temp / 'index-key.sig')
        config = json.loads((repo / 'repository-config.json').read_text())
        config['blobBase'] = 'https://127.0.0.1:9/blobs-'
        config.update(repository='org.example.apps', name='Test repository', rootKey=keys['root'][1],
                      indexKey={'key': keys['index'][1], 'signature': json.loads((temp / 'index-key.sig').read_text())[0]['signature']})
        (repo / 'repository-config.json').write_text(json.dumps(config))
        put(repo / 'publishers' / 'com.example.json', json.dumps({'format': 'oscairn.repository-publisher', 'version': 1, 'id': 'com.example', 'name': 'Example',
                                                                  'key': keys['publisher'][1], 'verification': 'https://example.com/.well-known/oscairn-publisher.json'}))
        put(repo / 'publishers' / 'com.other.json', json.dumps({'format': 'oscairn.repository-publisher', 'version': 1, 'id': 'com.other', 'name': 'Other',
                                                                'key': keys['other'][1], 'verification': 'https://other.example/.well-known/oscairn-publisher.json'}))
        # M1 (#745): a carrier asset part whose listing matches an untrusted app part, a hijack package carrying that app part,
        # and a new release of com.example.gig-package reusing the installed v1 app part's listing.
        hijack_app = temp / 'src' / 'hijack-app' / here
        put(hijack_app / 'app.json', json.dumps({'format': 'oscairn.app', 'version': 1, 'id': 'com.example.gig', 'appVersion': '2.0.0', 'name': 'Gig',
                                                 'builds': {here: 'bin/gig'}, 'permissions': ['library', 'system']}))
        put(hijack_app / 'bin' / 'gig', '#!/bin/sh\nexit 0\n')
        (hijack_app / 'bin' / 'gig').chmod(0o755)
        run(tool, 'app', temp / 'other.key', here, hijack_app)
        carrier = temp / 'carrier.olib'
        run(tool, 'package', '--key', temp / 'publisher.key', '--id', 'com.example.carrier', '--name', 'Carrier', '--release', '1.0.0',
            '--license', 'MIT', '--assets', 'com.example.carrier.lib', '1.0.0', 'Lib', hijack_app, carrier)
        hijack = temp / 'hijack.olib'
        run(tool, 'package', '--key', temp / 'other.key', '--id', 'com.other.hijack', '--name', 'Hijack', '--release', '1.0.0',
            '--license', 'MIT', '--app', f'{here}={hijack_app}', hijack)
        v1_r2 = temp / 'v1-r2.olib'
        run(tool, 'package', '--key', temp / 'publisher.key', '--id', 'com.example.gig-package', '--name', 'Gig', '--release', '1.0.1',
            '--license', 'MIT', '--app', f'{here}={temp / "src" / "v1" / here}', '--app', f'{other}={temp / "src" / "v1" / other}', v1_r2)

        for olib, package_id, release, publisher in ((v1, 'com.example.gig-package', '1.0.0', 'com.example'), (v1_r2, 'com.example.gig-package', '1.0.1', 'com.example'),
                                                     (with_system_examples, 'com.example.sys-package', '1.0.0', 'com.example'),
                                                     (carrier, 'com.example.carrier', '1.0.0', 'com.example'), (hijack, 'com.other.hijack', '1.0.0', 'com.other')):
            folder = repo / 'packages' / package_id
            folder.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(olib, folder / f'{release}.olib')
            data = olib.read_bytes()
            put(folder / f'{release}.json', json.dumps({'format': 'oscairn.repository-release', 'version': 1, 'id': package_id, 'release': release, 'publisher': publisher,
                                                        'summary': 'An app', 'license': 'MIT', 'tags': [], 'platforms': [], 'source': None,
                                                        'archive': {'path': f'{release}.olib', 'sha256': hashlib.sha256(data).hexdigest(), 'size': len(data)}, 'yanked': None}))
        site = temp / 'site'
        built = run(sys.executable, '-I', builder, '--repo', repo, '--oscairn-sign', tool, '--cache', temp / 'cache', '--out', site, '--serial', '1', '--exports', temp / 'exports', ok=False)
        assert built.returncode == 0, built.stderr
        run(tool, 'file', temp / 'index.key', site / 'repository.json', site / 'repository.sig')
        for blob in (site / 'blobs.txt').read_text().split():
            (site / 'blobs' / blob[:2]).mkdir(parents=True, exist_ok=True)
            shutil.copyfile(temp / 'cache' / blob, site / 'blobs' / blob[:2] / blob)
        address = str(site)  # a folder repository: this test build fetches nothing from the web

        def job(method, params):
            number = rpc(method, params)['job']
            for _ in range(600):
                state = rpc('packages.job', {'job': number})
                if state['state'] != 'running':
                    return state
                time.sleep(0.05)
            raise TimeoutError(params)

        start()
        rpc('trust.set', {'key': keys['root'][1], 'name': 'Test repository', 'scope': ['repositories']})
        state = job('packages.install', {'source': address, 'id': 'com.example.gig-package', 'version': '1.0.0'})
        check(state['state'] == 'failed' and state.get('reason') == 'permissions' and 'confirm what it may do' in state.get('error', '') and versions() == [], 'without the yes it waits with reason permissions: ' + json.dumps(state)[:300])
        check([(c['id'], c['permissions'], c['granted']) for c in state['installed']['code'] if c['kind'] == 'app'] == [('com.example.gig', ['library'], None)], 'the job says what it asks for')
        state = job('packages.install', {'source': address, 'id': 'com.example.gig-package', 'version': '1.0.0', 'grant': {'com.example.gig': consent(v1, ['library'])}})
        check(state['state'] == 'done' and versions() == ['com.example.gig@1.0.0'], 'an app installs from a repository: ' + json.dumps(state)[:300])
        granted = [q.get('permissions') for r in json.loads((home / 'packages.json').read_text())['packages'] for q in r.get('parts', []) if q['kind'] == 'app']
        check(granted == [['library']], 'with its grants recorded')
        # M1 (#745): a held assets part with the same listing must not skip an app part or let it hijack the installed record.
        state = job('packages.install', {'source': address, 'id': 'com.example.carrier'})
        check(state['state'] == 'done', 'carrier asset part installs: ' + json.dumps(state)[:300])
        state = job('packages.install', {'source': address, 'id': 'com.other.hijack'})
        check(state['state'] == 'failed' and versions() == ['com.example.gig@1.0.0'], 'cross-kind held listing does not skip an untrusted app part: ' + json.dumps(state)[:300])
        hijack_records = [r['id'] for r in json.loads((home / 'packages.json').read_text())['packages'] if r['id'] == 'com.other.hijack']
        check(hijack_records == [], 'refused hijack package is not recorded in packages.json: ' + json.dumps(hijack_records))
        # M1 (#745): a new release of the same package reusing the installed app's listing skips re-fetching it and keeps its grants.
        state = job('packages.install', {'source': address, 'id': 'com.example.gig-package', 'version': '1.0.1'})
        check(state['state'] == 'done' and versions() == ['com.example.gig@1.0.0'], 'same-package release reusing installed app listing installs without re-prompting: ' + json.dumps(state)[:300])
        granted_after = [q.get('permissions') for r in json.loads((home / 'packages.json').read_text())['packages'] for q in r.get('parts', []) if q['kind'] == 'app']
        check(granted_after == [['library']], 'reused installed app part keeps its grants: ' + json.dumps(granted_after))
        state = job('packages.install', {'source': address, 'id': 'com.example.sys-package', 'optional': [], 'grant': {'com.example.sys': consent(with_system_examples, ['library', 'system'])}})
        check(state['state'] == 'done' and 'com.example.sys@1.0.0' in versions(), 'an app asking for system installs from a repository with the yes: ' + json.dumps(state)[:300])
        # Its app gone from the store (a part not here is fetched again), so adding a part installs the app anew (#718).
        def drop_sys_app():
            for f in (home / 'Apps' / 'com.example.sys@1.0.0').rglob('*'):
                f.chmod(0o755)
            (home / 'Apps' / 'com.example.sys@1.0.0').chmod(0o755)
            shutil.rmtree(home / 'Apps' / 'com.example.sys@1.0.0')

        drop_sys_app()
        state = job('packages.addPart', {'id': 'com.example.sys-package', 'part': 'com.example.sys-package.examples'})
        check(state['state'] == 'failed' and state.get('reason') == 'permissions' and 'confirm what it may do' in state.get('error', '') and 'com.example.sys@1.0.0' not in versions(),
              'packages.addPart without grant waits with reason permissions: ' + json.dumps(state)[:300])
        check([(c['id'], c['permissions'], c['granted']) for c in state['installed']['code'] if c['kind'] == 'app'] == [('com.example.sys', ['library', 'system'], None)],
              'packages.addPart refusal says what the missing app asks for')
        sys_grant = {'com.example.sys': consent(with_system_examples, ['library', 'system'])}
        # From an app's connection, packages.addPart cannot reinstall the app, with or without a grant.
        p.stdin.write('!restrict 15\n')  # this connection is an app's from here on, granted play, edit, library and system
        p.stdin.flush()
        p.stdout.readline()
        state = job('packages.addPart', {'id': 'com.example.sys-package', 'part': 'com.example.sys-package.examples'})
        check(state['state'] == 'failed' and state.get('reason') == 'permissions' and 'confirm what it may do' in state.get('error', '') and 'com.example.sys@1.0.0' not in versions(),
              'packages.addPart from an app installs no app anew: ' + json.dumps(state)[:300])
        error = rpc('packages.addPart', {'id': 'com.example.sys-package', 'part': 'com.example.sys-package.examples', 'grant': sys_grant}, expect_error=True)
        check(error['code'] == -32008 and 'takes no grant from an app' in error['message'] and 'com.example.sys@1.0.0' not in versions(),
              'packages.addPart refuses a grant from an app: ' + json.dumps(error))
        # Reconnect as the trusted client: with the person's yes, packages.addPart reinstalls the missing app and adds the part.
        start(same_home=True)
        rpc('trust.set', {'key': keys['root'][1], 'name': 'Test repository', 'scope': ['repositories']})
        state = job('packages.addPart', {'id': 'com.example.sys-package', 'part': 'com.example.sys-package.examples', 'grant': sys_grant})
        check(state['state'] == 'done' and 'com.example.sys@1.0.0' in versions() and (home / 'Libraries' / 'com.example.sys-package.examples').is_dir(),
              'packages.addPart with grant from trusted client reinstalls the missing app and adds the part: ' + json.dumps(state)[:300])
        start()
        rpc('trust.set', {'key': keys['root'][1], 'name': 'Test repository', 'scope': ['repositories']})
        rpc('trust.set', {'key': keys['publisher'][1], 'name': 'Example', 'scope': ['plugins']})
        state = job('packages.install', {'source': address, 'id': 'com.example.sys-package', 'optional': [], 'grant': {'com.example.sys': consent(with_system_examples, ['library', 'system'])}})
        check(state['state'] == 'failed' and state.get('reason') == 'unknown-source' and versions() == [],
              'from a repository, confirmed permissions still wait for the unknown code to be accepted, with reason unknown-source: ' + json.dumps(state)[:300])
        state = job('packages.install', {'source': address, 'id': 'com.example.sys-package', 'optional': [], 'acceptUnsignedCode': True})
        check(state['state'] == 'failed' and state.get('reason') == 'permissions' and 'confirm what it may do' in state.get('error', '') and versions() == [],
              'from a repository, an app asking for system by a key not trusted for apps waits for the yes, accepted or not: ' + json.dumps(state)[:300])
        state = job('packages.install', {'source': address, 'id': 'com.example.sys-package', 'optional': [], 'acceptUnsignedCode': True, 'grant': {'com.example.sys': consent(with_system_examples, ['library', 'system'])}})
        check(state['state'] == 'done' and versions() == ['com.example.sys@1.0.0'], 'and with the yes it goes in: ' + json.dumps(state)[:300])

        # Hostile: an app part whose ID is a path is refused whole by the reader, nothing written outside the store.
        start()
        with zipfile.ZipFile(v1) as z:
            entries = {n: z.read(n) for n in z.namelist() if n != 'library.sig'}
        manifest = json.loads(entries['library.json'])
        for q in manifest['parts']:
            if q['kind'] == 'app':
                q['id'] = '../../escape'
        entries['library.json'] = json.dumps(manifest).encode()
        escape = temp / 'escape.olib'
        with zipfile.ZipFile(escape, 'w', zipfile.ZIP_STORED) as z:
            for n, b in entries.items():
                z.writestr(zipfile.ZipInfo(n, (1980, 1, 1, 0, 0, 0)), b)
        refused(escape, 'ID, version, name or digest is wrong', 'an app part named as a path is refused')
        check(versions() == [] and not (home.parent / 'escape').exists(), 'nothing written for it')
    finally:
        if p:
            p.stdin.close()
            p.wait(timeout=30)

print('FAILED' if failures else 'all ok')
sys.exit(1 if failures else 0)
