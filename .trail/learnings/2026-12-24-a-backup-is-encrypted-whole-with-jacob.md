---
title: "A backup is encrypted whole with a key of its own, and a restored one's packages are only listed until the user installs them"
author: Jacob
date: 2026-12-24
branch: opus-149-backup-remainder
cost: { minutes: 101, tokens: 517509 }
id: l-06424d7c
scope: repo
status: active
src: agent
touches:
  - core/control/tests/vectors/answers.txt
  - ui/SETTINGS-APP.md
  - docs/control-protocol.md
  - docs/library-archive.md
  - docs/rfcs/0038-diagnostics-backup-and-reset.md
  - ui/src/settings_available.rs
  - ui/src/settings_backup.rs
  - ui/src/tests/settings_backup.rs
  - ui/src/tests/settings_fake.rs
  - ui/src/tests/settings_second.rs
---

## Decided
- The passphrase opens one sealed blob that holds the backup's own random key and the manifest; every other blob is sealed with that key. Argon2 is slow on purpose, so it runs once per backup, not per file, and a changed file costs only itself on the next backup.
- Sealing is deterministic: a blob's name and key come from the backup's key and the contents' hash. The same file gives the same blob, so bringing a backup up to date still writes only what changed, and no hash of the user's files shows on the drive.
- An encrypted backup is brought up to date only encrypted and with its own passphrase. Falling back to a plain one would put the user's music in the open without a word.
- What still shows is the number of blobs, their sizes and dates. The screen says so; sizes are not padded.
- Packages a restored backup names are not fetched by the restore. Its repositories are only known here after the next start puts it in place, so the names are kept until then and the user installs them with one action, each only from the repository it came from. The names are the backup's, so untrusted: another repository offering the same ID is not a match.

In the code: `core/package/rust/src/backup/sealed.rs`, `restored-packages.json` in the data folder, `system.restorePackages`, `ui/src/settings_available.rs` (`wanted`, `batch`); the format is in `docs/library-archive.md`, "Encrypted".

## Tried and ruled out
- Damaging an encrypted backup byte by byte in a test: each try runs Argon2, which took over five minutes in a debug build. One damage per blob is enough.

## Watch out
- `answers.txt` is numbered by place, so a line added to a transcript moves the later ones and `replay.py record --merge` stops. Record that one transcript without `--merge`, then read the diff: old answers must only move, and a value kept as null or a list for other platforms must be put back.
- A wrong passphrase typed for one backup must be forgotten when another is chosen, or it is sent as the passphrase of a plain backup's keys.
