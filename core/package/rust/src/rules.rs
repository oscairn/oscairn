// SPDX-License-Identifier: AGPL-3.0-or-later
//! The name, path, version and license rules packages are held to (docs/library-archive.md).

pub const MAX_PATH: usize = 1024;

/// A path a package may hold: relative, components of 1 to 255 bytes, none starting with `.`
/// (hidden, `.` and `..`), none with a backslash, `:` or control character, at most 1024 bytes. On Windows, none it gives
/// another meaning; elsewhere those are plain names, which a user's own sample may have.
pub fn safe_path(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_PATH
        && name
            .split('/')
            .all(|part| !part.is_empty() && !part.starts_with('.') && part.len() <= 255 && !part.bytes().any(|c| c == b'\\' || c == b':' || c < 32))
        && !(cfg!(windows) && name.split('/').any(windows_renames))
}

/// Whether Windows takes a file name for a device ("NUL", "aux.wav") or drops its end ("a.", "a "). The names are those of
/// Microsoft's "Naming Files, Paths, and Namespaces", and the console's two.
fn windows_renames(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or_default().trim_end_matches(' ').to_ascii_uppercase();
    let port = stem.strip_prefix("COM").or_else(|| stem.strip_prefix("LPT")).is_some_and(|n| {
        let mut digits = n.chars();
        matches!((digits.next(), digits.next()), (Some('1'..='9' | '\u{b9}' | '\u{b2}' | '\u{b3}'), None))
    });
    port || matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$") || name.ends_with(['.', ' '])
}

/// A package's, part's or item's ID, a release or part version: 1 to 64 ASCII letters, digits,
/// `.`, `-` and `_`, starting with a letter or digit and not ending in `.` (Windows drops it).
pub fn plain_id(id: &str) -> bool {
    let b = id.as_bytes();
    matches!(b.first(), Some(c) if c.is_ascii_alphanumeric())
        && b.len() <= 64
        && b.last() != Some(&b'.')
        && b.iter().all(|&c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'_'))
}

/// Control (`Cc`), format (`Cf`), and default-ignorable/invisible characters that can hide,
/// reorder, or forge text in names, tokens, or prompts.
pub fn is_hidden_or_format(c: char) -> bool {
    let cp = u32::from(c);
    cp <= 0x1F
        || (0x7F..=0x9F).contains(&cp)
        || matches!(
            cp,
            0xAD | 0x34F | 0x61C | 0x6DD | 0x70F | 0x8E2 | 0x3164 | 0xFEFF | 0xFFA0 | 0x110BD | 0x110CD
        )
        || [
            (0x600, 0x605),
            (0x890, 0x891),
            (0x115F, 0x1160),
            (0x17B4, 0x17B5),
            (0x180B, 0x180F),
            (0x200B, 0x200F),
            (0x202A, 0x202E),
            (0x2060, 0x206F),
            (0xFE00, 0xFE0F),
            (0xFFF9, 0xFFFB),
            (0x13430, 0x1343F),
            (0x1BCA0, 0x1BCA3),
            (0x1D173, 0x1D17A),
            (0xE0000, 0xE007F),
            (0xE0100, 0xE01EF),
        ]
        .iter()
        .any(|&(lo, hi)| (lo..=hi).contains(&cp))
}

/// A plugin's ID or version, which become words in `oscairn-sign verify`'s lines (#505, #507):
/// not empty, and no character of Unicode's Cc, Cf, default-ignorable/invisible or White_Space
/// (Unicode 15.1), which could split or forge a line. As core/control/src/package.cpp's plainToken.
pub fn plain_token(s: &str) -> bool {
    !s.is_empty() && !s.chars().any(|c| is_hidden_or_format(c) || c.is_whitespace())
}

pub const PLATFORMS: [&str; 5] = ["linux-arm64", "linux-x86_64", "macos-arm64", "macos-x86_64", "windows-x86_64"];

pub fn known_platform(name: &str) -> bool {
    PLATFORMS.contains(&name)
}

/// This build's platform, as the C++ platform() names it.
pub fn platform() -> String {
    let os = if cfg!(target_os = "macos") {
        "macos"
    } else if cfg!(windows) {
        "windows"
    } else {
        "linux"
    };
    let cpu = if cfg!(target_arch = "aarch64") {
        "arm64"
    } else if cfg!(target_arch = "x86_64") {
        "x86_64"
    } else {
        "other"
    };
    format!("{os}-{cpu}")
}

/// A version a publisher's claim may name (RFC 0043): one to four dot-separated numbers of at
/// most nine digits each.
pub fn dotted_version(version: &str) -> bool {
    let parts: Vec<&str> = version.split('.').collect();
    parts.len() <= 4 && parts.iter().all(|p| !p.is_empty() && p.len() <= 9 && p.bytes().all(|c| c.is_ascii_digit()))
}

