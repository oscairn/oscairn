# SPDX-License-Identifier: AGPL-3.0-or-later
"""Control transcripts (RFC 0049 step 3): replay them through a control layer and compare.

A transcript is what a client and the control layer said, one line each, in order. Lines are bytes:
a request may hold any byte but LF (the transports' framing).

  N> MESSAGE            a message to client N's JSON-RPC adapter (N left out for client 1; clients
                        are numbered in the order of their first line, as the recorder numbers them)
  N< RESPONSE           what it answered; "N<" alone for nothing (a notification)
  N! poll NOW           client N's notifications at NOW nanoseconds; the next "N<" line lists them
  N! restrict BITS      client N is an app's connection with those permissions
  ! fixture KEY PATH    a file or folder used, written <KEY> in every other line (<data>: the data folder)
  ! session RATE BLOCK  the control layer, empty, at that sample rate and largest block
  ! startup NAME PATH   a node from PATH, notes in, audio out, committed, the undo history cleared
  ! render BLOCKS FRAMES  each block a control tick, FRAMES of audio and a tick, then
  < {"silent":B,"hash":"H"}  whether they were all silent, and a hash of their samples
  ! env NAME VALUE      an environment variable the control layer reads, set (! unenv NAME: removed)
  ! repeat N            the lines up to "! end", answers included, happen N times in a row; their
                        answers must be the same each time (a recording has them written out)
  # TEXT                a comment

The C++ JsonRpc writes the client lines when OSCAIRN_TRANSCRIPT names a file; the host lines come from
the host (oscairn-replay). Two transcripts are equal when they have the same lines in the same order:
requests and host lines equal as bytes, responses and notifications equal as parsed JSON (key order
aside, numbers by value, true never 1), once both are normalized: the fixtures' paths written <KEY>,
error messages left out (codes, data and which call fails are compared; the wording may differ: RFC
0049, decided 2026-12-06), the values of MASKED fields left out, and those of RENAMED fields numbered
in the order they first appear in the transcript (equal values stay equal, different ones different).
Audio hashes are compared only with --audio, between runs on one machine.

  replay.py run --driver D [--driver D2]... [--fixture KEY=PATH]... TRANSCRIPT|FOLDER...
      Replays each transcript through each driver: the first driver's run is compared with the
      transcript, each later one with the first, audio included (the Rust against the C++, or a
      second run of one build for determinism).
  replay.py bless --driver D [--fixture KEY=PATH]... TRANSCRIPT...
      Writes into each transcript what the driver answers now, normalized, in place of its answers;
      its requests, host lines, comments and repeats stay as they are. Read the diff.
  replay.py normalize RAW      a recorded transcript, normalized, to stdout
  replay.py self-test          checks the comparison catches what it must and only that
"""
import json
import os
import subprocess
import sys
import tempfile
from decimal import Decimal

# Fields whose values are measured or read from a clock, never equal from run to run.
MASKED = set()
# Fields whose values are identities taken from a clock: which ones are equal is compared, not the values.
RENAMED = {'parameterRevision'}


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


def canonical(value, audio, names, render=False):
    """A value equal for equal JSON: objects as sorted pairs (duplicates kept), types tagged."""
    if isinstance(value, Pairs):
        members = [(k, v) for k, v in value]
        keys = [k for k, _ in members]
        if 'jsonrpc' in keys:  # a response: its error's message is not compared
            members = [(k, Pairs((ek, ev) for ek, ev in v if ek != 'message') if k == 'error' and isinstance(v, Pairs) else v)
                       for k, v in members]
        out = []
        for k, v in members:
            if k in MASKED or (render and k == 'hash' and not audio):
                out.append((k, ('masked',)))
            elif k in RENAMED and not isinstance(v, (Pairs, list)):
                out.append((k, ('renamed', names.setdefault((k, v), len(names)))))
            else:
                out.append((k, canonical(v, audio, names)))
        return ('object', tuple(sorted(out, key=lambda kv: kv[0])))
    if isinstance(value, list):
        return ('array', tuple(canonical(v, audio, names) for v in value))
    if isinstance(value, bool):
        return ('bool', value)
    if value is None:
        return ('null',)
    if isinstance(value, Decimal):
        return ('number', value)
    return ('string', value)


def parse(payload, audio, names, render):
    try:
        value = json.loads(payload.decode('utf-8'), object_pairs_hook=Pairs, parse_float=Decimal, parse_int=Decimal)
    except (ValueError, UnicodeDecodeError):
        return ('raw', payload)
    return canonical(value, audio, names, render)


def compare(expected, got, audio=False, limit=5):
    """The differences between two transcripts' lines, as text; empty when equal."""
    lines, numbers = unroll(expected)
    a, b = events(normalize(lines), numbers), events(normalize(got))
    out = []
    names = ({}, {})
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
            render = x[4].startswith(b'render ')
            u, v = parse(x[3], audio, names[0], render), parse(y[3], audio, names[1], render)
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


