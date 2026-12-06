#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-or-later
"""#23 stage 2's engine-side vectors: what the C++ worker host (WorkerHost.cpp, deleted) handed its workers in the recorded
worker tests (OSCAIRN_WORKER_TRANSCRIPT; the transcripts worker/replay.rs reads), kept as hashes per transcript
(core/engine/tests/worker-host-vectors/<target>/TEST.txt), and the Rust worker host (engine/rust/src/worker_host) held to them.

    worker_transcripts.py record VECTORS RUN... [build=B] [source=S] [tmp=T]
    worker_transcripts.py check VECTORS RUN [build=B] [source=S] [tmp=T]

Each RUN folder holds one run of one test (ctest -j1): a test process's transcripts are named PID-N.wt, so the processes pair
up by the order of their PIDs, and each process's transcripts by N. A transcript whose recorded runs are the same once
temporary paths and PIDs are blanked is deterministic (hand-driven or offline blocks): a check's must be byte for byte the
same, but for a real-time worker's, whose runs can agree by chance (a CI runner's timing), which may instead be equal as a
paced one. A transcript that does not hold to the recorded one in its place may hold to another of its process's (workers
started at once begin their transcripts in either order). Any other (paced by the clock) is compared by its request
sequence (services left out, as their number follows the clock), its shared blocks, and each node's block fields: the
events it was handed, in order, without their times, and the block lengths it saw. A transcript whose recorded runs differ
even so (a restart's timing deciding what it restores) is unstable, counted and not compared. check exits 1 on any
difference."""
import hashlib
import os
import re
import struct
import sys

TRANSPORT = 104  # sizeof(clap_event_transport_t)
CONTEXT = 16     # sizeof(oscairn_voice_budget_context_t)
FUSED = 36       # sizeof(oscairn_worker_fused)
SERVICE = 2      # OSCAIRN_WORKER_SERVICE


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


def blank_path(path):
    for root, word in ROOTS:
        if path.startswith(root):
            path = word + path[len(root):]
            break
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
            out.append((kind, node, f, events, data[start:at]))
        else:
            raise ValueError(f'unknown record {kind!r} at byte {at - 1}')
    return out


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
            node = blocks.setdefault(r[1], [b'', set()])
            node[0] += untimed(r[3])
            node[1].add(r[2][0])
    return requests, {k: (v[0], sorted(v[1])) for k, v in blocks.items()}


def view(rs, data):
    """A transcript's three hashes: its exact records, and the paced view's requests and blocks."""
    h = lambda b: hashlib.sha256(b).hexdigest()[:16]
    flat = lambda rs: b''.join(r[0] + struct.pack('<I', len(r[-1])) + r[-1] for r in rs)
    requests, blocks = loose(data)
    return (h(flat(rs)), h(flat(requests)),
            h(b''.join(struct.pack(f'<II{len(v[1])}I', k, len(v[0]), *v[1]) + v[0] for k, v in sorted(blocks.items()))))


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
            kind = 'deterministic' if len({v[0] for v in views}) == 1 else 'paced' if len({v[1:] for v in views}) == 1 else 'unstable'
            lines.append(f'{i} {k} {kind} {int(realtime(rs[0]))} ' + ' '.join(views[0]))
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
    if v[1:] == (requests, blocks) and (kind == 'paced' or rt == '1'):
        return 'paced' if kind == 'paced' else 'by chance', None  # a real-time worker whose recorded runs happened to agree
    return kind, 'requests' if v[1] != requests else 'blocks' if v[2] != blocks else 'exact records'


def check(vectors, run):
    """One run of a test against its recorded vectors. Exit 1 on any difference."""
    want = {}
    with open(vectors) as f:
        for line in f:
            if not line.startswith('#'):
                want.setdefault(int(line.split()[0]), []).append(line.split()[1:])
    got = processes(run)
    if len(got) != len(want):
        print(f'processes: {len(want)} recorded, {len(got)} now')
        return 1
    counts = {'deterministic': 0, 'by chance': 0, 'paced': 0, 'unstable': 0, 'out of order': 0}
    differ = 0
    for i, ts in enumerate(got):
        if want[i][0][0] == '*':
            counts['unstable'] += len(ts)
            continue
        entries = [e[1:] for e in want[i]]
        if len(ts) != len(entries):
            print(f'process {i}: {len(entries)} transcripts recorded, {len(ts)} now')
            differ += 1
            continue
        used = set()
        for k, t in enumerate(ts):
            v = view(records(t), t)
            kind, why = judge(entries[k], v)
            if why:
                # Workers started at once (a restart on its supervisor beside a load) may begin their transcripts in either
                # order: the transcript held to whichever recorded one, not yet matched, it is equal to.
                other = next((j for j in range(len(entries)) if j != k and j not in used and entries[j][0] != 'unstable' and not judge(entries[j], v)[1]), None)
                if other is not None:
                    used.add(other)
                    counts['out of order'] += 1
                    continue
                print(f'process {i} transcript {k} ({kind}): its {why} differ')
                differ += 1
                continue
            used.add(k)
            counts[kind] += 1
    print(f"transcripts: {counts['deterministic']} deterministic, {counts['by chance']} real time equal as paced (their recorded runs agreed by chance), "
          f"{counts['paced']} paced, {counts['unstable']} unstable, {counts['out of order']} matched out of order; {differ} differ")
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
