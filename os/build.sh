#!/bin/sh
# Builds an Oscairn OS image with Buildroot, in a Linux container (Docker). The build
# lives in the Docker volume "oscairn-os" (OSCAIRN_OS_VOLUME names another, to keep builds
# apart, or a path, /…, to build in that folder); the first build takes an hour or more.
#
#   os/build.sh [defconfig] [make targets...]     default: oscairn_qemu_aarch64_defconfig
#   os/build.sh sources [defconfig]               the source archive to publish beside the image (its licenses, RFC 0035):
#                                                 build-os/<defconfig>-sources.tar
#   os/build.sh cve [defconfig]                   the known vulnerabilities of the image's packages: build-os/cve
#   os/build.sh test [--no-display]               boot the QEMU image and check Oscairn starts
#                                                 (without a display: the engine alone, headless);
#                                                 results in build-os/test
#   os/build.sh test-https                        boot the QEMU image and check it fetches packages over
#                                                 HTTPS and refuses bad certificates; build-os/https
#   os/build.sh record [SECONDS]                  as test, with a virtio sound card, recording
#                                                 what Oscairn plays to build-os/record/oscairn.wav
#   os/build.sh run                               boot the QEMU image to look at and use, on
#                                                 VNC at localhost:5900 (password oscairn)
#   os/build.sh stop                              stop it
set -eu
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/.." && pwd)

docker build -q -t oscairn-os-builder "$here/docker" > /dev/null
volume=${OSCAIRN_OS_VOLUME:-oscairn-os}
case $volume in /*) mkdir -p "$volume" ;; *) docker volume create "$volume" > /dev/null ;; esac # a path is a folder the CI caches
mkdir -p "$repo/build-os"
# In a git worktree .git is a file that points into the main checkout: mount that too, at its own path, so the
# container's git finds the repository (container-build.sh lists the files to build from with it).
git_dir=$(cd "$repo" && cd "$(git rev-parse --git-common-dir 2> /dev/null)" 2> /dev/null && pwd) || git_dir=
case $git_dir in "" | "$repo"/*) git_dir= ;; esac
run() {
	docker run --rm -v "$volume":/work -v "$repo":/src:ro ${git_dir:+-v "$git_dir:$git_dir:ro"} -v "$repo/build-os":/out -e HOME=/tmp -e OSCAIRN_BASE_MODE -e OSCAIRN_BASE_PRUNE oscairn-os-builder \
		sh -c "chown builder: /work /out && exec runuser -u builder -- env HOME=/tmp $*"
}

if [ "${1:-}" = run ]; then
	images=/work/output/oscairn_qemu_aarch64_defconfig/images
	# kernel-args: what the image's profile asks of the kernel (its audio cores, RFC 0035).
	args=$(docker run --rm -v "$volume":/work oscairn-os-builder cat $images/kernel-args 2>/dev/null || true)
	docker run -d --rm --name oscairn-qemu -p 127.0.0.1:5900:5900 -v "$volume":/work oscairn-os-builder \
		qemu-system-aarch64 -M virt -cpu cortex-a76 -smp 4 -m 2048 \
		-kernel $images/Image -append "rootwait root=/dev/vda console=ttyAMA0 $args" \
		-drive file=$images/rootfs.ext4,if=none,format=raw,id=hd0,snapshot=on \
		-device virtio-blk-device,drive=hd0 \
		-device virtio-gpu-pci,xres=1024,yres=600,romfile= \
		-device virtio-keyboard-pci -device virtio-tablet-pci -nic none -serial null \
		-object secret,id=vncpass,data=oscairn -display vnc=0.0.0.0:0,password-secret=vncpass > /dev/null
	echo "QEMU running. Open vnc://localhost:5900 (password: oscairn); stop with os/build.sh stop"
	exit
fi
if [ "${1:-}" = stop ]; then
	docker stop oscairn-qemu > /dev/null && echo stopped
	exit
fi
if [ "${1:-}" = record ]; then
	run python3 /src/os/scripts/boot-test.py /work/output/oscairn_qemu_aarch64_defconfig/images /out/record --record "${2:-20}"
	exit
fi
if [ "${1:-}" = test ]; then
	shift
	run python3 /src/os/scripts/boot-test.py /work/output/oscairn_qemu_aarch64_defconfig/images /out/test "$@"
	exit
fi
if [ "${1:-}" = sources ] || [ "${1:-}" = cve ]; then
	what=$1
	shift
	defconfig=${1:-oscairn_qemu_aarch64_defconfig}
	[ $# -gt 0 ] && shift
	run /src/os/scripts/container-build.sh "$defconfig" "$what" "$@"
	exit
fi
if [ "${1:-}" = test-https ]; then
	run python3 /src/os/scripts/https-test.py /work/output/oscairn_qemu_aarch64_defconfig/images /out/https
	exit
fi
defconfig=${1:-oscairn_qemu_aarch64_defconfig}
[ $# -gt 0 ] && shift
run /src/os/scripts/container-build.sh "$defconfig" "$@"
