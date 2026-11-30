#!/bin/sh
# make-icns.sh SOURCE.png OUT.icns: the macOS app icon from a 1024-pixel PNG (sips cannot write an icns itself).
set -eu
set_dir=$(mktemp -d)/Oscairn.iconset
mkdir -p "$set_dir"
for size in 16 32 128 256 512; do
	sips -z $size $size "$1" --out "$set_dir/icon_${size}x${size}.png" > /dev/null
	sips -z $((size * 2)) $((size * 2)) "$1" --out "$set_dir/icon_${size}x${size}@2x.png" > /dev/null
done
iconutil -c icns "$set_dir" -o "$2"
rm -rf "$(dirname "$set_dir")"
