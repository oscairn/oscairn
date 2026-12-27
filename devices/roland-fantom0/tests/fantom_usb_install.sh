#!/bin/sh
# The FANTOM-07's USB installer off the unit (#847; Linux or macOS): build.py packs a stand-in system signed with a real key, and
# the installer it makes runs against a stand-in for the keyboard's system partition. Roland's app and start script are
# stand-ins too, their SHA-256 put in the place of the real ones, which are looked for in the script first.
#   fantom_usb_install.sh INSTALLER_DIR BUNDLE_SCRIPTS_DIR OSCAIRN_SIGN PYTHON
set -u
installer=$1 scripts=$2 sign=$3 python=$4 fail=0
check() { if eval "$2"; then echo "ok: $1"; else echo "FAIL: $1"; fail=1; fi; }
t=$(cd -P "$(mktemp -d)" && pwd -P)
[ -n "$t" ] && [ "$t" != / ] || exit 1
trap 'rm -rf "${t:?}"' EXIT
hash() { s=$(sha256sum "$1"); echo "${s%% *}"; }
# GNU stat or the BSD one (macOS): name, inode, mtime, size, mode.
if stat -c %a / >/dev/null 2>&1; then st=-c all='%n %i %Y %s %a' mode=%a; else st=-f all='%N %i %m %z %Lp' mode=%Lp; fi
hook='[ -x /home/root/oscairn-current/oscairn-fantom-boot ] && /home/root/oscairn-current/oscairn-fantom-boot && [ -e /run/oscairn-boot-started ] && exit 0'
inside=root/.local/share/oscairn

# A stand-in for a system: its scripts, and a place for the content.
sys=$t/system
mkdir -p "$sys/etc" "$sys/$inside"
for s in oscairn-fantom-boot oscairn-fantom-start oscairn-fantom-stop start-chroot.sh; do printf '#!/bin/sh\nexit 3\n' > "$sys/$s"; chmod 755 "$sys/$s"; done
echo "# userdata" >> "$sys/start-chroot.sh"
echo new > "$sys/marker"
tar -czf "$t/system.tar.gz" -C "$sys" .
newkey() { "$sign" key "$1" | grep -oE '[0-9a-f]{64}' | tail -n 1; }
key=$(newkey "$t/key") other=$(newkey "$t/other")
"$sign" update "$t/key" fantom-07 1.2.0 "$t/good.oupdate" "system=$t/system.tar.gz" > /dev/null || exit 1
build() { "$python" -I "$installer/build.py" --oscairn-sign "$sign" "$@" > "$t/built" 2>&1; }
build --update "$t/good.oupdate" --key "$key" --out "$t/usb" || { cat "$t/built"; exit 1; }

# What build.py refuses to pack.
not_built() { # what, why, update, key
	build --update "$3" --key "$4" --out "$t/bad"; status=$?
	check "build: $1 is refused" "[ $status != 0 ] && grep -q '$2' '$t/built' && [ ! -e '$t/bad' ]"
}
not_built "an update signed by another key" "does not trust" "$t/good.oupdate" "$other"
"$sign" update "$t/key" fantom-08 1.2.0 "$t/device.oupdate" "system=$t/system.tar.gz" > /dev/null
not_built "an update for another device" "another device" "$t/device.oupdate" "$key"
cp "$t/good.oupdate" "$t/damaged.oupdate"; printf X | dd of="$t/damaged.oupdate" bs=1 seek=900 conv=notrunc 2>/dev/null
not_built "a damaged update" "damaged.oupdate: " "$t/damaged.oupdate" "$key"
mkdir -p "$t/filled/$inside"; cp -R "$sys/." "$t/filled/"; echo mine > "$t/filled/$inside/trust.json"
tar -czf "$t/content.tar.gz" -C "$t/filled" .
"$sign" update "$t/key" fantom-07 1.2.0 "$t/content.oupdate" "system=$t/content.tar.gz" > /dev/null
not_built "a system with files in the content's place" "content goes" "$t/content.oupdate" "$key"
tar -czf "$t/less.tar.gz" -C "$sys" --exclude=./oscairn-fantom-stop .
"$sign" update "$t/key" fantom-07 1.2.0 "$t/less.oupdate" "system=$t/less.tar.gz" > /dev/null
not_built "a system without its scripts" "no oscairn-fantom-stop" "$t/less.oupdate" "$key"
cp -R "$sys" "$t/aged"; echo '#!/bin/sh' > "$t/aged/start-chroot.sh"; tar -czf "$t/aged.tar.gz" -C "$t/aged" .
"$sign" update "$t/key" fantom-07 1.2.0 "$t/aged.oupdate" "system=$t/aged.tar.gz" > /dev/null
not_built "a system that does not know the data folder" "too old" "$t/aged.oupdate" "$key"

