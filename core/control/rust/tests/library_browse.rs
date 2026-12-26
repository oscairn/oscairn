// SPDX-License-Identifier: AGPL-3.0-or-later
//! Integration tests for RFC 0049 Stage 4 Section 6 slice 2 (library browsing, folders, metadata).
#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]

use oscairn_control::files::library::LibraryQuery;
use oscairn_control::json::{self, Value};
use oscairn_control::{JsonRpc, Session};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

static ENV_LOCK: Mutex<()> = Mutex::new(());

struct TempHome {
    _guard: MutexGuard<'static, ()>,
    path: PathBuf,
    prev: Option<std::ffi::OsString>,
}

impl TempHome {
    fn new(tag: &str) -> Self {
        let guard = ENV_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let path = std::env::temp_dir().join(format!("oscairn-s6-lib-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        let prev = std::env::var_os("OSCAIRN_DATA_HOME");
        std::env::set_var("OSCAIRN_DATA_HOME", &path);
        Self { _guard: guard, path, prev }
    }
}

impl Drop for TempHome {
    fn drop(&mut self) {
        match &self.prev {
            Some(v) => std::env::set_var("OSCAIRN_DATA_HOME", v),
            None => std::env::remove_var("OSCAIRN_DATA_HOME"),
        }
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn call(rpc: &mut JsonRpc, session: &mut Session, method: &str, params: &str) -> Value {
    let req = format!(r#"{{"jsonrpc":"2.0","id":1,"method":"{method}","params":{params}}}"#);
    let raw = rpc.dispatch(session, req.as_bytes()).unwrap();
    json::parse(raw.as_bytes()).unwrap()
}

fn err_code_msg(v: &Value) -> (i64, String) {
    let e = v.member("error").unwrap_or_else(|| panic!("expected error, got {v:?}"));
    let code = match e.member("code").unwrap() {
        Value::Number(n) => n.parse::<i64>().unwrap(),
        other => panic!("expected error code, got {other:?}"),
    };
    let msg = match e.member("message").unwrap() {
        Value::String(s) => s.clone(),
        other => panic!("expected error message, got {other:?}"),
    };
    (code, msg)
}

fn str_field<'a>(v: &'a Value, key: &str) -> &'a str {
    match v.member(key).unwrap_or_else(|| panic!("missing {key} in {v:?}")) {
        Value::String(s) => s.as_str(),
        other => panic!("expected string for {key}, got {other:?}"),
    }
}

fn array_field<'a>(v: &'a Value, key: &str) -> &'a [Value] {
    match v.member(key).unwrap_or_else(|| panic!("missing {key} in {v:?}")) {
        Value::Array(a) => a.as_slice(),
        other => panic!("expected array for {key}, got {other:?}"),
    }
}

fn write_perf(dir: &Path, id: &str, name: &str, desc: &str, tags: &str, color: &str, nodes: &str) {
    std::fs::create_dir_all(dir).unwrap();
    let doc = format!(
        r#"{{"format":"oscairn.performance","version":14,"info":{{"id":"{id}","name":"{name}","description":"{desc}","tags":{tags},"color":"{color}","revision":"rev1","parent":"","hash":"h1","origin":null}},"dependencies":{{"items":[]}},"nodes":{nodes}}}"#
    );
    std::fs::write(dir.join("performance.json"), doc).unwrap();
}

#[test]
fn types_libraries_folders_and_persistence() {
    let home = TempHome::new("folders");
    let extra = home.path.join("External");
    std::fs::create_dir_all(&extra).unwrap();
    let extra_str = json::quote(&extra.display().to_string());

    {
        let mut session = Session::new(48000.0, 512).unwrap();
        let mut rpc = JsonRpc::new();

        let types = call(&mut rpc, &mut session, "library.types", "{}");
        let list = array_field(types.member("result").unwrap(), "types");
        assert_eq!(list.len(), 3);
        assert_eq!(str_field(&list[0], "id"), "oscairn.performance");
        assert_eq!(str_field(&list[0], "kind"), "performance");

        let libs = call(&mut rpc, &mut session, "library.libraries", "{}");
        assert!(array_field(libs.member("result").unwrap(), "libraries").is_empty());

        let folders = call(&mut rpc, &mut session, "library.folders", "{}");
        assert!(array_field(folders.member("result").unwrap(), "folders").is_empty());

        let add = call(&mut rpc, &mut session, "library.addFolder", &format!(r#"{{"folder":{extra_str}}}"#));
        assert_eq!(add.member("result").unwrap().member("accepted"), Some(&Value::Bool(true)));

        // Adding again is idempotent.
        let add2 = call(&mut rpc, &mut session, "library.addFolder", &format!(r#"{{"folder":{extra_str}}}"#));
        assert_eq!(add2.member("result").unwrap().member("accepted"), Some(&Value::Bool(true)));

        let missing = call(&mut rpc, &mut session, "library.addFolder", r#"{"folder":"/nonexistent/oscairn/path"}"#);
        let (code, msg) = err_code_msg(&missing);
        assert_eq!(code, -32602);
        assert!(msg.starts_with("not a folder: "), "{msg}");
    }

    // Reopen session and verify folder persisted in library/user.json.
    let mut session = Session::new(48000.0, 512).unwrap();
    let mut rpc = JsonRpc::new();
    let canonical = std::fs::canonicalize(&extra).unwrap().display().to_string();
    let canonical = canonical.strip_prefix(r"\\?\").unwrap_or(&canonical).to_owned();
    let folders = call(&mut rpc, &mut session, "library.folders", "{}");
    let list = array_field(folders.member("result").unwrap(), "folders");
    assert_eq!(list, &[Value::String(canonical.clone())]);

    let rem = call(&mut rpc, &mut session, "library.removeFolder", &format!(r#"{{"folder":{}}}"#, json::quote(&canonical)));
    assert_eq!(rem.member("result").unwrap().member("accepted"), Some(&Value::Bool(true)));

    let rem_again = call(&mut rpc, &mut session, "library.removeFolder", &format!(r#"{{"folder":{}}}"#, json::quote(&canonical)));
    let (code, msg) = err_code_msg(&rem_again);
    assert_eq!(code, -32602);
    assert!(msg.starts_with("not a folder the library indexes: "), "{msg}");
}

// #925: the answer says what the items of the type come from and are tagged with, whatever else narrows the matches, so a
// screen offers no library or tag that has none of them.
#[test]
fn a_query_says_the_sources_and_tags_its_type_has() {
    let home = TempHome::new("type-facets");
    write_perf(&home.path.join("Performances/Alpha.oscairn"), "id-alpha", "Alpha", "", r#"["pad","live"]"#, "", "[]");
    write_perf(&home.path.join("Performances/Beta.oscairn"), "id-beta", "Beta", "", r#"["lead"]"#, "", "[]");
    let mut session = Session::new(48000.0, 512).unwrap();
    let mut rpc = JsonRpc::new();
    let facets = |rpc: &mut JsonRpc, session: &mut Session, params: &str| {
        let q = call(rpc, session, "library.query", params);
        let r = q.member("result").unwrap();
        let list = |key: &str| array_field(r, key).iter().map(|v| if let Value::String(s) = v { s.clone() } else { panic!("{v:?}") }).collect::<Vec<_>>();
        (array_field(r, "items").len(), list("sources"), list("typeTags"))
    };
    let all = |items: usize| (items, vec!["mine".to_owned()], ["lead", "live", "pad"].map(String::from).to_vec());
    assert_eq!(facets(&mut rpc, &mut session, r#"{"kind":"performance"}"#), all(2));
    for narrowed in [r#""text":"nothing""#, r#""tags":["gone"]"#, r#""source":"factory""#, r#""favorites":true"#, r#""recent":true"#] {
        assert_eq!(facets(&mut rpc, &mut session, &format!(r#"{{"kind":"performance",{narrowed}}}"#)), all(0), "{narrowed}");
    }
    assert_eq!(facets(&mut rpc, &mut session, r#"{"kind":"sound"}"#), (0, vec![], vec![]), "no Sound: nothing to narrow by");
    assert_eq!(facets(&mut rpc, &mut session, r#"{"type":"oscairn.performance"}"#), all(2));
    assert_eq!(facets(&mut rpc, &mut session, r#"{"type":"oscairn.performance","maxVersion":13}"#), (0, vec![], vec![]), "past the version cap");
    call(&mut rpc, &mut session, "library.tag", r#"{"tag":"live","hidden":true}"#);
    assert_eq!(facets(&mut rpc, &mut session, r#"{"kind":"performance"}"#).2, ["lead", "pad"], "a hidden tag is not offered");
}

// The favorites and tags in a file that does not read are kept aside, not written over; what would not read back is refused.
#[test]
fn a_damaged_user_file_is_kept_aside() {
    let home = TempHome::new("damaged-user");
    let folder = home.path.join("library");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("user.json"), r#"{"favorites":["id-mine"],"rec"#).unwrap();
    let mut session = Session::new(48000.0, 512).unwrap();
    let mut rpc = JsonRpc::new();
    assert!(call(&mut rpc, &mut session, "library.tag", r##"{"tag":"live","hidden":false,"color":"#112233"}"##).member("result").is_some());
    assert_eq!(std::fs::read_to_string(folder.join("user.damaged.json")).unwrap(), r#"{"favorites":["id-mine"],"rec"#);
    let kept = std::fs::read_to_string(folder.join("user.json")).unwrap();
    assert!(kept.contains("live"), "{kept}");
    // One damaged later is kept beside the first, not over it (#862).
    std::fs::write(folder.join("user.json"), "{again").unwrap();
    let mut session = Session::new(48000.0, 512).unwrap();
    assert!(call(&mut rpc, &mut session, "library.tag", r##"{"tag":"later","hidden":false,"color":"#112233"}"##).member("result").is_some());
    assert_eq!(std::fs::read_to_string(folder.join("user.damaged.json")).unwrap(), r#"{"favorites":["id-mine"],"rec"#);
    assert_eq!(std::fs::read_to_string(folder.join("user.damaged 2.json")).unwrap(), "{again");

    let long = |n: usize| format!(r#"{{"favorites":[],"recent":[],"hiddenTags":[],"tagColors":{{}},"folders":["{}"]}}"#, "x".repeat(n));
    let most = (4 << 20) - long(0).len();
    std::fs::write(folder.join("user.json"), long(most - 100)).unwrap();
    let mut session = Session::new(48000.0, 512).unwrap();
    let mut hide = |tag: &str| call(&mut rpc, &mut session, "library.tag", &format!(r#"{{"tag":"{}","hidden":true,"color":""}}"#, tag.repeat(60)));
    assert!(hide("a").member("error").is_none());
    assert!(hide("b").member("error").is_some(), "a file over 4 MiB would not be read again");
    assert!(std::fs::metadata(folder.join("user.json")).unwrap().len() <= 4 << 20);
}

#[test]
fn query_favorite_tag_edit_copy_delete_roundtrip() {
    let home = TempHome::new("roundtrip");
    write_perf(&home.path.join("Performances/Beta.oscairn"), "id-beta", "Beta", "Bright lead", r#"["lead","live"]"#, "#00ff00", "[]");
    write_perf(&home.path.join("Performances/Alpha.oscairn"), "id-alpha", "Alpha", "Warm pad", r#"["pad","live"]"#, "#112233", "[]");

    let mut session = Session::new(48000.0, 512).unwrap();
    let mut rpc = JsonRpc::new();

    // Rescan returns item count.
    let rescan = call(&mut rpc, &mut session, "library.rescan", "{}");
    assert_eq!(rescan.member("result").unwrap().member("items"), Some(&Value::Number("2".into())));

    // Sorted by lowercase name: Alpha before Beta.
    let q = call(&mut rpc, &mut session, "library.query", "{}");
    let res = q.member("result").unwrap();
    let items = array_field(res, "items");
    assert_eq!(items.len(), 2);
    assert_eq!(str_field(&items[0], "id"), "id-alpha");
    assert_eq!(str_field(&items[0], "type"), "oscairn.performance");
    assert_eq!(str_field(&items[1], "id"), "id-beta");

    // Favorite & filter.
    assert_eq!(
        call(&mut rpc, &mut session, "library.favorite", r#"{"id":"id-beta","favorite":true}"#).member("result").unwrap().member("accepted"),
        Some(&Value::Bool(true))
    );
    let fav_q = call(&mut rpc, &mut session, "library.query", r#"{"favorites":true}"#);
    let fav_items = array_field(fav_q.member("result").unwrap(), "items");
    assert_eq!(fav_items.len(), 1);
    assert_eq!(str_field(&fav_items[0], "id"), "id-beta");
    assert_eq!(fav_items[0].member("favorite"), Some(&Value::Bool(true)));

    // Missing favorite returns -32005 (matching C++ json_rpc.cpp).
    let (code, msg) = err_code_msg(&call(&mut rpc, &mut session, "library.favorite", r#"{"id":"nope","favorite":true}"#));
    assert_eq!((code, msg.as_str()), (-32005, "no such library item"));

    // Tag hiding & color.
    call(&mut rpc, &mut session, "library.tag", r##"{"tag":"live","hidden":true,"color":"#abcdef"}"##);
    let tq = call(&mut rpc, &mut session, "library.query", "{}");
    let tres = tq.member("result").unwrap();
    assert_eq!(array_field(tres, "hiddenTags"), &[Value::String("live".into())]);
    assert_eq!(array_field(tres, "tagColors").len(), 1);
    // Hidden tag omitted from counts.
    assert!(array_field(tres, "tags").iter().all(|t| str_field(t, "tag") != "live"));

    // Invalid tag & color return -32602.
    assert_eq!(err_code_msg(&call(&mut rpc, &mut session, "library.tag", r#"{"tag":"","hidden":false}"#)), (-32602, "invalid tag".into()));
    assert_eq!(
        err_code_msg(&call(&mut rpc, &mut session, "library.tag", r#"{"tag":"ok","color":"red"}"#)),
        (-32602, "a tag's color is #rrggbb, or empty for none".into())
    );

    // Edit metadata (and confirm open performance.info is untouched when ID differs).
    call(
        &mut rpc,
        &mut session,
        "library.edit",
        r##"{"id":"id-alpha","name":"Alpha Edited","description":"Updated","tags":["pad"],"color":"#445566"}"##,
    );
    let eq = call(&mut rpc, &mut session, "library.query", r#"{"id":"id-alpha"}"#);
    let edited = &array_field(eq.member("result").unwrap(), "items")[0];
    assert_eq!(str_field(edited, "name"), "Alpha Edited");
    assert_eq!(str_field(edited, "color"), "#445566");

    // Copy creates a new item with "<name> copy" and fresh 16-hex ID.
    let cp = call(&mut rpc, &mut session, "library.copy", r#"{"id":"id-alpha"}"#);
    let new_id = str_field(cp.member("result").unwrap(), "id").to_owned();
    assert_ne!(new_id, "id-alpha");
    assert_eq!(new_id.len(), 16);
    let cq = call(&mut rpc, &mut session, "library.query", &format!(r#"{{"id":"{new_id}"}}"#));
    let copied = &array_field(cq.member("result").unwrap(), "items")[0];
    assert_eq!(str_field(copied, "name"), "Alpha Edited copy");

    // Delete removes the copied item.
    call(&mut rpc, &mut session, "library.delete", &format!(r#"{{"id":"{new_id}"}}"#));
    let dq = call(&mut rpc, &mut session, "library.query", &format!(r#"{{"id":"{new_id}"}}"#));
    assert!(array_field(dq.member("result").unwrap(), "items").is_empty());
}

#[test]
fn locked_library_in_place_and_missing_plugins() {
    let home = TempHome::new("locked");
    // Installed locked library.
    let pack = home.path.join("Libraries/pack1");
    std::fs::create_dir_all(&pack).unwrap();
    std::fs::write(pack.join("library.json"), r#"{"id":"pack1","name":"Factory Pack"}"#).unwrap();
    write_perf(
        &pack.join("Performances/Factory.oscairn"),
        "factory-1",
        "Factory",
        "Locked item",
        r#"["factory"]"#,
        "",
        r#"[{"id":1,"name":"n1","plugin":{"format":"clap","id":"org.missing.synth","version":"1.0"}}]"#,
    );

    // Custom in-place type + external folder with a file.
    let types_dir = home.path.join("Types/org.example");
    std::fs::create_dir_all(&types_dir).unwrap();
    std::fs::write(
        types_dir.join("org.example.wav.json"),
        r#"{"format":"oscairn.type","version":1,"id":"org.example.wav","name":"Wav","plural":"Wavs","recognize":{"extensions":[".wav"]},"storage":"in-place","folder":"Items/org.example.wav","identity":"path","fields":[]}"#,
    )
    .unwrap();
    let owner = home.path.join("Libraries/org.example");
    std::fs::create_dir_all(&owner).unwrap();
    std::fs::write(owner.join("library.json"), r#"{"id":"org.example","name":"Example"}"#).unwrap();
    let wav_dir = home.path.join("WavsDir");
    std::fs::create_dir_all(&wav_dir).unwrap();
    std::fs::write(wav_dir.join("kick.wav"), "RIFF").unwrap();

    let mut session = Session::new(48000.0, 512).unwrap();
    let mut rpc = JsonRpc::new();

    // library.libraries lists pack1 with 1 item.
    let libs = call(&mut rpc, &mut session, "library.libraries", "{}");
    let lib_list = array_field(libs.member("result").unwrap(), "libraries");
    let pack_entry = lib_list.iter().find(|l| str_field(l, "id") == "pack1").unwrap();
    assert_eq!(str_field(pack_entry, "name"), "Factory Pack");
    assert_eq!(pack_entry.member("items"), Some(&Value::Number("1".into())));

    // missing:true reported for uninstalled plugin.
    let fq = call(&mut rpc, &mut session, "library.query", r#"{"source":"pack1"}"#);
    let fitem = &array_field(fq.member("result").unwrap(), "items")[0];
    assert_eq!(fitem.member("missing"), Some(&Value::Bool(true)));
    assert_eq!(str_field(fitem, "library"), "pack1");

    // Editing a locked library item is refused.
    let (code, msg) = err_code_msg(&call(
        &mut rpc,
        &mut session,
        "library.edit",
        r#"{"id":"factory-1","name":"X","description":"","tags":[]}"#,
    ));
    assert_eq!((code, msg.as_str()), (-32005, "Performance: a locked library's items cannot be edited; copy it into your own first"));

    // Copying a locked library item succeeds without " copy" suffix and sets origin.
    let cp = call(&mut rpc, &mut session, "library.copy", r#"{"id":"factory-1"}"#);
    let copied_id = str_field(cp.member("result").unwrap(), "id").to_owned();
    let cq = call(&mut rpc, &mut session, "library.query", &format!(r#"{{"id":"{copied_id}"}}"#));
    let citem = &array_field(cq.member("result").unwrap(), "items")[0];
    assert_eq!(str_field(citem, "name"), "Factory");
    assert_eq!(str_field(citem, "library"), "");
    let doc_text = std::fs::read_to_string(Path::new(str_field(citem, "path")).join("performance.json")).unwrap();
    assert!(doc_text.contains(r#""library":"pack1""#), "{doc_text}");
    assert!(doc_text.contains(r#""item":"factory-1""#), "{doc_text}");

    // Add external wav folder and verify in-place item refuses edit, copy, and delete.
    call(&mut rpc, &mut session, "library.addFolder", &format!(r#"{{"folder":{}}}"#, json::quote(&wav_dir.display().to_string())));
    let all = call(&mut rpc, &mut session, "library.query", "{}");
    let wav = array_field(all.member("result").unwrap(), "items").iter().find(|i| i.member("inPlace") == Some(&Value::Bool(true))).unwrap().clone();
    let wav_id = str_field(&wav, "id");
    assert_eq!(wav.member("readOnly"), Some(&Value::Bool(true)));

    let (_, edit_msg) = err_code_msg(&call(
        &mut rpc,
        &mut session,
        "library.edit",
        &format!(r#"{{"id":"{wav_id}","name":"X","description":"","tags":[]}}"#),
    ));
    assert_eq!(edit_msg, "Performance: it is read-only: the package of its type is not installed, or it is indexed in place");
    let (_, copy_msg) = err_code_msg(&call(&mut rpc, &mut session, "library.copy", &format!(r#"{{"id":"{wav_id}"}}"#)));
    assert_eq!(copy_msg, "Performance: it is read-only: the package of its type is not installed, or it is indexed in place");
    let (_, del_msg) = err_code_msg(&call(&mut rpc, &mut session, "library.delete", &format!(r#"{{"id":"{wav_id}"}}"#)));
    assert_eq!(del_msg, "Performance: an item indexed in place is a file of your own: the library never removes it; take its folder out of the library instead");
    assert!(wav_dir.join("kick.wav").exists());
}

#[test]
fn hostile_inputs_and_permissions() {
    let home = TempHome::new("hostile");
    let perf = home.path.join("Performances/Safe.oscairn");
    write_perf(&perf, "safe-1", "Safe", "", "[]", "", "[]");

    let mut session = Session::new(48000.0, 512).unwrap();
    let mut rpc = JsonRpc::new();

    // Query validation errors.
    assert_eq!(err_code_msg(&call(&mut rpc, &mut session, "library.query", r#"{"id":""}"#)), (-32602, "Empty library ID".into()));
    assert_eq!(err_code_msg(&call(&mut rpc, &mut session, "library.query", r#"{"source":""}"#)), (-32602, "Empty library source".into()));
    assert_eq!(err_code_msg(&call(&mut rpc, &mut session, "library.query", r#"{"kind":"oscairn.performance"}"#)), (-32602, "Unknown library kind".into()));
    assert_eq!(err_code_msg(&call(&mut rpc, &mut session, "library.query", r#"{"kind":"sample"}"#)), (-32602, "Unknown library kind".into()));
    assert_eq!(err_code_msg(&call(&mut rpc, &mut session, "library.query", r#"{"type":"performance"}"#)), (-32602, "Unknown item type".into()));
    assert_eq!(err_code_msg(&call(&mut rpc, &mut session, "library.query", r#"{"type":[]}"#)).0, -32602);
    assert_eq!(err_code_msg(&call(&mut rpc, &mut session, "library.query", r#"{"limit":0}"#)), (-32602, "Invalid limit".into()));
    assert_eq!(err_code_msg(&call(&mut rpc, &mut session, "library.query", r#"{"limit":1001}"#)), (-32602, "Invalid limit".into()));

    // Invalid info on edit.
    let (code, msg) = err_code_msg(&call(&mut rpc, &mut session, "library.edit", r#"{"id":"safe-1","name":"x","description":"","tags":[],"color":"nope"}"#));
    assert_eq!((code, msg.as_str()), (-32005, "Performance: invalid info"));
    let (code, msg) = err_code_msg(&call(&mut rpc, &mut session, "library.edit", r#"{"id":"safe-1","name":"x","description":"","tags":[""]}"#));
    assert_eq!((code, msg.as_str()), (-32005, "Performance: invalid info"));

    // Symlink inside item folder rejected on copy, no leftover copy folder.
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&perf, perf.join("loop")).unwrap();
        let (code, msg) = err_code_msg(&call(&mut rpc, &mut session, "library.copy", r#"{"id":"safe-1"}"#));
        assert_eq!(code, -32005);
        assert!(msg.contains("symbolic link"), "{msg}");
        assert!(!home.path.join("Performances/Safe copy.oscairn").exists());
    }

    // App without library permission gets -32008.
    let mut app = JsonRpc::new();
    app.restrict(0);
    for method in ["library.types", "library.libraries", "library.folders", "library.rescan", "library.query"] {
        let (code, msg) = err_code_msg(&call(&mut app, &mut session, method, "{}"));
        assert_eq!(code, -32008);
        assert_eq!(msg, format!("{method} needs the library permission"));
    }
    // App WITH library permission (4) may browse, but addFolder/removeFolder refuse file paths.
    app.restrict(4);
    let inside = call(&mut app, &mut session, "performance.prepare", &format!(r#"{{"directory":{}}}"#, json::quote(&perf.display().to_string())));
    if inside.member("error").is_some() {
        assert_ne!(err_code_msg(&inside).0, -32008, "a library path was refused: {inside:?}");
    }
    let outside = call(&mut app, &mut session, "performance.prepare", r#"{"directory":"/tmp"}"#);
    assert_eq!(err_code_msg(&outside).0, -32008, "an outside path was allowed: {outside:?}");
    let traversal = call(&mut app, &mut session, "performance.prepare", &format!(r#"{{"directory":{}}}"#, json::quote(&perf.join("../..").display().to_string())));
    assert_eq!(err_code_msg(&traversal).0, -32008, "a path outside the library was allowed: {traversal:?}");
    assert!(!session.in_library(""));
    assert!(!session.in_library(&home.path.join("Performances").display().to_string()));
    assert!(session.in_library(&perf.display().to_string()));
    assert!(!session.in_library(&home.path.display().to_string()));
    #[cfg(unix)]
    {
        let escape = home.path.join("Performances/escape");
        std::os::unix::fs::symlink("/tmp", &escape).unwrap();
        assert!(!session.in_library(&escape.display().to_string()));
        let inside_link = home.path.join("inside-link");
        std::os::unix::fs::symlink(&perf, &inside_link).unwrap();
        assert!(session.in_library(&inside_link.display().to_string()));
    }
    assert!(call(&mut app, &mut session, "library.types", "{}").member("result").is_some());
    let (code, msg) = err_code_msg(&call(&mut app, &mut session, "library.addFolder", r#"{"folder":"/tmp"}"#));
    assert_eq!((code, msg.as_str()), (-32008, "library.addFolder takes no file path from an app"));
    let (code, msg) = err_code_msg(&call(&mut app, &mut session, "library.removeFolder", r#"{"folder":"/tmp"}"#));
    assert_eq!((code, msg.as_str()), (-32008, "library.removeFolder takes no file path from an app"));
}

fn write_model(home: &Path, folder: &str, id: &str, name: &str, version: u32, payload: &str) {
    let dir = home.join("Items/org.example.model").join(format!("{folder}.omodel"));
    std::fs::create_dir_all(&dir).unwrap();
    let doc = format!(
        r#"{{"format":"org.example.model","version":{version},"info":{{"id":"{id}","name":"{name}","description":"","tags":[],"color":"","revision":"r","parent":"","hash":"claimed","origin":null}},"payload":"{payload}"}}"#
    );
    std::fs::write(dir.join("model.json"), doc).unwrap();
}

#[test]
fn assets_items_keeps_versions_hashes_and_duplicate_ids() {
    let home = TempHome::new("assets-items");
    let types = home.path.join("Types/org.example");
    std::fs::create_dir_all(&types).unwrap();
    std::fs::create_dir_all(home.path.join("Libraries/org.example")).unwrap();
    std::fs::write(home.path.join("Libraries/org.example/library.json"), r#"{"id":"org.example","name":"Example"}"#).unwrap();
    std::fs::write(
        types.join("model.json"),
        r#"{"format":"oscairn.type","version":1,"id":"org.example.model","name":"Model","plural":"Models","recognize":{"folder":".omodel","document":"model.json","format":"org.example.model"},"storage":"managed","folder":"Items/org.example.model","identity":"id"}"#,
    )
    .unwrap();
    let mut session = Session::new(48000.0, 512).unwrap();
    let mut rpc = JsonRpc::new();
    let known = call(&mut rpc, &mut session, "library.types", "{}");
    assert!(array_field(known.member("result").unwrap(), "types").iter().any(|t| str_field(t, "id") == "org.example.model"), "{known:?}");
    let empty = call(&mut rpc, &mut session, "assets.items", r#"{"type":"org.example.model"}"#);
    assert!(empty.member("result").is_some(), "{empty:?}");
    assert!(array_field(empty.member("result").unwrap(), "items").is_empty(), "{empty:?}");

    write_model(&home.path, "One", "same-id", "Alpha", 1, "one");
    call(&mut rpc, &mut session, "library.rescan", "{}");
    let one = call(&mut rpc, &mut session, "assets.items", r#"{"type":"org.example.model"}"#);
    let one_items = array_field(one.member("result").unwrap(), "items");
    assert_eq!(one_items.len(), 1);
    assert_eq!(one_items[0].member("version"), Some(&Value::Number("1".into())));
    assert_ne!(str_field(&one_items[0], "sha256"), "claimed");
    let before_aux = str_field(&one_items[0], "sha256").to_owned();
    std::fs::write(home.path.join("Items/org.example.model/One.omodel/payload.txt"), "auxiliary").unwrap();
    call(&mut rpc, &mut session, "library.rescan", "{}");
    let refreshed = call(&mut rpc, &mut session, "assets.items", r#"{"type":"org.example.model"}"#);
    let refreshed_items = array_field(refreshed.member("result").unwrap(), "items");
    assert_eq!(refreshed_items.len(), 1);
    assert_ne!(str_field(&refreshed_items[0], "sha256"), before_aux);

    write_model(&home.path, "Two", "same-id", "Beta", 2, "two");
    call(&mut rpc, &mut session, "library.rescan", "{}");
    let two = call(&mut rpc, &mut session, "assets.items", r#"{"type":"org.example.model"}"#);
    let two_items = array_field(two.member("result").unwrap(), "items");
    assert_eq!(two_items.len(), 2);
    assert_eq!(str_field(&two_items[0], "id"), str_field(&two_items[1], "id"));
    assert_ne!(str_field(&two_items[0], "sha256"), str_field(&two_items[1], "sha256"));
    let filtered = call(&mut rpc, &mut session, "assets.items", r#"{"type":"org.example.model","maxVersion":1}"#);
    let filtered_items = array_field(filtered.member("result").unwrap(), "items");
    assert_eq!(filtered_items.len(), 1);
    assert_eq!(filtered_items[0].member("version"), Some(&Value::Number("1".into())));
    // An indented document, as packages publish them, is listed too; its hash is its own text's without the info object.
    let dir = home.path.join("Items/org.example.model/Indented.omodel");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("model.json"), "{\n  \"format\": \"org.example.model\",\n  \"version\": 1,\n  \"info\": {\n    \"id\": \"indented\",\n    \"name\": \"Indented\",\n    \"description\": \"\",\n    \"tags\": [],\n    \"color\": \"\",\n    \"revision\": \"\",\n    \"parent\": \"\",\n    \"hash\": \"\",\n    \"origin\": null\n  },\n  \"payload\": \"x\"\n}\n").unwrap();
    call(&mut rpc, &mut session, "library.rescan", "{}");
    let indented = call(&mut rpc, &mut session, "assets.items", r#"{"type":"org.example.model"}"#);
    let hashes: Vec<_> = array_field(indented.member("result").unwrap(), "items").iter().filter(|i| str_field(i, "id") == "indented").map(|i| str_field(i, "sha256")).collect();
    assert_eq!(hashes, ["aedda5f084f5de0b9a8e5c969e4e3fd6c436125088806349504e53040c9c2370"]);
    assert_eq!(err_code_msg(&call(&mut rpc, &mut session, "assets.items", r#"{"type":"no.such.type"}"#)).0, -32602);
    assert_eq!(err_code_msg(&call(&mut rpc, &mut session, "assets.items", r#"{"type":"org.example.model","maxVersion":-1}"#)).0, -32602);
    assert_eq!(err_code_msg(&call(&mut rpc, &mut session, "assets.items", r#"{"type":"org.example.model","maxVersion":1.5}"#)).0, -32602);
}

#[test]
fn oscairn_managed_items_hash_every_file() {
    let home = TempHome::new("builtin-managed-hash");
    let dir = home.path.join("Performances/One.oscairn");
    write_perf(&dir, "builtin-one", "One", "", "[]", "", "[]");
    std::fs::write(dir.join("payload.txt"), "auxiliary").unwrap();
    let mut session = Session::new(48000.0, 512).unwrap();
    let mut rpc = JsonRpc::new();
    let listed = call(&mut rpc, &mut session, "assets.items", r#"{"type":"oscairn.performance"}"#);
    let items = array_field(listed.member("result").unwrap(), "items");
    assert_eq!(items.len(), 1);
    let expected = oscairn_control::files::info::managed_content_hash_file(&dir.join("performance.json")).unwrap();
    assert_eq!(str_field(&items[0], "sha256"), expected);
}

/// Between a save's two renames the item is only at `.X.old`: a crash there, and the next start lists it again. One in place
/// keeps its place, and one deleted does not come back.
#[test]
fn a_save_cut_off_by_a_crash_leaves_the_item_in_the_library() {
    let home = TempHome::new("cut-off");
    let mut session = Session::new(48000.0, 512).unwrap();
    let id = session.save_performance_to_library("Song", false).unwrap();
    let folder = |s: &mut Session| s.library_query(&LibraryQuery { id: id.clone(), ..Default::default() }).unwrap().items.first().map(|i| PathBuf::from(&i.item.path));
    let at = folder(&mut session).unwrap();
    assert!(at.starts_with(&home.path));
    let aside = at.with_file_name(format!(".{}.old", at.file_name().unwrap().to_string_lossy()));
    drop(session);

    std::fs::rename(&at, &aside).unwrap(); // the crash
    let mut session = Session::new(48000.0, 512).unwrap();
    assert_eq!(folder(&mut session).as_ref(), Some(&at));
    assert!(!aside.exists());

    session.load_performance_from_library(&id, true).unwrap();
    assert_eq!(session.save_performance_to_library("", false).unwrap(), id, "saved over");
    assert!(at.join("performance.json").is_file() && !aside.exists());

    std::fs::create_dir(&aside).unwrap();
    session.delete_library_item(&id).unwrap();
    assert!(!at.exists() && !aside.exists(), "deleted, with what a crash had left of it");
}

/// Save As New that fails leaves the open Performance the item it was, so a plain Save still updates that one.
#[test]
fn a_failed_save_as_new_leaves_the_open_performance_its_item() {
    let home = TempHome::new("as-new");
    let mut session = Session::new(48000.0, 512).unwrap();
    let id = session.save_performance_to_library("Song", false).unwrap();
    let (folder, away) = (home.path.join("Performances"), home.path.join("Away"));
    std::fs::rename(&folder, &away).unwrap();
    std::fs::write(&folder, b"in the way").unwrap();
    assert!(session.save_performance_to_library("Copy", true).is_err());
    std::fs::remove_file(&folder).unwrap();
    std::fs::rename(&away, &folder).unwrap();
    let info = session.performance_info();
    assert_eq!((info.id.as_str(), info.name.as_str()), (id.as_str(), "Song"));
    assert_eq!(session.save_performance_to_library("", false).unwrap(), id);
}
