// SPDX-License-Identifier: AGPL-3.0-or-later
//! oscairn-sign's `key` and `archive`: a key made readable only by
//! its owner, in the key file the C++ loadKey reads, never made twice; a package signed whole again,
//! its signature replaced by the next key's.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing, clippy::panic)]

use oscairn_package::signing::{key_id, unhex, Key};
use std::path::{Path, PathBuf};
use std::process::Command;

fn sign(args: &[&str]) -> (i32, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_oscairn-sign")).args(args).output().unwrap();
    (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).into_owned(), String::from_utf8_lossy(&out.stderr).into_owned())
}

struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn path(p: &Path) -> &str {
    p.to_str().unwrap()
}

#[test]
fn key_makes_a_private_key_once_and_archive_signs_a_package_again() {
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    let dir = Scratch(std::env::temp_dir().join(format!("oscairn-sign-tool-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(&dir.0);
    let key = dir.0.join("Keys/nested/author.key");

    let (code, out, _) = sign(&["key", path(&key)]);
    assert_eq!(code, 0);
    let text = std::fs::read_to_string(&key).unwrap();
    let seed = text.strip_prefix("oscairn-key-1\n").and_then(|s| s.strip_suffix('\n')).expect("the key file's two lines");
    let public = Key::from_seed(&unhex::<32>(seed).expect("a seed of 64 hex digits")).public_key();
    assert_eq!(out, format!("key {} {public}\n", key_id(&public)));
    #[cfg(unix)]
    assert_eq!(std::fs::metadata(&key).unwrap().permissions().mode() & 0o777, 0o600);
    #[cfg(windows)]
    assert!(oscairn_private_file::private_file(&key));
    let (code, _, err) = sign(&["key", path(&key)]);
    assert_eq!((code, err), (1, format!("oscairn-sign: cannot make the key {} (it may exist already)\n", key.display())));
    assert_eq!(std::fs::read_to_string(&key).unwrap(), text, "a key is never made over another");
    assert_eq!(sign(&["key"]).0, 2);

    let other = dir.0.join("other.key");
    assert_eq!(sign(&["key", path(&other)]).0, 0);
    let assets = dir.0.join("assets");
    std::fs::create_dir_all(&assets).unwrap();
    std::fs::write(assets.join("one.txt"), "hello").unwrap();
    let package = dir.0.join("Lib.olib");
    assert_eq!(sign(&["asset-package", "--license", "CC0-1.0", path(&package), "org.example.lib", "1.0", "Lib", path(&assets)]).0, 0);
    assert!(sign(&["verify", path(&package)]).1.starts_with("archive org.example.lib unsigned\n"));
    for k in [&key, &other] {
        let id = key_id(&Key::from_seed(&unhex::<32>(std::fs::read_to_string(k).unwrap().get(14..78).unwrap()).unwrap()).public_key());
        let (code, out, _) = sign(&["archive", path(k), path(&package)]);
        assert_eq!((code, out), (0, format!("signed {} by {id}\n", package.display())));
        assert!(sign(&["verify", path(&package)]).1.starts_with(&format!("archive org.example.lib {id}\n")), "signed by {id} alone");
    }
    // Not a package: refused, and left as it was.
    let junk = dir.0.join("junk.olib");
    std::fs::write(&junk, "not a zip").unwrap();
    let (code, _, err) = sign(&["archive", path(&key), path(&junk)]);
    assert_eq!(code, 1, "{err}");
    assert_eq!(std::fs::read(&junk).unwrap(), b"not a zip");
    // A key others can read is refused.
    let shared = dir.0.join("shared.key");
    std::fs::write(&shared, &text).unwrap(); // on Windows, with the folder's inherited access: Administrators' too
    #[cfg(unix)]
    std::fs::set_permissions(&shared, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert!(sign(&["archive", path(&shared), path(&package)]).2.contains("can be read by others"));
}

#[cfg(unix)]
#[test]
fn package_and_plugin_package_carry_layouts_without_changing_bundle_digest() {
    use oscairn_package::container::Container;
    use oscairn_package::read::{read, PartState, Selection};
    use oscairn_package::write::bundle_digest;
    use std::os::unix::fs::symlink;

    let dir = Scratch(std::env::temp_dir().join(format!("oscairn-sign-layouts-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(&dir.0);
    std::fs::create_dir_all(&dir.0).unwrap();

    let key = dir.0.join("author.key");
    assert_eq!(sign(&["key", path(&key)]).0, 0);

    // One single-file bundle (Linux) and one directory bundle (macOS).
    let linux_build = dir.0.join("linux/fm.clap");
    std::fs::create_dir_all(linux_build.parent().unwrap()).unwrap();
    std::fs::write(&linux_build, b"linux-clap-binary").unwrap();
    let macos_build = dir.0.join("macos/fm.clap");
    std::fs::create_dir_all(macos_build.join("Contents/MacOS")).unwrap();
    std::fs::write(macos_build.join("Contents/Info.plist"), b"plist").unwrap();
    std::fs::write(macos_build.join("Contents/MacOS/fm"), b"macos-clap-binary").unwrap();

    let linux_digest = bundle_digest(&linux_build).unwrap();
    let macos_digest = bundle_digest(&macos_build).unwrap();

    assert_eq!(sign(&["build", path(&key), "clap", "org.example.fm", "1.0.0", "linux-arm64", path(&linux_build)]).0, 0);
    assert_eq!(sign(&["build", path(&key), "clap", "org.example.fm", "1.0.0", "macos-arm64", path(&macos_build)]).0, 0);

    let layouts = dir.0.join("Layouts");
    std::fs::create_dir_all(layouts.join("widgets")).unwrap();
    std::fs::write(layouts.join("fm.json"), b"{\"format\":\"oscairn.layout\",\"version\":1}").unwrap();
    std::fs::write(layouts.join("widgets/envelopes.slint"), b"export component Envelopes {}").unwrap();

    // 1. `package` subcommand with `--layouts`.
    let pkg = dir.0.join("fm-package.olib");
    let (code, _, err) = sign(&[
        "package",
        "--key",
        path(&key),
        "--id",
        "org.example.fm",
        "--name",
        "FM",
        "--release",
        "1.0.0",
        "--license",
        "MIT",
        "--plugin",
        "org.example.fm",
        "FM",
        "--build",
        &format!("linux-arm64={}", linux_build.display()),
        "--build",
        &format!("macos-arm64={}", macos_build.display()),
        "--layouts",
        path(&layouts),
        path(&pkg),
    ]);
    assert_eq!(code, 0, "package with --layouts failed: {err}");

    let c = Container::open(&pkg).unwrap();
    let extracted = dir.0.join("extracted");
    let p = read(&c, &extracted, &Selection::default()).unwrap();
    assert_eq!(p.manifest.parts.len(), 2);
    for (part, state, expected_digest) in [
        (&p.manifest.parts[0], &p.parts[0], &linux_digest),
        (&p.manifest.parts[1], &p.parts[1], &macos_digest),
    ] {
        assert_eq!(part.builds[0].sha256, *expected_digest, "bundle_digest unchanged by Layouts/");
        let PartState::Read { listing, root } = state else { panic!("expected Read part") };
        assert!(listing.files.iter().any(|f| f.path == "Layouts/fm.json"), "listing includes Layouts/fm.json");
        assert!(listing.files.iter().any(|f| f.path == "Layouts/widgets/envelopes.slint"), "listing includes nested widget");
        assert_eq!(std::fs::read(root.join("Layouts/fm.json")).unwrap(), b"{\"format\":\"oscairn.layout\",\"version\":1}");
        assert_eq!(std::fs::read(root.join("Layouts/widgets/envelopes.slint")).unwrap(), b"export component Envelopes {}");
    }

    // 2. `plugin-package` subcommand with `--layouts`.
    let plugin_pkg = dir.0.join("fm-plugin-package.olib");
    let (code, _, err) = sign(&[
        "plugin-package",
        "--key",
        path(&key),
        "--license",
        "MIT",
        "--layouts",
        path(&layouts),
        path(&plugin_pkg),
        "clap",
        "org.example.fm",
        "1.0.0",
        "FM",
        &format!("linux-arm64={}", linux_build.display()),
    ]);
    assert_eq!(code, 0, "plugin-package with --layouts failed: {err}");
    let c2 = Container::open(&plugin_pkg).unwrap();
    let p2 = read(&c2, &dir.0.join("extracted2"), &Selection::default()).unwrap();
    assert_eq!(p2.manifest.parts[0].builds[0].sha256, linux_digest);
    let PartState::Read { listing, .. } = &p2.parts[0] else { panic!("expected Read part") };
    assert!(listing.files.iter().any(|f| f.path == "Layouts/widgets/envelopes.slint"));

    // 3. Invalid / missing / symlink `--layouts` fails cleanly.
    let missing = dir.0.join("does-not-exist");
    let out_bad = dir.0.join("bad.olib");
    let (code, _, err) = sign(&[
        "plugin-package",
        "--license",
        "MIT",
        "--layouts",
        path(&missing),
        path(&out_bad),
        "clap",
        "org.example.fm",
        "1.0.0",
        "FM",
        &format!("linux-arm64={}", linux_build.display()),
    ]);
    assert_eq!(code, 1, "missing --layouts must fail cleanly: {err}");
    assert!(!out_bad.exists());

    // File instead of directory.
    let not_a_dir = dir.0.join("not-a-dir.json");
    std::fs::write(&not_a_dir, b"{}").unwrap();
    let (code, _, _) = sign(&[
        "plugin-package",
        "--license",
        "MIT",
        "--layouts",
        path(&not_a_dir),
        path(&out_bad),
        "clap",
        "org.example.fm",
        "1.0.0",
        "FM",
        &format!("linux-arm64={}", linux_build.display()),
    ]);
    assert_eq!(code, 1, "file passed to --layouts must fail");

    // Symlink as layouts directory.
    let link_dir = dir.0.join("LayoutsLink");
    symlink(&layouts, &link_dir).unwrap();
    let (code, _, _) = sign(&[
        "plugin-package",
        "--license",
        "MIT",
        "--layouts",
        path(&link_dir),
        path(&out_bad),
        "clap",
        "org.example.fm",
        "1.0.0",
        "FM",
        &format!("linux-arm64={}", linux_build.display()),
    ]);
    assert_eq!(code, 1, "symlinked --layouts dir must fail");

    // Symlink inside layouts directory.
    let bad_layouts = dir.0.join("BadLayouts");
    std::fs::create_dir_all(&bad_layouts).unwrap();
    symlink(layouts.join("fm.json"), bad_layouts.join("linked.json")).unwrap();
    let (code, _, _) = sign(&[
        "plugin-package",
        "--license",
        "MIT",
        "--layouts",
        path(&bad_layouts),
        path(&out_bad),
        "clap",
        "org.example.fm",
        "1.0.0",
        "FM",
        &format!("linux-arm64={}", linux_build.display()),
    ]);
    assert_eq!(code, 1, "symlink inside --layouts dir must fail");
}

#[cfg(unix)]
#[test]
fn package_library_scans_items_under_items_type_id() {
    use oscairn_package::{Container, Selection, read};
    struct TempDir(std::path::PathBuf);
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let dir = TempDir(std::env::temp_dir().join(format!("oscairn-sign-items-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(&dir.0);
    std::fs::create_dir_all(&dir.0).unwrap();

    let key = dir.0.join("author.key");
    assert_eq!(sign(&["key", path(&key)]).0, 0);

    let lib = dir.0.join("lib");
    let model_dir = lib.join("Items/org.oscairn.va.model/Yamaha AN-X.omodel");
    std::fs::create_dir_all(&model_dir).unwrap();
    std::fs::write(
        model_dir.join("model.json"),
        r#"{"format":"org.oscairn.va.model","version":1,"info":{"id":"a1b2c3d4e5f60718","name":"Yamaha AN-X"}}"#,
    )
    .unwrap();

    let pkg = dir.0.join("va-yamaha.olib");
    let (code, _, err) = sign(&[
        "package",
        "--key",
        path(&key),
        "--id",
        "org.oscairn.va.yamaha",
        "--name",
        "Yamaha VA Models",
        "--release",
        "0.1.0",
        "--license",
        "MIT",
        "--models-for",
        "org.oscairn.va@0.16.0",
        "--requires-oscairn",
        "0.2.0..0.9.0",
        "--package-dependency",
        "org.oscairn.va",
        "0.16.0..0.19.3",
        "--library",
        "org.oscairn.va.yamaha",
        "0.1.0",
        "Yamaha VA Models",
        path(&lib),
        path(&pkg),
    ]);
    assert_eq!(code, 0, "package --library with Items/<type-id>/ failed: {err}");

    let c = Container::open(&pkg).unwrap();
    let extracted = dir.0.join("extracted");
    let p = read(&c, &extracted, &Selection::default()).unwrap();
    assert_eq!(p.manifest.parts.len(), 1);
    let part = &p.manifest.parts[0];
    assert_eq!(part.items.len(), 1);
    assert_eq!(part.items[0].kind, "org.oscairn.va.model");
    assert_eq!(part.items[0].id, "a1b2c3d4e5f60718");
    assert_eq!(part.items[0].name, "Yamaha AN-X");
    assert_eq!(part.items[0].path, "Items/org.oscairn.va.model/Yamaha AN-X.omodel");
    // #976: the host range and a dependency's newest version, as given.
    let range = p.manifest.requires_oscairn.as_ref().unwrap();
    assert_eq!((range.min.as_str(), range.max.as_str()), ("0.2.0", "0.9.0"));
    let dep = &p.manifest.dependencies[0];
    assert_eq!((dep.id.as_str(), dep.version.as_str(), dep.max_version.as_str()), ("org.oscairn.va", "0.16.0", "0.19.3"));
    let upside_down = dir.0.join("upside-down.olib");
    let (code, _, err) = sign(&["library-package", "--requires-oscairn", "0.9.0..0.2.0", path(&upside_down), "org.oscairn.va.yamaha", "Yamaha VA Models", path(&lib)]);
    assert!(code != 0 && err.contains("max is older than its min"), "{code} {err}");
}

/// A 64-bit little-endian Mach-O bundle (arm64, MH_BUNDLE) with one LC_LOAD_DYLIB of `name`.
fn mach_o(name: &str) -> Vec<u8> {
    let size = (24 + name.len() + 1).div_ceil(8) * 8;
    let mut command = vec![0u8; size];
    command[..4].copy_from_slice(&0xcu32.to_le_bytes());
    command[4..8].copy_from_slice(&(size as u32).to_le_bytes());
    command[8..12].copy_from_slice(&24u32.to_le_bytes());
    command[24..24 + name.len()].copy_from_slice(name.as_bytes());
    let mut header = vec![0u8; 32];
    header[..4].copy_from_slice(&0xfeedfacfu32.to_le_bytes());
    header[4..8].copy_from_slice(&0x0100000cu32.to_le_bytes());
    header[12..16].copy_from_slice(&8u32.to_le_bytes());
    header[16..20].copy_from_slice(&1u32.to_le_bytes());
    header[20..24].copy_from_slice(&(size as u32).to_le_bytes());
    [header, command].concat()
}

#[test]
fn a_build_linking_homebrew_is_refused_packed_only_when_told_and_reported_by_verify() {
    let dir = Scratch(std::env::temp_dir().join(format!("oscairn-sign-outside-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(&dir.0);
    std::fs::create_dir_all(&dir.0).unwrap();
    let (build, package) = (dir.0.join("Brew.clap"), dir.0.join("Brew.olib"));
    std::fs::write(&build, mach_o("/opt/homebrew/lib/libfftw3.3.dylib")).unwrap();
    let platform_build = format!("macos-arm64={}", path(&build));
    let fftw = "/opt/homebrew/lib/libfftw3.3.dylib";

    let (code, out, err) = sign(&["plugin-package", "--license", "MIT", path(&package), "clap", "com.example.brew", "1.0", "Brew", &platform_build]);
    assert_ne!(code, 0, "{out}{err}");
    assert!(format!("{out}{err}").contains(fftw) && !package.exists(), "refused, naming the library, and no file packed: {out}{err}");
    let (code, out, err) = sign(&["plugin-package", "--license", "MIT", "--allow-outside-libraries", path(&package), "clap", "com.example.brew", "1.0", "Brew", &platform_build]);
    let text = format!("{out}{err}");
    assert!(code == 0 && text.contains("outside") && text.contains(fftw), "packs it when told, saying so: {text}");
    let (code, out, _) = sign(&["verify", path(&package)]);
    assert!(code == 0 && out.contains(&format!("outside clap com.example.brew 1.0 macos-arm64 Brew.clap: {fftw}")), "verify reports it: {out}");
}

#[test]
fn oscairns_own_plugins_load_only_the_systems_libraries_and_their_own() {
    for name in ["OSCAIRN_TEST_PLUGIN", "OSCAIRN_TEST_EFFECT", "OSCAIRN_TEST_INSTRUMENT", "OSCAIRN_TEST_SEQUENCER", "OSCAIRN_TEST_LFO"] {
        let Some(plugin) = std::env::var_os(name).filter(|p| !p.is_empty()) else { continue };
        let outside = oscairn_package::libraries::outside_libraries(Path::new(&plugin)).unwrap();
        assert!(outside.is_empty(), "{name} loads from outside: {outside:?}");
    }
}

#[test]
fn update_makes_a_signed_update_and_verify_update_checks_it_as_a_device_does() {
    let dir = Scratch(std::env::temp_dir().join(format!("oscairn-sign-update-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(&dir.0);
    let key = dir.0.join("maker.key");
    let made = sign(&["key", path(&key)]).1;
    let [_, id, public] = made.split_whitespace().collect::<Vec<_>>()[..] else { panic!("{made}") };
    let image = dir.0.join("rootfs.img");
    std::fs::write(&image, b"system").unwrap();
    let (out, file) = (dir.0.join("one.oupdate"), format!("system={}", path(&image)));
    let (code, said, err) = sign(&["update", path(&key), "fantom-07", "1.2.0", path(&out), &file]);
    assert_eq!((code, said), (0, format!("packed update 1.2.0 for fantom-07 with 1 files, signed by {id}\n")), "{err}");
    let (code, said, _) = sign(&["verify-update", path(&out), "fantom-07", public]);
    assert_eq!((code, said), (0, format!("update 1.2.0 fantom-07 {id}\nfile system {} 6\n", oscairn_package::sha256(b"system"))));
    assert!(sign(&["verify-update", path(&out), "fantom-06", public]).2.contains("another device"));
    assert!(sign(&["verify-update", path(&out), "fantom-07", &"0".repeat(64)]).2.contains("does not trust"));
    assert_eq!(sign(&["verify-update", path(&out), "fantom-07"]).0, 2, "no key is trusted unless named");
    assert_eq!(sign(&["update", path(&key), "fantom-07", "1.2.0", path(&dir.0.join("two.oupdate")), "system"]).0, 2);
}

/// A Mach-O program (MH_EXECUTE) loading `name`: mach_o's bundle with the program's file type.
fn program(name: &str) -> Vec<u8> {
    let mut b = mach_o(name);
    b[12..16].copy_from_slice(&2u32.to_le_bytes());
    b
}

#[test]
fn a_ui_module_is_packed_beside_its_build_and_a_wrong_one_is_refused() {
    use oscairn_package::container::Container;
    use oscairn_package::read::{read, PartState, Selection};
    use oscairn_package::write::bundle_digest;
    let dir = Scratch(std::env::temp_dir().join(format!("oscairn-sign-ui-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(&dir.0);
    let (build, src) = (dir.0.join("Vocal.clap"), dir.0.join("src"));
    std::fs::create_dir_all(src.join("ui/macos-arm64")).unwrap();
    std::fs::write(&build, mach_o("/usr/lib/libSystem.B.dylib")).unwrap();
    let module = src.join("ui/macos-arm64/vocal-ui");
    std::fs::write(&module, program("/usr/lib/libSystem.B.dylib")).unwrap();
    std::fs::write(src.join("ui/macos-arm64/theme.json"), b"{}").unwrap();
    let ui = |path: &str, platforms: &str| {
        let file = src.join("ui.json");
        let text = format!(r#"{{"modules":[{{"platforms":[{platforms}],"path":"{path}"}}],"modes":[{{"id":"full","min":[960,560]}}],"prefer":"custom"}}"#);
        std::fs::write(&file, text).unwrap();
        file
    };
    let package = dir.0.join("Vocal.olib");
    let pack = |ui: &Path, extra: &[&str]| {
        let _ = std::fs::remove_file(&package);
        let b = format!("macos-arm64={}", path(&build));
        let args = [
            &["plugin-package", "--license", "MIT", "--ui", "com.example.vocal", path(ui)][..],
            extra,
            &[path(&package), "clap", "com.example.vocal", "1.0", "Vocal", &b],
        ]
        .concat();
        let (code, out, err) = sign(&args);
        (code, format!("{out}{err}"))
    };

    let (code, said) = pack(&ui("ui/{platform}/vocal-ui", r#""macos-arm64""#), &[]);
    assert_eq!(code, 0, "a good module packs: {said}");
    let scratch = dir.0.join("read");
    let p = read(&Container::open(&package).unwrap(), &scratch, &Selection::default()).unwrap();
    let got = p.manifest.plugins[0].ui.as_ref().expect("the ui block is in the manifest");
    assert_eq!((got.modules[0].path.as_str(), got.prefer_custom), ("ui/{platform}/vocal-ui", true));
    let PartState::Read { listing, root } = &p.parts[0] else { panic!("the build part is read") };
    for f in ["ui/macos-arm64/vocal-ui", "ui/macos-arm64/theme.json"] {
        assert!(listing.files.iter().any(|x| x.path == f), "the build part carries {f}");
    }
    assert_eq!(std::fs::read(root.join("ui/macos-arm64/vocal-ui")).unwrap(), std::fs::read(&module).unwrap());
    assert_eq!(p.manifest.parts[0].builds[0].sha256, bundle_digest(&build).unwrap(), "the UI module leaves the bundle's digest as it is");

    let refused = |ui: &Path, extra: &[&str], why: &str| {
        let (code, said) = pack(ui, extra);
        assert!(code != 0 && said.contains(why) && !package.exists(), "refused for {why}, and nothing packed: {said}");
    };
    // Hostile or wrong paths, a module for a platform the package has no build for, and none at its path.
    refused(&ui("ui/../../etc/passwd", r#""macos-arm64""#), &[], "not a plain path");
    refused(&ui("bin/{platform}/vocal-ui", r#""macos-arm64""#), &[], "within the package's ui/ folder");
    refused(&ui("ui/{platform}/vocal-ui", r#""macos-arm64","linux-arm64""#), &[], "a module for linux-arm64, where the package has no build of it");
    refused(&ui("ui/{platform}/nothing", r#""macos-arm64""#), &[], "the UI module ui/macos-arm64/nothing is not a file");
    // A link is not packed; a script or a library is no program.
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&module, src.join("ui/macos-arm64/linked")).unwrap();
        refused(&ui("ui/{platform}/linked", r#""macos-arm64""#), &[], "is not a file");
        std::fs::remove_file(src.join("ui/macos-arm64/linked")).unwrap();
    }
    std::fs::write(src.join("ui/macos-arm64/script"), b"#!/bin/sh\necho hi\n").unwrap();
    refused(&ui("ui/{platform}/script", r#""macos-arm64""#), &[], "ui/macos-arm64/script is not an executable program");
    std::fs::remove_file(src.join("ui/macos-arm64/script")).unwrap();
    std::fs::write(src.join("ui/macos-arm64/lib.dylib"), mach_o("/usr/lib/libSystem.B.dylib")).unwrap();
    refused(&ui("ui/{platform}/lib.dylib", r#""macos-arm64""#), &[], "is not an executable program");
    std::fs::remove_file(src.join("ui/macos-arm64/lib.dylib")).unwrap();
    // A module (or a file beside it) linking Homebrew: refused, packed only when told, saying so.
    let fftw = "/opt/homebrew/lib/libfftw3.3.dylib";
    std::fs::write(&module, program(fftw)).unwrap();
    let good = ui("ui/{platform}/vocal-ui", r#""macos-arm64""#);
    refused(&good, &[], &format!("ui/macos-arm64/vocal-ui: {fftw}"));
    let (code, said) = pack(&good, &["--allow-outside-libraries"]);
    assert!(code == 0 && said.contains("--allow-outside-libraries") && said.contains(fftw), "packs it when told, saying so: {said}");
    std::fs::write(&module, program("/usr/lib/libSystem.B.dylib")).unwrap();
    std::fs::write(src.join("ui/macos-arm64/helper.dylib"), mach_o(fftw)).unwrap();
    refused(&good, &[], &format!("ui/macos-arm64/helper.dylib: {fftw}"));
    std::fs::remove_file(src.join("ui/macos-arm64/helper.dylib")).unwrap();
    // A --ui for a plugin the package does not hold.
    let b = format!("macos-arm64={}", path(&build));
    let (code, _, said) = sign(&[
        "plugin-package",
        "--license",
        "MIT",
        "--ui",
        "com.example.other",
        path(&good),
        path(&package),
        "clap",
        "com.example.vocal",
        "1.0",
        "Vocal",
        &b,
    ]);
    assert!(code != 0 && said.contains("does not hold"), "{said}");
}
