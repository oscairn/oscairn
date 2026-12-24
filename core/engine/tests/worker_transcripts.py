#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-or-later
"""#23 stage 2's engine-side vectors: what the C++ worker host (WorkerHost.cpp, deleted) handed its workers in the recorded
worker tests (OSCAIRN_WORKER_TRANSCRIPT; the transcripts worker/replay.rs reads), kept as hashes per transcript
(core/engine/tests/worker-host-vectors/<target>/TEST.txt), and the Rust worker host (engine/rust/src/worker_host) held to them.

    worker_transcripts.py record VECTORS RUN... [build=B] [source=S] [tmp=T]
    worker_transcripts.py check VECTORS RUN [build=B] [source=S] [tmp=T]

Each RUN folder holds one run of one test: a test process's transcripts are named PID-N.wt. A transcript whose recorded runs
are the same once temporary paths and PIDs are blanked is deterministic (hand-driven or offline blocks): a check needs one that
is byte for byte the same, or, for a real-time worker's, whose runs can agree by chance (a CI runner's timing), one equal as a
paced one. Any other (paced by the clock) is compared by its request sequence (services left out, as their number follows the
clock), its shared blocks, and each node's block fields: the events it was handed, in order, without their times (one run's may
stop short of the other's, where the test's end is the clock's), and the block lengths it saw. A transcript whose recorded runs
differ even so (a restart's timing deciding what it restores) is unstable and not compared.

The vectors were recorded from the C++ tests, which are deleted; the Rust ports (core/control/rust/tests) make the
transcripts now, in another order and with more of their own, so a check holds when each recorded one is among the run's, and
says how many more the run has. The recorded transcripts that no port drives went with the C++ tests: 8 of each plugin-
groups', 11 of worker-recovery's (7 were unstable on macOS), 1 of worker-host's and of voice-extension-workers', and all of
midi-effects-hosts, shared-engine-hosts, voice-budget-workers and Windows (whose ports are for POSIX so far). In the plugin-
groups', a shared host's nodes are destroyed in load order, as Rust does: the C++ graph kept them in a std::map, whose
teardown order is the standard library's (GNU's the reverse, one libc++'s a walk of the tree), so those lines' request hashes
are restated for that order and held as paced. check exits 1 on any difference."""
import hashlib
import os
import re
import struct
import sys

TRANSPORT = 104  # sizeof(clap_event_transport_t)
CONTEXT = 16     # sizeof(oscairn_voice_budget_context_t)
FUSED = 36       # sizeof(oscairn_worker_fused)
SERVICE = 2      # OSCAIRN_WORKER_SERVICE
RECONFIGURE = 28 # OSCAIRN_WORKER_RECONFIGURE: a node, the rate and, for a change of the rendering mode, that (14 bytes in all)


def processes(folder):
    """The folder's transcripts, by process (in PID order), each process's in the order they were made."""
    by = {}
    for name in os.listdir(folder):
        m = re.fullmatch(r'(\d+)-(\d+)\.wt', name)
        if m:
            by.setdefault(int(m.group(1)), []).append((int(m.group(2)), os.path.join(folder, name)))
    return [[open(p, 'rb').read() for _, p in sorted(files)] for _, files in sorted(by.items())]


# Temporary paths carry the test process's PID and counters (records folders, test folders), and the build, source and
# temporary folders (ROOTS, the word=folder arguments) differ between machines: in each absolute path a message holds (a
# length, then bytes beginning with '/' or a drive), those folders become a word and each run of digits after a temporary
# name one '#', the length set again.
PATHS = re.compile(rb'(oscairn-worker-|/osc-|oscairn-[a-z-]*-|(?:/T/|<tmp>/)[^/\0]*?)\d[\d-]*')
ROOTS = []
# On Linux a worker's folder has a random name and is the worker's part of it (#648); the vectors were recorded before.
OWN = re.compile(rb'(oscairn-worker-\d+-\d+)-[0-9a-f]{16}/own(?![^/])')

# The tests' delay was Oscairn's own plugin when the vectors were recorded, and is a fixture since (#441).
MOVED = {
    b'<build>/plugins/oscairn-test-delay.clap': b'<build>/plugins/oscairn-delay.clap',
}


def blank_path(path):
    for root, word in ROOTS:
        if path.startswith(root):
            path = word + path[len(root):]
            break
    path = OWN.sub(rb'\1', MOVED.get(path, path))
    return PATHS.sub(lambda m: m.group(1) + b'#', path)


def blank(message):
    out, at = bytearray(), 0
    while at < len(message):
        if at + 4 < len(message) and (message[at + 4:at + 5] == b'/' or message[at + 5:at + 7] == b':/' or message[at + 4:at + 8] == b'\\\\?\\'):
            n = struct.unpack_from('<I', message, at)[0]
            path = message[at + 4:at + 4 + n]
            if 0 < n <= len(message) - at - 4 and all(32 <= c < 127 for c in path):
                path = blank_path(path)
                out += struct.pack('<I', len(path)) + path
                at += 4 + n
                continue
        out.append(message[at])
        at += 1
    return bytes(out)