if command -v gpg > /dev/null; then
	echo "a passphrase for the test" > "$t/pass"
	build --update "$t/good.oupdate" --key "$key" --passphrase-file "$t/pass" --out "$t/enc" || cat "$t/built"
	mkdir -m 700 "$t/gpg"
	gpg --homedir "$t/gpg" --batch --quiet --pinentry-mode loopback --passphrase-file "$t/pass" --decrypt "$t/enc/update_fntm0" > "$t/plain" 2>/dev/null
	check "the drive's update_fntm0 is the installer, encrypted, with no plain copy or passphrase beside it" \
		"cmp -s '$t/plain' '$t/usb/install.sh' && [ ! -e '$t/enc/install.sh' ] && ! grep -rqF 'a passphrase for the test' '$t/enc'"
	names=$("$python" -m zipfile -l "$t/enc.zip" | awk 'NR > 1 { print $1 }' | sort | tr '\n' ' ')
	check "its sums are right and the zip holds the same files" "( cd '$t/enc' && sha256sum -c --quiet SHA256SUMS ) && [ '$names' = \"\$(ls '$t/enc' | sort | tr '\n' ' ')\" ]"
else
	echo "skipped: no gpg here, so the encrypted file is not made"
fi

# The keyboard: Roland's app and start script as stand-ins, which the installer is told to expect.
k=$t/keyboard h=$t/keyboard/home/root
printf 'app 1.08' > "$t/app108"; printf 'app 1.50' > "$t/app150"; printf 'app 1.10' > "$t/app110"
printf '#!/bin/sh\nif false; then\n\t:\nelse\n\texport DISPLAY=:0\n\t/home/root/mi078\nfi\n' > "$t/go.sh"; chmod 755 "$t/go.sh"
real() { sed -n "s/^$1 = \"\(.*\)\"$/\1/p" "$installer/build.py"; }
check "the installer accepts the real System Programs 1.08 and 1.50 and their start script" \
	"grep -q '^$(real APP_108)) version=1.08' '$t/usb/install.sh' && grep -q '^$(real APP_150)) version=1.50' '$t/usb/install.sh' && grep -qF ' != $(real GO_SH) ]' '$t/usb/install.sh'"
sed -e "s|^target=.*|target='$k'|" -e "s/$(real APP_108)/$(hash "$t/app108")/" -e "s/$(real APP_150)/$(hash "$t/app150")/" -e "s/$(real GO_SH)/$(hash "$t/go.sh")/" \
	"$t/usb/install.sh" > "$t/install.sh"
