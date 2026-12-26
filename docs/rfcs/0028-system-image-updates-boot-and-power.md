# RFC 0028: The system image: updates, boot, storage and power

Status: proposed, 2026-11-01. Required for every product Oscairn runs on as its own operating
system. Builds on the [Oscairn OS images](../../os/README.md) (Buildroot, an ARM64 QEMU image that
boots into Oscairn), device profiles ([RFC 0024](0024-device-profiles.md)) and reliability levels
([RFC 0027](0027-reliability-levels.md)).

## Progress

Checked when built and tested; the sections below say how.

- [ ] 1. A read-only system partition, with the user's data on its own (#203)
- [ ] 2. Signed A/B updates, falling back to the previous system if the new one does not start (#217 install methods and #220 user content: [the section below](#install-methods-and-user-content); the format and who signs, decided and its reader and writer built, #264: [the update package](#the-update-package); installing one [on the FANTOM](#installing-one-on-the-fantom) built, not yet run on a unit, #218, #219; on an image's partitions, not built: it needs step 1)
- [ ] 3. Factory reset that keeps or clears the user's data, as asked (#205)
  (begun: both, at the next start, and the settings by a key held at power-on, [RFC 0038](0038-diagnostics-backup-and-reset.md#as-built); left:
  a factory partition to restore from, which needs step 1)
- [ ] 4. Boot time measured and reduced to each product's target (#207)
- [ ] 5. Safe power loss: no corrupted data, checked by cutting power in tests (#209)
- [ ] 6. Power management for battery products (#210)

## Problem

The OS image boots into Oscairn and restarts it if it exits, and its next steps name signed A/B
updates. A product needs more: it must survive an update that goes wrong, a power cut in the
middle of saving, years of use without its system drifting, and, for a pedal, starting in a few
seconds. None of that is decided.

## Outcome

Every product runs the same kind of image: a read-only system that updates as a whole, the user's
data apart, a boot measured against the product's target, and power loss that loses at most what
was being saved.

## Partitions

- **System, A and B:** read-only, one running and one for the next update. Nothing writes to the
  running one.
- **User data:** Performances, Sounds, libraries, samples, settings, paired clients and
  measurements (RFC 0025): the data folder Oscairn already uses (`OSCAIRN_DATA_HOME`), on its own
  partition with a journaling file system.
- **Factory:** the factory library (RFC 0021) and the factory settings, read-only, for reset and
  reinstalling.

## Updates

- An update is a whole system image, signed by its publisher, written to the partition not
  running, then booted once on trial. If Oscairn does not reach a healthy state (the engine
  plays, the UI or web UI answers) the boot loader goes back to the previous system on its own.
- Never during a performance: offered only while nothing plays, and never applied on its own.
- Plugins and content are not part of the system image: they are packages (RFC 0006), updated
  apart, so a system update does not change a sound.
- From a USB stick, from a paired computer (RFC 0026), or downloaded when online.

### The update package

Decided by the owner on 2026-12-04 (#264). Built: the reader and the writer
(`core/package/rust/src/update.rs`), `oscairn-sign update` and `verify-update`, and installing one
on the FANTOM ([below](#installing-one-on-the-fantom)). Not built: installing one on an image.

An update is one file, `.oupdate`, in the same container as a package
([version 4](../library-archive.md#version-4)), with a manifest of its own:

| Entry | What it is |
| --- | --- |
| `library.json` | The update's manifest, below: at most 64 KiB, no key twice |
| `library.sig` | Required: one `{key, signature}`, Ed25519 over `oscairn-update-1\0` and the manifest's exact bytes. A package's signature is over another prefix, so neither is ever taken for the other |
| `blobs/<ab>/<sha256>` | Each file of the system image, whole, named by its SHA-256 |

```json
{"format": "oscairn.update", "version": 1, "release": "1.2.0", "device": "fantom-07",
 "files": [{"name": "system", "sha256": "<64 hex digits>", "size": 268435456}]}
```

- `release`: the system's version, 1 to 64 letters, digits, `.`, `-` and `_`.
- `device`: the ID of the one device profile (RFC 0024) it is for.
- `files`: 1 to 16, together at most 16 GiB, each with a `name` of its own (as plain as `release`),
  its SHA-256 and its size in bytes, not 0. Together they are the whole system for the slot not
  running; there are no deltas (they may come later). Which partition a name is written to is the
  device's, settled with its update method (#218).

A field the format does not name is refused, so a later version that adds one changes `version`.

**Reading one.** In this order, refusing at the first that fails: the signature verifies; its key is
one this device trusts for updates; the manifest is read; it is for this device; the archive holds
exactly the files listed, at their sizes. Nothing in the manifest is read before its signer is
trusted. Each file's SHA-256 is known only once its last byte is read, so an installer writes to the
slot not running and makes it the next to start only when every file has checked.
The reader reports the release; refusing an older one is the installer's (below).

**Who signs:**

- **Official images:** a project release key, held by the owner, which every device running official
  Oscairn trusts. It is not made yet; #218 needs it.
- **A third party's product:** its maker signs its images with the maker's key, which its devices
  trust. Oscairn does not sign builds it did not make.
- **The user:** may add a key of their own and install images they built. A device refuses an image
  signed by no key it trusts, and never one because its signer is not Oscairn or the maker.

Trust for updates is given apart from trust for packages (RFC 0006's scopes): trusting a plugin's
author does not let them replace the system. The reader takes the keys trusted for updates from its
caller; where the FANTOM keeps them is below.

```sh
oscairn-sign update release.key fantom-07 1.2.0 oscairn-1.2.0.oupdate system=rootfs.img
oscairn-sign verify-update oscairn-1.2.0.oupdate fantom-07 <public key>
```

### Installing one on the FANTOM

Built 2026-12-22 (#218, #219, #220), tested off the unit, **not yet run on one**: `oscairn-update`
(`core/package/rust/src/bundle.rs`), run by the bundle's `oscairn-fantom-update`, and the trial in
`oscairn-fantom-boot`. The steps for a user are in
[docs/fantom-0.md](../fantom-0.md#installing-and-updating-oscairn).

- **The package:** one file named `system`, the bundle's gzipped tar (`os/fantom-bundle.sh`), for
  device `fantom-07`.
- **Keys trusted for updates:** `*.pub` files, each one public key as `oscairn-sign key` prints it,
  in two folders: `usr/share/oscairn/update-keys` in the bundle (the official key's place; the owner
  has not made that key yet, so it is empty) and `update-keys` in the boot folder, outside every
  bundle, where a user adds a key by putting a file there.
- **Installing:** the package is checked whole; then the bundle neither running nor next is deleted
  for room, the new one unpacked beside the running one, and its name written to `update-next` in the
  boot folder. 256 MB stay free. A refusal, a full drive or a power cut leaves the running
  bundle, the link to it and the user's content as they were. Nothing of the running system changes.
- **The trial:** at the next power-on the running bundle's own boot script starts the new one in its
  place. When the engine answers, runs 60 seconds more and its UI is up, the link is moved to it.
  When not, it is stopped and the old one starts in the same boot. The link moves last, so a hang or a
  power cut during the trial leaves the next power-on to the old bundle. One try each. The kernel is
  Roland's and no update replaces it, so the old bundle's script always gets to run.
- **What came of it:** `oscairn-fantom-update status`, from `update-result` in the boot folder; each
  step is in `boot.log`. `previous` makes the bundle before the next to try.
- **An older update** (#219): one not newer than the running release, in semantic version order, is
  refused unless `--older` is given; a drive's or the network's never is. A running bundle that was
  put there by hand has no release, and any update is taken over it.
- **Where updates come from:** a USB drive (`usb`), or over HTTPS the assets of the latest release:
  `oscairn-<device>.release`, one line with the release, and `oscairn-<device>.oupdate`. The first is
  not signed and only decides whether to download; what is installed passes the checks above.
- **The user's content** must be outside the bundle first ([below](#where-the-fantoms-data-folder-should-live)):
  an update is refused while it is not. A bundle with anything mounted in it, or with content in its own
  data folder, is never deleted.

- **The screen** (#219, built 2026-12-26, tested off the unit, not yet run on one): Settings › Update, on a
  profile whose `install.update` is `bundle-swap`: look online or on a drive, install, go back. The engine's
  chroot sees neither the bundles nor the boot folder, so `system.update` passes a word through a pipe to
  `oscairn-fantom-update serve` outside it, which runs the command and leaves its answer in a file.

Left: the owner's release key; a first published update; the
data folder's move and a first update on the unit. A new bundle that changed the content's format before it
failed leaves the old one to read it: content formats must stay readable by the release before, from the
first public release on.

## Factory reset

Restores the system to the factory partition's settings and reinstalls the factory library.
It asks whether to keep the user's data (the default) or clear it; clearing it is a second
confirmation.

## Boot

Each profile states a boot target: seconds to sound for a pedal, longer for a workstation.
The path to first sound: kernel, the engine and its audio, the last Performance; the UI and the
rest load after. Plugins are prepared in the order the Performance needs them; worker processes
(RFC 0010) start in parallel. Measured on each product, on every release.

The last Performance, built 2026-11-11: the engine remembers the one last opened or saved in the
data folder (`library/last.json`) and opens it when the app asks (`performance.reopen`), once the
app has set the budget (RFC 0025), so it is admitted as any open is; the app asks as its window
opens, off its message thread, and the window shows Untitled until it has opened (not with
`--snapshot` or `--play`, nor `--in-process`, whose engine opens no Performances). One that is gone, unreadable, over the budget or
needing a plugin that is not installed leaves Untitled open, and the app says why over the screen
until OK (a notice that went by itself after 8 s could be missed at a start). An engine still
running when the app comes back keeps what it has. It opens what was saved, not edits made since:
the desktop app asks before a quit would lose them ([RFC 0030](0030-system-shell-launcher-and-navigation.md)). Until a budget is set the engine knows none, so
it opens nothing before the app has connected; the boot ordering above (the last Performance before
the UI) waits for the engine to know its budget at start. Since 2026-11-24 an engine not
started by a desktop app opens the last one itself as it starts listening (the FANTOM with the
Rust UI), admitted by the budget its device profile set (none without one);
`--startup-performance` keeps the startup Performance for measurements and tests.

The image also sets up memory for the engine (proposed in
[RFC 0025](0025-resource-budgets.md#linux)): a cgroup v2 subtree delegated to it, a locked-memory
limit (`RLIMIT_MEMLOCK`) high enough for the engine and its workers, their out-of-memory
scores, and compressed swap (zram) that apps may use and the engine and workers may not.
Built (RFC 0025 step 10): `oscairn-session` makes two subtrees, `oscairn-audio` for the engine and
its workers and `oscairn` for the UI and the apps, enables the memory controller for them and
passes each its path in `OSCAIRN_CGROUP` (the engine then moves itself into `engine/` and puts each
worker in `workers/<pid>`; the UI moves into `shell/` and puts each app in `apps/<app>`); the app passes the profile's reliability level in
`OSCAIRN_RELIABILITY`, at which the engine and workers lock their memory and set their
out-of-memory scores. `oscairn-session` sets `RLIMIT_MEMLOCK` to unlimited before it starts the
app, so the engine and its workers inherit it, and reports it on the console, which the boot
test checks. It turns on zram at half the RAM's size, once the engine, its workers, the UI and the
session's own processes are kept out of swap.

## Power loss

Saving is already atomic (written beside, then renamed into place); the data partition's
journal and syncing after each save make it survive a cut. Tests cut power during saves,
installs and updates, and check that what was saved before is intact and that nothing half
written is shown.

## Power management

For battery products (RFC 0024's `power`): plugins that sleep (CLAP sleep) and Performances at
rest let the cores slow down; the screen dims; a warning before the battery runs out leaves time
to save. Never at the cost of a missed audio deadline: the cores reserved for audio keep their
speed while anything sounds.

## Install methods and user content

Added 2026-11-27 for #217 and #220. What exists or is decided is stated; the rest is marked open.

### What a profile says

A device profile (RFC 0024) has an `install` block with four fields, all required when the block
is there; a profile without it states nothing (`hosts/standalone/Profile.h`, `Profile::Install`):

| Field | Values | Meaning |
| --- | --- | --- |
| `method` | `desktop`, `app-and-boot-hook`, `image` | How Oscairn gets onto the device |
| `update` | `none`, `bundle-swap`, `ab` | How it is updated |
| `systems` | `1`, `2` | How many systems the device holds at once; `ab` needs 2 |
| `userData` | `with-system`, `separate` | Whether the user's content lives inside what an update replaces, or apart from it |

- **`desktop`:** the app on a computer, installed by the user (an installer is #292, not built).
  The data folder is the platform's, outside the app: `separate`. Oscairn does not update
  itself: `none`. The desktop profile says `desktop`, `none`, 1, `separate`.
- **`app-and-boot-hook`:** an app with a userland of its own that runs beside the product's own
  system, started by a line the owner adds to the product's start script, ahead of its own. The
  FANTOM's, the first and so far the only one: its profile says `app-and-boot-hook`,
  `bundle-swap`, 2, `with-system`. Its install and update, as they are done today, are in
  [docs/fantom-0.md](../fantom-0.md#installing-and-updating-oscairn).
- **`image`:** a whole system image written to the device, which is the product's system
  (the images in `os/`). Not yet in a profile: the QEMU and EVK images exist, but nothing
  updates them and their data folder is on the one root file system, so their profiles will say
  `image`, `none`, 1, `with-system` when a step needs them to.
- **`bundle-swap`:** a new system unpacked beside the running one, switched to, and the old one
  deleted once the new one is confirmed. It needs room for two, which is what `systems` states.
  Signed, and tried at power-on before the link is switched ([above](#installing-one-on-the-fantom)),
  once the unit's data folder is outside the bundle; until then by hand, unsigned, as it was.
- **`ab`:** the signed A/B update above (Updates). Its package and who signs it are
  decided (#264, [the update package](#the-update-package)); installing one on partitions is not built (#218).

Open: a device installed through debug pins or another flashing path (the issue named it): no
such device is in the lineup yet, so no value for it; it is added to `method` with the first
device that needs it, with the steps of its install written down as the FANTOM's are. Also open:
whether `systems` should say how much room (a size) rather than how many, once a device has too
little for a whole second copy; and whether a client shows the block (Settings' About page could;
not now).

### What is user content

User content is everything the user made, bought or chose, which an update must keep. All of it
is in the data folder (`OSCAIRN_DATA_HOME`; [RFC 0037](0037-storage-and-file-transfer.md) has
the layout): Performances and Sounds (`Performances/`, `Sounds/`), Setlists (`Setlists/`), the
library, its index and user file (`Libraries/`, `library/`), imported samples (`assets/`),
settings (`audio.json`, `controllers.json`, and the files beside them), recordings
(`recordings/`), installed packages and their stores (`Plugins/`, `packages.json`,
`preinstalled.json`), what was learned (`measurements.json`), and trust and repository settings
(`Keys/`, `trust.json`, `Repositories/`, `repositories.json`). On the FANTOM two files choosing
how the next power-on starts (`roland-first` and the others in `/home/root/oscairn-boot`) are
the owner's choices too, and already outside every bundle.

Not user content: the programs, plugins that came with the system, the profile built into the
programs, the files in `etc/default` (written from the profile at build time), logs and running
state (`var/oscairn`, on the FANTOM). An update replaces these.

### The rule

**An update replaces the system only.** Nothing in an install or update path deletes, rewrites
or moves a file of user content; what must change in it (a format step) is done by the engine
after the update, on its own copy-then-rename, as a save is. A device whose data is not apart
from the system (`userData` `with-system`) carries the folder across by copying it before the
old system goes, and may delete the old system only after the copy was compared and the new
system ran.

### Where the FANTOM's data folder should live

Today it is inside the bundle (`root/.local/share/oscairn`: the engine runs with `HOME=/root` in
the chroot) and each install copies it, 2.6 GB on the test unit. That is why a second bundle
costs a copy, why a bundle's deletion deletes the data in it, and why two bundles
that both ran diverge.

**It should live in one folder outside every bundle that every bundle uses**, and the name for
it is the existing `/home/root/oscairn-data`: it is empty on the unit today and no script or
program of Oscairn reads or writes it, so it can be taken for this without moving anything.
With that, an update is a new bundle and a switch of the link, and the profile says `separate`.

The mount is built (2026-12-22); the move of a unit's data is not done. The chroot sees only the bundle: a link to
`/home/root/oscairn-data` would point at nothing inside the chroot, and the engine's
`OSCAIRN_DATA_HOME` is read there. The way that works is a bind mount of the outside folder on
the bundle's `root/.local/share/oscairn`, made by `start-chroot.sh` (as it mounts `/proc` and
the rest) when the file `data-folder` in the boot folder names one, and unmounted first by
`stop-chroot.sh`. Without the file the layout is as it was. The start is refused when the named folder
is not there, or when the bundle's own folder holds content, which the mount would hide (an empty
library on the next start). A bundle deleted by hand with the mount still up would take the
content with it: `oscairn-update` refuses that, `rm` does not. What is left needs the owner: the one
move of a unit's data, by hand, a rename within one file system
([the steps](../fantom-0.md#the-data-folder-outside-the-bundle)); then the profile's `userData` becomes
`separate` and the by-hand install steps lose the copy.

What is built for #220 is the test (`devices/roland-fantom0/tests/fantom_start.sh`) that the
start, stop and restart scripts leave the data folder as it was (names, contents, inodes and
modification times), and that the copy-based install gives a new bundle's start the same content
as the old one's, with the old bundle's data deleted afterward. Since 2026-12-22 also: the mount's pair
of scripts with a stand-in `mount`, and every way a trial can end, over a filled data folder
(`devices/roland-fantom0/tests/fantom_update.sh`), and every install and refusal over one
(`core/package/rust/tests/bundle.rs`).

## Open questions

- Whether the UI process moves off X11 to a direct display path for faster boot (the OS README
  already keeps that open).

## Ruled out

- **Updating files in place on a running system.**
- **Updates applied without the user's say**, or while playing.