/// A version x.y.z: three numbers of at most 9 digits, none with a leading zero (SemVer's core, no pre-release or build).
pub fn semver(version: &str) -> bool {
    let parts: Vec<&str> = version.split('.').collect();
    parts.len() == 3 && parts.iter().all(|p| !p.is_empty() && p.len() <= 9 && p.bytes().all(|c| c.is_ascii_digit()) && (p.len() == 1 || !p.starts_with('0')))
}

/// Whether dotted version `a` is older than `b`, missing parts being 0; any `-pre-release` or
/// `+build` suffix is stripped before comparing the numeric core so host pre-release versions like
/// `0.1.0-alpha.1` compare on their `x.y.z` core without zeroing or shifting components.
pub fn older_dotted(a: &str, b: &str) -> bool {
    let numbers = |v: &str| -> Vec<u64> {
        let core = v.split(['-', '+']).next().unwrap_or(v);
        let mut out: Vec<u64> = core.split('.').map(|p| p.parse().unwrap_or(0)).collect();
        out.resize(4, 0);
        out
    };
    numbers(a) < numbers(b)
}

/// A plugin's folder in the store: `<id>@<version>`, other characters `_`, byte by byte as the C++.
pub fn plugin_folder_name(id: &str, version: &str) -> String {
    format!("{id}@{version}").bytes().map(|c| if c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'@' | b'_') { c as char } else { '_' }).collect()
}

/// A license expression naming the GPL, LGPL or AGPL, any version (their §6: object code goes
/// with its source). Words split on space and parentheses, case kept, as the C++.
pub fn copyleft(license: &str) -> bool {
    license.split([' ', '(', ')']).any(|w| w.starts_with("GPL-") || w.starts_with("LGPL-") || w.starts_with("AGPL-"))
}

/// A license of the publisher's own, whose text must travel with it (RFC 0031).
pub fn license_ref(license: &str) -> bool {
    license.contains("LicenseRef-")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_windows_takes_for_devices() {
        for device in ["CON", "nul", "Aux.wav", "PRN .txt", "com1", "LPT9.a.b", "COM\u{b2}", "conout$", "a.", "a "] {
            assert!(windows_renames(device), "{device:?}");
            assert_eq!(safe_path(&format!("Assets/{device}")), !cfg!(windows), "{device:?}");
        }
        for plain in ["CONGA.wav", "com0", "COM10", "COM", "auxiliary", "my nul", "a.nul", "LPT\u{b9}1"] {
            assert!(!windows_renames(plain), "{plain:?}");
            assert!(safe_path(&format!("Assets/{plain}")), "{plain:?}");
        }
    }

    #[test]
    fn paths_ids_and_tokens() {
        for bad in ["", "/a", "a/../b", "a//b", "a/", ".a", "a/.b", "C:x", "a\\b", "a\u{1}b"] {
            assert!(!safe_path(bad), "{bad:?}");
        }
        assert!(safe_path("Sounds/Bass.osound/sound.json"));
        assert!(!safe_path(&"a".repeat(256)));
        assert!(!safe_path(&format!("{0}/{0}/{0}/{0}/x", "a".repeat(255))));
        for bad in ["../x", ".x", "a/b", "a\\b", "a:b", "x.", "", "a\"b", "é", &"a".repeat(65)] {
            assert!(!plain_id(bad), "{bad:?}");
        }
        for good in ["com.example.pack", "a", "A-b_c.9", "0123456789abcdef", &"a".repeat(64)] {
            assert!(plain_id(good), "{good:?}");
        }
        for bad in ["", "a b", "a\tb", "a\nb", "a\u{a0}b", "a\u{200b}b", "a\u{2028}b", "a\u{feff}", "\u{e0041}", "a\u{85}"] {
            assert!(!plain_token(bad), "{bad:?}");
        }
        for good in ["org.oscairn.organ", "0.4.0+build", "ünïcödé", "1.0-beta"] {
            assert!(plain_token(good), "{good:?}");
        }
    }

    #[test]
    fn versions_licenses_and_folders() {
        for good in ["1", "0.4.6", "1.2.3.4", "123456789"] {
            assert!(dotted_version(good), "{good:?}");
        }
        for bad in ["", "1.", ".1", "1..2", "1.2.3.4.5", "1a", "1234567890", "v1"] {
            assert!(!dotted_version(bad), "{bad:?}");
        }
        assert!(older_dotted("0.9", "0.10") && older_dotted("1", "1.0.1") && !older_dotted("1.0", "1") && !older_dotted("2", "1.9"));
        assert_eq!(plugin_folder_name("a/b", "1 2"), "a_b@1_2");
        assert!(copyleft("MIT AND (LGPL-2.1-or-later OR BSD-3-Clause)") && !copyleft("MIT"));
        assert!(license_ref("LicenseRef-Acme") && !license_ref("MIT"));
    }
}