export OSCAIRN_PROC="$t/proc"
mkdir "$OSCAIRN_PROC"
stock() { # app: a keyboard that never had Oscairn, and the drive
	rm -rf "${k:?}" "${t:?}/drive"; mkdir -p "$h/ROLAND"; cp -R "$t/usb" "$t/drive"
	cp "$t/$1" "$h/mi078"; cp -p "$t/go.sh" "$h/go.sh"; echo sound > "$h/ROLAND/FANTOM.SVD"
	echo "/dev/mmcblk2p2 $k ext4 rw 0 0" > "$OSCAIRN_PROC/mounts"
}
content() { # folder
	mkdir -p "$1/Performances/Gig" "$1/Setlists" "$1/Libraries/l" "$1/recordings"
	echo performance > "$1/Performances/Gig/performance.json"; echo list > "$1/Setlists/s.json"; echo item > "$1/Libraries/l/item"; echo take > "$1/recordings/take.wav"
}
snap() { ( cd "$1" && find . -mindepth 1 -exec stat $st "$all" {} + | sort && find . -type f -exec cksum {} + | sort ); }
# One that has Oscairn: put there by hand (its content inside the system), or with its content outside.
used() { # system's name, content's folder
	stock app108
	mkdir -p "$h/oscairn-boot" "$h/$1"; cp -R "$sys/." "$h/$1/"; echo old > "$h/$1/marker"
	ln -s "$1" "$h/oscairn-current"
	cp -p "$h/go.sh" "$h/go.sh.stock"; awk -v l="	$hook" '/mi078/ { print l } { print }' "$t/go.sh" > "$h/go.sh"
	content "$2"; before=$(snap "$2")
	echo log > "$h/oscairn-boot/boot.log"; : > "$h/oscairn-boot/stock-next-boot"
}
outside() { used "$1" "$h/oscairn-data"; echo /home/root/oscairn-data > "$h/oscairn-boot/userdata"; }
install() { sh "$t/install.sh" "$t/drive" > "$t/out" 2>&1; status=$?; }
log() { cat "$t/drive/OSCAIRN-INSTALL.txt" 2>/dev/null; }
clean() { ! ls -A "$h" | grep -qE '^\.oscairn|\.part$'; }
installed() {
	[ $status = 0 ] && log | grep -q '^OSCAIRN INSTALL OK: Oscairn 1.2.0$' && [ "$(readlink "$h/oscairn-current")" = oscairn-1.2.0 ] &&
		[ "$(cat "$h/oscairn-current/marker")" = new ] && [ "$(cat "$h/oscairn-current/etc/oscairn-release")" = 1.2.0 ] && clean
}
rolands() { cmp -s "$h/mi078" "$t/$1" && [ "$(cat "$h/ROLAND/FANTOM.SVD")" = sound ] && cmp -s "$h/go.sh.stock" "$t/go.sh"; }
kept() { [ "$(snap "$h/oscairn-data")" = "$before" ] && [ "$(cat "$h/oscairn-boot/userdata")" = /home/root/oscairn-data ] && [ -z "$(ls -A "$h/oscairn-current/$inside")" ]; }
# Refused with this in the drive's log, and not one file, link, inode or time on the keyboard different.
refused() { # what, why
	was=$(snap "$k"); install; now=$(snap "$k")
	check "$1: refused, and why is on the drive" "[ $status != 0 ] && log | grep -q '^Problem: .*$2' && log | grep -q '^OSCAIRN INSTALL FAILED. Nothing on the keyboard was changed.$' && ! log | grep -q 'INSTALL OK'"
	check "$1: the keyboard is as it was" "[ \"\$now\" = \"\$was\" ]"
}

for v in 108 150; do
	stock app$v; install
	check "fresh, System Program $v: installed" "installed && log | grep -q '^Roland System Program 1.${v#1}$'"
	check "fresh, $v: Roland's files are as they were but for the hook line in go.sh, just before Roland's app" \
		"rolands app$v && [ \"\$(diff '$t/go.sh' '$h/go.sh')\" = \"\$(printf '5a6\n> \t%s' \"\$hook\")\" ] && [ \"\$(stat $st $mode '$h/go.sh')\" = 755 ]"
	check "fresh, $v: a data folder outside the system, which an update asks for" "[ \"\$(cat '$h/oscairn-boot/userdata')\" = /home/root/oscairn-data ] && [ -d '$h/oscairn-data' ]"
done

