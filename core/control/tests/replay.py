# SPDX-License-Identifier: AGPL-3.0-or-later
"""Control transcripts (RFC 0049 step 3): replay them through a control layer and compare.

A transcript is what a client and the control layer said, one line each, in order. Lines are bytes:
a request may hold any byte but LF (the transports' framing).

  N> MESSAGE            a message to client N's JSON-RPC adapter (N left out for client 1; clients
                        are numbered in the order of their first line, as the recorder numbers them)
  N< RESPONSE           what it answered; "N<" alone for nothing (a notification)
  N! poll NOW           client N's notifications at NOW nanoseconds; the next "N<" line lists them
  N! restrict BITS      client N is an app's connection with those permissions
  N! socket             make client N a socket connection, creating the server if needed
  N! async COUNT        queue COUNT requests on client N, then answer other clients concurrently
                        an async block holds only client lines and its matching wait; the control thread keeps polling
  N! wait               wait for those replies and record them at this point
  ! manual              record client lines in driver order for the concurrent directives
  ! fixture KEY PATH    a file or folder used, written <KEY> in every other line (<data>: the data folder)
  ! session RATE BLOCK [INPUTS]  the control layer, empty, at that sample rate and largest block; INPUTS (1 to
                        8): an audio input port of that many channels, which the graph input sends
  ! app HOST CLIENT     adopt the descriptor from HOST's apps.connect as CLIENT's socket (socket mode only)
  ! startup NAME PATH   a node from PATH, notes in, audio out, committed, the undo history cleared
  ! render BLOCKS FRAMES  each block a control tick, FRAMES of audio and a tick, then
  < {"silent":B,"hash":"H"}  whether they were all silent, and a hash of their samples; with "midi":
                        ["BLOCK/FRAME PORTS HEX",...] when the blocks sent MIDI to the host's outputs (Session::midiOutput).
                        A session with inputs hears on each channel c the ramp (frame + 7c) % 64 / 64 - 0.5
  ! files FOLDER        the files under FOLDER, by path: each one's SHA-256, a JSON file's of its text
                        without its info block (where the fresh IDs are), and a JSON file parsed
  ! env NAME VALUE      an environment variable the control layer reads, set (! unenv NAME: removed)
  ! measurements JSON   write JSON to <data>/measurements.json before the session (the admission fixture)
  ! replace FILE FROM TO  every FROM in FILE written TO (neither has a space; FROM must be there): a
                        saved file damaged, a plugin made one that is not here (! remove FILE: gone)
  ! write FILE TEXT      write deterministic TEXT to FILE for test setup
  ! remove-tree FOLDER  remove a saved folder recursively (the take-over setup)
  ! touch FILE          create or truncate a marker file (the slow-load fixture)
  ! sound-id FILE ID   a saved Sound's deterministic info.id, with its content hash recomputed
  ! plugin-store FORMAT ID VERSION FIXTURE [LAYOUTS]  copy a fixture build into the version store, with the plugin's
                        layouts from beside the fixture LAYOUTS when it is named
  ! version-job JOB     wait until that version job (versions.plan, versions.move) no longer runs
  ! claim FORMAT ID FROM TO  sign both builds and trust a deterministic test claim key
  ! input SOURCE NAME   a MIDI input the host has, numbered SOURCE (1 to 63), named to the end of the line
  ! midi SOURCE HEX     a MIDI message (1 to 3 bytes, lowercase hex) from input SOURCE to the controller input
  ! output NUMBER NAME  a MIDI output the host has, numbered NUMBER (1 to 63), named to the end of the line
  ! event SOURCE HEX    a MIDI message from input SOURCE (255: untagged) into the graph, at frame 0 of the next
                        render's first block, as the audio thread hands the host's MIDI to process()
  ! clock STATUS SAMPLE POSITION  a MIDI clock message (hex status) at an absolute sample, song position
                        POSITION, given to the next render's first block
  ! panel KIND COUNT ROLE FUNCTIONS FOLLOWS REST JUMP  a group of the host profile's panel controls, added to those
                        before (no arguments: none): each list comma-separated or "-", REST's "x" for unsprung, JUMP 0 or 1
  ! control NAME KIND VALUE  a panel's control by identity (knob:1, wheel:1...) moved: KIND absolute, relative or
  < {"played":B}        switch; whether it played something
  ! pressure            call Session::memoryPressure once; < {"released":B}
  ! asset-library ID FINGERPRINT NAME  a library in the data folder's sound asset store registry
                        (assets/libraries.tsv), as assets.register leaves one
  ! repeat N            the lines up to "! end", answers included, happen N times in a row; their
                        answers must be the same each time (a recording has them written out)
  # TEXT                a comment
  # messages            (a comment the replay reads) compare error.message with the recorded transcript
  # notices             (a comment the replay reads) compare only notices in session.status results
  # within SECONDS      (a comment the replay reads) each driver's run of the transcript must end within SECONDS
  # mask FIELD   ignore that JSON field only in this transcript (for example, a wall-clock `ms`);
                 ?FIELD: one that may also be missing (session.status's `loading`, which only the Rust says)
  # ignore METHOD  ignore notifications with this method only in this transcript

The C++ JsonRpc writes the client lines when OSCAIRN_TRANSCRIPT names a file; the host lines come from
the host (oscairn-replay). Two transcripts are equal when they have the same lines in the same order:
requests and host lines equal as bytes, responses and notifications equal as parsed JSON (key order
aside, numbers by value, true never 1), once both are normalized: the fixtures' paths written <KEY>,
error messages left out unless --messages (codes, data and which call fails are compared; the
wording may differ: RFC 0049, decided 2026-12-06; the Rust is held to the C++'s wording), the values of MASKED fields left out, and those of RENAMED fields numbered
in the order they first appear in the transcript (equal values stay equal, different ones different), as are
the fresh IDs a save makes (FRESH fields holding 16 hex digits).
Audio hashes, and the hashes and plugin platforms of a files answer (MACHINE), are compared only with --audio,
between runs on one machine.

  replay.py run [--socket] [--messages] [--answers FILE] --driver D [--driver D2]... [--fixture KEY=PATH]... TRANSCRIPT|FOLDER...
      Replays each transcript through each driver: the first driver's run is compared with the
      transcript, each later one with the first, audio included (the Rust against the C++, or a
      second run of one build for determinism). With --socket the drivers carry each client's
      lines over a connection of its own to a local server, which polls every connection at its own
      ticks and closes one that sends a line past the message limit: polls, and messages past the
      limit, are left out of the comparison, with what they answered. With --messages each later
      run's error messages are compared with the first's too (not the transcript's: an error from
      the system is worded by the machine replaying).
      With --answers FILE each run's error messages and hashes are compared with the C++'s, kept in FILE by record:
      what a transcript does not hold, or holds for one machine only.
  replay.py record [--socket] [--merge] --answers FILE --driver D [--fixture KEY=PATH]... TRANSCRIPT|FOLDER...
      Writes into FILE what the driver answers, for the transcripts given. With --merge, run on another machine, an answer
      that differs from FILE's is the machine's: an error message is kept beside FILE's (either is right), a hash is
      struck out (null) and not compared.
  replay.py bless --driver D [--fixture KEY=PATH]... TRANSCRIPT...
      Writes into each transcript what the driver answers now, normalized, in place of its answers;
      its requests, host lines, comments and repeats stay as they are. Read the diff.
  replay.py normalize RAW      a recorded transcript, normalized, to stdout
  replay.py self-test          checks the comparison catches what it must and only that
"""
import json
import os
import re
import subprocess
import sys
import tempfile
from decimal import Decimal

