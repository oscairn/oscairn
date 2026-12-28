// SPDX-License-Identifier: AGPL-3.0-or-later
//! Where no plugin binary may load (iOS, #965), a package installs its data parts and leaves its build parts unread:
//! nothing of a build is unpacked onto the disk.
//! One test: forbidding binaries is for the rest of the process.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use oscairn_control::json::{self, Value};
use oscairn_control::{JsonRpc, Session};
use oscairn_package::manifest::Manifest;
use oscairn_package::rules::platform;
use oscairn_package::signing::{build_message, Key};
use oscairn_package::write::bundle_digest;
use std::fs;
use std::path::Path;

fn write_file(path: &Path, content: &[u8]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

/// Every file's name under `root`.
fn names(root: &Path) -> Vec<String> {
    let mut out = Vec::new();
    for e in fs::read_dir(root).into_iter().flatten().flatten() {
        let path = e.path();
        out.push(e.file_name().to_string_lossy().into_owned());
        if path.is_dir() {
            out.extend(names(&path));
        }
    }
    out
}

#[test]
fn a_package_installs_its_data_and_skips_its_builds_where_binaries_cannot_load() {
    oscairn_clap_host::forbid_dynamic_loading();
    let home = std::env::temp_dir().join(format!("oscairn-ios-packages-{}", std::process::id()));
    let _ = fs::remove_dir_all(&home);
    fs::create_dir_all(&home).unwrap();
    std::env::set_var("OSCAIRN_DATA_HOME", &home);

    let plat = platform();
    let src = home.join("src");
    write_file(&src.join("build/demo.clap"), b"fake-clap-binary");
    write_file(
        &src.join("lib/Sounds/Lead/sound.json"),
        br#"{"format":"oscairn.sound","version":9,"info":{"id":"s1","name":"Lead"},"dependencies":{"items":[]},"nodes":[]}"#,
    );
    let plugin_key = Key::from_seed(&[1u8; 32]);
    let digest = bundle_digest(&src.join("build/demo.clap")).unwrap();
    let sig = plugin_key.sign(&build_message("clap", "org.example.synth", "1.0.0", &plat, &digest));
    let (z1, z2) = ("1".repeat(64), "2".repeat(64));
    let manifest = format!(
        concat!(
            r#"{{"format":"oscairn.package","version":4,"id":"org.example.pack","name":"Demo Pack","release":"1.0.0","license":"MIT","#,
            r#""dependencies":{{"packages":[]}},"plugins":[{{"format":"clap","id":"org.example.synth","version":"1.0.0","name":"Demo Synth"}}],"parts":["#,
            r#"{{"kind":"build","role":"required","platform":"{plat}","listing":{{"sha256":"{z1}","size":1}},"installed":1,"builds":[{{"format":"clap","id":"org.example.synth","version":"1.0.0","path":"demo.clap","sha256":"{digest}","signatures":[{{"key":"{key}","signature":"{sig}"}}]}}]}},"#,
            r#"{{"kind":"library","role":"required","id":"org.example.pack","version":"1.0.0","name":"Demo Pack","listing":{{"sha256":"{z2}","size":1}},"installed":1,"items":[{{"kind":"sound","id":"s1","name":"Lead","path":"Sounds/Lead"}}]}}"#,
            r#"]}}"#,
        ),
        plat = plat,
        z1 = z1,
        z2 = z2,
        digest = digest,
        key = sig.key,
        sig = sig.signature,
    );
    let manifest = Manifest::parse(manifest.as_bytes()).unwrap();
    let olib = home.join("demo-pack.olib");
    oscairn_package::write::write(&olib, &manifest, &[src.join("build"), src.join("lib")], Some(&Key::from_seed(&[3u8; 32]))).unwrap();
    fs::remove_dir_all(&src).unwrap();

    let mut session = Session::new(48000.0, 256).unwrap();
    let request =
        format!(r#"{{"jsonrpc":"2.0","id":1,"method":"library.install","params":{{"file":{},"asLibrary":true}}}}"#, json::quote(&olib.to_string_lossy()));
    let reply = JsonRpc::new().dispatch(&mut session, request.as_bytes()).expect("a reply");
    let reply = json::parse(reply.as_bytes()).expect("JSON");
    let result = reply.member("result").unwrap_or_else(|| panic!("installed, not {reply:?}"));
    assert_eq!(result.member("added"), Some(&Value::Number("1".into())), "the library's sound");
    let left: Vec<String> = names(&home).into_iter().filter(|n| n != "demo-pack.olib").collect();
    assert!(left.iter().any(|n| n == "sound.json"), "{left:?}");
    assert!(!left.iter().any(|n| n == "demo.clap"), "a build unpacked: {left:?}");
    drop(session);
    let _ = fs::remove_dir_all(&home);
}
