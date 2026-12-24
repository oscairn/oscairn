include $(sort $(wildcard $(BR2_EXTERNAL_OSCAIRN_PATH)/package/*/*.mk))

# Buildroot's libcurl names a CA bundle for OpenSSL and wolfSSL but not for Mbed TLS, and curl's
# configure does not look for one when cross-compiling, so every certificate would be refused.
ifeq ($(BR2_PACKAGE_LIBCURL_MBEDTLS),y)
LIBCURL_CONF_OPTS += --with-ca-bundle=/etc/ssl/certs/ca-certificates.crt
endif

# Expat salts each parser's hash from arc4random_buf, else getentropy: both block in getrandom
# until the kernel's random pool is ready, about 70 s after power-on on a FANTOM (Linux 4.19),
# and fontconfig's first parse held the Rust UI that long. Without them Expat takes getrandom's
# non-blocking form, then /dev/urandom.
EXPAT_CONF_OPTS += --without-arc4random-buf --without-arc4random --without-getentropy

# Known vulnerabilities that match a package by version and do not apply (os/README.md "Known vulnerabilities";
# os/build.sh cve): each with what was checked. An entry goes when its package moves past it.

# Fixed in 21.1.24: the NVD's range ends at "21.2.24", a version that does not exist. xorg-server 21.1.24 holds both
# fixes (its commits f3df3c9a5 and d6d96084f).
XSERVER_XORG_SERVER_IGNORE_CVES += CVE-2026-55999 CVE-2026-56000
# Xvfb only, with several protocol screens: no image builds Xvfb.
XSERVER_XORG_SERVER_IGNORE_CVES += CVE-2023-5574

# Fixed before 2.44 was released (glibc's commits ca44a6609c and a7b60d23bb); the NVD's range has no end.
GLIBC_IGNORE_CVES += CVE-2026-5435 CVE-2026-6238

# Fixed in 2.41.5 (util-linux's commit 132d9c8aa, on its 2.41 branch); the NVD's range knows only 2.42.2.
UTIL_LINUX_IGNORE_CVES += CVE-2026-13595
UTIL_LINUX_LIBS_IGNORE_CVES += CVE-2026-13595

# Fixed in GCC 14 and so in 15.3 (GCC's commit 3e4afea3b192); the NVD gives a date where a version belongs.
GCC_FINAL_IGNORE_CVES += CVE-2023-4039

# Each needs its own program handed to the interpreter: a crafted awk program (38753) or shell script (38754, 38755).
# Whoever can do that already runs commands. Nothing in an image passes text from outside to awk or sh as a
# program: the scripts are the image's own. BusyBox 1.38.0 is its newest release; the fix for 38754 is on its
# main branch only.
BUSYBOX_IGNORE_CVES += CVE-2026-38753 CVE-2026-38754 CVE-2026-38755