# The power-ons after it, with go.sh as the installer left it and the real boot script.
mkdir "$t/run"
printf '#!/bin/sh\necho roland >> "%s/ran"\n' "$t" > "$h/mi078"; chmod 755 "$h/mi078"
power_on() { # Runs go.sh with the keyboard's folders in place of /home/root and /run.
	rm -f "$t/ran"; sed "s|/home/root|$h|g; s|/run/|$t/run/|g" "$h/go.sh" > "$t/boot.sh"
	OSCAIRN_KEY_HELD="sh -c 'exit 1'" OSCAIRN_BOOT_DIR="$h/oscairn-boot" OSCAIRN_BOOT_RUN="$t/run" OSCAIRN_PANEL_DEVICE="$t/panel" sh "$t/boot.sh" > /dev/null 2>&1
	ran=$(cat "$t/ran" 2>/dev/null)
}
cp "$scripts/oscairn-fantom-boot" "$h/oscairn-1.2.0/"; : > "$h/oscairn-boot/stock-next-boot"; power_on
check "after it, stock-next-boot starts Roland's app, once" "[ \"\$ran\" = roland ] && [ ! -e '$h/oscairn-boot/stock-next-boot' ] && grep -q 'stock-next-boot was set' '$h/oscairn-boot/boot.log'"
printf '#!/bin/sh\n: > "%s/run/oscairn-boot-started"\n' "$t" > "$h/oscairn-1.2.0/oscairn-fantom-boot"; power_on
check "Oscairn's start takes the place of Roland's app" "[ -z \"\$ran\" ]"
rm -f "${t:?}/run/oscairn-boot-started" "$h/oscairn-current"; power_on
check "with no system linked, Roland's app starts" "[ \"\$ran\" = roland ]"

by_hand() { used oscairn-abc123 "$h/oscairn-abc123/$inside"; }
by_hand; go=$(cksum "$h/go.sh"); echo oscairn-gone > "$h/oscairn-boot/update-next"; : > "$h/oscairn-boot/attempt"; install
check "over one put there by hand: installed, the old system gone, go.sh left alone" "installed && rolands app108 && [ ! -e '$h/oscairn-abc123' ] && [ \"\$(cksum '$h/go.sh')\" = '$go' ]"
check "over one put there by hand: the content is the same files, now outside the system" "kept"
check "the boot folder's log and choices stay, an old update's trial does not" "[ \"\$(cat '$h/oscairn-boot/boot.log')\" = log ] && [ -e '$h/oscairn-boot/stock-next-boot' ] && [ ! -e '$h/oscairn-boot/update-next' ] && [ ! -e '$h/oscairn-boot/attempt' ]"
install
check "the same release again: installed, the content the same files" "installed && kept"
outside oscairn-1.1.0; mkdir -p "$h/oscairn-1.0.0"; cp -R "$sys/." "$h/oscairn-1.0.0/"; echo oscairn-1.0.0 > "$h/oscairn-boot/update-spare"; install
check "over one with its content outside: kept, the old system and the spare gone" "installed && kept && [ ! -e '$h/oscairn-1.1.0' ] && [ ! -e '$h/oscairn-1.0.0' ]"
outside oscairn-1.1.0; content "$h/oscairn-1.0.0/$inside"; echo oscairn-1.0.0 > "$h/oscairn-boot/update-spare"; install
check "a spare system that holds content is not deleted" "installed && kept && [ -s '$h/oscairn-1.0.0/$inside/recordings/take.wav' ] && log | grep -q '^Kept oscairn-1.0.0'"
stock app108; content "$h/oscairn-data"; before=$(snap "$h/oscairn-data"); install
check "a fresh install finds the content an earlier one left" "installed && kept"