def records(data):
    """The transcript's records: (kind, fields...)."""
    at = data.index(b'\n') + 1
    out = []
    u32 = lambda: struct.unpack_from('<I', data, at)[0]
    while at < len(data):
        kind = data[at:at + 1]
        at += 1
        if kind == b'I':
            out.append((kind, data[at:at + 13]))
            at += 13
        elif kind in (b'S', b'A'):
            n = u32()
            out.append((kind, blank(data[at + 4:at + 4 + n])))
            at += 4 + n
        elif kind == b'F':
            header = struct.unpack_from('<Q10I', data, at)
            n = 8 + 40 + 8 + 8 * min(header[5], 4096)
            out.append((kind, data[at:at + n]))
            at += n
        elif kind == b'B':
            node, sequence = struct.unpack_from('<II', data, at)
            f = struct.unpack_from('<12I', data, at + 8)
            start = at
            at += 8 + 48
            transport = data[at:at + TRANSPORT] if f[2] else b''
            at += TRANSPORT if f[2] else 0
            at += CONTEXT * min(f[8], 64) + FUSED * min(f[10], 64)
            events = data[at:at + 64 * f[1]]
            at += 64 * f[1]
            used = u32()
            at += 4 + used
            planes = u32()
            at += 4 + planes * 4 * f[0]
            block = bytearray(data[start:at])
            if f[2]:
                block[56 + 20:56 + 24] = bytes(4)  # the transport's padding after its flags: 0 from the C++, any value from Rust
            out.append((kind, node, f, events, bytes(block)))
        else:
            raise ValueError(f'unknown record {kind!r} at byte {at - 1}')
    return started_offline(out)


def started_offline(rs):
    """A real-time worker told before its first block to render offline, as one started offline: the C++ host started an offline
    graph's workers so, and the engine now tells them once the plugin is loaded, as a DAW changes the mode (#301). The request
    goes, with the answers to the worker's own requests during it (a plugin that has clap.render activates again and reserves
    its memory again)."""
    told = next((i for i, r in enumerate(rs) if r[0] == b'B' or r[0] == b'S' and r[1][:1] == bytes([RECONFIGURE]) and len(r[1]) == 14), None)
    if told is None or rs[told][0] == b'B' or rs[told][1][-1:] != b'\1' or not realtime(rs):
        return rs
    after = told + 1
    while after < len(rs) and rs[after][0] == b'A':
        after += 1
    return [(r[0], r[1][:-1] + b'\1') if r[0] == b'I' else r for r in rs[:told]] + rs[after:]


def realtime(rs):
    """Whether the worker renders in real time (its Init's mode byte 0), paced by the clock as the test runs."""
    return any(r[0] == b'I' and r[1][-1:] == b'\0' for r in rs)


def untimed(events):
    """A block's events with their header times zeroed (bytes 4 to 8 of each)."""
    return b''.join(events[i:i + 4] + b'\0\0\0\0' + events[i + 8:i + 64] for i in range(0, len(events), 64))


def loose(data):
    """What a paced test's transcript is compared by."""
    requests, blocks = [], {}
    for r in records(data):
        if r[0] in (b'S', b'A') and not (r[0] == b'S' and r[1][:1] == bytes([SERVICE])):
            requests.append(r)
        elif r[0] == b'I':
            requests.append(r)
        elif r[0] == b'F':
            requests.append((r[0], r[1][:36] + bytes(8) + r[1][44:]))  # request and done: the blocks handed before a restart
        elif r[0] == b'B':
            node = blocks.setdefault(r[1], [[], set()])
            if r[3]:
                node[0].append(untimed(r[3]))
            node[1].add(r[2][0])
    return requests, {k: (v[0], sorted(v[1])) for k, v in blocks.items()}


def view(rs, data):
    """A transcript's exact records' hash and the paced view's requests' hash, and its blocks: per node (NODE:LENGTHS:HASHES,
    '/' between nodes) the block lengths it saw and a running hash of its events after each block that had any."""
    h = lambda b: hashlib.sha256(b).hexdigest()[:16]
    flat = lambda rs: b''.join(r[0] + struct.pack('<I', len(r[-1])) + r[-1] for r in rs)
    requests, blocks = loose(data)
    nodes = []
    for k, (events, lengths) in sorted(blocks.items()):
        running, hashes = hashlib.sha256(), []
        for e in events:
            running.update(e)
            hashes.append(running.hexdigest()[:8])
        nodes.append(f"{k}:{','.join(map(str, lengths))}:{'.'.join(hashes)}")
    return h(flat(rs)), h(flat(requests)), '/'.join(nodes) or '-'


