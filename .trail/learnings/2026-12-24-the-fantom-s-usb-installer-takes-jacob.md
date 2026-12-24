---
title: "The FANTOM's USB installer takes Oscairn's start away first and gives it back last, so a power cut at any step is harmless"
author: Jacob
date: 2026-12-24
branch: opus-847-usb-installer
cost: { minutes: 18, tokens: 321012 }
id: l-3f20dffb
scope: repo
status: active
src: agent
touches:
  - devices/roland-fantom0/tests/fantom_usb_install.sh
  - ".github/workflows/release.yml"
---

## Decided
The installer runs from the keyboard's update mode, where nothing of ours is running, so it cannot use the trial that updates get at power-on. Instead it takes the link that starts Oscairn away before it changes anything in use and puts it back as its last step. In between the keyboard starts Roland's app. A second run finds the old system through the link set aside and finishes.

The user's content is moved out of the old system, not copied: a rename needs no room and cannot be half done. Every install by USB so ends with the content outside the system, which signed updates require.

The signature is checked when the installer is made, and the keyboard compares a SHA-256 written into the installer. A signature check on the keyboard would add nothing: the installer that would do the checking comes from the same drive.

The passphrase of the keyboard's update mode is Roland's. It is given to the build from outside and is never in the repository; without it the build leaves a plain script that no keyboard runs.

## Tried and ruled out
Writing the note that names the content folder before making the folder. A power cut between the two left a keyboard on which the installer refused to run again, because the note named a folder that was not there. The test that cuts the power before every command found it.

## Watch out
The update screen says End after a failed install too. Only the log on the drive tells.

The FANTOM-06, -07 and -08 run the same Roland app, so its hash gives the version but not the model.

Which tools the update mode has is known only in part (from the SSH installer), and whether it mounts the drive writable is not known. The installer looks for each tool first and tries to make the drive writable; without a log it still says it on the screen.

In the code: devices/roland-fantom0/usb-installer (build.py, install.sh.in), devices/roland-fantom0/tests/fantom_usb_install.sh, the USB installer step in .github/workflows/release.yml.
