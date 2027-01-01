// SPDX-License-Identifier: AGPL-3.0-or-later
//! The apps' host (apps/host.rs) against the real engine (OSCAIRN_ENGINE; skipped without one), with two apps that are
//! small Python programs: a setlist app that takes Performances (it writes each to its data folder and answers), and
//! an app that asks for one to be added, which the host gives the app chosen. Each is started from its manifest with a
//! connection the engine made for it, never the socket.

use super::*;
use crate::apps::{host::Host, platform, Registry, OPEN, SEND_PERFORMANCE};
use std::path::Path;
use std::sync::mpsc;

/// The setlist app: answers pings, and each Performance sent is a line of `added.txt` in its data folder.
const GIG: &str = r#"#!/usr/bin/env python3
import json, os, socket, sys
s = socket.socket(fileno=int(os.environ["OSCAIRN_CONTROL_FD"]))
data = os.environ["OSCAIRN_APP_DATA"]
print("gig started", flush=True)
n = 0
def send(method, params):
    global n
    n += 1
    s.sendall((json.dumps({"jsonrpc": "2.0", "id": n, "method": method, "params": params}) + "\n").encode())
for line in s.makefile("r"):
    m = json.loads(line)
    p = m.get("params", {})
    if m.get("method") == "apps.ping":
        send("apps.pong", {"ping": p["ping"]})
    elif m.get("method") == "apps.requested" and p["action"] == "oscairn.send.performance":
        with open(os.path.join(data, "added.txt"), "a") as f:
            f.write(p["argument"] + "\n")
        send("apps.answer", {"request": p["request"], "result": "Gig"})
    elif m.get("method") == "apps.requested":
        print("asked " + p["action"], flush=True)
"#;

/// The asking app: told `go`, it asks its host for a Performance to be added and answers `go` with what came back.
const ASKER: &str = r#"#!/usr/bin/env python3
import json, os, socket
s = socket.socket(fileno=int(os.environ["OSCAIRN_CONTROL_FD"]))
n = 0
go = None
mine = {}
def send(method, params):
    global n
    n += 1
    s.sendall((json.dumps({"jsonrpc": "2.0", "id": n, "method": method, "params": params}) + "\n").encode())
    return n
for line in s.makefile("r"):
    m = json.loads(line)
    p = m.get("params", {})
    if m.get("method") == "apps.ping":
        send("apps.pong", {"ping": p["ping"]})
    elif m.get("method") == "apps.requested" and p["action"] == "com.example.go":
        go = p["request"]
        send("apps.request", {"action": "oscairn.send.performance", "argument": "from-asker"})
    elif m.get("method") == "apps.answered" and go is not None:
        send("apps.answer", {"request": go, "result": "asked:" + p.get("result", "")})
        go = None
"#;

