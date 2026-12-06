#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-or-later
"""#23 stage 2's engine-side comparison: the transcripts the recorded worker tests write (OSCAIRN_WORKER_TRANSCRIPT) with
the C++ worker host (WorkerHost.cpp) against those written with the Rust one (engine/rust/src/worker_host), the format
worker/replay.rs reads.

    worker_transcripts.py CPP_RUN_1 CPP_RUN_2 RUST_RUN [BUILD_FOLDER...]

Each folder holds one run of the recorded tests, in the same order, one at a time (ctest -j1): a test process's transcripts
are named PID-N.wt, so the processes pair up by the order of their PIDs, and each process's transcripts by N. A process
whose two C++ runs give the same transcripts once temporary paths and PIDs are blanked is deterministic (hand-driven or
offline blocks): its Rust transcripts must be byte for byte the same (each transcript is judged on its own), but for a
real-time worker's, whose two C++ runs can agree by chance (a CI runner's timing), which may instead be equal as paced ones.
A Rust transcript that does not hold to the C++ one in its place may hold to another of its process's (workers started at
once begin their transcripts in either order). Any other (paced by the clock) is compared by its
request sequence (services left out, as their number follows the clock), its shared blocks, and each node's block fields:
the events it was handed, in order, without their times, and the block lengths it saw. A process whose two C++ runs differ
even so (a restart's timing deciding what it restores) is unstable, counted and not compared. Exit 1 on any difference."""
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


# Temporary paths carry the test process's PID and counters (records folders, test folders), and the two builds' own
# folders (ROOTS, the arguments after the runs) differ: in each absolute path a message holds (a length, then bytes beginning
# with '/' or a drive), the builds' folders become one word and each run of digits after a temporary name one '#', the
# length set again.
PATHS = re.compile(rb'(oscairn-worker-|/osc-|oscairn-[a-z-]*-|/T/[^/\0]*?)\d[\d-]*')
ROOTS = []


def blank_path(path):
    for root in ROOTS:
        if path.startswith(root):
            path = b'<build>' + path[len(root):]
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


def judge(p, q, r):
    """What a transcript is (deterministic, by chance, paced, unstable) by its two C++ runs, and whether the Rust run's
    transcript r holds to it; with the first difference where it does not."""
    rp, rq, rr = records(p), records(q), records(r)
    if rp == rq:
        if rp == rr:
            return 'deterministic', True, None
        if realtime(rp) and loose(p) == loose(r):
            return 'by chance', True, None  # a paced worker whose two C++ runs happened to agree (a CI runner's timing)
        at = next((n for n, (u, v) in enumerate(zip(rp, rr)) if u != v), min(len(rp), len(rr)))
        return 'deterministic', False, (at, rp[at][:2] if at < len(rp) else None, rr[at][:2] if at < len(rr) else None)
    lp = loose(p)
    if lp == loose(q):
        lr = loose(r)
        return 'paced', lp == lr, None if lp == lr else ('requests' if lp[0] != lr[0] else 'blocks')
    return 'unstable', True, None  # the C++ runs differ even in their requests: nothing to hold the Rust run to


def main(cpp1, cpp2, rust):
    a, b, c = processes(cpp1), processes(cpp2), processes(rust)
    if not len(a) == len(b) == len(c):
        print(f'processes: {len(a)}, {len(b)}, {len(c)}: the runs differ')
        return 1
    counts = {'deterministic': 0, 'by chance': 0, 'paced': 0, 'unstable': 0, 'out of order': 0}
    differ = 0
    for i, (x, y, z) in enumerate(zip(a, b, c)):
        if not len(x) == len(y) == len(z):
            print(f'process {i}: {len(x)} and {len(y)} transcripts with C++, {len(z)} with Rust')
            differ += 1
            continue
        used = set()
        for k, r in enumerate(z):
            kind, ok, why = judge(x[k], y[k], r)
            if not ok:
                # Workers started at once (a restart on its supervisor beside a load) may begin their transcripts in either
                # order: the Rust one held to whichever C++ one, not yet matched, it is equal to.
                other = next((j for j in range(len(x)) if j != k and j not in used and judge(x[j], y[j], r)[1] and judge(x[j], y[j], r)[0] != 'unstable'), None)
                if other is not None:
                    used.add(other)
                    counts['out of order'] += 1
                    continue
                print(f'process {i} transcript {k} ({kind}): ' + (f'first difference at record {why[0]}: {why[1]} {why[2]}' if kind == 'deterministic' else f'its {why} differ'))
                differ += 1
                continue
            used.add(k)
            counts[kind] += 1
    print(f"transcripts: {counts['deterministic']} deterministic, {counts['by chance']} real time equal as paced (their C++ runs agreed by chance), "
          f"{counts['paced']} paced, {counts['unstable']} unstable, {counts['out of order']} matched out of order; {differ} differ")
    return 1 if differ else 0


if __name__ == '__main__':
    if len(sys.argv) < 4:
        print(__doc__)
        sys.exit(2)
    ROOTS.extend(sorted((os.fsencode(r.rstrip('/')) for r in sys.argv[4:]), key=len, reverse=True))
    sys.exit(main(*sys.argv[1:4]))
