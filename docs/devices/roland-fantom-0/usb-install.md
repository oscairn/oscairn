# Installing Oscairn on a FANTOM-07 from a USB drive

These steps take a FANTOM-07 from Roland's system to Oscairn with a USB flash drive: no network adapter, no SSH and
no commands. The same steps reinstall Oscairn or install another version over it, and keep what you made in it.

> **State, December 24, 2026.** Tested off the instrument only: with Roland's real 1.08 and 1.50 files, on a computer.
> Nobody has run it on a keyboard yet, and no release holds it yet. Oscairn itself has not been tried on System
> Program 1.50 ([what is known](../../supported-devices.md#roland-system-program-versions)).

Oscairn is alpha software. Installing it is at your own risk, without warranty ([`LICENSE`](../../../LICENSE)). FANTOM
is a trademark of Roland; Oscairn is not affiliated with or endorsed by Roland.

## What you need

- **A FANTOM-07.** Not a FANTOM-06 or FANTOM-08: they run the same Roland software, so the installer cannot tell them
  apart and does not stop you, but Oscairn has no panel map for them.
- **Roland System Program 1.08 or 1.50.** Look under MENU › SYSTEM › INFO. The installer refuses any other version. If
  yours is older, update it with Roland's own update first.
- **A USB flash drive** of 1 GB or more, formatted as FAT32 (MS-DOS), and a computer to copy to it. Formatting
  erases the drive.
- **About 450 MB free** in the keyboard's system memory. The installer checks.
- **The installer:** `oscairn-<version>-fantom-0-usb.zip` from an
  [Oscairn release](https://github.com/oscairn/oscairn/releases).

## Install

1. Save your work on the keyboard, and back it up to another USB drive with Roland's BACKUP.
2. Unzip the installer and copy its **files**, not the folder, to the top level of the drive:

   ```text
   update_fntm0
   oscairn-system.tar.gz
   README.txt
   SHA256SUMS
   ```

   Take any other update off the drive first (`_DATA_FNTM0`, `FNTM0_UPA.BIN`). Eject the drive properly.
3. Turn the keyboard off and put the drive into **USB MEMORY**.
4. Hold **WRITE** while you turn the keyboard on, until the update screen appears.
5. Wait for `Update (board1) End`, and do not turn the keyboard off before it. The screen says `End` after a failed
   install too, so it does not tell you whether it worked.
6. Turn the keyboard off and take the drive out. **Do not put it into EXT DEVICE.** Roland's own updates have a second
   stage there; this one has none.
7. On the computer, open `OSCAIRN-INSTALL.txt` on the drive. It ends with `OSCAIRN INSTALL OK`, or with
   `OSCAIRN INSTALL FAILED` and the reason ([below](#when-it-fails)).
8. Turn the keyboard on. Oscairn starts.

## Going back to Roland's app

Roland's system stays on the keyboard. The installer changes one of its files, the start script, by one line, and keeps
the original beside it.

- **For one start:** press **TEMPO** while the FANTOM picture shows at power-on. Press it then; do not hold it from
  before you turn the keyboard on.
- **From Oscairn:** Settings › About › Roland's system, then turn the keyboard off and on. That start is Roland's.
- **By itself:** when Oscairn did not finish starting, the next power-on starts Roland's app
  ([the details](../../fantom-0.md#starting-at-power-on)).
- **For good:** there is no uninstaller yet. Installing Roland's System Program again is expected to put back Roland's
  start script, and the keyboard then starts Roland's app every time. Oscairn's files stay, unused. Not tried.

## Installing again, or another version

Follow the same steps. The installer replaces Oscairn's system and keeps:

- your Performances, Setlists, Libraries, plugins, settings and recordings. They are in a folder of their own,
  `/home/root/oscairn-data`. If an earlier install had them inside Oscairn's system, they are moved there, not copied;
- the files that choose how the keyboard starts, and the start log, in `/home/root/oscairn-boot`;
- everything of Roland's.

The old Oscairn system is deleted, with its logs. An update that was waiting to be tried is dropped. A Roland System
Program update takes Oscairn's line out of the start script; install Oscairn again after it to get the line back.

If the power goes during an install, turn the keyboard on as usual: it starts Roland's app, or the Oscairn you had.
Your content is safe. Then install again from step 3.

## When it fails

`OSCAIRN-INSTALL.txt` says why, and whether anything was changed. Everything is checked before the first change, so
nearly every failure leaves the keyboard as it was.

| The log says | What to do |
| --- | --- |
| this keyboard's System Program is not version 1.08 or 1.50 | Install one of these with Roland's own update, then try again |
| oscairn-system.tar.gz is damaged or from another installer | Copy all the files again from one zip, and eject the drive properly. Another drive may help |
| oscairn-system.tar.gz is not on the drive | Copy the files themselves to the top level, not the folder |
| Roland's start script (go.sh) was changed by something else | Another modification is installed. Installing Roland's System Program again should put the script back |
| not enough space | The log says how much is needed and how much is free |
| both … and … hold content | There are two sets of Oscairn content, and the installer does not choose. Ask in an [issue](https://github.com/oscairn/oscairn/issues) |
| anything else | Open an [issue](https://github.com/oscairn/oscairn/issues) with the file attached |

**There is no `OSCAIRN-INSTALL.txt`:** the installer did not start, or could not write to the drive. Check that the
drive is FAT32, is not write-protected, and has `update_fntm0` at its top level.

## What is checked, and what is not

- **When the installer is made,** the signature of the Oscairn system in it is checked against the release key, and the
  system's SHA-256 is written into the installer.
- **On the keyboard,** before anything is written: the SHA-256 of Roland's app (which tells the System Program version)
  and of the start script, the SHA-256 of the Oscairn system on the drive, where your content is, and the free space.
- **Not checked on the keyboard:** a signature. The keyboard runs whatever installer the drive holds, so only use one
  from Oscairn's releases, and compare the zip's SHA-256 with the release's `SHA256SUMS-fantom-0.txt`.

How it is built: [releasing](../../releasing.md#the-fantom-0s-usb-installer). The source is in
[`devices/roland-fantom0/usb-installer`](../../../devices/roland-fantom0/usb-installer).
