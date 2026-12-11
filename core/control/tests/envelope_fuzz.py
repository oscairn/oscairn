# SPDX-License-Identifier: AGPL-3.0-or-later
"""The JSON-RPC envelope's differential (RFC 0049 step 4): random messages, mutated from requests and
JSON fragments, sent to two control layers by replay.py's drivers; their transcripts must be equal
(codes, IDs and data; the wording of messages may differ). Mutations include members given twice at any
depth and IDs at and past the edges of the rules. Methods are ones both answer: session.hello
and names no control layer has, so what differs is how the message was read, never a method.

  envelope_fuzz.py --driver CPP --driver RUST [--seed N] [--count N]
"""
import os
import random
import re
import sys
import tempfile

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import replay  # noqa: E402

SEEDS = [b'{"jsonrpc":"2.0","id":1,"method":"session.hello"}', b'{"jsonrpc":"2.0","id":"a","method":"no.such","params":{"x":[1,2.5e3,true,null]}}',
         b'{"jsonrpc":"2.0","method":"no.such","params":[]}', b'[{"jsonrpc":"2.0","id":0,"method":"session.hello","params":{}},{"jsonrpc":"2.0","method":"x"}]',
         b'{"jsonrpc":"2.0","id":"\\ud83d\\ude00\\u00e9\\n","method":"no.such"}',
         b'{"jsonrpc":"2.0","id":9223372036854775807,"method":"no.such","params":{"a":{"b":1,"c":[{"d":0}]}}}',
         b'[{"jsonrpc":"2.0","id":-9223372036854775808,"method":"session.hello"},{"jsonrpc":"2.0","id":"x","method":"no.such","params":{"a":1,"b":{"a":1}}}]']
# IDs at and past the rules' edges (a string or an integer in signed 64 bits, not -0, owner 2026-12-11), each put in place of an ID.
IDS = [b'0', b'-0', b'1', b'-1', b'1.0', b'1.5', b'1e3', b'1E+2', b'-0.0', b'9223372036854775807', b'9223372036854775808', b'-9223372036854775808',
       b'-9223372036854775809', b'99999999999999999999', b'null', b'true', b'[]', b'{}', b'""', b'"1"']
PIECES = [b'{', b'}', b'[', b']', b',', b':', b'"', b'\\', b'\\u', b'\\ud800', b'\\udc00', b'0', b'-', b'.', b'e', b'+', b'1e400', b'01', b' ', b'\t', b'\r',
          b'"a":1,', b'"id":1,', b'"method":"x",', b'"params":{},', b'true', b'null', b'"id"', b'"jsonrpc"', b'"2.0"', b'"method"', b'"params"', b'\xc3\xa9', b'\xff', b'\xed\xa0\x80', b'\x01', b'\x00']


def mutate(rng):
    m = bytearray(rng.choice(SEEDS))
    for _ in range(rng.randint(1, 4)):
        at = rng.randint(0, len(m))
        what = rng.random()
        if what < 0.15:  # an ID changed, or a member given twice
            m = bytearray(re.sub(rb'"id":[^,}\]]*', lambda _: b'"id":' + rng.choice(IDS), bytes(m), count=1))
        elif what < 0.25:
            members = list(re.finditer(rb'[{,]("[a-z]*":[^,{}\[\]]*)(?=[,}])', bytes(m)))
            if members:
                found = rng.choice(members)  # any object's, at any depth
                m[found.end(1):found.end(1)] = b',' + found.group(1)
        elif what < 0.5:
            m[at:at] = rng.choice(PIECES)
        elif what < 0.7 and m:
            del m[at:at + rng.randint(1, 3)]
        elif what < 0.85:
            m = m[:at]  # truncated
        else:
            m = bytearray(b'[' + bytes(m) + b',' + rng.choice(SEEDS) + b']')
    return bytes(m).replace(b'\n', b'')


def main(argv):
    drivers, _, rest = replay.options(argv)
    seed, count = 1, 4000
    for flag, value in zip(rest[::2], rest[1::2]):
        if flag == '--seed':
            seed = int(value)
        elif flag == '--count':
            count = int(value)
    if len(drivers) != 2:
        sys.exit(__doc__)
    rng = random.Random(seed)
    lines = [b'! session 48000 512']
    for _ in range(count):
        lines += [b'> ' + mutate(rng), b'<']
    with tempfile.TemporaryDirectory() as folder:
        path = os.path.join(folder, 'fuzz.txt')
        with open(path, 'wb') as f:
            f.write(b'\n'.join(lines) + b'\n')
        runs = [replay.replay(d, [], path) for d in drivers]
    for (_, error), d in zip(runs, drivers):
        if error:
            print(f'{d}: {error.strip()}')
            return 1
    differences = replay.compare(runs[0][0], runs[1][0], limit=10)
    for d in differences:
        print(d)
    print(f'{count} messages (seed {seed}): {"equal" if not differences else "DIFFER"}')
    return 1 if differences else 0


if __name__ == '__main__':
    sys.exit(main(sys.argv[1:]))
