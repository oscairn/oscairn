// SPDX-License-Identifier: AGPL-3.0-or-later
//! The libraries a plugin build loads from outside the system and the build itself, as
//! core/control/src/libraries.cpp's outsideLibraries: Mach-O load commands and rpaths, ELF
//! DT_NEEDED, RPATH/RUNPATH and symbol versions, read from the files themselves, so a macOS build
//! is checked on Linux too. Every byte is untrusted: each read is bounds-checked, counts are
//! capped, and a file that does not parse is said to, never trusted. A sanitizer build of the tests
//! (feature `sanitized`, set by CMake with -fsanitize) accepts the sanitizer's runtime, as the C++.
use std::cell::RefCell;
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// A sanitizer build (tests, never a release) links its runtime into every binary it makes, so a
/// check made for such a build accepts that runtime too; a normal build still refuses it.
fn sanitizer_runtime(library: &str) -> bool {
    let base = library.rsplit('/').next().unwrap_or(library);
    cfg!(feature = "sanitized") && ["libtsan.so", "libasan.so", "libubsan.so", "liblsan.so", "libclang_rt."].iter().any(|p| base.starts_with(p))
}

/// The rpaths a sanitizer build adds on macOS so its runtime is found: the toolchain's clang folder.
fn sanitizer_rpath(rpath: &str) -> bool {
    cfg!(feature = "sanitized") && (rpath == "@executable_path" || rpath.contains("/lib/clang/"))
}

/// An archive's largest entry, as the C++.
const MAX_BINARY: u64 = 2 << 30;

/// The longest library name or rpath read: a longer one is refused, so no name is scanned for its end through the whole file.
const MAX_NAME: u64 = 4096;
/// The most dynamic entries, symbol versions needed (Vernaux, all Verneeds together) and $ORIGIN or @loader_path rpaths
/// read from one file, so a crafted one cannot keep the check busy.
const MAX_ENTRIES: usize = 65536;
const MAX_VERSIONS: u64 = 16384;
const MAX_RPATHS: usize = 64;
/// The most libraries and rpaths of one Mach-O slice, as ELF's 4096 dynamic needs and paths.
const MAX_LOADS: usize = 4096;

type Parse<T> = std::result::Result<T, String>;

/// The file, read where asked: a binary of up to 2 GiB is never held whole.
struct Bytes {
    file: RefCell<fs::File>,
    len: u64,
}

impl Bytes {
    fn has(&self, at: u64, n: u64) -> bool {
        at <= self.len && n <= self.len - at
    }
    fn read(&self, at: u64, n: u64) -> Parse<Vec<u8>> {
        if !self.has(at, n) {
            return Err("truncated".into());
        }
        let mut out = vec![0u8; usize::try_from(n).map_err(|_| "truncated")?];
        let mut f = self.file.borrow_mut();
        f.seek(SeekFrom::Start(at)).and_then(|_| f.read_exact(&mut out)).map_err(|_| "cannot be read".to_owned())?;
        Ok(out)
    }
    fn get(&self, at: u64, n: u64, big: bool) -> Parse<u64> {
        let bytes = self.read(at, n)?;
        Ok(if big { bytes.iter().fold(0, |v, &b| v << 8 | u64::from(b)) } else { bytes.iter().rev().fold(0, |v, &b| v << 8 | u64::from(b)) })
    }
    /// A NUL-terminated string starting at `at`, ending before `end`, of at most MAX_NAME bytes.
    fn text(&self, at: u64, end: u64) -> Parse<String> {
        let end = end.min(self.len).min(at.saturating_add(MAX_NAME + 1));
        if at >= end {
            return Err("a name outside its command".into());
        }
        let span = self.read(at, end - at)?;
        let stop = span.iter().position(|&b| b == 0).ok_or("a name without its end, or too long")?;
        Ok(String::from_utf8_lossy(span.get(..stop).unwrap_or_default()).into_owned())
    }
}

