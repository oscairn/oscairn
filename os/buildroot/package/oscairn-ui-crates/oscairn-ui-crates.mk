################################################################################
#
# oscairn-ui-crates
#
################################################################################

# Source only: the crates oscairn-ui (ui/), the engine's audio device library (hosts/audio-device) and the core workspace
# (core/: the package reader) build with, every one their Cargo.lock files name, downloaded
# from crates.io at the download step and checked against the lock's checksums
# (oscairn-ui-crates.hash), unpacked as a cargo directory source the oscairn package builds them
# from offline (OSCAIRN_UI_VENDOR). crates.inc and the hashes come from os/scripts/ui-crates.py,
# run again after the lock changes (the ui-crates test says when). Nothing is installed on the target.
include $(pkgdir)/crates.inc
OSCAIRN_UI_CRATES_INSTALL_TARGET = NO
# Every crate's notices in one file, made when they are unpacked.
OSCAIRN_UI_CRATES_LICENSE_FILES = LICENSES.txt

# Each crate unpacked to vendor/<name>-<version>, with the checksum cargo checks a directory
# source's package by (its files are not listed: the download's hash covered them).
define OSCAIRN_UI_CRATES_EXTRACT_CMDS
	mkdir -p $(@D)/vendor
	for crate in $(OSCAIRN_UI_CRATES_SOURCE) $(notdir $(OSCAIRN_UI_CRATES_EXTRA_DOWNLOADS)); do \
		$(TAR) -xzf $(OSCAIRN_UI_CRATES_DL_DIR)/$$crate -C $(@D)/vendor || exit 1; \
		sum=$$(sed -n "s/^sha256  \([0-9a-f]*\)  $$crate$$/\1/p" $(OSCAIRN_UI_CRATES_PKGDIR)/oscairn-ui-crates.hash); \
		printf '{"files":{},"package":"%s"}' "$$sum" > $(@D)/vendor/$${crate%.crate}/.cargo-checksum.json; \
	done
	python3 $(BR2_EXTERNAL_OSCAIRN_PATH)/../scripts/crate-licenses.py $(@D)/vendor > $(@D)/LICENSES.txt
endef

$(eval $(generic-package))
