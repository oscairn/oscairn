#!/bin/sh
# SPDX-License-Identifier: AGPL-3.0-or-later
# The website's screenshots (oscairn.org), drawn by the Rust UI headless: no window, no audio, no MIDI, no engine.
#
#   sh ui/web-shots.sh [folder]        (default: ui/target/web-shots)
#
# src/tests/web_shots.rs drives the shell through a fake engine that answers for one Performance, "B3 Gospel Organ"
# (organ with drawbars and rotary, Concert Grand, bass, hall reverb; knobs, faders and pedal assigned; live meters), a
# Library and a Setlist of real names, and the Settings app. Each screen is drawn in the default theme at the FANTOM-07's
# size (1280x720 at scale 1.55) and in a desktop window (1280x720 at 1), both at twice the pixels (2560x1440):
#   fantom-07-SCREEN.png, desktop-SCREEN.png for play (the hero), routing, plugin-editor, library, setlist,
#   settings-midi-controllers and settings-appearance.
# Redo them when a screen changes: change the content in web_shots.rs, run this, copy the pictures to the site.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
out=${1:-$here/target/web-shots}
mkdir -p "$out"
out=$(cd "$out" && pwd)
home=$(mktemp -d)
trap 'rm -rf "$home"' EXIT
cd "$here"
WEB_SHOTS=$out OSCAIRN_DATA_HOME=$home/data OSCAIRN_CONFIG_HOME=$home/config \
    cargo test --lib tests::web_shots -- --ignored --exact tests::web_shots::website_screenshots
# The test writes uncompressed PNGs (no image crate); compress them where a tool for it is at hand.
if command -v sips >/dev/null 2>&1; then
    for f in "$out"/*.png; do sips -s format png "$f" --out "$f" >/dev/null; done
elif command -v optipng >/dev/null 2>&1; then
    optipng -quiet "$out"/*.png
fi
ls -l "$out"