stock app108; printf X | dd of="$t/drive/oscairn-system.tar.gz" bs=1 seek=100 conv=notrunc 2>/dev/null; refused "a damaged system on the drive" "is damaged"
by_hand; echo more >> "$t/drive/oscairn-system.tar.gz"; refused "a damaged system, over an install" "is damaged"
stock app108; rm "${t:?}/drive/oscairn-system.tar.gz"; refused "no system on the drive" "is not on the drive"
stock app110; refused "System Program 1.10" "not version 1.08 or 1.50"
by_hand; cp "$t/app110" "$h/mi078"; refused "System Program 1.10, over an install" "not version 1.08 or 1.50"
stock app108; rm "${h:?}/mi078"; refused "no Roland app" "not a FANTOM-0"
stock app108; echo "# mine" >> "$h/go.sh"; refused "a start script changed by something else" "changed by something else"
stock app108; : > "$OSCAIRN_PROC/mounts"; refused "the system partition not mounted" "not mounted"
stock app108; echo "dev $h/oscairn-1/dev ext4 rw 0 0" >> "$OSCAIRN_PROC/mounts"; refused "a mount inside" "mounted inside"
by_hand; content "$h/oscairn-data"; refused "content in both places" "both oscairn-abc123 and"
outside oscairn-1.1.0; mv "$h/oscairn-data" "$h/elsewhere"; refused "the data folder missing" "is missing"
outside oscairn-1.1.0; echo /home/root/oscairn-boot/../x > "$h/oscairn-boot/userdata"; refused "a data folder with .. in it" "cannot check\|can check"
outside oscairn-1.1.0; rm "${h:?}/oscairn-current"; ln -s ROLAND "$h/oscairn-current"; refused "a link to something else" "not an Oscairn system"
outside oscairn-1.1.0; content "$h/oscairn-1.2.0/$inside"; refused "a system of this name that holds content" "holds content"
mkdir "$t/full"; printf '#!/bin/sh\necho Filesystem; echo "dev 9 9 200000 1%% /"\n' > "$t/full/df"; chmod +x "$t/full/df"
stock app108; path=$PATH; PATH=$t/full:$PATH; refused "too little space" "not enough space"; PATH=$path

# The power cut before each command that changes the keyboard: the content is whole, what starts is a whole system or
# Roland's app, and the installer run again finishes.
mkdir "$t/cut"
for c in mv rm rmdir mkdir ln cp tar; do
	real=$(command -v $c)
	cat > "$t/cut/$c" <<EOS
#!/bin/sh
n=\$((\$(cat "$t/n") + 1)); echo \$n > "$t/n"
[ \$n != "\$CUT" ] || { kill -9 \$PPID; exit 1; }
exec $real "\$@"
EOS
	chmod +x "$t/cut/$c"
done
cuts() { # what, how to make the keyboard, its system
	CUT=1 bad=""; export CUT
	while [ $CUT -le 60 ]; do # more than the installer has
		$2; echo 0 > "$t/n"
		( PATH=$t/cut:$PATH; exec sh "$t/install.sh" "$t/drive" ) > "$t/out" 2>&1 && break
		if [ -n "$3" ]; then
			where=$h/oscairn-data; [ -n "$(ls -A "$where" 2>/dev/null)" ] || where=$h/$3/$inside
			[ "$(snap "$where")" = "$before" ] || bad="$bad content@$CUT"
		fi
		[ ! -L "$h/oscairn-current" ] || [ -x "$h/oscairn-current/oscairn-fantom-boot" ] || bad="$bad start@$CUT"
		[ "$(tail -n 2 "$h/go.sh")" = "$(tail -n 2 "$t/go.sh")" ] || bad="$bad go.sh@$CUT"
		install
		{ installed && rolands app108 && { [ -z "$3" ] || kept; }; } || bad="$bad again@$CUT"
		CUT=$((CUT + 1))
	done 2>/dev/null
	check "$1: a power cut at any of $((CUT - 1)) steps loses nothing, and a second run finishes$bad" "[ -z '$bad' ] && [ $CUT -gt 8 ] && [ $CUT -le 60 ]"
}
fresh() { stock app108; }
same() { used oscairn-1.2.0 "$h/oscairn-1.2.0/$inside"; }
cuts "fresh" fresh ""
cuts "over one put there by hand" by_hand oscairn-abc123
cuts "over the same release" same oscairn-1.2.0
exit $fail