def replay(driver, fixtures, transcript):
    """The driver's transcript of a replay, and its stderr."""
    with tempfile.TemporaryDirectory() as folder:
        out = os.path.join(folder, 'transcript')
        args = [driver]
        for f in fixtures:
            args += ['--fixture', f]
        proc = subprocess.run(args + [transcript], env=dict(os.environ, OSCAIRN_TRANSCRIPT=out),
                              stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=300)
        got = lines_of(out) if os.path.exists(out) else []
        error = proc.stderr.decode('utf-8', 'replace')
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


def run(argv):
    drivers, fixtures, paths = options(argv)
    if not drivers or not paths:
        sys.exit(__doc__)
    failed = 0
    for path in transcripts(paths):
        name = os.path.basename(path)
        recorded = lines_of(path)
        first = None
        problems = []
        for n, driver in enumerate(drivers):
            got, error = replay(driver, fixtures, path)
            if error:
                problems.append(f'run {n + 1}: {error.strip()}')
            against, audio = (recorded, False) if first is None else (first, True)
            problems += [f'run {n + 1} against {"the transcript" if first is None else "run 1"}: {d}'
                         for d in compare(against, got, audio)]
            first = got if first is None else first
        print(f'{"ok" if not problems else "DIFFERS"}: {name}')
        for p in problems:
            print('  ' + p.replace('\n', '\n  '))
        failed += bool(problems)
    print(f'{failed} of {len(list(transcripts(paths)))} transcripts differ')
    return 1 if failed else 0


def fill(transcript, got):
    """The transcript with the answers the driver gave (got) in place of its own."""
    lines, numbers = unroll(transcript)
    out = [line for line in normalize(got) if not ignored(line)]
    answers, j = {}, 0
    for line, number in zip(normalize(lines), numbers):
        if ignored(line) or tag(line) == b'<':
            continue
        if j >= len(out) or out[j] != line:
            raise ValueError(f'line {number}: the driver went another way: {out[j][:200] if j < len(out) else b"(nothing)"}')
        j += 1
        if j < len(out) and tag(out[j]) == b'<':
            answers.setdefault(number, []).append(out[j])
            j += 1
    if j < len(out):
        raise ValueError(f'the driver wrote more than the transcript asks: {out[j][:200]}')
    def same(x, y, audio):
        return parse(x[x.find(b'<') + 2:], audio, {}, True) == parse(y[y.find(b'<') + 2:], audio, {}, True)
    result = []
    for number, line in enumerate(transcript, 1):
        if not ignored(line) and tag(line) == b'<':
            continue
        result.append(line)
        if number in answers:
            first = answers[number][0]
            for other in answers[number][1:]:
                if not same(first, other, False):
                    raise ValueError(f'line {number}: answered differently within its repeat: {first[:200]} then {other[:200]}')
            old = transcript[number] if number < len(transcript) and tag(transcript[number]) == b'<' else None
            result.append(old if old is not None and same(old, first, True) else first)  # an answer equal but for a clock's value stays as it was
    return result


def bless(argv):
    drivers, fixtures, paths = options(argv)
    if len(drivers) != 1 or not paths:
        sys.exit(__doc__)
    for path in transcripts(paths):
        got, error = replay(drivers[0], fixtures, path)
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
    unix = [b'! fixture synth /build/a.clap', b'> {}', b'< {"path":"/build/a.clap"}']
    windows = [b'! fixture synth D:/a/b.clap', b'> {}', b'< {"path":"\\\\?\\D:\\a\\b.clap"}']
    if d := compare(unix, windows):
        failures.append(f'a Windows path in its extended form: should compare equal, got {d}')
    if not compare(base, changed(b'0123456789abcdef', b'fedcba9876543210'), audio=True):
        failures.append('an audio hash with --audio: should differ, compared equal')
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
    for f in failures:
        print('FAIL: ' + f)
    print(f'{len(same) + len(differ) + 7 - len(failures)} of {len(same) + len(differ) + 7} comparison checks pass')
    return 1 if failures else 0


if __name__ == '__main__':
    command = sys.argv[1] if len(sys.argv) > 1 else ''
    if command == 'run':
        sys.exit(run(sys.argv[2:]))
    if command == 'bless':
        sys.exit(bless(sys.argv[2:]))
    if command == 'normalize' and len(sys.argv) == 3:
        sys.stdout.buffer.write(b''.join(line + b'\n' for line in normalize(lines_of(sys.argv[2]))))
        sys.exit(0)
    if command == 'self-test':
        sys.exit(self_test())
    sys.exit(__doc__)