# Fields whose values are measured or read from a clock, never equal from run to run.
# packages_install.rs stamps `confirmed` with unix_now(); the hash of a file holding it is volatile too.
VOLATILE_JSON = {'confirmed'}
MASKED = set(VOLATILE_JSON)
# Fields whose values are identities taken from a clock: which ones are equal is compared, not the values.
RENAMED = {'parameterRevision'}
# Fields of a render or files answer that depend on the machine (its samples, its builds' bytes and platform).
MACHINE = {'hash', 'sha256', 'platform', 'listing', 'builds'} # package hashes and platform-specific build maps vary by host
# Fields holding an ID made at random (a Performance's, revision's, or Sound's, 16 hex digits): renamed as RENAMED's are.
FRESH = {'id', 'revision', 'parent', 'sound'}
# The longest message the control layer takes (JsonRpc::maxMessageBytes); a socket closes on a longer line.
MESSAGE_BYTES = 65536
# core/package/rust/src/rules.rs PLATFORMS: installed-plugin path components that vary by host.
PLATFORMS = ('linux-arm64', 'linux-x86_64', 'macos-arm64', 'macos-x86_64', 'windows-x86_64')


def fixtures_of(lines):
    """The fixtures' paths, each with the forms it may be written in, longest first."""
    found = []
    for line in lines:
        if line.startswith(b'! fixture '):
            parts = line.split(b' ', 3)
            if len(parts) == 4 and not parts[3].startswith(b'<'):
                found.append((parts[2], parts[3]))
    forms = []
    for key, path in found:
        text = path.decode('utf-8', 'surrogateescape')
        variants = {text, os.path.realpath(text)}
        for v in list(variants):
            variants |= {v.replace('/', '\\'), v.replace('\\', '/')}
        variants |= {'\\\\?\\' + v for v in variants if '\\' in v}  # Windows' extended form, as the C++ writes a plugin's path there
        for v in variants:
            raw = v.encode('utf-8', 'surrogateescape')
            forms += [(raw, key), (raw.replace(b'\\', b'\\\\'), key)]  # as written, and inside a JSON string
    return sorted(set(forms), key=lambda f: -len(f[0]))


def normalize(lines):
    """The lines with the fixtures' paths written <KEY>."""
    forms = fixtures_of(lines)
    out = []
    for line in lines:
        if line.startswith(b'! fixture '):
            parts = line.split(b' ', 3)
            out.append(b' '.join(parts[:3]) + b' <' + parts[2] + b'>')
            continue
        for raw, key in forms:
            line = line.replace(raw, b'<' + key + b'>')
        for platform in PLATFORMS:
            for separator in (bytes([92, 92]), bytes([92]), b'/'):
                line = line.replace(separator + platform.encode() + separator,
                                    separator + b'<platform>' + separator)
        out.append(line)
    return out


def unroll(lines):
    """The lines with each repeat written out, and the line number in the transcript of each."""
    out, numbers, block, times = [], [], None, 0
    for number, line in enumerate(lines, 1):
        if line.startswith(b'! repeat'):
            if block is not None:
                raise ValueError(f'line {number}: a repeat inside a repeat')
            block, times = [], int(line.split()[2])
        elif block is not None and line == b'! end':
            for _ in range(times):
                for n, l in block:
                    out.append(l)
                    numbers.append(n)
            block = None
        elif block is not None:
            block.append((number, line))
        else:
            out.append(line)
            numbers.append(number)
    if block is not None:
        raise ValueError('! repeat without ! end')
    return out, numbers


def tag(line):
    at = 0
    while at < len(line) and line[at:at + 1].isdigit():
        at += 1
    return line[at:at + 1]


def ignored(line):
    return not line or line.startswith(b'#') or line.startswith(b'! fixture ')


def events(lines, numbers=None):
    """(line number, client, tag, payload, what it answers) for each line that is compared."""
    result = []
    last = {}
    for number, line in zip(numbers or range(1, len(lines) + 1), lines):
        if ignored(line):
            continue
        at = 0
        while at < len(line) and line[at:at + 1].isdigit():
            at += 1
        client = int(line[:at]) if at else 1
        tag = line[at:at + 1]
        payload = line[at + 2:]
        if tag == b'<':
            result.append((number, client, tag, payload, last.get(client, b'')))
        else:
            result.append((number, client, tag, payload, b''))
            if tag in (b'>', b'!'):
                last[client] = payload
    return result


class Pairs(list):
    pass