fn app(root: &Path, folder: &str, id: &str, offers: &[&str], script: &str) {
    use std::os::unix::fs::PermissionsExt;
    let dir = root.join(folder);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("app.py"), script).unwrap();
    std::fs::set_permissions(dir.join("app.py"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let offers: Vec<_> = offers.iter().map(|a| json!({"action": a})).collect();
    let manifest = json!({"format": "oscairn.app", "version": 1, "id": id, "name": folder, "builds": {platform(): "app.py"}, "offers": offers, "permissions": ["library"]});
    std::fs::write(dir.join("app.json"), manifest.to_string()).unwrap();
}

fn answer(rx: &mpsc::Receiver<(u64, Result<String, String>)>, log: impl Fn() -> String) -> (u64, Result<String, String>) {
    rx.recv_timeout(std::time::Duration::from_secs(20)).unwrap_or_else(|_| panic!("no answer in 20 s; {}", log()))
}

#[test]
fn the_host_starts_the_app_chosen_and_relays_requests_both_ways() {
    let Some(engine) = RealEngine::start("apps-host", &[]) else {
        eprintln!("the_host_starts_the_app_chosen_and_relays_requests_both_ways: skipped, OSCAIRN_ENGINE is not set");
        return;
    };
    if std::process::Command::new("python3").arg("-c").arg("pass").status().map_or(true, |s| !s.success()) {
        eprintln!("the_host_starts_the_app_chosen_and_relays_requests_both_ways: skipped, no python3");
        return;
    }
    engine.call("session.hello", json!({})); // the engine listens
    let root = engine.home.join("apps-test");
    let (apps, config, data) = (root.join("apps"), root.join("config"), root.join("data"));
    app(&apps, "gig", "com.example.gig", &[SEND_PERFORMANCE], GIG);
    app(&apps, "asker", "com.example.asker", &["com.example.go"], ASKER);
    let (tx, rx) = mpsc::channel();
    let (a, c) = (apps.clone(), config.clone());
    let host = Host::start(engine.socket.clone(), Some(data.clone()), move || Registry::load(Some(&a), Some(&c)), move |t, r| {
        let _ = tx.send((t, r));
    }, |_| {}, |_| {});
    let log = |id: &str| std::fs::read_to_string(data.join(format!("Logs/apps/{id}.log"))).unwrap_or_default();
    let added = || std::fs::read_to_string(data.join("AppData/com.example.gig/added.txt")).unwrap_or_default();
    let mut registry = Registry::load(Some(&apps), Some(&config));
    let gig = registry.app("com.example.gig").unwrap().clone();
    // Its tile chosen on Home: it is started and asked nothing. Chosen again while it runs: asked to come forward, which is
    // done once asked, whatever the app says of it (this one says nothing).
    host.ask(gig.clone(), OPEN, "", 10);
    let first = answer(&rx, || log("com.example.gig"));
    let group = first.1.clone().unwrap();
    assert!(group.parse::<i32>().is_ok_and(|g| g > 1), "its process group: {group}");
    assert_eq!(first, (10, Ok(group.clone())));
    host.ask(gig.clone(), OPEN, "", 11);
    assert_eq!(answer(&rx, || log("com.example.gig")), (11, Ok(group)), "the same process group");
    // The shell's own request: the app answers on the connection it was started with.
    host.ask(gig.clone(), SEND_PERFORMANCE, "p1", 1);
    assert_eq!(answer(&rx, || log("com.example.gig")), (1, Ok("Gig".into())));
    host.ask(gig, SEND_PERFORMANCE, "p2", 2);
    assert_eq!(answer(&rx, || log("com.example.gig")), (2, Ok("Gig".into())));
    assert_eq!(added(), "p1\np2\n");
    assert_eq!(log("com.example.gig"), "gig started\nasked app.open\n", "started once, asked to come forward once, its output in its log");
    // An app's own request: with the shell's Setlist and the gig app both taking Performances and none chosen, it is
    // canceled; once the gig app is chosen, it is the one that answers.
    let asker = registry.app("com.example.asker").unwrap().clone();
    host.ask(asker.clone(), "com.example.go", "", 3);
    assert_eq!(answer(&rx, || log("com.example.asker")), (3, Ok("asked:".into())));
    registry.choose(SEND_PERFORMANCE, Some("com.example.gig")).unwrap();
    host.ask(asker, "com.example.go", "", 4);
    assert_eq!(answer(&rx, || log("com.example.asker")), (4, Ok("asked:Gig".into())));
    assert_eq!(added(), "p1\np2\nfrom-asker\n");
    // An app that cannot start is said, not waited on.
    let mut broken = registry.app("com.example.gig").unwrap().clone();
    broken.id = "com.example.broken".into();
    broken.executable = Some(root.join("nothing-here"));
    host.ask(broken, SEND_PERFORMANCE, "p3", 5);
    let (token, result) = answer(&rx, String::new);
    assert_eq!(token, 5);
    assert!(result.is_err(), "{result:?}");
    drop(host); // the shell quits: its apps stop
}

/// An app from a package, end to end (RFC 0022 step 5, #156), against the real engine (OSCAIRN_ENGINE) with packages made
/// by oscairn-sign (OSCAIRN_SIGN; ctest gives both): installed into the data folder's app store and started from
/// there by the host; not removed while it runs; an update that fails its first start rolled back to the version before
/// it, and one that starts cleanly kept, the earlier one gone; its data folder kept across versions and after removal.
#[test]
fn an_app_from_a_package_is_installed_started_updated_and_removed() {
    let name = "an_app_from_a_package_is_installed_started_updated_and_removed";
    let Some(sign) = std::env::var_os("OSCAIRN_SIGN").filter(|s| !s.is_empty()).map(std::path::PathBuf::from) else {
        eprintln!("{name}: skipped, OSCAIRN_SIGN is not set");
        return;
    };
    let Some(engine) = RealEngine::start("apps-install", &[]) else {
        eprintln!("{name}: skipped, OSCAIRN_ENGINE is not set");
        return;
    };
    if std::process::Command::new("python3").arg("-c").arg("pass").status().map_or(true, |s| !s.success()) {
        eprintln!("{name}: skipped, no python3");
        return;
    }
    let run = |args: &[&std::ffi::OsStr]| {
        let out = std::process::Command::new(&sign).args(args).output().unwrap();
        assert!(out.status.success(), "oscairn-sign {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let root = engine.home.join("packages");
    std::fs::create_dir_all(&root).unwrap();
    let key = root.join("publisher.key");
    std::fs::write(&key, format!("oscairn-key-1\n{}\n", "5a".repeat(32))).unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    std::fs::write(root.join("probe"), "probe").unwrap();
    run(&[ "file".as_ref(), key.as_os_str(), root.join("probe").as_os_str(), root.join("probe.sig").as_os_str()]);
    let public = run(&["verify-file".as_ref(), root.join("probe").as_os_str(), root.join("probe.sig").as_os_str()]).split_whitespace().nth(2).unwrap().to_string();
    engine.call("trust.set", json!({"key": public, "name": "Example", "scope": ["apps"]}));
    // Each version: the gig app answering with its version, or (2.0.0) one that fails as it starts.
    let package = |version: &str, program: &str| {
        let folder = root.join(version);
        app(&folder, "gig", "com.example.gig", &[SEND_PERFORMANCE], program);
        let mut manifest: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(folder.join("gig/app.json")).unwrap()).unwrap();
        manifest["appVersion"] = json!(version);
        std::fs::write(folder.join("gig/app.json"), manifest.to_string()).unwrap();
        run(&["app".as_ref(), key.as_os_str(), platform().as_ref(), folder.join("gig").as_os_str()]);
        let olib = root.join(format!("gig-{version}.olib"));
        let spec = format!("{}={}", platform(), folder.join("gig").display());
        let args = ["package", "--key", key.to_str().unwrap(), "--id", "com.example.gig-package", "--name", "Gig", "--release", version, "--license", "MIT", "--app", &spec, olib.to_str().unwrap()];
        run(&args.map(std::ffi::OsStr::new));
        olib
    };
    let answering = |version: &str| GIG.replace("\"Gig\"", &format!("\"Gig {version}\""));
    let (v1, v2, v3) = (package("1.0.0", &answering("1.0.0")), package("2.0.0", "#!/bin/sh\nexit 3\n"), package("3.0.0", &answering("3.0.0")));
    let data = engine.home.join("data");
    let store = data.join("Apps");
    // As the install prompt sends it once the person has said yes (#710).
    let install = |olib: &Path| engine.call("library.install", json!({"file": olib, "asLibrary": true, "grant": {"com.example.gig": {"version": "1.0.0", "key": public, "permissions": ["library"]}}}));
    let versions = || -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(&store).map(|d| d.filter_map(Result::ok).map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| !n.starts_with('.')).collect()).unwrap_or_default();
        v.sort();
        v
    };
    let wait_for = |want: &[&str], why: &str| {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while versions() != want {
            assert!(std::time::Instant::now() < until, "{why}: {:?}", versions());
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    };
    let registry = { let data = data.clone(); move || Registry::default().with_installed(Some(&data)) };
    let gig = |r: &Registry| r.app("com.example.gig").expect("installed").clone();
    let start_host = || {
        let (tx, rx) = mpsc::channel();
        let (rtx, reports) = mpsc::channel();
        let host = Host::start(engine.socket.clone(), Some(data.clone()), registry.clone(), move |t, r| {
            let _ = tx.send((t, r));
        }, move |r: crate::apps::host::Report| {
            let _ = rtx.send(r.text);
        }, |_| {});
        (host, rx, reports)
    };
    let log = || std::fs::read_to_string(data.join("Logs/apps/com.example.gig.log")).unwrap_or_default();

    // Installed and started from the store.
    install(&v1);
    assert_eq!(versions(), ["com.example.gig@1.0.0"]);
    let (host, rx, _) = start_host();
    let app = gig(&registry());
    assert_eq!((app.version.as_str(), app.trial, app.folder.starts_with(&store)), ("1.0.0", false, true));
    host.ask(app, SEND_PERFORMANCE, "p1", 1);
    assert_eq!(answer(&rx, log), (1, Ok("Gig 1.0.0".into())), "started from the app store");
    // Not removed while it runs.
    let refused = engine.try_call("packages.uninstall", json!({"id": "com.example.gig-package"})).expect_err("refused while it runs");
    assert!(refused["message"].as_str().unwrap().contains("is running"), "{refused}");
    assert_eq!(versions(), ["com.example.gig@1.0.0"]);
    // An update goes in beside it while it runs, and applies at its next start: 2.0.0 fails to start and is rolled back.
    install(&v2);
    assert_eq!(versions(), ["com.example.gig@1.0.0", "com.example.gig@2.0.0"]);
    drop(host); // the app closes
    let (host, rx, reports) = start_host();
    let app = gig(&registry());
    assert_eq!((app.version.as_str(), app.trial), ("2.0.0", true));
    host.ask(app, SEND_PERFORMANCE, "p2", 2);
    let said = reports.recv_timeout(std::time::Duration::from_secs(20)).expect("a report");
    assert!(said.ends_with("Its update did not start, so the version before it is back."), "{said}");
    wait_for(&["com.example.gig@1.0.0"], "the update rolled back");
    let record = engine.call("packages.installed", json!({}))["packages"].as_array().unwrap().iter().find(|p| p["id"] == "com.example.gig-package").cloned().unwrap();
    assert_eq!(record["parts"][0]["version"], "1.0.0", "its record names the version kept: {record}");
    let app = gig(&registry());
    host.ask(app, SEND_PERFORMANCE, "p3", 3);
    assert_eq!(answer(&rx, log).1, Ok("Gig 1.0.0".into()), "the version before it runs again");
    drop(host);
    // 3.0.0 starts cleanly: once it has run CLEAN_START, the earlier version goes.
    install(&v3);
    let (host, rx, _) = start_host();
    let app = gig(&registry());
    assert_eq!((app.version.as_str(), app.trial), ("3.0.0", true));
    host.ask(app, SEND_PERFORMANCE, "p4", 4);
    assert_eq!(answer(&rx, log).1, Ok("Gig 3.0.0".into()));
    wait_for(&["com.example.gig@3.0.0"], "the update kept, the earlier version gone");
    assert!(!gig(&registry()).trial);
    drop(host);
    // Its data was kept across every version, and stays after removal unless asked.
    let added = data.join("AppData/com.example.gig/added.txt");
    assert_eq!(std::fs::read_to_string(&added).unwrap(), "p1\np3\np4\n");
    engine.call("packages.uninstall", json!({"id": "com.example.gig-package"}));
    assert!(versions().is_empty() && registry().app("com.example.gig").is_none(), "removed");
    assert!(added.is_file(), "its data kept");
}

/// Sends `line` to `to` with `fd` riding on it (SCM_RIGHTS), as the engine sends an apps.connect reply.
/// The Library's install of an archive against the real engine, as a person does it (#710): an app's first install and an
/// update asking for more wait for the install prompt, and only the person's yes, sent as `grant`, puts them in, the yes
/// recorded with what was granted; declining installs nothing.
#[test]
fn the_install_prompt_holds_an_apps_install_and_its_wider_update_until_the_person_says_yes() {
    use super::library::{footer, labels, rows};
    let name = "the_install_prompt_holds_an_apps_install_and_its_wider_update_until_the_person_says_yes";
    let Some(sign) = std::env::var_os("OSCAIRN_SIGN").filter(|s| !s.is_empty()).map(std::path::PathBuf::from) else {
        eprintln!("{name}: skipped, OSCAIRN_SIGN is not set");
        return;
    };
    let Some(engine) = RealEngine::start("apps-prompt", &[]) else {
        eprintln!("{name}: skipped, OSCAIRN_ENGINE is not set");
        return;
    };
    let run = |args: &[&std::ffi::OsStr]| {
        let out = std::process::Command::new(&sign).args(args).output().unwrap();
        assert!(out.status.success(), "oscairn-sign {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let root = engine.home.join("packages");
    std::fs::create_dir_all(&root).unwrap();
    let key = root.join("publisher.key");
    std::fs::write(&key, format!("oscairn-key-1\n{}\n", "6b".repeat(32))).unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    std::fs::write(root.join("probe"), "probe").unwrap();
    run(&["file".as_ref(), key.as_os_str(), root.join("probe").as_os_str(), root.join("probe.sig").as_os_str()]);
    let public = run(&["verify-file".as_ref(), root.join("probe").as_os_str(), root.join("probe.sig").as_os_str()]).split_whitespace().nth(2).unwrap().to_string();
    engine.call("trust.set", json!({"key": public, "name": "Example", "scope": ["apps"]}));
    let package = |version: &str, permissions: &[&str]| {
        let folder = root.join(version);
        app(&folder, "Gig", "com.example.gig", &[SEND_PERFORMANCE], GIG);
        let mut manifest: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(folder.join("Gig/app.json")).unwrap()).unwrap();
        manifest["appVersion"] = json!(version);
        manifest["permissions"] = json!(permissions);
        std::fs::write(folder.join("Gig/app.json"), manifest.to_string()).unwrap();
        run(&["app".as_ref(), key.as_os_str(), platform().as_ref(), folder.join("Gig").as_os_str()]);
        let olib = root.join(format!("gig-{version}.olib"));
        let spec = format!("{}={}", platform(), folder.join("Gig").display());
        let args = ["package", "--key", key.to_str().unwrap(), "--id", "com.example.gig-package", "--name", "Gig", "--release", version, "--license", "MIT", "--app", &spec, olib.to_str().unwrap()];
        run(&args.map(std::ffi::OsStr::new));
    };
    package("1.0.0", &["library"]);
    package("2.0.0", &["library", "system"]);
    let store = engine.home.join("data/Apps");
    let versions = || -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(&store).map(|d| d.filter_map(Result::ok).map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| !n.starts_with('.')).collect()).unwrap_or_default();
        v.sort();
        v
    };
    let record = |version: &str| -> serde_json::Value { serde_json::from_str(&std::fs::read_to_string(store.join(format!("com.example.gig@{version}/installed.json"))).unwrap()).unwrap() };

    // The Library, its requests answered by the real engine.
    let s = Screen::new();
    let mut c = crate::library::Screen::new(&s.ui);
    c.open();
    c.shown();
    let serve = |c: &mut crate::library::Screen| {
        for _ in 0..50 {
            let outs = std::mem::take(&mut c.out);
            if outs.is_empty() {
                return;
            }
            for send in outs {
                let result = engine.try_call(send.method, send.params.clone()).map_err(|e| crate::client::Error { code: e["code"].as_i64().unwrap_or(0), message: e["message"].as_str().unwrap_or_default().into(), data: e["data"].clone() });
                c.reply(send.request, result);
            }
        }
    };
    let press = |c: &mut crate::library::Screen, label: &str| {
        let target = labels(&s.ui).iter().position(|l| l == label).unwrap_or_else(|| panic!("{label} in {:?}", labels(&s.ui)));
        let now = rows(&s.ui).iter().position(|x| x.cursor).map_or_else(|| { c.act(Action::Move { pane: None, by: 1 }); 0 }, |at| at as i32);
        if target as i32 != now {
            c.act(Action::Move { pane: None, by: target as i32 - now });
        }
        c.act(Action::Confirm(None));
        serve(c);
    };
    // Install..., File, the archive, Install: the engine refuses it until the person has answered the prompt.
    let install = |c: &mut crate::library::Screen, file: &str| -> (String, String, Vec<String>) {
        serve(c);
        c.set_files_dir(root.clone());
        let at = c.bar_tools().iter().position(|t| t.label.starts_with("Install")).unwrap();
        c.tool(at);
        c.take_menu().expect("the Install menu");
        c.chosen(2);
        serve(c);
        press(c, file);
        assert!(s.ui.global::<crate::PreinstallState>().get_open(), "the pre-install modal opens for {file}");
        c.act(Action::Confirm(None));
        serve(c);
        c.take_notice().unwrap_or_else(|| panic!("the install prompt; said {:?}; the engine's log:\n{}", footer(&s.ui), engine.log()))
    };

    // Declined: nothing installed.
    let (title, message, choices) = install(&mut c, "gig-1.0.0.olib");
    assert_eq!((title.as_str(), choices[0].as_str()), ("Install Gig?", "Install"));
    assert!(message.contains("Signed by Example") && message.contains("a key you trust") && message.contains("• Library: read and change your library"), "{message}");
    assert_eq!(c.take_notice_warning(), "");
    c.noticed(Some(1));
    serve(&mut c);
    assert_eq!((versions(), footer(&s.ui).0), (vec![], "Nothing installed.".to_string()), "declined, nothing installed");
    // Confirmed: installed with what it asked for, the yes recorded with the grant.
    install(&mut c, "gig-1.0.0.olib");
    c.noticed(Some(0));
    serve(&mut c);
    assert_eq!(versions(), ["com.example.gig@1.0.0"], "said {:?}", footer(&s.ui));
    let first = record("1.0.0");
    assert!(first["permissions"] == json!(["library"]) && first["confirmed"].as_u64().unwrap() > 1_700_000_000, "{first}");
    // An update asking for System: the prompt says what it adds and what it keeps, then asks System alone.
    let (title, message, choices) = install(&mut c, "gig-2.0.0.olib");
    assert_eq!((title.as_str(), choices[0].as_str()), ("Update Gig to 2.0.0?", "Update"));
    assert!(message.contains("This version also asks to:\n• System: ") && message.contains("It can already:\n• Library"), "{message}");
    c.noticed(Some(0));
    serve(&mut c);
    let (title, _, _) = c.take_notice().expect("System asked alone");
    assert_eq!(title, "Allow System for Gig?");
    assert_eq!(versions(), ["com.example.gig@1.0.0"], "nothing between the pages");
    c.noticed(Some(0));
    serve(&mut c);
    assert_eq!(versions(), ["com.example.gig@1.0.0", "com.example.gig@2.0.0"], "said {:?}", footer(&s.ui));
    assert_eq!(record("2.0.0")["permissions"], json!(["library", "system"]));
    let part = engine.call("packages.installed", json!({}))["packages"].as_array().unwrap().iter().find(|p| p["id"] == "com.example.gig-package").cloned().unwrap();
    assert_eq!(part["parts"][0]["version"], "2.0.0", "{part}");
}

