#!/bin/sh
# Runs inside the build container (os/build.sh). /src is the Oscairn checkout (read only);
# /work is a Docker volume holding Buildroot, downloads, ccache and outputs.
set -eu
defconfig=$1
shift
BUILDROOT_VERSION=2026.08.3

cd /work
if [ ! -d buildroot ]; then
	git clone -q --depth 1 --branch "$BUILDROOT_VERSION" https://gitlab.com/buildroot.org/buildroot.git buildroot
elif [ "$(git -C buildroot describe --tags --exact-match 2> /dev/null)" != "$BUILDROOT_VERSION" ]; then
	# A volume from before the version moved: without this it would go on building the old Buildroot.
	git -C buildroot fetch -q --depth 1 origin tag "$BUILDROOT_VERSION"
	git -C buildroot checkout -q "$BUILDROOT_VERSION"
fi

# Snapshot the files git knows about (committed or not, ignoring build output), so the
# image builds from the working tree without its build folders.
rm -rf src && mkdir src
git config --global --add safe.directory /src
git -C /src ls-files -z --cached --others --exclude-standard | rsync -a --from0 --files-from=- /src/ src/
# The official repository's signed root, index and revocation list, for a device that is never online
# (docs/releasing.md, "The repository in system images"): not in git, so copied when it was fetched.
if [ -f /src/build-os/Preinstalled/repository.json ]; then
	cp -R /src/build-os/Preinstalled src/os/Preinstalled
else
	echo "container-build: no build-os/Preinstalled; the image ships no revocation list (docs/releasing.md)" >&2
fi

out=/work/output/$defconfig
export BR2_DL_DIR=/work/dl BR2_CCACHE_DIR=/work/ccache
# Buildroot does not build a package again when its version moves under an output (its manual: a full rebuild), so
# an output another Buildroot made would mix the two in one image: it goes, and the downloads and ccache stay.
# (The licenses' output is collected again by itself: this file is in its stamp.)
if [ -d "$out/build" ] && [ "$(cat "$out/.buildroot-version" 2> /dev/null)" != "$BUILDROOT_VERSION" ]; then
	echo "container-build: $out was not built by Buildroot $BUILDROOT_VERSION; removed, to be built again" >&2
	rm -rf "$out"
fi
make -C buildroot O="$out" BR2_EXTERNAL=/work/src/os/buildroot "$defconfig"
echo "$BUILDROOT_VERSION" > "$out/.buildroot-version"

# OSCAIRN_BASE_MODE=base (os/base-image.sh): build the base, everything the configuration builds but Oscairn's own
# packages and the root filesystem, and prune the output to what a later build of those needs (docs/releasing.md,
# "A prebuilt base for the bundle"). The same defconfig and .config as the bundle's, so no package differs.
if [ "${OSCAIRN_BASE_MODE:-}" = base ]; then
	# A base holds no Oscairn: a volume that built the bundle has its packages' stamps (and files in target/), which
	# a later build on the base would take for built.
	if ls -d "$out"/build/oscairn-* > /dev/null 2>&1; then
		echo "base: $out already built Oscairn's packages; build the base in a fresh OSCAIRN_OS_VOLUME" >&2
		exit 1
	fi
	targets=$(make -s -C buildroot O="$out" show-targets | tr ' ' '\n' | grep -v '^$' | grep -v -e '^oscairn' -e '^rootfs-' | tr '\n' ' ')
	echo "base: building $(echo "$targets" | wc -w) targets"
	make -C buildroot O="$out" "$@" $targets
	if [ "${OSCAIRN_BASE_PRUNE:-1}" = 1 ]; then
		# Buildroot finds a package built by its stamps and file list, and needs neither its sources nor its
		# objects again: keep those and host/, staging/, target/ whole. (The first thing to check, if a build on
		# a pruned base builds a base package again: OSCAIRN_BASE_PRUNE=0 keeps build/ whole.)
		for d in "$out"/build/*/; do
			case $d in */buildroot-*) continue ;; esac
			find "$d" -mindepth 1 ! -name '.stamp_*' ! -name '.files-list*' -delete 2> /dev/null || true
		done
		du -sh "$out"/build "$out"/host "$out"/staging "$out"/target 2> /dev/null || true
	fi
	exit 0
fi

# What the image owes its licenses (RFC 0035, "License compliance"), collected in an output folder of its own: it only
# unpacks the packages, and a prebuilt base has no sources left to take their license files from.
legal=$out-legal
configure_legal() {
	make -s -C buildroot O="$legal" BR2_EXTERNAL=/work/src/os/buildroot "$defconfig"
}
collect_legal() {
	configure_legal
	rm -rf "$legal/stamp" "$legal/build"
	make -C buildroot O="$legal" legal-info
	rm -rf "$legal/build" # 7 GB of unpacked sources
	rust=$(/opt/rust/cargo/bin/rustup show active-toolchain 2> /dev/null | cut -d ' ' -f 1)
	[ -n "$rust" ] || rust=$(ls "$RUSTUP_HOME/toolchains" | head -n 1)
	python3 src/os/scripts/device-licenses.py "$legal/legal-info" "$legal/device" \
		--rust-notices "$RUSTUP_HOME/toolchains/$rust/share/doc/rust/COPYRIGHT-library.html" "${rust%%-*}"
}

case ${1:-} in
sources) # os/build.sh sources: the archive published beside the image
	collect_legal
	git -C buildroot archive --format=tar.gz --prefix="buildroot-$BUILDROOT_VERSION/" \
		-o "$legal/legal-info/buildroot-$BUILDROOT_VERSION.tar.gz" HEAD
	cp src/os/legal/SOURCES.txt "$legal/legal-info/"
	tar -C "$legal" -cf "/out/$defconfig-sources.tar" legal-info
	exit 0
	;;
cve) # os/build.sh cve: the packages' known vulnerabilities, the NVD database beside the downloads
	shift
	configure_legal
	mkdir -p /out/cve
	report=/out/cve/$defconfig
	make -s --no-print-directory -C buildroot O="$legal" "$@" show-info > "$legal/show-info.json"
	buildroot/utils/generate-cyclonedx -i "$legal/show-info.json" -o "$legal/sbom.json"
	# cve-check would clone every day of the database's history; it pulls a clone it finds.
	nvd=/work/dl/buildroot-nvd
	[ -d $nvd/git/.git ] || git clone -q --depth 1 https://github.com/fkie-cad/nvd-json-data-feeds/ $nvd/git
	buildroot/support/scripts/cve-check -i "$legal/sbom.json" -o "$report.cdx.json" --nvd-path $nvd
	python3 src/os/scripts/cve-report.py "$report.cdx.json" > "$report.md"
	cat "$report.md"
	exit 0
	;;
esac

# An image holds its licenses: collected when the whole image is made, and again only when what decides them changed.
# shortcut: a vendored license text alone changed is not seen until then; `sources`, for releases, always collects.
whole=1
for target; do
	case $target in *=*) ;; all) whole=1 && break ;; *) whole=0 ;; esac
done
if [ $whole = 1 ]; then
	stamp=$(cd src && find os CMakeLists.txt LICENSE CREDITS.md $(find . -name Cargo.lock) -type f -exec sha256sum {} + | sort | sha256sum)
	if [ "$(cat "$legal/stamp" 2> /dev/null)" != "$stamp" ]; then
		collect_legal
		echo "$stamp" > "$legal/stamp"
	fi
fi

make -C buildroot O="$out" "$@"