def fresh(key, value):
    return key in FRESH and isinstance(value, str) and len(value) == 16 and all(c in '0123456789abcdef' for c in value)


def canonical(value, audio, names, render=False, messages=False, masked=None):
    """A value equal for equal JSON: objects as sorted pairs (duplicates kept), types tagged."""
    if masked is None:
        masked = MASKED
    if isinstance(value, Pairs):
        members = [(k, v) for k, v in value]
        keys = [k for k, _ in members]
        volatile_hash = any(k == 'json' and isinstance(v, Pairs) and any(ek in VOLATILE_JSON for ek, _ in v) for k, v in members)
        if 'jsonrpc' in keys and not messages:  # a response: its error's message is not compared
            members = [(k, Pairs((ek, ev) for ek, ev in v if ek != 'message') if k == 'error' and isinstance(v, Pairs) else v)
                       for k, v in members]
        out = []
        for k, v in members:
            if '?' + k in masked:
                continue
            if (k == 'sha256' and volatile_hash) or k in MASKED or k in masked or (k == 'platform' and not audio) or (render and k in MACHINE and not audio):
                out.append((k, ('masked',)))
            elif k in RENAMED and not isinstance(v, (Pairs, list)):
                out.append((k, ('renamed', names.setdefault((k, v), len(names)))))
            elif fresh(k, v):  # by value alone: a revision's parent is the revision before
                out.append((k, ('renamed', names.setdefault(('fresh', v), len(names)))))
            else:
                out.append((k, canonical(v, audio, names, render, messages, masked)))
        return ('object', tuple(sorted(out, key=lambda kv: kv[0])))
    if isinstance(value, list):
        return ('array', tuple(canonical(v, audio, names, render, messages, masked) for v in value))
    if isinstance(value, bool):
        return ('bool', value)
    if value is None:
        return ('null',)
    if isinstance(value, Decimal):
        return ('number', value)
    if not audio and isinstance(value, str) and value.startswith('<') and '>\\' in value:
        value = value.replace('\\', '/')
    return ('string', value)


def parse(payload, audio, names, render, messages=False, masked=None):
    try:
        value = json.loads(payload.decode('utf-8'), object_pairs_hook=Pairs, parse_float=Decimal, parse_int=Decimal)
    except (ValueError, UnicodeDecodeError):
        return ('raw', payload)
    return canonical(value, audio, names, render, messages, masked)


def over_socket(events):
    """The events a socket replay compares: no polls, app grants made by apps.connect, or oversized lines."""
    app_clients = {int(e[3].split()[2]) for e in events if e[2] == b'!' and e[3].startswith(b'app ')}
    def kept(e):
        said = e[4] if e[2] == b'<' else e[3]
        return not (e[2] in (b'!', b'<') and said.startswith(b'poll ')) and not (e[2] == b'!' and said.startswith(b'restrict ') and e[1] in app_clients) and not (e[2] in (b'>', b'<') and len(said) > MESSAGE_BYTES)
    return [e for e in events if kept(e)]


def bless_socket(lines):
    """Use the comparison's per-client socket filter, including oversized lines."""
    kept = {e[0] for e in over_socket(events(lines))}
    return [line for number, line in enumerate(lines, 1) if ignored(line) or number in kept]


def notices_only(lines):
    """Project session.status results to notices for a transcript's # notices directive."""
    out = []
    for line in lines:
        if tag(line) != b'<':
            out.append(line)
            continue
        at = line.find(b'<')
        try:
            value = json.loads(line[at + 2:])
            result = value.get('result') if isinstance(value, dict) else None
            if not isinstance(result, dict) or 'audioReady' not in result or 'notices' not in result:
                out.append(line)
                continue
            value['result'] = {'notices': result['notices']}
            line = line[:at + 2] + json.dumps(value, separators=(',', ':')).encode()
        except (ValueError, UnicodeDecodeError):
            pass
        out.append(line)
    return out


def compare(expected, got, audio=False, limit=5, socket=False, messages=False, notices=False):
    """The differences between two transcripts' lines, as text; empty when equal."""
    lines, numbers = unroll(expected)
    ignored = {line.split()[2].decode() for line in lines if line.startswith(b'# ignore ') and len(line.split()) == 3}
    a_lines, b_lines = normalize(lines), normalize(got)
    if notices:
        a_lines, b_lines = notices_only(a_lines), notices_only(b_lines)
    a, b = events(a_lines, numbers), events(b_lines)
    if socket:
        a, b = over_socket(a), over_socket(b)
    def ignored_event(event):
        if event[2] != b'<' or not ignored:
            return False
        try:
            method = json.loads(event[3]).get('method')
        except (ValueError, AttributeError):
            return False
        return method in ignored
    a = [event for event in a if not ignored_event(event)]
    b = [event for event in b if not ignored_event(event)]
    out = []
    names = ({}, {})
    masked = {line.split()[2].decode() for line in lines if line.startswith(b'# mask ') and len(line.split()) == 3}
    for i in range(max(len(a), len(b))):
        if i >= len(a) or i >= len(b):
            extra = (b if i >= len(a) else a)[i]
            out.append(f'line {extra[0]}: {"unexpected" if i >= len(a) else "missing"} {show(extra)}')
            break
        x, y = a[i], b[i]
        if (x[1], x[2]) != (y[1], y[2]) or (x[2] != b'<' and x[3] != y[3]):
            out.append(f'line {x[0]}: expected {show(x)}\n        got {show(y)}')
            break  # the two have gone different ways: what follows is not comparable
        if x[2] == b'<':
            render = x[4].startswith(b'render ') or x[4].startswith(b'files ')  # hashes of audio or of files: only between runs
            u = parse(x[3], audio, names[0], render, messages, masked)
            v = parse(y[3], audio, names[1], render, messages, masked)
            if u != v:
                out.append(f'line {x[0]}: answered differently at {where(u, v)}\n   expected {show(x)}\n        got {show(y)}')
                if len(out) >= limit:
                    break
    return out


