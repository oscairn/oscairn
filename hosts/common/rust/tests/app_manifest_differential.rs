// SPDX-License-Identifier: AGPL-3.0-or-later
// Differential for hosts/common/AppManifest.cpp, using its real C++ reader and real files.

use oscairn_hosts_common::app_manifest::{self, AppManifest};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::LazyLock;

#[path = "../../../../core/test-support/recorded.rs"]
mod recorded;
/// What the C++ answered; it is built and asked only with OSCAIRN_ORACLE set.
static CPP: recorded::Recorded = recorded::Recorded::new(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/recorded/app_manifest.txt"));

static ORACLE: LazyLock<PathBuf> = LazyLock::new(|| {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let root = manifest.join("../../..");
    let target = std::env::var_os("CARGO_TARGET_DIR").map_or_else(|| manifest.join("target"), PathBuf::from);
    std::fs::create_dir_all(&target).expect("the target directory");
    let out = target.join("hosts-common-manifest-oracle");
    let cxx = std::env::var("CXX").unwrap_or_else(|_| "c++".into());
    let built = Command::new(cxx)
        .args(["-std=c++20", "-O0", "-I"])
        .arg(manifest.join(".."))
        .arg("-I")
        .arg(root.join("core/control/include"))
        .arg("-I")
        .arg(root.join("core/control/third_party"))
        .arg(manifest.join("tests/app_manifest_oracle.cpp"))
        .arg(manifest.join("../AppManifest.cpp"))
        .arg("-o")
        .arg(&out)
        .output()
        .expect("runs the C++ compiler");
    assert!(built.status.success(), "the oracle does not build:\n{}{}", String::from_utf8_lossy(&built.stdout), String::from_utf8_lossy(&built.stderr));
    out
});

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(unix)]
fn path_bytes(path: &Path) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt;
    path.as_os_str().as_bytes().to_vec()
}

#[cfg(not(unix))]
fn path_bytes(path: &Path) -> Vec<u8> {
    recorded::slashes(&path.to_string_lossy()).into_bytes()
}

/// What the C++ makes of `folder`, whose app.json files are `contents`.
fn cpp(mode: &str, folder: &Path, contents: &[u8]) -> String {
    // The builds are named for the platform, which the answer does not tell.
    let contents = String::from_utf8_lossy(contents).replace(&app_manifest::platform(), "PLATFORM");
    CPP.text([mode.as_bytes(), b" ", &path_bytes(folder), b"\n", contents.as_bytes()].concat(), || oracle(mode, folder))
}