/// Answers the next line, which is an app's `memory.launch`, as admitted; its parameters.
fn admit(stream: &std::os::unix::net::UnixStream, line: &str) -> serde_json::Value {
    use std::io::Write;
    let mut stream = stream;
    let launch: serde_json::Value = serde_json::from_str(line).unwrap();
    assert_eq!(launch["method"], "memory.launch", "the reservation is asked before the connection");
    stream.write_all(format!("{}\n", json!({"jsonrpc": "2.0", "id": launch["id"], "result": {"admitted": true, "offerNext": false, "reason": ""}})).as_bytes()).unwrap();
    launch["params"].clone()
}

fn send_with_fd(to: &std::os::unix::net::UnixStream, line: &str, fd: std::os::fd::RawFd) {
    use std::os::fd::AsRawFd;
    let mut control = [0u64; 4];
    let mut io = libc::iovec { iov_base: line.as_ptr() as *mut _, iov_len: line.len() };
    // SAFETY: plain data; every pointer is to a live buffer of the length given, for the call.
    unsafe {
        let mut message: libc::msghdr = std::mem::zeroed();
        message.msg_iov = &mut io;
        message.msg_iovlen = 1;
        message.msg_control = control.as_mut_ptr().cast();
        message.msg_controllen = libc::CMSG_SPACE(std::mem::size_of::<i32>() as u32) as _;
        let header = libc::CMSG_FIRSTHDR(&message);
        (*header).cmsg_level = libc::SOL_SOCKET;
        (*header).cmsg_type = libc::SCM_RIGHTS;
        (*header).cmsg_len = libc::CMSG_LEN(std::mem::size_of::<i32>() as u32) as _;
        std::ptr::write_unaligned(libc::CMSG_DATA(header).cast::<i32>(), fd);
        assert_eq!(libc::sendmsg(to.as_raw_fd(), &message, 0), line.len() as isize);
    }
}