def where(u, v, at='$'):
    """The first place two canonical values differ, and what each holds there."""
    if u[0] == v[0] == 'object':
        a, b = dict(u[1]), dict(v[1])
        for k in sorted(set(a) | set(b)):
            if a.get(k) != b.get(k):
                return where(a[k], b[k], f'{at}.{k}') if k in a and k in b else f'{at}.{k}: {"only expected" if k in a else "only got"}'
        return f'{at}: duplicate fields'
    if u[0] == v[0] == 'array':
        for i, (s, t) in enumerate(zip(u[1], v[1])):
            if s != t:
                return where(s, t, f'{at}[{i}]')
        return f'{at}: {len(u[1])} items, got {len(v[1])}'
    return f'{at}: {u[1:]} got {v[1:]}'


def show(event):
    text = event[3].decode('utf-8', 'replace')
    return f'{event[1]}{event[2].decode()} {text[:400]}{"..." if len(text) > 400 else ""}'


def lines_of(path):
    with open(path, 'rb') as f:
        data = f.read()
    return data.split(b'\n')[:-1] if data.endswith(b'\n') else data.split(b'\n') if data else []


def bound(lines):
    """The seconds a transcript's '# within' line gives each run, else 300."""
    return next((float(l.split()[2]) for l in lines if l.startswith(b'# within ')), 300)


def replay(driver, fixtures, transcript, socket=False):
    """The driver's transcript of a replay, and its stderr."""
    with tempfile.TemporaryDirectory() as folder:
        out = os.path.join(folder, 'transcript')
        args = [driver] + (['--socket'] if socket else [])
        for f in fixtures:
            args += ['--fixture', f]
        within = bound(lines_of(transcript))
        try:
            proc = subprocess.run(args + [transcript], env=dict(os.environ, OSCAIRN_TRANSCRIPT=out),
                                  stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=within)
        except subprocess.TimeoutExpired:
            return [], f'{driver} did not end within {within:g} s\n'
        got = lines_of(out) if os.path.exists(out) else []
        # The Session's log lines ("oscairn: ...", what a switch could not ring out) are no failure; what they say reaches
        # clients through session.status.
        error = ''.join(l for l in proc.stderr.decode('utf-8', 'replace').splitlines(True) if not l.startswith('oscairn: '))
        if proc.returncode:
            error += f'{driver} exited with {proc.returncode}\n'
        return got, error


def transcripts(paths):
    for p in paths:
        if os.path.isdir(p):
            yield from sorted(os.path.join(p, n) for n in os.listdir(p) if n.endswith('.txt'))
        else:
            yield p


def options(argv):
    drivers, fixtures, rest = [], [], []
    i = 0
    while i < len(argv):
        if argv[i] in ('--driver', '--fixture') and i + 1 < len(argv):
            (drivers if argv[i] == '--driver' else fixtures).append(argv[i + 1])
            i += 2
        else:
            rest.append(argv[i])
            i += 1
    return drivers, fixtures, rest


def spoken(lines, transcript, socket=False):
    """What the lines answer that the transcript does not hold: {place: [error messages and hashes, in order]}. A place is
    how many compared lines come before it; one a socket leaves out has a + (over_socket)."""
    masked = {line.split()[2].decode() for line in transcript if line.startswith(b'# mask ') and len(line.split()) == 3}
    left_out = {line.split()[2].decode() for line in transcript if line.startswith(b'# ignore ') and len(line.split()) == 3}
    found, place = {}, 0

    def walk(value, machine):
        if not isinstance(value, Pairs):
            return [x for v in value for x in walk(v, machine)] if isinstance(value, list) else []
        keys = {k: v for k, v in value}
        volatile = isinstance(keys.get('json'), Pairs) and any(k in VOLATILE_JSON for k, _ in keys['json'])
        out = []
        for k, v in value:
            if k in masked or (k == 'sha256' and volatile):
                continue
            if k == 'error' and 'jsonrpc' in keys and isinstance(v, Pairs):
                out += [m for name, m in v if name == 'message']
            elif machine and k in MACHINE:
                out.append(json.dumps(v) if isinstance(v, (Pairs, list)) else v)
            else:
                out += walk(v, machine)
        return out

    every = events(normalize(lines))
    kept = {id(e) for e in over_socket(every)}
    for e in every:
        over, value = id(e) not in kept, None
        if e[2] == b'<':
            try:
                value = json.loads(e[3].decode('utf-8'), object_pairs_hook=Pairs)
            except (ValueError, UnicodeDecodeError):
                pass
        if isinstance(value, Pairs) and dict(value).get('method') in left_out:
            continue
        place += not over
        if e[4].startswith(b'poll ') or (over and socket):
            continue
        said = walk(value, e[4].startswith((b'render ', b'files ')))
        if said:
            found.setdefault(f'{place}+' if over else str(place), []).extend(said)
    return found


def read_answers(path):
    """The file record writes: a transcript's name on a line, then a line for each place in it, its answers as JSON."""
    kept, name = {}, None
    for line in lines_of(path):
        if line.startswith(b'  '):
            place, said = line.decode('utf-8').strip().split(' ', 1)
            kept[name][place] = json.loads(said)
        elif not line.startswith(b'#'):
            name = line.decode('utf-8')
            kept[name] = {}
    return kept


def against_answers(kept, got, limit=5):
    """The differences between a transcript's kept answers and a run's, as text; null is any answer, a list any of its."""
    def fits(x, y):
        return x is None or (y in x if isinstance(x, list) else x == y)

    out = []
    for place in sorted(set(kept) | set(got), key=lambda p: (int(p.rstrip('+')), p)):
        a, b = kept.get(place, []), got.get(place, [])
        if len(a) != len(b) or any(not fits(x, y) for x, y in zip(a, b)):
            out.append(f'at {place}: the C++ answered {a}\n        got {b}')
    return out[:limit]


def merged(kept, answer):
    """A kept answer with another machine's to the same line."""
    if kept is None or kept == answer or (isinstance(kept, list) and answer in kept):
        return kept
    if re.fullmatch(r'[0-9a-f]{16,}|\[.*\]|(macos|linux|windows)-\w+', answer):  # a hash, or a package's or this platform
        return None
    return (kept if isinstance(kept, list) else [kept]) + [answer]