fn oracle(mode: &str, folder: &Path) -> String {
    let output = Command::new(&*ORACLE).arg(mode).arg(folder).output().expect("runs the C++ oracle");
    assert!(output.status.success(), "the oracle fails: {}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).expect("the oracle's output is ASCII")
}

fn dump_ordered(manifest: &AppManifest) -> String {
    let mut out = format!(
        "ok\nid {}\nname {}\nversion {}\nfolder {}\nexecutable {}\noffers {}\n",
        hex(&manifest.id),
        hex(&manifest.name),
        hex(&manifest.version),
        hex(&path_bytes(&manifest.folder)),
        hex(&path_bytes(&manifest.executable)),
        manifest.offers.len()
    );
    for offer in &manifest.offers {
        out.push_str(&format!("{} {}\n", hex(&offer.action), hex(&offer.name)));
    }
    out.push_str(&format!("asks {}\n", manifest.asks.len()));
    for value in &manifest.asks {
        out.push_str(&format!("{}\n", hex(value)));
    }
    out.push_str(&format!("reserve {}\nmaximum {}\n", manifest.reserve, manifest.maximum));
    out.push_str(&format!("permissions {}\n", manifest.permissions.len()));
    for value in &manifest.permissions {
        out.push_str(&format!("{}\n", hex(value)));
    }
    out.push_str("end\n");
    out
}

fn actual_read(folder: &Path) -> String {
    match app_manifest::read_app_manifest(folder) {
        Ok(manifest) => dump_ordered(&manifest),
        // The message names the folder.
        Err(message) if cfg!(windows) => format!("error {}\nend\n", hex(recorded::slashes(&String::from_utf8(message).unwrap()).as_bytes())),
        Err(message) => format!("error {}\nend\n", hex(&message)),
    }
}

fn base() -> String {
    r#"{"format":"oscairn.app","version":1,"id":"app.one","name":"App é","appVersion":2.5,"offers":[{"action":"play","name":7}],"asks":["play","bad action",3,true],"permissions":["audio",4,false,{},null],"memory":{"reserve":-4,"max":12}}"#.into()
}

fn with_build(build: &str) -> Vec<u8> {
    format!("{{\"format\":\"oscairn.app\",\"version\":1,\"id\":\"app.one\",\"name\":\"App\",\"builds\":{{\"{}\":\"{}\"}}}}", app_manifest::platform(), build)
        .into_bytes()
}

#[test]
fn manifests_match_cpp() {
    let root = recorded::folder("manifest-cases");
    let mut cases: Vec<(&str, Option<Vec<u8>>)> = vec![
        ("valid", Some(base().into_bytes())),
        ("missing", None),
        ("array", Some(b"[]".to_vec())),
        ("malformed", Some(b"{".to_vec())),
        ("format", Some(base().replace("oscairn.app", "other").into_bytes())),
        ("version", Some(base().replace("\"version\":1", "\"version\":1.0").into_bytes())),
        ("id-empty", Some(base().replace("app.one", "").into_bytes())),
        ("id-128", Some(base().replace("app.one", &"a".repeat(128)).into_bytes())),
        ("id-129", Some(base().replace("app.one", &"a".repeat(129)).into_bytes())),
        ("id-slash", Some(base().replace("app.one", "bad/id").into_bytes())),
        ("name-blank", Some(base().replace("App é", " \t\r\n").into_bytes())),
        ("name-64", Some(base().replace("App é", &"é".repeat(64)).into_bytes())),
        ("name-65", Some(base().replace("App é", &"é".repeat(65)).into_bytes())),
        ("build-valid", Some(with_build("bin/app"))),
        ("build-empty", Some(with_build(""))),
        ("build-absolute", Some(with_build("/tmp/app"))),
        ("build-home", Some(with_build("~/app"))),
        ("build-dotdot", Some(with_build("a..b"))),
        ("build-escape", Some(with_build("a/../b"))),
        ("offer-action", Some(base().replace("\"action\":\"play\"", "\"action\":\"bad action\"").into_bytes())),
        ("memory-bounds", Some(base().replace("\"reserve\":-4,\"max\":12", "\"reserve\":-2147483648,\"max\":2147483647").into_bytes())),
        ("memory-double", Some(base().replace("\"reserve\":-4,\"max\":12", "\"reserve\":1.0,\"max\":2e3").into_bytes())),
        ("build-nul", Some(with_build("a\\u0000b"))),
        ("raw-name", Some(b"{\"format\":\"oscairn.app\",\"version\":1,\"id\":\"raw\",\"name\":\"\x80\xff\"}".to_vec())),
    ];
    let exact = base().into_bytes();
    let mut exact_sized = exact.clone();
    exact_sized.resize(256 * 1024, b' ');
    let mut over_sized = exact;
    over_sized.resize(256 * 1024 + 1, b' ');
    cases.push(("size-exact", Some(exact_sized)));
    cases.push(("size-over", Some(over_sized)));
    for (name, contents) in cases {
        let folder = root.join(name);
        std::fs::create_dir_all(&folder).expect("the case folder");
        if let Some(contents) = &contents {
            std::fs::write(folder.join("app.json"), contents).expect("the app.json case");
        }
        let expected = cpp("read", &folder, &contents.unwrap_or_default());
        let actual = actual_read(&folder);
        assert!(expected == actual, "manifest {name}:\n--- C++\n{expected}\n--- Rust\n{actual}");
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        let folder = root.join(std::ffi::OsString::from_vec(b"nonutf8-\xff".to_vec()));
        let expected = cpp("read", &folder, b"");
        let actual = actual_read(&folder);
        assert!(expected == actual, "non-UTF-8 folder:\n--- C++\n{expected}\n--- Rust\n{actual}");
    }
    std::fs::remove_dir_all(&root).expect("remove the cases");
}

#[test]
fn find_apps_matches_cpp_order_and_skips() {
    let root = recorded::folder("manifest-find");
    for (folder, contents) in [("z", base().replace("app.one", "z.app")), ("a", base().replace("app.one", "a.app")), ("bad", "{".into())] {
        let directory = root.join(folder);
        std::fs::create_dir_all(&directory).expect("the find case folder");
        std::fs::write(directory.join("app.json"), contents).expect("the find app.json");
    }
    let expected = cpp("find", &root, base().as_bytes());
    let mut actual = String::new();
    for manifest in app_manifest::find_apps(&root) {
        actual.push_str(&dump_ordered(&manifest));
    }
    assert!(expected == actual, "findApps:\n--- C++\n{expected}\n--- Rust\n{actual}");
    std::fs::remove_dir_all(&root).expect("remove the find cases");
}

fn unhex(text: &str) -> Vec<u8> {
    text.as_bytes()
        .chunks_exact(2)
        .map(|pair| {
            let digit = |c: u8| match c {
                b'0'..=b'9' => c - b'0',
                b'a'..=b'f' => c - b'a' + 10,
                _ => panic!("oracle hex"),
            };
            let [high, low] = pair else { panic!("oracle hex") };
            digit(*high) << 4 | digit(*low)
        })
        .collect()
}

#[test]
fn apps_folder_matches_cpp_layouts() {
    let rust_exe = std::env::current_exe().expect("the Rust test executable");
    let rust_apps = rust_exe.parent().expect("the Rust executable folder").join("Apps");
    let _ = std::fs::remove_dir(&rust_apps); // an earlier run's
    assert!(app_manifest::apps_folder().ends_with("share/oscairn/apps"));
    std::fs::create_dir(&rust_apps).expect("the Rust Apps folder");
    assert_eq!(app_manifest::apps_folder(), rust_apps);
    std::fs::remove_dir(&rust_apps).expect("remove the test Rust Apps folder");
    if recorded::live() {
        // The C++'s own: the same layouts, beside its program.
        let apps = || {
            let expected = oracle("apps", Path::new(""));
            PathBuf::from(String::from_utf8(unhex(expected.lines().next().expect("the oracle path"))).expect("UTF-8"))
        };
        let cpp_apps = ORACLE.parent().expect("the oracle executable folder").join("Apps");
        let _ = std::fs::remove_dir(&cpp_apps);
        assert!(apps().ends_with("share/oscairn/apps"));
        std::fs::create_dir(&cpp_apps).expect("the C++ Apps folder");
        assert_eq!(apps(), cpp_apps);
        std::fs::remove_dir(&cpp_apps).expect("remove the test C++ Apps folder");
    }
}