/// A path relative to the build's root, lexically normal, or None when it climbs out.
fn inside(relative: &str) -> Option<String> {
    if relative.starts_with('/') {
        return None;
    }
    let mut parts: Vec<&str> = Vec::new();
    for p in relative.split('/') {
        match p {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            _ => parts.push(p),
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

fn join(from: &str, rest: &str) -> String {
    if from.is_empty() {
        rest.to_owned()
    } else {
        format!("{from}/{rest}")
    }
}

/// An rpath's folder below `$ORIGIN` or `@loader_path`, as a prefix for a library's name.
fn under(r: &str, rest: &str) -> String {
    if r.is_empty() {
        rest.to_owned()
    } else {
        format!("{}/{rest}", r.get(1..).unwrap_or_default())
    }
}

/// A macOS system library or folder, named plainly: `/usr/lib/../../Users/x` is not one.
fn system_darwin(p: &str) -> bool {
    (p.starts_with("/usr/lib/") || p.starts_with("/System/")) && !p.split('/').any(|c| c == ".." || c == ".")
}

/// A glibc or libstdc++ symbol version newer than every Oscairn image has, or a private one: what
/// is wrong with it. The images are Buildroot 2026.11's glibc 2.44 and GCC 15.3's libstdc++
/// (docs/plugin-porting.md, "The Linux allowlist"); raise these with the image, and the C++'s.
fn too_new(version: &str) -> Option<String> {
    for (prefix, newest, image) in [("GLIBC_", &[2u64, 44][..], "glibc 2.44"), ("GLIBCXX_", &[3, 4, 34][..], "GCC 15's libstdc++, GLIBCXX_3.4.34")] {
        let Some(rest) = version.strip_prefix(prefix) else { continue };
        let mut parts = Vec::new();
        for digits in rest.split('.') {
            if digits.is_empty() || digits.len() > 6 || !digits.bytes().all(|c| c.is_ascii_digit()) {
                return Some(format!("needs {version} (not a released version)"));
            }
            parts.push(digits.parse::<u64>().unwrap_or(0));
        }
        if parts.as_slice() > newest {
            return Some(format!("needs {version} (newer than the image's {image})"));
        }
    }
    None
}

const IMAGE_LIBRARIES: [&str; 19] = [
    "libc.so.6",
    "libm.so.6",
    "libmvec.so.1",
    "libdl.so.2",
    "libpthread.so.0",
    "librt.so.1",
    "libgcc_s.so.1",
    "libstdc++.so.6",
    "ld-linux-aarch64.so.1",
    "ld-linux-x86-64.so.2",
    "libasound.so.2",
    "libfreetype.so.6",
    "libfontconfig.so.1",
    "libX11.so.6",
    "libXext.so.6",
    "libXrandr.so.2",
    "libXinerama.so.1",
    "libXcursor.so.1",
    "libXrender.so.1",
];

struct Checker<'a> {
    root: &'a Path,
    folder: bool,
    problems: Vec<String>,
}

impl Checker<'_> {
    fn problem(&mut self, file: &str, what: &str) {
        self.problems.push(format!("{file}: {what}"));
    }

    /// A file in the build named relative to `from` (a folder in it, relative to the root).
    fn present(&self, from: &str, rest: &str) -> bool {
        self.folder && inside(&join(from, rest)).is_some_and(|r| fs::symlink_metadata(self.root.join(r)).is_ok_and(|m| m.is_file()))
    }

    fn mach_o(&mut self, b: &Bytes, start: u64, size: u64, file: &str, from: &str) -> Parse<()> {
        let end = start + size;
        let magic = b.get(start, 4, false)? as u32;
        let big = magic == 0xcefa_edfe || magic == 0xcffa_edfe;
        let wide = magic == 0xfeed_facf || magic == 0xcffa_edfe;
        if !big && !wide && magic != 0xfeed_face {
            return Err("not a Mach-O slice".into());
        }
        let (commands, command_bytes) = (b.get(start + 16, 4, big)?, b.get(start + 20, 4, big)?);
        let first = start + if wide { 32 } else { 28 };
        if commands > 65536 || command_bytes > size || first + command_bytes > end {
            return Err("load commands outside the file".into());
        }
        let (mut libraries, mut rpaths) = (Vec::new(), Vec::new());
        let mut at = first;
        for _ in 0..commands {
            let (cmd, length) = (b.get(at, 4, big)?, b.get(at + 4, 4, big)?);
            if length < 8 || at + length > first + command_bytes {
                return Err("a load command outside its table".into());
            }
            let dylib = matches!(cmd, 0xc | 0x8000_0018 | 0x8000_001f | 0x20 | 0x8000_0023); // load, weak, reexport, lazy, upward
            if dylib || cmd == 0x8000_001c {
                let name = b.get(at + 8, 4, big)?;
                if name < if dylib { 24 } else { 12 } || name >= length {
                    return Err("a load command's name outside it".into());
                }
                let text = b.text(at + name, at + length)?;
                if libraries.len() + rpaths.len() >= MAX_LOADS {
                    return Err("too many libraries and rpaths".into());
                }
                if dylib {
                    libraries.push(text)
                } else {
                    rpaths.push(text)
                }
            }
            at += length;
        }
        // Rpaths: a system folder, or one in the bundle through @loader_path; a host's folder or any other is outside.
        let mut own = Vec::new();
        let mut system_rpath = false;
        for r in &rpaths {
            if system_darwin(r) {
                system_rpath = true;
            } else if sanitizer_rpath(r) {
                continue;
            } else if let Some(rest) = r.strip_prefix("@loader_path") {
                if own.len() == MAX_RPATHS {
                    return Err("too many rpaths".into());
                }
                own.push(rest.to_owned());
            } else {
                self.problem(file, &format!("rpath {r} (outside the bundle and the system)"));
            }
        }
        for l in &libraries {
            if system_darwin(l) || sanitizer_runtime(l) {
                continue;
            }
            if let Some(rest) = l.strip_prefix("@loader_path/") {
                if !self.present(from, rest) {
                    self.problem(file, &format!("{l} (not in the bundle)"));
                }
                continue;
            }
            if let Some(rest) = l.strip_prefix("@rpath/") {
                if !system_rpath && !own.iter().any(|r| self.present(from, &under(r, rest))) {
                    self.problem(file, &format!("{l} (not in the bundle or the system)"));
                }
                continue;
            }
            // @executable_path is the host's folder, never the plugin's bundle.
            self.problem(file, &format!("{l} (outside the bundle and the system)"));
        }
        Ok(())
    }

    fn fat(&mut self, b: &Bytes, file: &str, from: &str) -> Parse<()> {
        let wide = b.get(0, 4, true)? == 0xcafe_babf;
        let count = b.get(4, 4, true)?;
        let entry = if wide { 32 } else { 20 };
        for i in 0..count {
            let at = 8 + i * entry;
            let (offset, size) = if wide { (b.get(at + 8, 8, true)?, b.get(at + 16, 8, true)?) } else { (b.get(at + 8, 4, true)?, b.get(at + 12, 4, true)?) };
            if !b.has(offset, size) {
                return Err("a slice outside the file".into());
            }
            self.mach_o(b, offset, size, file, from)?;
        }
        Ok(())
    }

    /// Linux: what every Oscairn image carries, or the bundle's own through $ORIGIN, needing no newer glibc or libstdc++.
    fn elf(&mut self, b: &Bytes, file: &str, from: &str) -> Parse<()> {
        let (kind, order) = (b.get(4, 1, false)?, b.get(5, 1, false)?);
        if !matches!(kind, 1 | 2) || !matches!(order, 1 | 2) {
            return Err("not a 32- or 64-bit ELF file".into());
        }
        let (wide, big) = (kind == 2, order == 2);
        let word = if wide { 8 } else { 4 };
        let phoff = b.get(if wide { 32 } else { 28 }, word, big)?;
        let (phsize, phnum) = (b.get(if wide { 54 } else { 42 }, 2, big)?, b.get(if wide { 56 } else { 44 }, 2, big)?);
        if phnum > 0 && phsize < if wide { 56 } else { 32 } {
            return Err("program headers too small".into());
        }
        let len = b.len;
        // type, offset, address, size
        let mut segments: Vec<(u64, u64, u64, u64)> = Vec::new();
        for i in 0..phnum {
            if phoff > len || i * phsize > len {
                return Err("program headers outside the file".into());
            }
            let at = phoff + i * phsize;
            segments.push(if wide {
                (b.get(at, 4, big)?, b.get(at + 8, 8, big)?, b.get(at + 16, 8, big)?, b.get(at + 32, 8, big)?)
            } else {
                (b.get(at, 4, big)?, b.get(at + 4, 4, big)?, b.get(at + 8, 4, big)?, b.get(at + 16, 4, big)?)
            });
        }
        let Some(&(_, dyn_offset, _, dyn_size)) = segments.iter().find(|s| s.0 == 2) else { return Ok(()) }; // linked statically: it loads nothing
        if !b.has(dyn_offset, dyn_size) {
            return Err("the dynamic section outside the file".into());
        }
        let (mut needed, mut paths) = (Vec::new(), Vec::new());
        let (mut table, mut table_size, mut versions, mut version_count) = (None, 0, None, 0);
        let mut at = dyn_offset;
        let mut entries = 0;
        while at + 2 * word <= dyn_offset + dyn_size {
            entries += 1;
            if entries > MAX_ENTRIES {
                return Err("too many dynamic entries".into());
            }
            let (tag, value) = (b.get(at, word, big)?, b.get(at + word, word, big)?);
            match tag {
                0 => break,
                1 => needed.push(value),
                15 | 29 => paths.push(value), // RPATH, RUNPATH
                5 => table = Some(value),
                10 => table_size = value,
                0x6fff_fffe => versions = Some(value), // VERNEED
                0x6fff_ffff => version_count = value,  // VERNEEDNUM
                _ => {}
            }
            if needed.len() + paths.len() > 4096 {
                return Err("too many dynamic entries".into());
            }
            at += 2 * word;
        }
        if needed.is_empty() && paths.is_empty() {
            return Ok(());
        }
        let table = table.ok_or("no string table")?;
        // An address, as a place in the file.
        let placed = |address: u64, what: &str| -> Parse<u64> {
            segments
                .iter()
                .filter(|s| s.0 == 1 && address >= s.2 && address - s.2 < s.3)
                .find_map(|s| s.1.checked_add(address - s.2).filter(|&p| b.has(p, 0)))
                .ok_or_else(|| format!("{what} outside the file"))
        };
        let start = placed(table, "the string table")?;
        let end = if table_size > 0 && table_size <= len - start { start + table_size } else { len };
        let name = |offset: u64| -> Parse<String> {
            if offset >= end - start {
                return Err("a name outside the string table".into());
            }
            b.text(start + offset, end)
        };
        // The symbol versions it needs (Verneed, each with its Vernaux list): none newer than every image's.
        if let Some(versions) = versions {
            let mut entry = placed(versions, "the version needs")?;
            let mut read = 0u64;
            for _ in 0..version_count.min(4096) {
                let mut aux = entry + b.get(entry + 8, 4, big)?;
                for _ in 0..b.get(entry + 2, 2, big)? {
                    read += 1;
                    if read > MAX_VERSIONS {
                        return Err("too many symbol versions".into());
                    }
                    if let Some(newer) = too_new(&name(b.get(aux + 8, 4, big)?)?) {
                        self.problem(file, &newer);
                    }
                    match b.get(aux + 12, 4, big)? {
                        0 => break,
                        next => aux += next,
                    }
                }
                match b.get(entry + 12, 4, big)? {
                    0 => break,
                    next => entry += next,
                }
            }
        }
        let mut own = Vec::new(); // $ORIGIN folders, relative to the root
        for &offset in &paths {
            for entry in name(offset)?.split(':').filter(|e| !e.is_empty()) {
                if let Some(rest) = entry.strip_prefix("$ORIGIN").or_else(|| entry.strip_prefix("${ORIGIN}")) {
                    if own.len() == MAX_RPATHS {
                        return Err("too many rpaths".into());
                    }
                    own.push(rest.to_owned());
                } else {
                    self.problem(file, &format!("rpath {entry} (outside the bundle and the system)"));
                }
            }
        }
        for &offset in &needed {
            let library = name(offset)?;
            if !library.contains('/') && (IMAGE_LIBRARIES.contains(&library.as_str()) || sanitizer_runtime(&library)) {
                continue;
            }
            if library.contains('/') || !own.iter().any(|r| self.present(from, &under(r, &library))) {
                self.problem(file, &format!("{library} (not in the bundle or the system's libraries)"));
            }
        }
        Ok(())
    }

    fn check(&mut self, path: &Path) {
        let file = if self.folder {
            path.strip_prefix(self.root).unwrap_or(path).to_string_lossy().replace('\\', "/")
        } else {
            path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
        };
        let from = if self.folder { file.rsplit_once('/').map(|(f, _)| f.to_owned()).unwrap_or_default() } else { String::new() };
        let Ok(meta) = fs::metadata(path) else { return };
        let size = meta.len();
        let mut head = [0u8; 4];
        if size < 8 || fs::File::open(path).and_then(|mut f| f.read_exact(&mut head)).is_err() {
            return;
        }
        let magic = u32::from_be_bytes(head);
        let is_elf = magic == 0x7f45_4c46;
        let is_fat = magic == 0xcafe_babe || magic == 0xcafe_babf;
        let is_thin = matches!(magic, 0xfeed_face | 0xfeed_facf | 0xcefa_edfe | 0xcffa_edfe);
        if !is_elf && !is_fat && !is_thin {
            return; // not code this checks (resources, scripts, Windows DLLs)
        }
        if size > MAX_BINARY {
            self.problem(&file, "too large to check");
            return;
        }
        let Ok(opened) = fs::File::open(path) else {
            self.problem(&file, "cannot be read");
            return;
        };
        let b = Bytes { file: RefCell::new(opened), len: size };
        // 0xcafebabe is a Java class file's magic too: a fat header holds a few slices.
        if is_fat && b.get(4, 4, true).unwrap_or(0) > 64 {
            return;
        }
        let parsed = if is_elf {
            self.elf(&b, &file, &from)
        } else if is_fat {
            self.fat(&b, &file, &from)
        } else {
            self.mach_o(&b, 0, b.len, &file, &from)
        };
        if let Err(why) = parsed {
            self.problem(&file, &format!("cannot be read as a library: {why}"));
        }
    }
}

/// What a plugin build loads from outside the platform's system libraries and the build itself,
/// one line per problem ("<file in the build>: <library or rpath> (why)"); empty when nothing.
pub fn outside_libraries(build: &Path) -> crate::Result<Vec<String>> {
    let folder = fs::symlink_metadata(build).map_err(|e| crate::Error::io(e, build))?.is_dir();
    let mut c = Checker { root: build, folder, problems: Vec::new() };
    if !folder {
        c.check(build);
        return Ok(c.problems);
    }
    for f in crate::write::files(build)? {
        c.check(&build.join(f));
    }
    Ok(c.problems)
}

#[cfg(test)]
mod tests {
    //! core/control/tests/libraries.cpp's cases: tiny Mach-O and ELF files made here, thin and fat.
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;
    use std::path::PathBuf;

    fn put(b: &mut Vec<u8>, at: u64, value: u64, n: usize, big: bool) {
        let at = at as usize;
        if b.len() < at + n {
            b.resize(at + n, 0);
        }
        for i in 0..n {
            b[at + if big { n - 1 - i } else { i }] = (value >> (8 * i)) as u8;
        }
    }

    const LOAD: u32 = 0xc;
    const WEAK: u32 = 0x8000_0018;
    const REEXPORT: u32 = 0x8000_001f;
    const UPWARD: u32 = 0x8000_0023;
    const RPATH: u32 = 0x8000_001c;

    /// A 64-bit little-endian Mach-O bundle: a load command per library (cmd, name), and rpaths.
    fn mach_o(commands: &[(u32, &str)]) -> Vec<u8> {
        let mut table = Vec::new();
        for &(cmd, name) in commands {
            let name_at = if cmd == RPATH { 12 } else { 24 };
            let size = (name_at + name.len() + 1 + 7) & !7;
            let mut c = vec![0u8; size];
            put(&mut c, 0, u64::from(cmd), 4, false);
            put(&mut c, 4, size as u64, 4, false);
            put(&mut c, 8, name_at as u64, 4, false);
            c[name_at..name_at + name.len()].copy_from_slice(name.as_bytes());
            table.extend(c);
        }
        let mut b = Vec::new();
        put(&mut b, 0, 0xfeed_facf, 4, false);
        put(&mut b, 4, 0x0100_000c, 4, false);
        put(&mut b, 12, 8, 4, false);
        put(&mut b, 16, commands.len() as u64, 4, false);
        put(&mut b, 20, table.len() as u64, 4, false);
        put(&mut b, 28, 0, 4, false);
        b.extend(table);
        b
    }

    fn fat(slices: &[Vec<u8>]) -> Vec<u8> {
        let mut b = Vec::new();
        put(&mut b, 0, 0xcafe_babe, 4, true);
        put(&mut b, 4, slices.len() as u64, 4, true);
        let mut body = Vec::new();
        for (i, s) in slices.iter().enumerate() {
            put(&mut b, 8 + i as u64 * 20 + 8, 4096 + body.len() as u64, 4, true);
            put(&mut b, 8 + i as u64 * 20 + 12, s.len() as u64, 4, true);
            body.extend(s);
            body.resize(body.len().div_ceil(4096) * 4096, 0);
        }
        b.resize(4096, 0);
        b.extend(body);
        b
    }

    /// A 64-bit little-endian ELF shared object: one PT_LOAD over the whole file and a PT_DYNAMIC with
    /// DT_NEEDED for each library, DT_RUNPATH when given, the string table, and the symbol versions it needs.
    fn elf(needed: &[&str], runpath: &str, versions: &[&str]) -> Vec<u8> {
        let mut strings = vec![0u8];
        let mut dynamic: Vec<(u64, u64)> = Vec::new();
        for n in needed {
            dynamic.push((1, strings.len() as u64));
            strings.extend(n.as_bytes());
            strings.push(0);
        }
        if !runpath.is_empty() {
            dynamic.push((29, strings.len() as u64));
            strings.extend(runpath.as_bytes());
            strings.push(0);
        }
        let mut table = Vec::new();
        for (i, v) in versions.iter().enumerate() {
            put(&mut table, 16 + i as u64 * 16 + 8, strings.len() as u64, 4, false);
            put(&mut table, 16 + i as u64 * 16 + 12, if i + 1 < versions.len() { 16 } else { 0 }, 4, false);
            strings.extend(v.as_bytes());
            strings.push(0);
        }
        if !versions.is_empty() {
            put(&mut table, 0, 1, 2, false);
            put(&mut table, 2, versions.len() as u64, 2, false);
            put(&mut table, 4, 1, 4, false);
            put(&mut table, 8, 16, 4, false);
            put(&mut table, 12, 0, 4, false);
        }
        let (phoff, dyn_at) = (64u64, 64 + 2 * 56u64);
        let str_at = dyn_at + (dynamic.len() as u64 + if versions.is_empty() { 3 } else { 5 }) * 16;
        dynamic.push((5, str_at));
        dynamic.push((10, strings.len() as u64));
        if !versions.is_empty() {
            dynamic.push((0x6fff_fffe, str_at + strings.len() as u64));
            dynamic.push((0x6fff_ffff, 1));
        }
        let mut b = b"\x7fELF".to_vec();
        put(&mut b, 4, 2, 1, false);
        put(&mut b, 5, 1, 1, false);
        put(&mut b, 6, 1, 1, false);
        put(&mut b, 16, 3, 2, false);
        put(&mut b, 18, 183, 2, false);
        put(&mut b, 32, phoff, 8, false);
        put(&mut b, 52, 64, 2, false);
        put(&mut b, 54, 56, 2, false);
        put(&mut b, 56, 2, 2, false);
        let total = str_at + strings.len() as u64 + table.len() as u64;
        put(&mut b, phoff, 1, 4, false);
        put(&mut b, phoff + 32, total, 8, false);
        put(&mut b, phoff + 40, total, 8, false);
        put(&mut b, phoff + 56, 2, 4, false);
        put(&mut b, phoff + 56 + 8, dyn_at, 8, false);
        put(&mut b, phoff + 56 + 16, dyn_at, 8, false);
        put(&mut b, phoff + 56 + 32, (dynamic.len() as u64 + 1) * 16, 8, false);
        b.resize(dyn_at as usize, 0);
        for (tag, value) in dynamic.iter().chain([(0, 0)].iter()) {
            let at = b.len() as u64;
            put(&mut b, at, *tag, 8, false);
            put(&mut b, at + 8, *value, 8, false);
        }
        b.extend(strings);
        b.extend(table);
        b
    }

    struct Root(PathBuf);
    impl Drop for Root {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn write(path: &Path, bytes: &[u8]) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }

    fn outside(path: &Path) -> Vec<String> {
        outside_libraries(path).unwrap()
    }

    #[test]
    fn mach_o_and_elf_as_the_cpp_checks_them() {
        let root = Root(std::env::temp_dir().join(format!("oscairn-libraries-{}", std::process::id())));
        let r = &root.0;
        let none: Vec<String> = Vec::new();
        let system = mach_o(&[
            (LOAD, "/usr/lib/libSystem.B.dylib"),
            (LOAD, "/System/Library/Frameworks/CoreFoundation.framework/Versions/A/CoreFoundation"),
            (WEAK, "/usr/lib/libc++.1.dylib"),
        ]);
        write(&r.join("system.clap"), &system);
        assert_eq!(outside(&r.join("system.clap")), none);
        for (cmd, path) in [
            (LOAD, "/opt/homebrew/lib/libfftw3.3.dylib"),
            (WEAK, "/usr/local/lib/libsndfile.1.dylib"),
            (REEXPORT, "/Users/me/lib/libx.dylib"),
            (UPWARD, "@executable_path/../Frameworks/y.dylib"),
            (LOAD, "libbare.dylib"),
        ] {
            write(&r.join("brew.clap"), &mach_o(&[(LOAD, "/usr/lib/libSystem.B.dylib"), (cmd, path)]));
            let found = outside(&r.join("brew.clap"));
            assert!(found.len() == 1 && found[0].contains(path), "{path}: {found:?}");
        }
        write(&r.join("rpath.clap"), &mach_o(&[(LOAD, "/usr/lib/libSystem.B.dylib"), (RPATH, "/opt/homebrew/lib")]));
        assert_eq!(outside(&r.join("rpath.clap")).len(), 1);
        write(&r.join("fat.clap"), &fat(&[system.clone(), mach_o(&[(LOAD, "/opt/homebrew/lib/libfoo.dylib")])]));
        let in_fat = outside(&r.join("fat.clap"));
        assert!(in_fat.len() == 1 && in_fat[0].contains("/opt/homebrew/lib/libfoo.dylib"), "{in_fat:?}");
        let bundle = r.join("Own.clap");
        write(
            &bundle.join("Contents/MacOS/Own"),
            &mach_o(&[
                (LOAD, "/usr/lib/libSystem.B.dylib"),
                (LOAD, "@loader_path/../Frameworks/libown.dylib"),
                (LOAD, "@rpath/libmore.dylib"),
                (RPATH, "@loader_path/../Frameworks"),
            ]),
        );
        write(&bundle.join("Contents/Frameworks/libown.dylib"), &mach_o(&[(LOAD, "/usr/lib/libSystem.B.dylib")]));
        write(&bundle.join("Contents/Frameworks/libmore.dylib"), &mach_o(&[(LOAD, "/usr/lib/libSystem.B.dylib")]));
        write(&bundle.join("Contents/Info.plist"), b"<plist/>");
        assert_eq!(outside(&bundle), none);
        fs::remove_file(bundle.join("Contents/Frameworks/libmore.dylib")).unwrap();
        assert_eq!(outside(&bundle).len(), 1);
        write(&r.join("climb.clap"), &mach_o(&[(LOAD, "@loader_path/../../outside.dylib")]));
        assert_eq!(outside(&r.join("climb.clap")).len(), 1);

        write(&r.join("ok.so.clap"), &elf(&["libc.so.6", "libm.so.6", "libstdc++.so.6", "libgcc_s.so.1", "libasound.so.2"], "", &[]));
        assert_eq!(outside(&r.join("ok.so.clap")), none);
        write(&r.join("need.so.clap"), &elf(&["libc.so.6", "libfftw3f.so.3"], "", &[]));
        let needs = outside(&r.join("need.so.clap"));
        assert!(needs.len() == 1 && needs[0].contains("libfftw3f.so.3"), "{needs:?}");
        // A sanitizer's runtime: accepted only by a sanitizer build of the check, as the C++.
        write(&r.join("tsan.so.clap"), &elf(&["libc.so.6", "libtsan.so.2"], "", &[]));
        assert_eq!(outside(&r.join("tsan.so.clap")).is_empty(), cfg!(feature = "sanitized"));
        write(&r.join("run.so.clap"), &elf(&["libc.so.6"], "/home/linuxbrew/.linuxbrew/lib:$ORIGIN", &[]));
        assert_eq!(outside(&r.join("run.so.clap")).len(), 1);
        write(&r.join("path.so.clap"), &elf(&["/usr/local/lib/libc.so.6"], "", &[]));
        assert_eq!(outside(&r.join("path.so.clap")).len(), 1);
        let lv2 = r.join("own.lv2");
        write(&lv2.join("own.so"), &elf(&["libc.so.6", "libown.so.1"], "$ORIGIN/lib", &[]));
        write(&lv2.join("lib/libown.so.1"), &elf(&["libc.so.6"], "", &[]));
        assert_eq!(outside(&lv2), none);
        let versioned = elf(&["libc.so.6", "libstdc++.so.6"], "", &["GLIBC_2.17", "GLIBC_2.44", "GLIBCXX_3.4.34", "CXXABI_1.3.15", "GCC_3.0"]);
        write(&r.join("versions.so.clap"), &versioned);
        assert_eq!(outside(&r.join("versions.so.clap")), none);
        for version in ["GLIBC_2.45", "GLIBCXX_3.4.35", "GLIBC_3.0", "GLIBC_PRIVATE"] {
            write(&r.join("newer.so.clap"), &elf(&["libc.so.6"], "", &["GLIBC_2.17", version]));
            let found = outside(&r.join("newer.so.clap"));
            assert!(found.len() == 1 && found[0].contains(version), "{version}: {found:?}");
        }
        write(&r.join("mvec.so.clap"), &elf(&["libc.so.6", "libm.so.6", "libmvec.so.1"], "", &["GLIBC_2.17", "GLIBC_2.38", "GLIBC_2.39"]));
        assert_eq!(outside(&r.join("mvec.so.clap")), none);
        write(&r.join("mvec.so.clap"), &elf(&["libc.so.6", "libmvec.so.1"], "", &["GLIBC_2.38", "GLIBC_2.45"]));
        assert_eq!(outside(&r.join("mvec.so.clap")).len(), 1);

        // Untrusted bytes: every truncation and random corruptions are reported or pass, never panic.
        let mut seed = 7u64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let mut reported = 0;
        for sample in [system.clone(), fat(std::slice::from_ref(&system)), elf(&["libc.so.6", "libx.so"], "$ORIGIN", &[]), versioned] {
            for n in 0..sample.len() {
                write(&r.join("cut.clap"), &sample[..n]);
                reported += usize::from(!outside(&r.join("cut.clap")).is_empty());
            }
            for _ in 0..3000 {
                let mut bad = sample.clone();
                for _ in 0..1 + next() % 8 {
                    let at = (next() % bad.len() as u64) as usize;
                    bad[at] = next() as u8;
                }
                write(&r.join("bad.clap"), &bad);
                let _ = outside(&r.join("bad.clap"));
            }
        }
        assert!(reported > 0, "truncated files are reported, not trusted");
    }

    /// A crafted file is refused before it keeps the check busy, and a system path that climbs out is not the system's (#967).
    #[test]
    fn crafted_counts_and_paths_are_refused() {
        let root = Root(std::env::temp_dir().join(format!("oscairn-libraries-crafted-{}", std::process::id())));
        let r = &root.0;
        let refused = |name: &str, bytes: &[u8], why: &str| {
            write(&r.join(name), bytes);
            let found = outside(&r.join(name));
            assert!(found.len() == 1 && found[0].contains(why), "{name}: {found:?}");
        };
        refused("climb.clap", &mach_o(&[(LOAD, "/usr/lib/../../opt/homebrew/lib/libx.dylib")]), "outside the bundle and the system");
        refused("dot.clap", &mach_o(&[(LOAD, "/System/./../Users/me/libx.dylib")]), "outside the bundle and the system");
        refused("loads.clap", &mach_o(&vec![(LOAD, "/usr/lib/libSystem.B.dylib"); MAX_LOADS + 1]), "too many libraries and rpaths");
        refused("versions.so.clap", &elf(&["libc.so.6"], "", &vec!["GLIBC_2.17"; MAX_VERSIONS as usize + 1]), "too many symbol versions");
        refused("long.so.clap", &elf(&[&"l".repeat(MAX_NAME as usize + 1)], "", &[]), "too long");
        refused("rpaths.so.clap", &elf(&["libc.so.6"], &vec!["$ORIGIN/x"; MAX_RPATHS + 1].join(":"), &[]), "too many rpaths");
    }
}