def record(argv):
    socket, merge = '--socket' in argv, '--merge' in argv
    argv = [a for a in argv if a not in ('--socket', '--merge')]
    file, argv = value_of('--answers', argv)
    drivers, fixtures, paths = options(argv)
    if len(drivers) != 1 or not paths or not file:
        sys.exit(__doc__)
    kept = read_answers(file) if os.path.exists(file) else {}
    for path in transcripts(paths):
        name = os.path.basename(path)
        got, error = replay(drivers[0], fixtures, path, socket)
        if error:
            sys.exit(f'{path}: {error}')
        said = spoken(got, lines_of(path), socket)
        if merge:
            before = kept[name]
            for place, answers in said.items():
                if len(before[place]) != len(answers):
                    sys.exit(f'{path}: {len(answers)} answers at {place}, kept {len(before[place])}')
                before[place] = [merged(x, y) for x, y in zip(before[place], answers)]
        else:
            kept[name] = said
    with open(file, 'wb') as f:
        f.write(b'# What the C++ control layer answered to each transcript: error messages and hashes (replay.py record)\n')
        for name in sorted(kept):
            f.write(name.encode() + b'\n')
            for place, answers in kept[name].items():
                f.write(f'  {place} {json.dumps(answers, ensure_ascii=False)}\n'.encode('utf-8', 'surrogateescape'))
    return 0


def value_of(option, argv):
    """The option's value and the arguments without it; None when it is not given."""
    if option not in argv[:-1]:
        return None, argv
    i = argv.index(option)
    return argv[i + 1], argv[:i] + argv[i + 2:]


def run(argv):
    socket, messages = '--socket' in argv, '--messages' in argv
    file, argv = value_of('--answers', [a for a in argv if a not in ('--socket', '--messages')])
    drivers, fixtures, paths = options(argv)
    if not drivers or not paths:
        sys.exit(__doc__)
    answers = read_answers(file) if file else {}
    failed = 0
    for path in transcripts(paths):
        name = os.path.basename(path)
        recorded = lines_of(path)
        recorded_messages = any(line == b'# messages' for line in recorded)
        recorded_notices = any(line == b'# notices' for line in recorded)
        first = None
        problems = []
        for n, driver in enumerate(drivers):
            got, error = replay(driver, fixtures, path, socket)
            if error:
                problems.append(f'run {n + 1}: {error.strip()}')
            against, audio = (recorded, False) if first is None else (first, True)
            problems += [f'run {n + 1} against {"the transcript" if first is None else "run 1"}: {d}'
                         for d in compare(against, got, audio, socket=socket, messages=((messages and first is not None) or recorded_messages), notices=recorded_notices)]
            if file:
                if name in answers:
                    held = {place: said for place, said in answers[name].items() if not (socket and place.endswith('+'))}
                    problems += [f'run {n + 1}, {d}' for d in against_answers(held, spoken(got, recorded, socket))]
                else:
                    problems.append(f'{file} has no answers for it: replay.py record')
            first = got if first is None else first
        print(f'{"ok" if not problems else "DIFFERS"}: {name}')
        for p in problems:
            print('  ' + p.replace('\n', '\n  '))
        failed += bool(problems)
    print(f'{failed} of {len(list(transcripts(paths)))} transcripts differ')
    return 1 if failed else 0


def fill(transcript, got):
    """The transcript with the answers the driver gave (got) in place of its own."""
    if any(line == b'# notices' for line in transcript):
        got = notices_only(got)
    lines, numbers = unroll(transcript)
    out = [line for line in normalize(got) if not ignored(line)]
    ignored_methods = {line.split()[2].decode() for line in lines if line.startswith(b'# ignore ') and len(line.split()) == 3}
    def ignored_output(line):
        if tag(line) != b'<':
            return False
        try:
            method = json.loads(line[line.find(b'<') + 2:]).get('method')
        except (ValueError, AttributeError):
            return False
        return method in ignored_methods
    out = [line for line in out if not ignored_output(line)]
    answers, j = {}, 0
    for line, number in zip(normalize(lines), numbers):
        if ignored(line) or tag(line) == b'<':
            continue
        if j >= len(out) or out[j] != line:
            raise ValueError(f'line {number}: the driver went another way: {out[j][:200] if j < len(out) else b"(nothing)"}')
        j += 1
        replies = []
        while j < len(out) and tag(out[j]) == b'<':
            replies.append(out[j])
            j += 1
        answers.setdefault(number, []).append(replies)
    if j < len(out):
        raise ValueError(f'the driver wrote more than the transcript asks: {out[j][:200]}')
    masked = {line.split()[2].decode() for line in transcript if line.startswith(b'# mask ') and len(line.split()) == 3}
    def same(x, y, audio):
        return parse(x[x.find(b'<') + 2:], audio, {}, True, masked=masked) == parse(y[y.find(b'<') + 2:], audio, {}, True, masked=masked)
    old_answers = {}
    previous = None
    for number, line in enumerate(transcript, 1):
        if ignored(line):
            continue
        if tag(line) == b'<':
            if previous is not None:
                old_answers.setdefault(previous, []).append(line)
        else:
            previous = number
    result = []
    for number, line in enumerate(transcript, 1):
        if not ignored(line) and tag(line) == b'<':
            continue
        result.append(line)
        if number not in answers:
            continue
        sequences = answers[number]
        first = sequences[0]
        for other in sequences[1:]:
            if len(first) != len(other) or any(not same(x, y, False) for x, y in zip(first, other)):
                raise ValueError(f'line {number}: answered differently within its repeat')
        old = old_answers.get(number, [])
        for i, reply in enumerate(first):
            previous = old[i] if i < len(old) else None
            result.append(previous if previous is not None and same(previous, reply, True) else reply)
    return result