def same_blocks(a, b):
    """Whether two transcripts' blocks agree: the same nodes, each with the same block lengths and events, but where a
    real-time test's end is the clock's (a loop that ends a stretch after a restarted host is back): one node's events may
    be the start of the other's, if it has any."""
    x, y = a.split('/'), b.split('/')
    if a == b:
        return True
    if '-' in (a, b) or len(x) != len(y):
        return False
    for m, n in zip(x, y):
        m, n = m.split(':'), n.split(':')
        if m[:2] != n[:2]:
            return False
        p, q = sorted((m[2].split('.') if m[2] else [], n[2].split('.') if n[2] else []), key=len)
        if q[:len(p)] != p or (q and not p):
            return False
    return True


def longest(views):
    """The view whose blocks the others' agree with and hold the most events of: what a paced transcript is recorded as."""
    return max(views, key=lambda v: len(v[2]))


def paced(views):
    """Whether views agree as paced ones: the same requests, and blocks that agree with the one holding the most."""
    top = longest(views)
    return all(v[1] == top[1] and same_blocks(v[2], top[2]) for v in views)


def record(out, runs):
    """Vectors from several runs of one test: per process and transcript, what it is and its hashes."""
    runs = [processes(r) for r in runs]
    if len({len(r) for r in runs}) != 1:
        print(f'processes: {[len(r) for r in runs]}: the runs differ, record again')
        return 1
    lines = [f'# {len(runs)} runs; process transcript kind realtime exact requests blocks']
    for i, ps in enumerate(zip(*runs)):
        if len({len(p) for p in ps}) != 1:
            lines.append(f'{i} * unstable')  # the runs started different numbers of workers: nothing to hold a check to
            continue
        for k, ts in enumerate(zip(*ps)):
            rs = [records(t) for t in ts]
            views = [view(r, t) for r, t in zip(rs, ts)]
            kind = 'deterministic' if len({v[0] for v in views}) == 1 else 'paced' if paced(views) else 'unstable'
            lines.append(f'{i} {k} {kind} {int(realtime(rs[0]))} ' + ' '.join(longest(views) if paced(views) else views[0]))
    with open(out, 'w') as f:
        f.write('\n'.join(lines) + '\n')
    print(f'{out}: ' + ', '.join(f'{sum(f" {k}" in l for l in lines)} {k}' for k in ('deterministic', 'paced', 'unstable')))
    return 0


def judge(entry, v):
    """Whether a transcript with hashes v holds to the recorded entry (kind, realtime, exact, requests, blocks): the kind it
    held as, and what differs where it does not."""
    kind, rt, exact, requests, blocks = entry
    if kind == 'unstable' or (kind == 'deterministic' and v[0] == exact):
        return kind, None
    if v[1] == requests and same_blocks(v[2], blocks) and (kind == 'paced' or rt == '1'):
        return 'paced' if kind == 'paced' else 'by chance', None  # a real-time worker whose recorded runs happened to agree
    return kind, 'requests' if v[1] != requests else 'blocks' if not same_blocks(v[2], blocks) else 'exact records'


def check(vectors, run):
    """One run of a test against its recorded vectors: a transcript of its own for each. Exit 1 on any that has none."""
    with open(vectors) as f:
        want = [line.split() for line in f if not line.startswith('#')]
    want = [w for w in want if w[1] != '*' and w[2] != 'unstable']
    left = [view(records(t), t) for ts in processes(run) for t in ts]
    counts = {'deterministic': 0, 'by chance': 0, 'paced': 0}
    differ = 0
    # The byte for byte ones first: a paced one must not take what a deterministic one needs.
    for exact in (True, False):
        for w in list(want):
            i = next((i for i, v in enumerate(left) if (v[0] == w[4] if exact else judge(w[2:], v)[1] is None)), None)
            if i is not None:
                counts[judge(w[2:], left.pop(i))[0]] += 1
                want.remove(w)
    for w in want:
        near = next((v for v in left if v[1] == w[5]), None)
        print(f"process {w[0]} transcript {w[1]} ({w[2]}): {'the ' + judge(w[2:], near)[1] + ' differ' if near else 'no transcript has its requests'}")
        differ += 1
    print(f"transcripts: {counts['deterministic']} deterministic, {counts['by chance']} real time equal as paced (their recorded runs agreed by chance), "
          f"{counts['paced']} paced, {len(left)} more of the run's own; {differ} differ")
    return 1 if differ else 0


if __name__ == '__main__':
    args = sys.argv[1:]
    roots = [a for a in args[2:] if a.split('=', 1)[0] in ('build', 'source', 'tmp') and '=' in a]
    runs = [a for a in args[2:] if a not in roots]
    if len(args) < 3 or args[0] not in ('record', 'check') or not runs or (args[0] == 'check' and len(runs) != 1):
        print(__doc__)
        sys.exit(2)
    for word, root in (a.split('=', 1) for a in roots):
        root = os.fsencode(root.rstrip('/\\'))
        back = root.replace(b'/', b'\\')
        ROOTS.extend((r, b'<' + os.fsencode(word) + b'>') for r in {root, back, b'\\\\?\\' + back})
    ROOTS.sort(key=lambda r: len(r[0]), reverse=True)
    sys.exit(record(args[1], runs) if args[0] == 'record' else check(args[1], runs[0]))