/// With a stand-in engine (no OSCAIRN_ENGINE needed): the connection asked for carries exactly the manifest's
/// permissions, never more, and the app started with it ends when the shell quits.
#[test]
fn the_host_asks_for_exactly_the_manifests_permissions_and_its_apps_end_when_it_quits() {
    use std::io::{BufRead, BufReader, Write};
    use std::os::fd::AsRawFd;
    use std::os::unix::net::{UnixListener, UnixStream};
    let root = std::env::temp_dir().join(format!("oscairn-ui-apps-quit-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let (apps, data, socket) = (root.join("apps"), root.join("data"), root.join("engine.sock"));
    app(&apps, "gig", "com.example.gig", &[SEND_PERFORMANCE], "#!/bin/sh\necho $$ > \"$OSCAIRN_APP_DATA/pid\"\nexec sleep 60\n");
    let listener = UnixListener::bind(&socket).unwrap();
    let engine = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
        admit(&stream, &lines.next().unwrap().unwrap());
        let connect: serde_json::Value = serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap();
        assert_eq!(connect["method"], "apps.connect");
        let (theirs, ours) = UnixStream::pair().unwrap();
        send_with_fd(&stream, &format!("{}\n", json!({"jsonrpc": "2.0", "id": connect["id"], "result": {"connected": true}})), theirs.as_raw_fd());
        drop(theirs);
        // The request that follows is taken and answered with a request number; the app's end is kept open.
        let request: serde_json::Value = serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap();
        let _ = (&stream).write_all(format!("{}\n", json!({"jsonrpc": "2.0", "id": request["id"], "result": {"request": 1}})).as_bytes());
        (connect["params"].clone(), ours, stream)
    });
    let gig = Registry::load(Some(&apps), None).app("com.example.gig").unwrap().clone();
    assert_eq!(gig.permissions, ["library"]);
    let host = Host::start(socket, Some(data.clone()), Registry::default, |_, _| {}, |_| {}, |_| {});
    host.ask(gig, SEND_PERFORMANCE, "p1", 1);
    let (params, _app_end, _engine_end) = engine.join().unwrap();
    assert_eq!(params, json!({"app": "com.example.gig", "permissions": ["library"]}), "exactly the manifest's grants");
    let pid_file = data.join("AppData/com.example.gig/pid");
    let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let pid = loop {
        if let Some(pid) = std::fs::read_to_string(&pid_file).ok().and_then(|t| t.trim().parse::<libc::pid_t>().ok()) {
            break pid;
        }
        assert!(std::time::Instant::now() < until, "the app did not start");
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    // SAFETY: signal 0 only asks whether the process is there.
    assert_eq!(unsafe { libc::kill(pid, 0) }, 0, "the app runs");
    drop(host); // the shell quits
    // SAFETY: as above.
    let gone = unsafe { libc::kill(pid, 0) } != 0;
    if !gone {
        // SAFETY: the app this test started, ended so a failure leaves nothing behind.
        unsafe { libc::kill(pid, libc::SIGKILL) };
    }
    assert!(gone, "the app ends when the shell quits");
    let _ = std::fs::remove_dir_all(&root);
}

/// A refused apps.connect takes no descriptor: the one riding with the next app's reply (here in the same write, so it
/// is received before the refusal is read) still goes to that app.
#[test]
fn a_refused_connection_does_not_take_the_next_apps_descriptor() {
    use std::io::{BufRead, BufReader};
    use std::os::fd::AsRawFd;
    use std::os::unix::net::{UnixListener, UnixStream};
    let root = std::env::temp_dir().join(format!("oscairn-ui-apps-refused-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let (apps, data, socket) = (root.join("apps"), root.join("data"), root.join("engine.sock"));
    let started = "#!/bin/sh\necho $$ > \"$OSCAIRN_APP_DATA/pid\"\nexec sleep 60\n";
    app(&apps, "first", "com.example.first", &[SEND_PERFORMANCE], started);
    app(&apps, "second", "com.example.second", &[SEND_PERFORMANCE], started);
    let listener = UnixListener::bind(&socket).unwrap();
    let engine = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
        for _ in 0..2 {
            admit(&stream, &lines.next().unwrap().unwrap());
        }
        let mut next = || serde_json::from_str::<serde_json::Value>(&lines.next().unwrap().unwrap()).unwrap();
        let (first, second) = (next(), next());
        let (theirs, ours) = UnixStream::pair().unwrap();
        let refused = json!({"jsonrpc": "2.0", "id": first["id"], "error": {"code": -32602, "message": "refused"}});
        let made = json!({"jsonrpc": "2.0", "id": second["id"], "result": {"connected": true}});
        send_with_fd(&stream, &format!("{refused}\n{made}\n"), theirs.as_raw_fd());
        drop(theirs);
        (ours, stream)
    });
    let registry = Registry::load(Some(&apps), None);
    let (tx, rx) = mpsc::channel();
    let host = Host::start(socket, Some(data.clone()), Registry::default, move |t, r| {
        let _ = tx.send((t, r));
    }, |_| {}, |_| {});
    host.ask(registry.app("com.example.first").unwrap().clone(), SEND_PERFORMANCE, "p1", 1);
    host.ask(registry.app("com.example.second").unwrap().clone(), SEND_PERFORMANCE, "p2", 2);
    let (token, result) = answer(&rx, String::new);
    assert_eq!(token, 1);
    assert!(result.is_err(), "{result:?}");
    let _ends = engine.join().unwrap();
    let pid_file = data.join("AppData/com.example.second/pid");
    let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !pid_file.exists() {
        assert!(std::time::Instant::now() < until, "the second app started with its own connection");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    drop(host);
    let _ = std::fs::remove_dir_all(&root);
}

/// The engine's reason when only the next song is in the way (budget.rs).
const NEXT_IN_THE_WAY: &str = "needs 60 MiB; letting the next entry, prepared ahead, go would make room (it then loads when you go to it)";

/// A stand-in engine for the supervision tests (no OSCAIRN_ENGINE needed): it makes a connection for each
/// apps.connect (counted), gives each apps.request a number, and sends what a test gives it.
struct StandIn {
    stream: std::sync::Arc<std::sync::Mutex<Option<std::os::unix::net::UnixStream>>>,
    connects: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    /// Each apps.answer the host sent: its request and result.
    answers: std::sync::Arc<std::sync::Mutex<Vec<(u64, String)>>>,
    requests: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    /// Every other call the host made: its method and parameters.
    calls: std::sync::Arc<std::sync::Mutex<Vec<(String, serde_json::Value)>>>,
    /// Why memory.launch is refused; None admits.
    refuse: std::sync::Arc<std::sync::Mutex<Option<&'static str>>>,
    /// The next song is prepared, and in the way of any launch that does not let it go (`dropNext`).
    next: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl StandIn {
    fn start(socket: &Path) -> StandIn {
        use std::io::{BufRead, BufReader, Write};
        use std::os::fd::AsRawFd;
        let listener = std::os::unix::net::UnixListener::bind(socket).unwrap();
        let me = StandIn { stream: Default::default(), connects: Default::default(), answers: Default::default(), requests: Default::default(), calls: Default::default(), refuse: Default::default(), next: Default::default() };
        let (stream, connects, answers, requests, calls) = (me.stream.clone(), me.connects.clone(), me.answers.clone(), me.requests.clone(), me.calls.clone());
        let (refuse, next) = (me.refuse.clone(), me.next.clone());
        std::thread::spawn(move || {
            let (s, _) = listener.accept().unwrap();
            *stream.lock().unwrap() = Some(s.try_clone().unwrap());
            let mut ends = Vec::new(); // the engine's ends of the apps' connections, kept open
            for line in BufReader::new(s.try_clone().unwrap()).lines() {
                let Ok(doc) = serde_json::from_str::<serde_json::Value>(&line.unwrap_or_default()) else { break };
                match doc["method"].as_str() {
                    Some("apps.connect") => {
                        calls.lock().unwrap().push(("apps.connect".into(), doc["params"].clone()));
                        let n = connects.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                        let (theirs, ours) = std::os::unix::net::UnixStream::pair().unwrap();
                        send_with_fd(&s, &format!("{}\n", json!({"jsonrpc": "2.0", "id": doc["id"], "result": {"app": doc["params"]["app"], "connection": n}})), theirs.as_raw_fd());
                        ends.push(ours);
                    }
                    Some("memory.launch") => {
                        calls.lock().unwrap().push(("memory.launch".into(), doc["params"].clone()));
                        let refused = *refuse.lock().unwrap();
                        let offer = refused.is_none() && next.load(std::sync::atomic::Ordering::SeqCst) && doc["params"]["dropNext"] != true;
                        let refused = if offer { Some(NEXT_IN_THE_WAY) } else { refused };
                        let result = json!({"admitted": refused.is_none(), "offerNext": offer, "reason": refused.unwrap_or_default()});
                        let _ = (&s).write_all(format!("{}\n", json!({"jsonrpc": "2.0", "id": doc["id"], "result": result})).as_bytes());
                    }
                    Some("apps.answer") => answers.lock().unwrap().push((doc["params"]["request"].as_u64().unwrap_or_default(), doc["params"]["result"].as_str().unwrap_or_default().into())),
                    Some("apps.request") => {
                        requests.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        let _ = (&s).write_all(format!("{}\n", json!({"jsonrpc": "2.0", "id": doc["id"], "result": {"request": doc["id"]}})).as_bytes());
                    }
                    Some(method) => calls.lock().unwrap().push((method.into(), doc["params"].clone())),
                    _ => {}
                }
            }
        });
        me
    }

    fn send(&self, doc: serde_json::Value) {
        use std::io::Write;
        let s = self.stream.lock().unwrap();
        let _ = s.as_ref().expect("the host connected").write_all(format!("{doc}\n").as_bytes());
    }

    /// The engine closes the host's connection (as it does a client whose queue is full).
    fn close(&self) {
        let s = self.stream.lock().unwrap();
        let _ = s.as_ref().expect("the host connected").shutdown(std::net::Shutdown::Both);
    }

    fn connects(&self) -> usize {
        self.connects.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Waits up to 10 s for a call of `method`, and gives its parameters.
    fn called(&self, method: &str) -> Option<serde_json::Value> {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while std::time::Instant::now() < until {
            if let Some((_, p)) = self.calls.lock().unwrap().iter().find(|c| c.0 == method) {
                return Some(p.clone());
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        None
    }
}

/// A folder of its own for a supervision test, with one app `com.example.gig` whose program is `script`.
fn supervised(name: &str, script: &str) -> (std::path::PathBuf, crate::apps::Manifest) {
    let root = std::env::temp_dir().join(format!("oscairn-ui-apps-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    app(&root.join("apps"), "gig", "com.example.gig", &[SEND_PERFORMANCE], script);
    let gig = Registry::load(Some(&root.join("apps")), None).app("com.example.gig").unwrap().clone();
    (root, gig)
}

type Answers = mpsc::Receiver<(u64, Result<String, String>)>;

/// A host on a stand-in engine, its answers and reports each on a channel of their own.
fn supervising(root: &Path) -> (Host, StandIn, Answers, mpsc::Receiver<crate::apps::host::Report>) {
    let (host, engine, answers, reports, _) = offering(root);
    (host, engine, answers, reports)
}
/// The same, and its offers to let the next song go.
fn offering(root: &Path) -> (Host, StandIn, Answers, mpsc::Receiver<crate::apps::host::Report>, mpsc::Receiver<crate::apps::host::Offer>) {
    let socket = root.join("engine.sock");
    let engine = StandIn::start(&socket);
    let (tx, answers) = mpsc::channel();
    let (rtx, reports) = mpsc::channel();
    let (otx, offers) = mpsc::channel();
    let host = Host::start(socket, Some(root.join("data")), Registry::default, move |t, r| {
        let _ = tx.send((t, r));
    }, move |r| {
        let _ = rtx.send(r);
    }, move |o| {
        let _ = otx.send(o);
    });
    (host, engine, answers, reports, offers)
}

/// The app's process ID, which the test scripts write to `pid` in their data folder.
fn app_pid(root: &Path) -> libc::pid_t {
    let file = root.join("data/AppData/com.example.gig/pid");
    let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        if let Some(pid) = std::fs::read_to_string(&file).ok().and_then(|t| t.trim().parse().ok()) {
            return pid;
        }
        assert!(std::time::Instant::now() < until, "the app did not start");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// Whether the process is gone within `wait` (reaped by this test where it is its subreaper, Linux).
fn gone(pid: libc::pid_t, wait: std::time::Duration) -> bool {
    let until = std::time::Instant::now() + wait;
    loop {
        // SAFETY: waitpid on one process ID (only ever a child of this test's when it was orphaned to it), and signal 0
        // only asks whether it is there.
        let gone = unsafe { libc::waitpid(pid, std::ptr::null_mut(), libc::WNOHANG) == pid || libc::kill(pid, 0) != 0 };
        if gone || std::time::Instant::now() >= until {
            return gone;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

fn report(reports: &mpsc::Receiver<crate::apps::host::Report>) -> crate::apps::host::Report {
    reports.recv_timeout(std::time::Duration::from_secs(15)).expect("a report")
}

const SLEEPER: &str = "#!/bin/sh\necho $$ > \"$OSCAIRN_APP_DATA/pid\"\nexec sleep 60\n";

/// Crash: an app that ends badly is reported, with its last output, and started again when next asked; its fourth
/// crash in a minute leaves it closed, and the next ask is refused without starting it.
#[test]
fn a_crashing_app_is_reported_and_started_again_at_most_three_times_a_minute() {
    let (root, gig) = supervised("crash", "#!/bin/sh\necho \"about to fail\" >&2\nexit 7\n");
    let (host, engine, answers, reports) = supervising(&root);
    for i in 1..=4 {
        host.ask(gig.clone(), SEND_PERFORMANCE, "p", i);
        let r = report(&reports);
        assert_eq!(r.app, "com.example.gig");
        let expected = if i < 4 { "gig stopped (exit 7)." } else { "gig stopped (exit 7) again and stays closed." };
        assert_eq!(r.text, expected, "crash {i}");
        assert_eq!(r.details, "about to fail\n", "its last output");
    }
    host.ask(gig, SEND_PERFORMANCE, "p", 5);
    let (token, result) = answer(&answers, String::new);
    assert_eq!(token, 5);
    assert!(result.as_ref().is_err_and(|e| e.contains("stays closed")), "{result:?}");
    assert_eq!(engine.connects(), 4, "started at most 4 times in a minute");
    drop(host);
    let _ = std::fs::remove_dir_all(&root);
}

/// The start is admitted by the engine first (RFC 0025): refused, no connection is asked for, nothing starts and the
/// asker hears why; asked again and admitted, it starts holding its manifest's reservation, which is let go when it ends.
#[test]
fn an_app_starts_only_when_the_engine_admits_its_reservation() {
    let (root, mut gig) = supervised("admitted", "#!/bin/sh\nexit 0\n");
    gig.reserve = 60;
    let (host, engine, answers, _reports) = supervising(&root);
    *engine.refuse.lock().unwrap() = Some("needs 60 MiB, 34 free for apps");
    host.ask(gig.clone(), SEND_PERFORMANCE, "p", 1);
    assert_eq!(answer(&answers, String::new), (1, Err("gig did not open: it needs 60 MiB, 34 free for apps".into())));
    assert_eq!(engine.connects(), 0, "no connection for an app refused");
    assert!(!root.join("data/AppData/com.example.gig").exists(), "nothing started");
    *engine.refuse.lock().unwrap() = None;
    host.ask(gig, SEND_PERFORMANCE, "p", 2);
    assert_eq!(engine.called("memory.closed"), Some(json!({"app": "com.example.gig"})), "let go when it ended");
    assert_eq!(engine.connects(), 1);
    let calls: Vec<String> = engine.calls.lock().unwrap().iter().map(|c| c.0.clone()).collect();
    assert_eq!(calls, ["memory.launch", "memory.launch", "apps.connect", "memory.closed"], "refused holds nothing to let go");
    assert_eq!(engine.called("memory.launch"), Some(json!({"app": "com.example.gig", "reserve": 60 << 20})));
    drop(host);
    let _ = std::fs::remove_dir_all(&root);
}

/// Issue 818: an app that fits only if the next song, prepared ahead, is let go is offered to the person, with the engine's
/// reason, and nothing starts or fails until they answer; no is a cancel, yes asks again with `dropNext` and starts it.
#[test]
fn an_app_only_the_next_song_keeps_out_is_offered_to_the_person() {
    let (root, mut gig) = supervised("offer", SLEEPER);
    gig.reserve = 60;
    let (host, engine, answers, _reports, offers) = offering(&root);
    let wait = std::time::Duration::from_secs(10);
    engine.next.store(true, std::sync::atomic::Ordering::SeqCst);
    host.ask(gig.clone(), SEND_PERFORMANCE, "p", 1);
    let offer = offers.recv_timeout(wait).expect("an offer");
    assert_eq!((offer.app.as_str(), offer.name.as_str(), offer.reason.as_str()), ("com.example.gig", "gig", NEXT_IN_THE_WAY));
    assert!(answers.recv_timeout(std::time::Duration::from_millis(300)).is_err(), "no answer before the person's");
    assert_eq!(engine.connects(), 0);
    host.let_next_go("com.example.gig", false);
    assert_eq!(answer(&answers, String::new), (1, Ok(String::new())), "no: canceled, not a failure");
    host.let_next_go("com.example.gig", true); // a second answer to a question gone is nothing
    host.ask(gig, SEND_PERFORMANCE, "p", 2);
    offers.recv_timeout(wait).expect("offered again");
    assert_eq!(engine.connects(), 0, "declined, nothing started");
    host.let_next_go("com.example.gig", true);
    app_pid(&root);
    let launches: Vec<_> = engine.calls.lock().unwrap().iter().filter(|c| c.0 == "memory.launch").map(|c| c.1.clone()).collect();
    let plain = json!({"app": "com.example.gig", "reserve": 60 << 20});
    assert_eq!(launches, [plain.clone(), plain, json!({"app": "com.example.gig", "reserve": 60 << 20, "dropNext": true})]);
    drop(host);
    let _ = std::fs::remove_dir_all(&root);
}

/// The engine gone while an offer is out: what was asked fails, and the person's late answer starts nothing.
#[test]
fn an_offer_ends_with_the_engines_connection() {
    let (root, gig) = supervised("offer-lost", SLEEPER);
    let (host, engine, answers, _reports, offers) = offering(&root);
    engine.next.store(true, std::sync::atomic::Ordering::SeqCst);
    host.ask(gig, SEND_PERFORMANCE, "p", 1);
    offers.recv_timeout(std::time::Duration::from_secs(10)).expect("an offer");
    engine.close();
    assert!(answer(&answers, String::new).1.is_err());
    host.let_next_go("com.example.gig", true);
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert_eq!(engine.calls.lock().unwrap().iter().filter(|c| c.0 == "memory.launch").count(), 1);
    drop(host);
    let _ = std::fs::remove_dir_all(&root);
}

/// Issue 818 on the screen: the offer is a question answered without touch: the dial reaches its first choice and a press
/// lets the next song go; Cancel does not. A question already up is not lost to it, and the offer comes after that one.
#[test]
fn letting_the_next_song_go_is_chosen_with_the_dial() {
    use crate::nav::Action;
    let (root, gig) = supervised("offer-screen", SLEEPER);
    let (host, engine, answers, _reports, offers) = offering(&root);
    engine.next.store(true, std::sync::atomic::Ordering::SeqCst);
    let mut f = super::bar::play_on_the_shell("offer", json!({"id": "p1", "name": "Grand", "unsaved": true}), json!({}));
    let ui = f.screen.ui.clone_strong();
    let notice = || ui.global::<crate::NoticeState>();
    let offered = || {
        let o = offers.recv_timeout(std::time::Duration::from_secs(10)).expect("an offer");
        crate::shell::dispatch(crate::client::Event::Notification { method: "oscairn.app.offer".into(), params: json!({"app": o.app, "name": o.name, "reason": o.reason}) });
    };
    let title = "Let the next song go to open gig?";
    host.ask(gig.clone(), SEND_PERFORMANCE, "p", 1);
    host.ask(gig.clone(), SEND_PERFORMANCE, "p", 2);
    crate::shell::set_apps_host(host);

    // Behind the quit question, which keeps its place and its answer.
    crate::shell::quit_requested();
    let r = super::bar::next_for(&mut f, "performance.info");
    f.reply(&r, json!({"result": {"id": "p1", "name": "Grand", "unsaved": true}}));
    offered();
    assert_eq!(notice().get_title().as_str(), "Save changes to Grand before quitting?");
    crate::shell::act(Action::Cancel(None));
    crate::shell::dispatch(crate::client::Event::Notification { method: "status".into(), params: json!({}) });
    assert!(notice().get_open());
    assert_eq!(notice().get_title().as_str(), title);
    assert!(notice().get_message().contains("needs 60 MiB; letting the next entry, prepared ahead, go would make room"));
    crate::shell::act(Action::Cancel(None));
    assert!(!notice().get_open());
    for token in [1, 2] {
        assert_eq!(answer(&answers, String::new), (token, Ok(String::new())), "both that waited are canceled");
    }
    assert_eq!(engine.connects(), 0);

    crate::shell::with_apps_host(|h| h.ask(gig, SEND_PERFORMANCE, "p", 3));
    offered();
    assert_eq!(notice().get_title().as_str(), title);
    crate::shell::act(Action::Move { pane: None, by: 1 });
    crate::shell::act(Action::Confirm(None));
    assert!(!notice().get_open());
    app_pid(&root);
    assert_eq!(engine.connects(), 1);
    crate::shell::drop_apps_host();
    let _ = std::fs::remove_dir_all(&root);
}

/// Issue 818: what an app used throughout 3 s past its reservation is kept in the data folder, and its next start reserves
/// that, up to its maximum. A file that is no such file is nothing.
#[test]
fn an_app_reserves_the_most_it_was_measured_to_use() {
    if std::process::Command::new("python3").arg("-c").arg("pass").status().map_or(true, |s| !s.success()) {
        eprintln!("an_app_reserves_the_most_it_was_measured_to_use: skipped, no python3");
        return;
    }
    const MIB: u64 = 1 << 20;
    let script = "#!/usr/bin/env python3\nimport time\nb = b'x' * (120 << 20)\ntime.sleep(60)\n";
    let (root, mut gig) = supervised("measured", script);
    (gig.reserve, gig.maximum) = (20, 400);
    let file = root.join("data/app-memory.json");
    std::fs::create_dir_all(root.join("data")).unwrap();
    std::fs::write(&file, "not a file of ours").unwrap();
    let reserved = |engine: &StandIn| engine.called("memory.launch").unwrap()["reserve"].as_u64().unwrap();
    let (host, engine, _answers, _reports) = supervising(&root);
    host.ask(gig.clone(), SEND_PERFORMANCE, "p", 1);
    assert_eq!(reserved(&engine), 20 * MIB, "its manifest's, before it is measured");
    let measured = || std::fs::read_to_string(&file).ok().and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok()).and_then(|v| v["com.example.gig"].as_u64());
    let until = std::time::Instant::now() + std::time::Duration::from_secs(15);
    // On a busy machine the program is still filling its memory when the first figure is kept; it grows from there.
    while measured().is_none_or(|m| m < 120 * MIB) {
        assert!(std::time::Instant::now() < until, "its use is kept: {:?}", measured());
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let used = measured().unwrap();
    assert!((120 * MIB..200 * MIB).contains(&used), "{} MiB", used / MIB);
    drop(host);
    // The next run of the shell; the engine's stand-in listens again.
    let start = |gig: &crate::apps::Manifest, text: String| {
        std::fs::write(&file, text).unwrap();
        let _ = std::fs::remove_file(root.join("engine.sock"));
        let (host, engine, _answers, _reports) = supervising(&root);
        host.ask(gig.clone(), SEND_PERFORMANCE, "p", 1);
        let got = reserved(&engine);
        drop(host);
        got
    };
    assert_eq!(start(&gig, std::fs::read_to_string(&file).unwrap()), used, "what it was measured to use");
    let kept = |v: serde_json::Value| json!({"com.example.gig": v}).to_string();
    assert_eq!(start(&gig, kept(json!(5 * MIB))), 20 * MIB, "never below its manifest's");
    assert_eq!(start(&gig, kept(json!(u64::MAX))), 400 * MIB, "never past its maximum");
    assert_eq!(start(&gig, kept(json!("many"))), 20 * MIB);
    let _ = std::fs::remove_dir_all(&root);
}

/// An app admitted whose program cannot start does not keep its reservation.
#[test]
fn an_app_that_does_not_start_holds_no_reservation() {
    let (root, gig) = supervised("unstartable", "#!/no/such/interpreter\n");
    let (host, engine, answers, _reports) = supervising(&root);
    host.ask(gig, SEND_PERFORMANCE, "p", 1);
    let (_, result) = answer(&answers, String::new);
    assert!(result.as_ref().is_err_and(|e| e.contains("did not start")), "{result:?}");
    assert_eq!(engine.called("memory.closed"), Some(json!({"app": "com.example.gig"})));
    drop(host);
    let _ = std::fs::remove_dir_all(&root);
}

/// The engine lets an app go to make room: `app.close` asks it to stop and is answered only once it has ended,
/// `app.kill` ends one that does not listen, and neither is a crash. An app not running is answered at once.
#[test]
fn an_app_let_go_to_make_room_is_stopped_and_is_no_crash() {
    reap_orphans();
    let stubborn = "#!/bin/sh\ntrap '' TERM\necho $$ > \"$OSCAIRN_APP_DATA/pid\"\nwhile :; do sleep 0.1; done\n";
    let (root, mut gig) = supervised("letgo", stubborn);
    (gig.trial, gig.version) = (true, "2.0.0".into());
    let (host, engine, _answers, reports) = supervising(&root);
    host.ask(gig, SEND_PERFORMANCE, "p", 1);
    let pid = app_pid(&root);
    let ask = |request: u64, action: &str, app: &str| engine.send(json!({"jsonrpc": "2.0", "method": "apps.requested", "params": {"request": request, "app": "", "action": action, "argument": app}}));
    let answered = |n: usize| {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while engine.answers.lock().unwrap().len() < n && std::time::Instant::now() < until {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        engine.answers.lock().unwrap().clone()
    };
    ask(6, "app.close", "com.example.other");
    assert_eq!(answered(1), [(6, String::new())], "not running: at once");
    ask(7, "app.close", "com.example.gig");
    assert!(!gone(pid, std::time::Duration::from_millis(500)), "it does not listen");
    assert_eq!(engine.answers.lock().unwrap().len(), 1, "not said to have ended while it runs");
    ask(8, "app.kill", "com.example.gig");
    assert_eq!(answered(2), [(6, String::new()), (8, String::new())], "answered when it has ended");
    assert!(gone(pid, std::time::Duration::from_secs(5)));
    assert!(reports.recv_timeout(std::time::Duration::from_millis(300)).is_err(), "not a crash");
    assert_eq!(engine.called("memory.closed"), Some(json!({"app": "com.example.gig"})));
    assert!(engine.calls.lock().unwrap().iter().all(|c| c.0 != "apps.failed"), "its update is not rolled back for it");
    drop(host);
    let _ = std::fs::remove_dir_all(&root);
}

/// The same with an app that listens: SIGTERM is enough.
#[test]
fn an_app_let_go_that_listens_ends_at_the_first_request() {
    reap_orphans();
    let (root, gig) = supervised("letgo-listens", SLEEPER);
    let (host, engine, _answers, reports) = supervising(&root);
    host.ask(gig, SEND_PERFORMANCE, "p", 1);
    let pid = app_pid(&root);
    engine.send(json!({"jsonrpc": "2.0", "method": "apps.requested", "params": {"request": 7, "app": "", "action": "app.close", "argument": "com.example.gig"}}));
    assert!(engine.called("memory.closed").is_some(), "ended"); // before gone(), which would reap it in the host's place
    assert!(gone(pid, std::time::Duration::from_secs(5)), "closed");
    assert!(reports.recv_timeout(std::time::Duration::from_millis(300)).is_err(), "not a crash");
    assert_eq!(*engine.answers.lock().unwrap(), [(7, String::new())]);
    drop(host);
    let _ = std::fs::remove_dir_all(&root);
}

/// An update on trial (RFC 0022, "Packaging"): one that crashes before it has started cleanly is rolled back
/// (`apps.failed`) and said so; one that ends of itself (exit 0) has started cleanly (`apps.started`). The CLEAN_START
/// path, an update that keeps running, is in the real engine's test below.
#[test]
fn an_update_that_crashes_at_its_first_start_is_rolled_back_and_one_that_ends_well_is_kept() {
    let (root, mut gig) = supervised("trial", "#!/bin/sh\nexit 3\n");
    (gig.trial, gig.version) = (true, "2.0.0".into());
    let (host, engine, _answers, reports) = supervising(&root);
    host.ask(gig.clone(), SEND_PERFORMANCE, "p", 1);
    assert_eq!(report(&reports).text, "gig stopped (exit 3). Its update did not start, so the version before it is back.");
    assert_eq!(engine.called("apps.failed"), Some(json!({"app": "com.example.gig", "version": "2.0.0"})));
    assert!(engine.calls.lock().unwrap().iter().all(|c| c.0 != "apps.started"), "not kept");
    host.ask(gig.clone(), SEND_PERFORMANCE, "p", 2);
    assert_eq!(report(&reports).text, "gig stopped (exit 3). Its update failed to start again, so the version before it stays.", "the second time, said plainly");
    std::fs::write(gig.executable.as_ref().unwrap(), "#!/bin/sh\nexit 0\n").unwrap();
    host.ask(gig, SEND_PERFORMANCE, "p", 3);
    assert_eq!(engine.called("apps.started"), Some(json!({"app": "com.example.gig", "version": "2.0.0"})));
    drop(host);
    let _ = std::fs::remove_dir_all(&root);
}

/// An app whose files are taken away while it runs (its package removed while it held no connection of its own) is
/// stopped, not left running from a folder that is gone.
#[test]
fn an_app_whose_folder_is_removed_is_stopped() {
    reap_orphans();
    let (root, gig) = supervised("removed", SLEEPER);
    let (host, _engine, _answers, reports) = supervising(&root);
    host.ask(gig.clone(), SEND_PERFORMANCE, "p", 1);
    let pid = app_pid(&root);
    std::fs::remove_dir_all(&gig.folder).unwrap();
    assert_eq!(report(&reports).text, "gig was removed while it ran and was stopped.");
    assert!(gone(pid, std::time::Duration::from_secs(5)));
    drop(host);
    let _ = std::fs::remove_dir_all(&root);
}

/// The engine's connection lost: the apps started on it can no longer be reached (the engine knows them as that
/// connection's), so they are stopped, and not reported as crashes.
#[test]
fn the_apps_stop_when_the_engines_connection_is_lost() {
    reap_orphans();
    let (root, gig) = supervised("lost", SLEEPER);
    let (host, engine, _answers, reports) = supervising(&root);
    host.ask(gig, SEND_PERFORMANCE, "p", 1);
    let pid = app_pid(&root);
    engine.close();
    assert!(gone(pid, std::time::Duration::from_secs(5)), "stopped with the connection");
    assert!(reports.recv_timeout(std::time::Duration::from_millis(300)).is_err(), "not a crash");
    drop(host);
    let _ = std::fs::remove_dir_all(&root);
}

/// An app asked many times at once by another app: the host passes on at most 4 at a time to it, and cancels the rest
/// for the asker, so one app's answers never crowd the host's connection.
#[test]
fn the_host_passes_on_at_most_4_requests_to_one_app() {
    reap_orphans();
    let root = std::env::temp_dir().join(format!("oscairn-ui-apps-forwarded-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    app(&root.join("apps"), "gig", "com.example.gig", &["com.example.take"], SLEEPER);
    let socket = root.join("engine.sock");
    let engine = StandIn::start(&socket);
    let apps = root.join("apps");
    let host = Host::start(socket, Some(root.join("data")), move || Registry::load(Some(&apps), None), |_, _| {}, |_| {}, |_| {});
    let gig = Registry::load(Some(&root.join("apps")), None).app("com.example.gig").unwrap().clone();
    host.ask(gig, "com.example.take", "", 1); // the host connects; the app starts
    let pid = app_pid(&root);
    for request in 100..110 {
        engine.send(json!({"jsonrpc": "2.0", "method": "apps.requested", "params": {"request": request, "app": "com.example.asker", "action": "com.example.take", "argument": ""}}));
    }
    let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while engine.answers.lock().unwrap().len() < 6 && std::time::Instant::now() < until {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    std::thread::sleep(std::time::Duration::from_millis(200));
    let canceled = engine.answers.lock().unwrap().clone();
    assert_eq!(canceled, (104..110).map(|r| (r, String::new())).collect::<Vec<_>>(), "past 4, canceled");
    assert_eq!(engine.requests.load(std::sync::atomic::Ordering::SeqCst), 1 + 4, "the shell's own and 4 passed on");
    drop(host);
    assert!(gone(pid, std::time::Duration::from_secs(5)));
    let _ = std::fs::remove_dir_all(&root);
}

/// An app that starts a process of its own (`sleep`, in its group) and waits: the child's ID is in `child`.
const PARENT: &str = "#!/bin/sh\nsleep 60 &\necho $! > \"$OSCAIRN_APP_DATA/child\"\necho $$ > \"$OSCAIRN_APP_DATA/pid\"\nwait\n";

/// The ID of the process the app started (PARENT), once it is written.
fn child_pid(root: &Path) -> libc::pid_t {
    app_pid(root); // written after the child's
    std::fs::read_to_string(root.join("data/AppData/com.example.gig/child")).unwrap().trim().parse().unwrap()
}

/// Orphans reaped by this test where it can be their subreaper (Linux), so `gone` sees them go.
fn reap_orphans() {
    #[cfg(target_os = "linux")]
    // SAFETY: a flag of this process's.
    unsafe {
        libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1);
    }
}

/// Hang: an app the engine says has not answered its pings for 10 s is killed with what it started, and reported; 9 s
/// is not yet, nor an earlier run's connection (another number) still open in the engine, however silent.
#[test]
fn an_app_that_stops_answering_is_killed_and_reported() {
    reap_orphans();
    let (root, gig) = supervised("hang", PARENT);
    let (host, engine, _answers, reports) = supervising(&root);
    host.ask(gig, SEND_PERFORMANCE, "p", 1);
    let (pid, child) = (app_pid(&root), child_pid(&root));
    let status = |connection: u64, silent: u64| json!({"jsonrpc": "2.0", "method": "apps.status", "params": {"apps": [{"app": "com.example.gig", "connection": connection, "silent": silent}]}});
    engine.send(status(1, 9000));
    assert!(!gone(pid, std::time::Duration::from_millis(500)), "9 s silent: not yet");
    engine.send(status(7, 60_000));
    assert!(!gone(pid, std::time::Duration::from_millis(500)), "another connection's silence is not this run's");
    engine.send(status(1, 10000));
    assert_eq!(report(&reports).text, "gig was not responding and was stopped.");
    assert!(gone(pid, std::time::Duration::from_secs(5)), "killed");
    let ended = gone(child, std::time::Duration::from_secs(5));
    // SAFETY: the process this test's app started, ended so a failure leaves nothing behind.
    unsafe { libc::kill(child, libc::SIGKILL) };
    assert!(ended, "what it started was killed with it");
    drop(host);
    let _ = std::fs::remove_dir_all(&root);
}

/// An app that ends (here closing by itself, exit 0) takes what it started with it: its whole group is killed.
#[test]
fn what_an_app_starts_ends_with_it() {
    reap_orphans();
    let (root, gig) = supervised("group", "#!/bin/sh\nsleep 60 &\necho $! > \"$OSCAIRN_APP_DATA/child\"\necho $$ > \"$OSCAIRN_APP_DATA/pid\"\nexit 0\n");
    let (host, _engine, _answers, _reports) = supervising(&root);
    host.ask(gig, SEND_PERFORMANCE, "p", 1);
    let child = child_pid(&root);
    let ended = gone(child, std::time::Duration::from_secs(5));
    // SAFETY: as above.
    unsafe { libc::kill(child, libc::SIGKILL) };
    assert!(ended, "what it started ended with it");
    drop(host);
    let _ = std::fs::remove_dir_all(&root);
}

/// Memory counts the app's whole group: an app whose child holds the memory is stopped as if it held it itself.
#[test]
fn an_apps_children_count_toward_its_memory() {
    if std::process::Command::new("python3").arg("-c").arg("pass").status().map_or(true, |s| !s.success()) {
        eprintln!("an_apps_children_count_toward_its_memory: skipped, no python3");
        return;
    }
    reap_orphans();
    let script = "#!/bin/sh\npython3 -c 'import time; b = b\"x\" * (120 << 20); time.sleep(60)' &\necho $! > \"$OSCAIRN_APP_DATA/child\"\necho $$ > \"$OSCAIRN_APP_DATA/pid\"\nwait\n";
    let (root, mut gig) = supervised("children", script);
    gig.maximum = 50;
    let (host, _engine, _answers, reports) = supervising(&root);
    host.ask(gig, SEND_PERFORMANCE, "p", 1);
    let child = child_pid(&root);
    let r = reports.recv_timeout(std::time::Duration::from_secs(15));
    // SAFETY: as above.
    unsafe { libc::kill(child, libc::SIGKILL) };
    assert_eq!(r.expect("a report").text, "gig used more than its 50 MB of memory and was stopped.");
    drop(host);
    let _ = std::fs::remove_dir_all(&root);
}

/// Memory: an app over its maximum for a second is let be, one over it for 3 s is killed and reported; on Linux,
/// without a cgroup, its address space has only the generous backstop (4 TiB), never a limit near its maximum.
#[test]
fn an_app_over_its_memory_maximum_for_3_s_is_stopped() {
    if std::process::Command::new("python3").arg("-c").arg("pass").status().map_or(true, |s| !s.success()) {
        eprintln!("an_app_over_its_memory_maximum_for_3_s_is_stopped: skipped, no python3");
        return;
    }
    let script = r#"#!/usr/bin/env python3
import os, resource, subprocess, sys, time
data = os.environ["OSCAIRN_APP_DATA"]
open(os.path.join(data, "rlimit"), "w").write(str(resource.getrlimit(resource.RLIMIT_AS)[0]))
if os.path.exists("/proc/self/oom_score_adj"):
    open(os.path.join(data, "score"), "w").write(open("/proc/self/oom_score_adj").read())
# A spike of a second, in a process of its group that then ends: memory freed in this one may come back
# uncounted (macOS, a block marked reusable), so the hold would not be true.
subprocess.run([sys.executable, "-c", "import time; b = b'x' * (120 << 20); time.sleep(1)"], check=True)
time.sleep(0.5)
open(os.path.join(data, "held"), "w").write("")
b = b"x" * (120 << 20)  # for good
time.sleep(60)
"#;
    let (root, mut gig) = supervised("memory", script);
    gig.maximum = 50;
    let (host, _engine, _answers, reports) = supervising(&root);
    host.ask(gig, SEND_PERFORMANCE, "p", 1);
    let r = report(&reports);
    assert_eq!(r.text, "gig used more than its 50 MB of memory and was stopped.");
    let data = root.join("data/AppData/com.example.gig");
    assert!(data.join("held").exists(), "the second's spike was let be");
    if cfg!(target_os = "linux") {
        assert_eq!(std::fs::read_to_string(data.join("score")).unwrap().trim(), "800", "before a worker (300) in the out-of-memory order");
    }
    if cfg!(target_os = "linux") && std::env::var_os("OSCAIRN_CGROUP").is_none() {
        assert_eq!(std::fs::read_to_string(data.join("rlimit")).unwrap(), (4u64 << 40).to_string(), "RLIMIT_AS at 4 TiB");
    }
    drop(host);
    let _ = std::fs::remove_dir_all(&root);
}

/// Memory: a heap an app has freed is not its use. macOS's malloc would keep the freed block, counted, for as long as the
/// app runs (#36).
#[test]
fn a_freed_heap_peak_does_not_stop_an_app() {
    if std::process::Command::new("python3").arg("-c").arg("pass").status().map_or(true, |s| !s.success()) {
        eprintln!("a_freed_heap_peak_does_not_stop_an_app: skipped, no python3");
        return;
    }
    let script = "#!/usr/bin/env python3\nimport os, time\nb = b'x' * (120 << 20)\ndel b\ntime.sleep(5)\nopen(os.path.join(os.environ['OSCAIRN_APP_DATA'], 'pid'), 'w').write(str(os.getpid()))\ntime.sleep(60)\n";
    let (root, mut gig) = supervised("freed", script);
    gig.maximum = 50;
    let (host, _engine, _answers, reports) = supervising(&root);
    host.ask(gig, SEND_PERFORMANCE, "p", 1);
    if let Ok(r) = reports.recv_timeout(std::time::Duration::from_secs(8)) {
        panic!("{}", r.text);
    }
    app_pid(&root); // it ran 5 s past its peak
    drop(host);
    let _ = std::fs::remove_dir_all(&root);
}

/// Processes: an app that starts them without end is stopped with all of them, and reported.
#[test]
fn an_app_past_its_count_of_processes_is_stopped() {
    let script = "#!/bin/sh\ni=0\nwhile [ $i -lt 260 ]; do sleep 60 & i=$((i+1)); done\nwait\n";
    let (root, gig) = supervised("processes", script);
    let (host, _engine, _answers, reports) = supervising(&root);
    host.ask(gig, SEND_PERFORMANCE, "p", 1);
    assert_eq!(report(&reports).text, "gig started more than 256 processes and was stopped.");
    drop(host);
    let _ = std::fs::remove_dir_all(&root);
}

/// An app gets what it needs of the shell's environment and nothing else of it, and none of its descriptors, close-on-exec
/// or not.
#[test]
fn an_app_gets_neither_the_shells_environment_nor_its_descriptors() {
    let file = std::fs::File::open("/dev/null").unwrap();
    // SAFETY: a second number for a descriptor of this test's, 200 or up and not close-on-exec, closed below.
    let open = unsafe { libc::fcntl(std::os::fd::AsRawFd::as_raw_fd(&file), libc::F_DUPFD, 200) };
    assert!(open >= 200);
    let script = format!("#!/bin/sh\nenv > \"$OSCAIRN_APP_DATA/env\"\n[ -e /dev/fd/3 ] && echo 3 > \"$OSCAIRN_APP_DATA/fds\"\n[ -e /dev/fd/{open} ] && echo {open} >> \"$OSCAIRN_APP_DATA/fds\"\necho $$ > \"$OSCAIRN_APP_DATA/pid\"\n");
    let (root, gig) = supervised("given", &script);
    let (host, _engine, _answers, _reports) = supervising(&root);
    host.ask(gig, SEND_PERFORMANCE, "p", 1);
    app_pid(&root);
    // SAFETY: the number made above, no one else's.
    unsafe { libc::close(open) };
    let read = |f: &str| std::fs::read_to_string(root.join("data/AppData/com.example.gig").join(f)).unwrap();
    assert_eq!(read("fds"), "3\n", "its connection alone");
    let names: Vec<String> = read("env").lines().filter_map(|l| Some(l.split_once('=')?.0.to_string())).collect();
    assert!(std::env::var_os("CARGO_MANIFEST_DIR").is_some(), "cargo gives the shell's stand-in, this test, one no app needs");
    assert!(!names.iter().any(|n| n.starts_with("CARGO")), "{names:?}");
    for needed in ["PATH", "HOME", "OSCAIRN_CONTROL_FD", "OSCAIRN_APP_DATA"] {
        assert!(names.iter().any(|n| n == needed), "{needed} in {names:?}");
    }
    drop(host);
    let _ = std::fs::remove_dir_all(&root);
}

/// The shell straight on the display, on the GPU or not: its backend is not for its apps. The compositor's is.
#[test]
fn an_app_never_gets_the_shells_kms_backend() {
    use crate::apps::host::given;
    for backend in ["linuxkms-femtovg", "linuxkms-software", "linuxkms", "LinuxKMS-Software"] {
        assert!(!given("SLINT_BACKEND", backend.as_ref()), "{backend}");
    }
    assert!(given("SLINT_BACKEND", "winit-software".as_ref()));
    assert!(given("WAYLAND_DISPLAY", "wayland-0".as_ref()) && given("LC_ALL", "C".as_ref()) && !given("OSCAIRN_CGROUP", "x".as_ref()));
}

/// A program that has become a link since its manifest was read is not started.
#[test]
fn a_program_that_became_a_link_does_not_start() {
    let (root, gig) = supervised("link", SLEEPER);
    let program = gig.executable.clone().unwrap();
    std::fs::rename(&program, root.join("elsewhere")).unwrap();
    std::os::unix::fs::symlink(root.join("elsewhere"), &program).unwrap();
    let (host, engine, answers, _reports) = supervising(&root);
    host.ask(gig, SEND_PERFORMANCE, "p", 1);
    assert_eq!(answer(&answers, String::new), (1, Err("gig has no build for this computer".into())));
    assert_eq!(engine.connects(), 0);
    drop(host);
    let _ = std::fs::remove_dir_all(&root);
}

/// The out-of-memory order among apps (RFC 0025): the one whose surface the compositor says is in front, by its process, goes
/// after the others with all it started, and is one of the others again behind.
#[cfg(target_os = "linux")]
#[test]
fn the_app_in_front_is_ended_after_the_others() {
    reap_orphans();
    let screen = Screen::new();
    let (tx, _events) = mpsc::channel();
    shell::start(0, &screen.ui, "/nonexistent/engine.sock".into(), &crate::profile::Profile::load(Some("fantom-07")).unwrap(), move |e| drop(tx.send(e))).unwrap();
    let (root, gig) = supervised("front", PARENT);
    let (host, _engine, _answers, _reports) = supervising(&root);
    host.ask(gig, SEND_PERFORMANCE, "p", 1);
    crate::shell::set_apps_host(host);
    let (pid, child) = (app_pid(&root), child_pid(&root));
    let say = |front: u32, shown: libc::pid_t| {
        let apps = json!([{"id": 2, "title": "Other", "pid": 1}, {"id": 3, "title": "Gig", "pid": shown}]);
        shell::dispatch(Event::Notification { method: "oscairn.app.surfaces".into(), params: json!({"front": front, "apps": apps}) });
    };
    let scored = |expected: &str| {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let scores = [pid, child].map(|p| std::fs::read_to_string(format!("/proc/{p}/oom_score_adj")).unwrap().trim().to_string());
            if scores.iter().all(|s| s == expected) || std::time::Instant::now() > until {
                assert_eq!(scores, [expected, expected]);
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    };
    scored("800");
    say(3, child); // its window may be a process's that it started
    scored("600");
    say(2, child);
    scored("800");
    say(3, pid);
    scored("600");
    say(0, pid);
    scored("800");
    crate::shell::drop_apps_host();
    // SAFETY: the process this test's app started, ended so a failure leaves nothing behind.
    unsafe { libc::kill(child, libc::SIGKILL) };
    let _ = std::fs::remove_dir_all(&root);
}

/// Output: stdout and stderr go to the app's log, moved aside at 1 MB while it runs (so at most 2 MB on disk), and its
/// last 64 KiB are in its report.
#[test]
fn an_apps_output_is_logged_rotated_at_1_mb_and_its_end_reported() {
    let (root, gig) = supervised("output", "#!/bin/sh\nhead -c 3200000 /dev/zero | tr '\\0' x\necho\necho the end >&2\nexit 3\n");
    let (host, _engine, _answers, reports) = supervising(&root);
    host.ask(gig, SEND_PERFORMANCE, "p", 1);
    let r = report(&reports);
    assert_eq!(r.text, "gig stopped (exit 3).");
    assert_eq!(r.details.len(), 64 * 1024, "the last 64 KiB");
    assert!(r.details.ends_with("xxx\nthe end\n"), "{:?}", &r.details[r.details.len() - 20..]);
    let logs = root.join("data/Logs/apps");
    let size = |f: &str| std::fs::metadata(logs.join(f)).map_or(0, |m| m.len());
    assert!(size("com.example.gig.log.1") > 0, "moved aside while it ran");
    assert!(size("com.example.gig.log") <= 1 << 20 && size("com.example.gig.log.1") <= 1 << 20, "{} {}", size("com.example.gig.log"), size("com.example.gig.log.1"));
    assert!(std::fs::read_to_string(logs.join("com.example.gig.log")).unwrap().ends_with("the end\n"));
    drop(host);
    let _ = std::fs::remove_dir_all(&root);
}

/// Orphans: the shell killed outright (SIGKILL, nothing of it runs after) takes its apps with it. The shell is this
/// test binary again, running `the_shell_killed` (which does nothing unless asked through its variable).
#[test]
fn an_app_ends_when_the_shell_is_killed() {
    shell_killed("killed", false);
}

/// The same with the shell's whole process group killed (a terminal's, `kill -- -pgid`): the watcher is not in it.
#[test]
fn an_app_ends_when_the_shells_group_is_killed() {
    shell_killed("group-killed", true);
}

fn shell_killed(name: &str, group: bool) {
    use std::os::unix::process::CommandExt;
    let root = std::env::temp_dir().join(format!("oscairn-ui-apps-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    // The orphaned app comes to this test, so it can be reaped (a container's PID 1 may never reap it).
    reap_orphans();
    let mut shell = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "tests::apps_host::the_shell_killed", "--nocapture", "--test-threads", "1"])
        .env("OSCAIRN_TEST_SHELL_KILLED", &root)
        .stdout(std::process::Stdio::null())
        .process_group(0)
        .spawn()
        .unwrap();
    let pid = app_pid(&root);
    assert!(!gone(pid, std::time::Duration::from_millis(200)), "the app runs");
    let target = if group { -(shell.id() as libc::pid_t) } else { shell.id() as libc::pid_t };
    // SAFETY: the shell this test started (or its own group), not yet reaped.
    assert_eq!(unsafe { libc::kill(target, libc::SIGKILL) }, 0);
    shell.wait().unwrap();
    let ended = gone(pid, std::time::Duration::from_secs(5));
    if !ended {
        // SAFETY: the app this test started, ended so a failure leaves nothing behind.
        unsafe { libc::kill(pid, libc::SIGKILL) };
    }
    assert!(ended, "the app ended with the shell");
    let _ = std::fs::remove_dir_all(&root);
}

/// The shell for an_app_ends_when_the_shell_is_killed: starts an app, then waits to be killed.
#[test]
fn the_shell_killed() {
    let Some(root) = std::env::var_os("OSCAIRN_TEST_SHELL_KILLED").map(std::path::PathBuf::from) else { return };
    app(&root.join("apps"), "gig", "com.example.gig", &[SEND_PERFORMANCE], SLEEPER);
    let gig = Registry::load(Some(&root.join("apps")), None).app("com.example.gig").unwrap().clone();
    let (host, _engine, _answers, _reports) = supervising(&root);
    host.ask(gig, SEND_PERFORMANCE, "p", 1);
    std::thread::sleep(std::time::Duration::from_secs(60));
}

/// A plugin's package with its UI module, `script`, at `ui/<platform>/screen`, and its manifest for node 4 (RFC 0048
/// step 7), declaring `memory` bytes.
fn plugin_ui(name: &str, script: &str, memory: u64) -> (std::path::PathBuf, crate::apps::Manifest) {
    use std::os::unix::fs::PermissionsExt;
    let root = std::env::temp_dir().join(format!("oscairn-ui-plugin-ui-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let module = root.join("package/ui").join(platform()).join("screen");
    std::fs::create_dir_all(module.parent().unwrap()).unwrap();
    std::fs::write(&module, script).unwrap();
    std::fs::set_permissions(&module, std::fs::Permissions::from_mode(0o755)).unwrap();
    let manifest = crate::apps::plugin_ui::manifest(4, "Juno", &root.join("package"), "ui/{platform}/screen", memory, &[]).unwrap();
    (root, manifest)
}

/// The process group an OPEN was answered with.
fn opened(answers: &Answers, token: u64) -> libc::pid_t {
    let (t, group) = answer(answers, String::new);
    assert_eq!(t, token);
    group.expect("opened").parse().expect("its group")
}

/// A plugin UI starts bound to its node, with no data folder, at a lower priority and, on Linux with Landlock, unable to
/// write its package; when it crashes it is reported as its screen (the shell's generated editor is what shows), started
/// again when next asked, and after a fourth crash in a minute it stays closed.
#[test]
fn a_plugin_ui_starts_bound_to_its_node_and_a_crash_leaves_it_to_the_generated_editor() {
    let script = "#!/bin/sh\necho \"node=$OSCAIRN_PLUGIN_NODE data=${OSCAIRN_APP_DATA-none} nice=$(ps -o nice= -p $$ 2>/dev/null | tr -d ' ')\" >&2\n(echo x > written) 2>/dev/null\nexit 3\n";
    let (root, ui) = plugin_ui("crash", script, 30 << 20);
    let (host, engine, answers, reports) = supervising(&root);
    for i in 1..=4 {
        host.ask(ui.clone(), OPEN, "", i);
        opened(&answers, i);
        let r = report(&reports);
        assert!(crate::apps::plugin_ui::is(&r.app), "{}", r.app);
        let expected = if i < 4 { "The Juno screen stopped (exit 3)." } else { "The Juno screen stopped (exit 3) again and stays closed." };
        assert_eq!(r.text, expected, "crash {i}");
        assert!(r.details.starts_with("node=4 data=none nice=") && !r.details.contains("nice=0"), "{}", r.details);
    }
    assert_eq!(engine.called("apps.connect"), Some(json!({"app": "plugin-ui.4", "permissions": ["play", "edit"], "node": 4})));
    assert_eq!(engine.called("memory.launch"), Some(json!({"app": "plugin-ui.4", "reserve": 30 << 20})));
    #[cfg(target_os = "linux")]
    if crate::apps::plugin_ui::sandbox::ruleset().is_some() {
        assert!(!root.join("package/written").exists(), "its package is read-only to it");
    }
    host.ask(ui, OPEN, "", 5);
    assert!(answer(&answers, String::new).1.is_err_and(|e| e.contains("stays closed")));
    assert_eq!(engine.connects(), 4);
    assert!(!root.join("data/AppData/plugin-ui.4").exists(), "no data folder: its state is the plugin's");
    drop(host);
    let _ = std::fs::remove_dir_all(&root);
}

/// A plugin UI that stops answering its pings is killed and reported, as an app is.
#[test]
fn a_plugin_ui_that_hangs_is_stopped() {
    let (root, ui) = plugin_ui("hang", "#!/bin/sh\nexec sleep 60\n", 0);
    let (host, engine, answers, reports) = supervising(&root);
    host.ask(ui, OPEN, "", 1);
    let pid = opened(&answers, 1);
    engine.send(json!({"jsonrpc": "2.0", "method": "apps.status", "params": {"apps": [{"app": "plugin-ui.4", "connection": 1, "silent": 10_000}]}}));
    assert_eq!(report(&reports).text, "The Juno screen was not responding and was stopped.");
    assert!(gone(pid, std::time::Duration::from_secs(5)));
    drop(host);
    let _ = std::fs::remove_dir_all(&root);
}

/// A plugin UI over the memory its manifest declares for 3 s is stopped and reported, and its use is not kept as an
/// app's measurement (its node's number is another plugin's tomorrow).
#[test]
fn a_plugin_ui_over_its_declared_memory_is_stopped() {
    if std::process::Command::new("python3").arg("-c").arg("pass").status().map_or(true, |s| !s.success()) {
        eprintln!("a_plugin_ui_over_its_declared_memory_is_stopped: skipped, no python3");
        return;
    }
    let (root, ui) = plugin_ui("memory", "#!/usr/bin/env python3\nimport time\nb = b'x' * (120 << 20)\ntime.sleep(60)\n", 50 << 20);
    let (host, _engine, answers, reports) = supervising(&root);
    host.ask(ui, OPEN, "", 1);
    opened(&answers, 1);
    assert_eq!(report(&reports).text, "The Juno screen used more than its 50 MB of memory and was stopped.");
    drop(host);
    assert!(!root.join("data/app-memory.json").exists());
    let _ = std::fs::remove_dir_all(&root);
}

/// A plugin UI whose manifest declares `ui.inputs` receives those inputs on `apps.connect` and in
/// `OSCAIRN_PERFORMANCE_INPUTS`.
#[test]
fn a_plugin_ui_passes_its_manifest_performance_inputs() {
    let script = "#!/bin/sh\necho \"inputs=${OSCAIRN_PERFORMANCE_INPUTS-none}\" >&2\nexit 2\n";
    let (root, mut ui) = plugin_ui("inputs", script, 0);
    ui.inputs = vec!["notes".into(), "wheels".into(), "transport".into()];
    let (host, engine, answers, reports) = supervising(&root);
    host.ask(ui, OPEN, "", 1);
    opened(&answers, 1);
    let r = report(&reports);
    assert!(r.details.contains("inputs=notes,wheels,transport"), "{}", r.details);
    assert_eq!(
        engine.called("apps.connect"),
        Some(json!({"app": "plugin-ui.4", "permissions": ["play", "edit"], "node": 4, "inputs": ["notes", "wheels", "transport"]}))
    );
    drop(host);
    let _ = std::fs::remove_dir_all(&root);
}

/// Opened again while it runs, a plugin UI is answered with its group at once, for its window to be shown; closed by the
/// shell it ends, its reservation goes, and that is no crash.
#[test]
fn a_plugin_ui_opened_again_is_shown_and_closed_it_is_no_crash() {
    let (root, ui) = plugin_ui("close", "#!/bin/sh\nexec sleep 60\n", 0);
    let (host, engine, answers, reports) = supervising(&root);
    host.ask(ui.clone(), OPEN, "", 1);
    let pid = opened(&answers, 1);
    // Past a few of the host's looks: its package is there (no app.json in it), so it runs on.
    std::thread::sleep(std::time::Duration::from_millis(500));
    host.ask(ui.clone(), OPEN, "", 2);
    assert_eq!(opened(&answers, 2), pid);
    assert_eq!(engine.connects(), 1, "one process, one connection");
    assert_eq!(engine.requests.load(std::sync::atomic::Ordering::SeqCst), 0, "a plugin UI is asked nothing: it answers no requests");
    assert!(reports.try_recv().is_err(), "it ran on");
    host.close(&ui.id);
    // Waited for before `gone`, which reaps it here: the host's own wait sees it end (this test is its parent too).
    assert_eq!(engine.called("memory.closed"), Some(json!({"app": "plugin-ui.4"})), "closed, its reservation let go");
    assert!(gone(pid, std::time::Duration::from_secs(5)), "closed");
    assert!(reports.recv_timeout(std::time::Duration::from_millis(500)).is_err(), "no crash");
    drop(host);
    let _ = std::fs::remove_dir_all(&root);
}

/// A plugin UI killed mid-play (SIGKILL) is reported so the shell opens the generated editor, releases its memory
/// reservation cleanly without disturbing the engine, and can be opened again afterward (RFC 0048 step 7, #397).
#[test]
fn a_plugin_ui_killed_mid_play_reports_stop_and_reopens_cleanly() {
    let (root, ui) = plugin_ui("sigkill", "#!/bin/sh\nexec sleep 60\n", 24 << 20);
    let (host, engine, answers, reports) = supervising(&root);
    host.ask(ui.clone(), OPEN, "", 1);
    let pid = opened(&answers, 1);
    // Kill the running plugin UI process group with SIGKILL mid-play.
    // SAFETY: pid is the process group of the child just started by this test.
    assert_eq!(unsafe { libc::kill(-pid, libc::SIGKILL) }, 0);
    let r = report(&reports);
    assert!(crate::apps::plugin_ui::is(&r.app), "{}", r.app);
    assert!(r.text.starts_with("The Juno screen stopped"), "{}", r.text);
    assert_eq!(engine.called("memory.closed"), Some(json!({"app": "plugin-ui.4"})), "reservation released after SIGKILL");
    // Re-opening after the kill starts a fresh process cleanly.
    host.ask(ui.clone(), OPEN, "", 2);
    let pid2 = opened(&answers, 2);
    assert_ne!(pid2, pid, "fresh process started on reopen");
    assert_eq!(engine.connects(), 2);
    host.close(&ui.id);
    assert!(gone(pid2, std::time::Duration::from_secs(5)), "closed");
    drop(host);
    let _ = std::fs::remove_dir_all(&root);
}