def bless(argv):
    socket = '--socket' in argv
    drivers, fixtures, paths = options([a for a in argv if a != '--socket'])
    if len(drivers) != 1 or not paths:
        sys.exit(__doc__)
    for path in transcripts(paths):
        got, error = replay(drivers[0], fixtures, path, socket=socket)
        if socket:
            got = bless_socket(got)
        if error:
            sys.exit(f'{path}: {error}')
        try:
            filled = fill(lines_of(path), got)
        except ValueError as e:
            sys.exit(f'{path}: {e}')
        with open(path, 'wb') as f:
            f.write(b''.join(line + b'\n' for line in filled))
        print(f'blessed: {path}')
    return 0


def self_test():
    base = [
        b'! fixture data /tmp/oscairn-replay-1',
        b'! fixture basic_synth /build/oscairn_basic_synth.clap',
        b'! session 48000 512',
        b'! startup synth /build/oscairn_basic_synth.clap',
        b'> {"jsonrpc":"2.0","id":1,"method":"params.list","params":{"node":"synth"}}',
        b'< {"jsonrpc":"2.0","id":1,"result":{"a":1,"b":[true,"/tmp/oscairn-replay-1/x"],"c":0.5}}',
        b'> {"jsonrpc":"2.0","id":2,"method":"params.list","params":{"node":9}}',
        b'< {"jsonrpc":"2.0","id":2,"error":{"code":-32001,"message":"Unknown node","data":null}}',
        b'> {"jsonrpc":"2.0","method":"notes.send","params":{"on":true,"key":60}}',
        b'<',
        b'! render 1 512',
        b'< {"silent":false,"hash":"0123456789abcdef"}',
        b'2! poll 16666667',
        b'2< [{"jsonrpc":"2.0","method":"params.changed","params":{"v":1}},{"jsonrpc":"2.0","method":"graph.changed","params":{}}]',
        b'> {"jsonrpc":"2.0","id":3,"method":"graph.get"}',
        b'< {"jsonrpc":"2.0","id":3,"result":{"nodes":[{"parameterRevision":17},{"parameterRevision":17},{"parameterRevision":18}]}}',
    ]

    def changed(old, new, at=None):
        return [line.replace(old, new) if at is None or i == at else line for i, line in enumerate(base)]

    same = {
        'another machine\'s paths': [l.replace(b'/tmp/oscairn-replay-1', b'C:\\\\Temp\\\\oscairn-replay-7').replace(b'! fixture data C:\\\\Temp\\\\oscairn-replay-7', b'! fixture data C:/Temp/oscairn-replay-7').replace(b'/build/', b'/other/') for l in base],
        'an error message reworded': changed(b'Unknown node', b'No such node'),
        'keys in another order': changed(b'"a":1,"b":[true,"/tmp/oscairn-replay-1/x"]', b'"b":[true,"/tmp/oscairn-replay-1/x"],"a":1'),
        'a number written another way': changed(b'"c":0.5', b'"c":5e-1'),
        'an audio hash, without --audio': changed(b'0123456789abcdef', b'fedcba9876543210'),
        'a comment': base[:4] + [b'# a note'] + base[4:],
        'revisions from another clock': [l.replace(b'17', b'900').replace(b'18', b'901') for l in base],
    }
    differ = {
        'an error code': changed(b'-32001', b'-32602'),
        'an error where a result was': changed(b'"result":{"a":1,"b":[true,"/tmp/oscairn-replay-1/x"],"c":0.5}', b'"error":{"code":-32603,"message":"x","data":null}'),
        'error data': changed(b'"data":null', b'"data":{"x":1}'),
        'a value': changed(b'"a":1', b'"a":2'),
        'true for 1': changed(b'"a":1', b'"a":true'),
        'a field more': changed(b'"c":0.5', b'"c":0.5,"d":0'),
        'a path elsewhere': changed(b'/tmp/oscairn-replay-1/x', b'/tmp/elsewhere/x'),
        'notifications reordered': changed(b'[{"jsonrpc":"2.0","method":"params.changed","params":{"v":1}},{"jsonrpc":"2.0","method":"graph.changed","params":{}}]',
                                           b'[{"jsonrpc":"2.0","method":"graph.changed","params":{}},{"jsonrpc":"2.0","method":"params.changed","params":{"v":1}}]'),
        'a response to a notification': changed(b'<', b'< {"jsonrpc":"2.0","id":null,"result":{}}', at=9),
        'a response missing': base[:5] + base[6:],
        'silence': changed(b'"silent":false', b'"silent":true'),
        'another client': [l.replace(b'2! poll', b'3! poll').replace(b'2< [', b'3< [') for l in base],
        'a request': changed(b'"key":60', b'"key":61'),
        'a revision that changed where it had not': changed(b'{"parameterRevision":17},{"parameterRevision":17}', b'{"parameterRevision":17},{"parameterRevision":18}'),
    }
    failures = []
    for name, lines in same.items():
        if d := compare(base, lines):
            failures.append(f'{name}: should compare equal, got {d}')
    for name, lines in differ.items():
        if not compare(base, lines):
            failures.append(f'{name}: should differ, compared equal')
    timed = [b'# mask ms', b'> {}', b'< {"ms":1}']
    if compare(timed, [timed[0], timed[1], b'< {"ms":2}']):
        failures.append('a transcript-local ms mask: should compare equal')
    if not compare(timed[1:], [timed[1], b'< {"ms":2}']):
        failures.append('ms without its mask: should differ, compared equal')
    one_sided = [b'> {}', b'< {"a":1}'], [b'> {}', b'< {"a":1,"loading":{}}']
    if compare(*([b'# mask ?loading', *lines] for lines in one_sided)):
        failures.append('a field that may be missing: should compare equal')
    if not compare(*([b'# mask loading', *lines] for lines in one_sided)):
        failures.append('a masked field only one side has: should differ, compared equal')
    ping = [b'< {"jsonrpc":"2.0","method":"apps.ping","params":{"ping":1}}', b'< {"jsonrpc":"2.0","method":"apps.ping","params":{"ping":2}}']
    if compare([b'# ignore apps.ping', ping[0]], [b'# ignore apps.ping', ping[1]]):
        failures.append('an ignored app heartbeat: should compare equal')
    if not compare([ping[0]], [ping[1]]):
        failures.append('an app heartbeat without its ignore: should differ, compared equal')
    unix = [b'! fixture synth /build/a.clap', b'> {}', b'< {"path":"/build/a.clap"}']
    windows = [b'! fixture synth D:/a/b.clap', b'> {}', b'< {"path":"\\\\?\\D:\\a\\b.clap"}']
    if d := compare(unix, windows):
        failures.append(f'a Windows path in its extended form: should compare equal, got {d}')
    unix_sub = [b'! fixture data /tmp/d', b'> {}', b'< {"path":"/tmp/d/Performances/Alpha.oscairn"}']
    win_sub = [b'! fixture data D:/tmp/d', b'> {}', b'< {"path":"D:\\\\tmp\\\\d\\\\Performances\\\\Alpha.oscairn"}']
    if d := compare(unix_sub, win_sub):
        failures.append(f'a Windows path under a fixture: should compare equal, got {d}')
    if not compare(unix_sub, win_sub, audio=True):
        failures.append('a Windows path under a fixture with --audio: should differ, compared equal')
    if not compare(base, changed(b'0123456789abcdef', b'fedcba9876543210'), audio=True):
        failures.append('an audio hash with --audio: should differ, compared equal')
    # Fresh IDs: which are equal is compared, not their values; a files answer's hashes only between runs.
    saved = [b'> {}', b'< {"id":"0123456789abcdef","info":{"revision":"00000000000000aa","parent":"0123456789abcdef"},"name":"0123456789abcdef"}',
             b'! files /x', b'< {"files":[{"path":"a","sha256":"01"},{"path":"b.json","sha256":"02","json":{"hash":"03","id":7}}]}']
    if d := compare(saved, [l.replace(b'0123456789abcdef', b'fedcba9876543210', 2).replace(b'00000000000000aa', b'00000000000000bb').replace(b'"01"', b'"09"').replace(b'"03"', b'"09"') for l in saved]):
        failures.append(f'fresh IDs and file hashes from another save: should compare equal, got {d}')
    for name, (old, new) in {'a fresh ID equal where it differed': (b'"parent":"0123456789abcdef"', b'"parent":"00000000000000aa"'),
                             'a name that looks like an ID': (b'"name":"0123456789abcdef"', b'"name":"fedcba9876543210"'),
                             'an ID that is a number': (b'"id":7', b'"id":8')}.items():
        if not compare(saved, [l.replace(old, new) for l in saved]):
            failures.append(f'{name}: should differ, compared equal')
    if not compare(saved, [l.replace(b'"02"', b'"09"') for l in saved], audio=True):
        failures.append('a file hash with --audio: should differ, compared equal')
    volatile = [b'! files /x', b'< {"files":[{"path":"installed.json","sha256":"01","json":{"permissions":["library"],"confirmed":1}}]}']
    stamped = [volatile[0], volatile[1].replace(b'"01"', b'"02"').replace(b'"confirmed":1', b'"confirmed":2')]
    if d := compare(volatile, stamped, audio=True):
        failures.append(f'a wall-clock confirmed field and its hash: should compare equal, got {d}')
    changed_permissions = [volatile[0], volatile[1].replace(b'["library"]', b'["library","system"]')]
    if not compare(volatile, changed_permissions, audio=True):
        failures.append('a persisted permission change: should differ, compared equal')
    listing = [b'! files /x', b'< {"files":[{"path":"installed.json","sha256":"01","json":{"listing":"one","permissions":["library"]}}]}']
    changed_listing = [listing[0], listing[1].replace(b'"one"', b'"two"')]
    if d := compare(listing, changed_listing):
        failures.append(f'a package listing against the transcript: should be masked, got {d}')
    if not compare(listing, changed_listing, audio=True):
        failures.append('a package listing between runs: should differ, compared equal')
    builds = [b'! files /x', b'< {"files":[{"path":"app.json","sha256":"01","json":{"builds":{"macos-arm64":"bin/gig"}}}]}']
    changed_builds = [builds[0], builds[1].replace(b'macos-arm64', b'linux-arm64')]
    if d := compare(builds, changed_builds):
        failures.append(f'a platform builds map against the transcript: should be masked, got {d}')
    if not compare(builds, changed_builds, audio=True):
        failures.append('a platform builds map between runs: should differ, compared equal')
    if not compare(base, changed(b'Unknown node', b'No such node'), messages=True):
        failures.append('an error message reworded, with --messages: should differ, compared equal')
    batch = [b'> []', b'< [{"jsonrpc":"2.0","id":1,"error":{"code":-32001,"message":"Unknown node"}}]']
    if not compare(batch, [batch[0], batch[1].replace(b'Unknown', b'unknown')], messages=True):
        failures.append('an error message reworded in a batch, with --messages: should differ, compared equal')
    status = [b'> {"id":1,"method":"session.status"}', b'< {"jsonrpc":"2.0","id":1,"result":{"audioReady":true,"notices":["one"],"ringOut":{"faded":1}}}']
    if d := compare(status, [status[0], status[1].replace(b'"faded":1', b'"faded":2')], notices=True):
        failures.append(f'# notices: unrelated ringOut state should be ignored, got {d}')
    if not compare(status, [status[0], status[1].replace(b'"one"', b'"two"')], notices=True):
        failures.append('# notices: a changed notice should differ, compared equal')
    # A transcript can opt into message assertions without making every host error deterministic.
    with tempfile.TemporaryDirectory() as folder:
        path = os.path.join(folder, 'messages.txt')
        recorded = [b'# messages', b'> {"jsonrpc":"2.0","id":1}', b'< {"jsonrpc":"2.0","id":1,"error":{"code":-32005,"message":"expected","data":null}}']
        with open(path, 'wb') as f:
            f.write(b'\n'.join(recorded) + b'\n')
        actual = [recorded[1], b'< {"jsonrpc":"2.0","id":1,"error":{"code":-32005,"message":"actual","data":null}}']
        original = replay
        def fake_replay(driver, fixtures, transcript, socket=False):
            return actual, ''
        globals()['replay'] = fake_replay
        try:
            import contextlib
            import io
            with contextlib.redirect_stdout(io.StringIO()):
                status = run(['--driver', 'fake', path])
        finally:
            globals()['replay'] = original
        if status == 0:
            failures.append('# messages: a changed recorded error message compared equal')
    # Over sockets: the server's polls, at its own ticks, and a message past the limit (no answer, the connection closed) are left out.
    long = b'> {"x":"' + b'a' * (MESSAGE_BYTES + 1 - 8) + b'"}'  # one byte past the limit
    sockets = [l for l in base if not l.startswith(b'2')] + [b'2! poll 1', b'2< []', b'2! poll 2', b'2< []']
    if d := compare(base + [long, b'< {"error":{"code":-32006}}'], sockets, socket=True):
        failures.append(f'polls and a message past the limit, over sockets: should compare equal, got {d}')
    if not compare(base, changed(b'"key":60', b'"key":61'), socket=True) or not compare(base, base[:5] + base[6:], socket=True):
        failures.append('a request or a response missing, over sockets: should differ, compared equal')
    interleaved = [b'1! poll 1', b'2! poll 1', b'1< []', b'2< []']
    if bless_socket(interleaved) != []:
        failures.append('socket blessing: interleaved clients kept a poll response')
    if bless_socket([long, b'< {"error":{"code":-32006}}']) != []:
        failures.append('socket blessing: kept an oversized request or its response')
    # Repeats: written once, compared as written out; bless fills answers in and keeps the repeat.
    once = [b'! session 48000 512', b'! repeat 3', b'> {"id":1}', b'< {"r":1}', b'! end', b'> {"id":2}', b'< {"r":2}']
    out = [b'! session 48000 512'] + [b'> {"id":1}', b'< {"r":1}'] * 3 + [b'> {"id":2}', b'< {"r":2}']
    if d := compare(once, out):
        failures.append(f'a repeat written out: should compare equal, got {d}')
    if not compare(once, out[:3] + out[5:]):
        failures.append('a repeat that happened twice, not three times: should differ, compared equal')
    if not compare(once, out[:5] + [b'> {"id":1}', b'< {"r":9}'] + out[7:]):
        failures.append('a repeat answered differently its third time: should differ, compared equal')
    try:
        if fill([l for l in once if not l.startswith(b'<')], out) != once:
            failures.append('bless: the answers were not filled in under their requests, the repeat kept')
    except ValueError as e:
        failures.append(f'bless: {e}')
    try:
        fill(once, out[:5] + [b'> {"id":1}', b'< {"r":9}'] + out[7:])
        failures.append('bless: a repeat answered differently was taken')
    except ValueError:
        pass
    notice_transcript = [b'# notices', b'> {"id":1,"method":"session.status"}', b'< {"jsonrpc":"2.0","id":1,"result":{"notices":["one"]}}']
    notice_got = [notice_transcript[1], b'< {"jsonrpc":"2.0","id":1,"result":{"audioReady":true,"notices":["one"],"ringOut":{"faded":1}}}']
    try:
        if fill(notice_transcript, notice_got) != notice_transcript:
            failures.append('bless # notices: unrelated status fields were written back')
    except ValueError as e:
        failures.append(f'bless # notices: {e}')
    try:
        multi = [b'> {}', b'< {"id":1}', b'< {"id":2}']
        if fill(multi, multi) != multi:
            failures.append('bless: multiple replies to one request were not kept')
    except ValueError as e:
        failures.append(f'bless multiple replies: {e}')
    try:
        ignored = [b'# ignore apps.ping', b'> {}', b'< {"id":1}']
        got = [b'> {}', b'< {"jsonrpc":"2.0","method":"apps.ping","params":{"ping":1}}', b'< {"id":1}']
        if fill(ignored, got) != ignored:
            failures.append('bless: an ignored notification displaced an answer')
    except ValueError as e:
        failures.append(f'bless ignored notification: {e}')
    # Kept answers: messages and hashes the comparison above leaves out, held to the C++'s and to another machine's.
    kept = spoken(base, base)
    if kept != {'6': ['Unknown node'], '10': ['0123456789abcdef']}:
        failures.append(f'answers: not what base says: {kept}')
    if against_answers(kept, kept):
        failures.append('answers: a run differs from itself')
    for name, old, new in (('a message', b'Unknown node', b'No such node'), ('a hash', b'0123456789abcdef', b'fedcba9876543210')):
        if not against_answers(kept, spoken(changed(old, new), base)):
            failures.append(f'answers: {name} changed and was let through')
    if merged('a b', 'a c') != ['a b', 'a c'] or merged(['a b', 'a c'], 'a c') != ['a b', 'a c'] or merged('0' * 64, '1' * 64) is not None:
        failures.append("answers: another machine's are not merged")
    if against_answers({'1': [['a', 'b'], None]}, {'1': ['b', 'x']}) or not against_answers({'1': [['a', 'b']]}, {'1': ['c']}):
        failures.append('answers: a merged answer is not held')
    for f in failures:
        print('FAIL: ' + f)
    print(f'{len(same) + len(differ) + 37 - len(failures)} of {len(same) + len(differ) + 37} comparison checks pass')
    return 1 if failures else 0


if __name__ == '__main__':
    command = sys.argv[1] if len(sys.argv) > 1 else ''
    if command == 'run':
        sys.exit(run(sys.argv[2:]))
    if command == 'record':
        sys.exit(record(sys.argv[2:]))
    if command == 'bless':
        sys.exit(bless(sys.argv[2:]))
    if command == 'normalize' and len(sys.argv) == 3:
        sys.stdout.buffer.write(b''.join(line + b'\n' for line in normalize(lines_of(sys.argv[2]))))
        sys.exit(0)
    if command == 'self-test':
        sys.exit(self_test())
    sys.exit(__doc__)
