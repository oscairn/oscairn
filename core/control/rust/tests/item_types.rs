// SPDX-License-Identifier: AGPL-3.0-or-later
//! RFC 0023's item types in a Session, ported from core/control/tests/item_types.cpp (step 2) and installed_types.cpp
//! (step 3): a type a package declares is indexed, queried, copied, exported and installed by type, read-only once its
//! package goes; a package may declare only types under its own ID and never takes another's folder; a type stored in
//! place indexes the folders the user chose, where they are. Manifest rules are in files/item_types.rs.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

mod common;
use common::Home;
use oscairn_control::files::library::{LibraryItem, LibraryQuery};
use oscairn_control::session::LibraryType;
use oscairn_control::Session;
use oscairn_package::Manifest;
use std::fs;
use std::path::{Path, PathBuf};

const PATTERN: &str = "com.example.grooves.pattern";
const PATTERN_TYPE: &str = r#"{"format":"oscairn.type","version":1,"id":"com.example.grooves.pattern","name":"Pattern","plural":"Patterns","recognize":{"folder":".ogroove","document":"groove.json","format":"com.example.grooves.pattern","version":1},"storage":"managed","folder":"Items/com.example.grooves.pattern","identity":"id"}"#;

fn put(path: &Path, text: impl AsRef<[u8]>) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn groove(id: &str, name: &str, tags: &str) -> String {
    format!(r#"{{"format":"com.example.grooves.pattern","version":1,"info":{{"id":"{id}","name":"{name}","description":"","tags":[{tags}],"color":"","revision":"r1","parent":"","hash":"","origin":null}},"steps":16}}"#)
}

/// A library package of `id` holding `files` (path, text) and listing `items` (kind, id, name, path), its one part `part` (the package's ID when empty).
fn pack(archive: &Path, id: &str, files: &[(&str, String)], items: &[(&str, &str, &str, &str)], part: &str) {
    let stage = archive.with_extension("stage");
    let _ = fs::remove_dir_all(&stage);
    for (path, text) in files {
        put(&stage.join(path), text);
    }
    let part = if part.is_empty() { id } else { part };
    let list: Vec<String> = items.iter().map(|(kind, item, name, path)| format!(r#"{{"kind":"{kind}","id":"{item}","name":"{name}","path":"{path}"}}"#)).collect();
    let text = format!(
        r#"{{"format":"oscairn.package","version":4,"id":"{id}","name":"{id}","release":"1","plugins":[],"parts":[{{"role":"required","listing":{{"sha256":"{:064}","size":1}},"installed":1,"kind":"library","id":"{part}","version":"1","name":"{part}","items":[{}]}}]}}"#,
        1,
        list.join(",")
    );
    oscairn_package::write::write(archive, &Manifest::parse(text.as_bytes()).unwrap(), &[stage], None).unwrap();
}

fn of_type(s: &mut Session, kind: &str) -> Vec<LibraryItem> {
    s.library_query(&LibraryQuery { types: vec![kind.into()], ..LibraryQuery::default() }).unwrap().items.into_iter().map(|i| i.item).collect()
}

fn known(s: &mut Session, id: &str) -> Option<LibraryType> {
    s.library_types().unwrap().into_iter().find(|t| t.id == id)
}

fn device(home: &Home, name: &str) -> (Session, PathBuf) {
    let at = home.0.join(name);
    fs::create_dir_all(&at).unwrap();
    std::env::set_var("OSCAIRN_DATA_HOME", &at);
    (Session::new(48_000.0, 64).unwrap(), at.canonicalize().unwrap())
}

fn grooves(dir: &Path) -> PathBuf {
    let file = dir.join("Grooves.olib");
    pack(
        &file,
        "com.example.grooves",
        &[
            ("Types/com.example.grooves/pattern.json", PATTERN_TYPE.into()),
            ("Items/com.example.grooves.pattern/Basic.ogroove/groove.json", groove("1111aaaa2222bbbb", "Basic", r#""drums""#)),
            ("Items/com.example.grooves.pattern/Shuffle.ogroove/groove.json", groove("3333cccc4444dddd", "Shuffle", r#""drums""#)),
        ],
        &[
            (PATTERN, "1111aaaa2222bbbb", "Basic", "Items/com.example.grooves.pattern/Basic.ogroove"),
            (PATTERN, "3333cccc4444dddd", "Shuffle", "Items/com.example.grooves.pattern/Shuffle.ogroove"),
        ],
        "",
    );
    file
}

#[test]
fn a_package_declares_only_types_under_its_own_id_and_never_oscairns_folders() {
    let home = Home::new("types-refused").unwrap();
    let elsewhere = home.0.join("Elsewhere.olib");
    pack(&elsewhere, "com.example.other", &[("Types/com.example.other/pattern.json", PATTERN_TYPE.into())], &[], "");
    let sounds = home.0.join("Sounds.olib");
    pack(&sounds, "com.example.grooves", &[("Types/com.example.grooves/pattern.json", PATTERN_TYPE.replace("Items/com.example.grooves.pattern", "Sounds"))], &[], "");
    let (mut s, _) = device(&home, "a");
    for file in [&elsewhere, &sounds] {
        let refused = s.install_archive(file.to_str().unwrap(), true, &[], true, None).map(|_| ());
        assert!(refused.is_err() && known(&mut s, PATTERN).is_none(), "{}: refused, its type not known: {refused:?}", file.display());
    }
    let ok = grooves(&home.0);
    assert!(s.install_archive(ok.to_str().unwrap(), true, &[], true, None).is_ok(), "a type under its own package's ID is accepted");
}

// #924: a model whose info block says its id and name alone is listed; one whose member is of another type is not.
#[test]
fn an_item_with_only_an_id_and_a_name_is_listed() {
    let home = Home::new("types-minimal").unwrap();
    let file = home.0.join("Minimal.olib");
    let model = |info: &str| format!(r#"{{"format":"com.example.grooves.pattern","version":1,"info":{info},"steps":16}}"#);
    pack(&file, "com.example.grooves", &[("Types/com.example.grooves/pattern.json", PATTERN_TYPE.into())], &[], "");
    let (mut s, data) = device(&home, "a");
    s.install_archive(file.to_str().unwrap(), true, &[], true, None).unwrap();
    let items = data.join("Items/com.example.grooves.pattern");
    put(&items.join("Basic.ogroove/groove.json"), model(r#"{"id":"1111aaaa2222bbbb","name":"Basic"}"#));
    put(&items.join("Broken.ogroove/groove.json"), model(r#"{"id":"3333cccc4444dddd","name":"Broken","tags":"drums"}"#));
    s.library_rescan().unwrap();
    let listed = of_type(&mut s, PATTERN);
    assert_eq!(listed.iter().map(|i| (i.id.as_str(), i.name.as_str(), i.tags.len(), i.color.as_str())).collect::<Vec<_>>(), [("1111aaaa2222bbbb", "Basic", 0, "")]);
}

#[test]
fn a_type_installed_by_a_package_is_listed_queried_copied_exported_and_installed_by_type() {
    let home = Home::new("types-flow").unwrap();
    let grooves = grooves(&home.0);
    let exported = home.0.join("Copy.olib");
    let copy_id;
    {
        let (mut a, at) = device(&home, "a");
        let installed = a.install_archive(grooves.to_str().unwrap(), true, &[], true, None).unwrap();
        let ty = known(&mut a, PATTERN).unwrap();
        let items = of_type(&mut a, PATTERN);
        assert!(installed.added == 2 && ty.owner == "com.example.grooves" && !ty.read_only && ty.kind == PATTERN, "the type installed with its package, owned by it");
        assert!(items.len() == 2 && items[0].name == "Basic" && items[0].library == "com.example.grooves" && !items[0].read_only, "its items are listed");
        assert!(at.join("Types/com.example.grooves/com.example.grooves.pattern.json").exists(), "the type kept in the data folder");
        let listed = a.asset_items(PATTERN, 0).unwrap();
        assert!(listed.items.len() == 2 && !listed.truncated && listed.items.iter().all(|i| i.version == 1), "assets.items lists both");
        // Another package's type in the same folder: the first keeps it.
        let drums = home.0.join("Clash.olib");
        pack(&drums, "com.example.drums", &[("Types/com.example.drums/pattern.json", PATTERN_TYPE.replacen("com.example.grooves.pattern", "com.example.drums.pattern", 1))], &[], "");
        let clash = a.install_archive(drums.to_str().unwrap(), true, &[], true, None).err().map(|e| format!("{e:?}")).unwrap_or_default();
        assert!(!clash.is_empty() && known(&mut a, "com.example.drums.pattern").is_none(), "a second package's type in its folder is refused: {clash}");

        // Own items written by hand in the type's folder, one of another version, one of another type's name.
        put(&at.join("Items/com.example.grooves.pattern/Fill.ogroove/groove.json"), groove("5555eeee6666ffff", "Fill", r#""fills""#));
        put(&at.join("Items/com.example.grooves.pattern/Wrong.ogroove/groove.json"), r#"{"format":"com.example.grooves.pattern","version":2}"#);
        a.library_rescan().unwrap();
        let names = |s: &mut Session, q: LibraryQuery| s.library_query(&q).unwrap().items.into_iter().map(|i| i.item.name).collect::<Vec<_>>();
        let by = |types: &[&str], tags: &[&str], kind: &str| LibraryQuery { types: types.iter().map(|t| (*t).into()).collect(), tags: tags.iter().map(|t| (*t).into()).collect(), kind: kind.into(), ..LibraryQuery::default() };
        assert_eq!(names(&mut a, by(&[PATTERN], &[], "")), ["Basic", "Fill", "Shuffle"], "indexed by the manifest; a document of another version is not one the type reads");
        assert_eq!(names(&mut a, by(&[PATTERN, "oscairn.performance"], &["drums"], "")), ["Basic", "Shuffle"], "a query takes several types, with the rest of its filters");
        assert!(names(&mut a, by(&["oscairn.sound"], &[], "")).is_empty(), "another type's query does not list them");
        assert_eq!(names(&mut a, by(&[], &[], PATTERN)).len(), 3, "by kind as by type");
        let fill = of_type(&mut a, PATTERN).into_iter().find(|i| i.name == "Fill").unwrap();
        assert!(fill.library.is_empty() && !fill.read_only, "the user's own item in its type's folder");
        assert!(a.audition_start(&fill.id, 0, &[]).is_err(), "an item of another type is not auditioned as a Performance");

        // A copy of a locked item is the user's own, in the type's folder, editable.
        copy_id = a.library_copy(&items[0].id).unwrap();
        let edit = oscairn_control::session::PerformanceInfo { name: "Basic mine".into(), ..Default::default() };
        a.library_edit(&copy_id, &edit).unwrap();
        let copy = a.library_query(&LibraryQuery { id: copy_id.clone(), ..LibraryQuery::default() }).unwrap().items;
        assert!(copy.len() == 1 && copy[0].item.name == "Basic mine" && Path::new(&copy[0].item.path).parent().unwrap().canonicalize().unwrap() == at.join("Items/com.example.grooves.pattern"), "the copy is in the type's folder, editable: {:?}", copy.first().map(|c| (&c.item.name, &c.item.path)));
        assert!(a.export_library_item(&copy_id, exported.to_str().unwrap(), false, &Default::default()).unwrap().is_empty(), "an item of the type exported");
        let packed = a.archive_contents(exported.to_str().unwrap()).unwrap();
        assert!(packed.items.iter().any(|i| i.kind == PATTERN && i.name == "Basic mine"), "the export lists the item by its type");
        // The type travels with it: device B's read-only type below is that.

        a.uninstall_library("com.example.grooves").unwrap();
        let left = of_type(&mut a, PATTERN);
        let after = known(&mut a, PATTERN).unwrap();
        assert!(left.iter().any(|i| i.id == copy_id && i.read_only) && after.read_only, "uninstalled, the user's own item stays, listed read-only");
        assert!(a.library_edit(&copy_id, &edit).is_err() && a.library_copy(&copy_id).is_err(), "and is not edited or copied");
        for i in left {
            a.delete_library_item(&i.id).ok();
        }
        assert!(known(&mut a, PATTERN).is_none() && !at.join("Types/com.example.grooves/com.example.grooves.pattern.json").exists(), "with none left, the type is forgotten");
    }
    // Device B: the export installed as the user's own, then as a library.
    {
        let (mut b, at) = device(&home, "b");
        let installed = b.install_archive(exported.to_str().unwrap(), false, &[], true, None).unwrap();
        let items = of_type(&mut b, PATTERN);
        let ty = known(&mut b, PATTERN).unwrap();
        assert!(installed.added == 1 && items.len() == 1 && items[0].name == "Basic mine" && items[0].read_only && ty.read_only, "an item exported with its type installs, read-only until its package is here");
        b.install_archive(grooves.to_str().unwrap(), true, &[], true, None).unwrap();
        assert!(!known(&mut b, PATTERN).unwrap().read_only && !of_type(&mut b, PATTERN).iter().find(|i| i.name == "Basic mine").unwrap().read_only, "with the package installed, it is no longer read-only");
        assert!(at.join("Items/com.example.grooves.pattern").is_dir());
    }
}

#[test]
fn an_item_of_a_type_is_installed_as_the_users_own_under_a_new_id_and_as_a_library() {
    let home = Home::new("types-own").unwrap();
    let grooves = grooves(&home.0);
    let one = home.0.join("Groove.olib");
    {
        let (mut a, at) = device(&home, "a");
        a.install_archive(grooves.to_str().unwrap(), true, &[], true, None).unwrap();
        put(&at.join("Items/com.example.grooves.pattern/Groove.ogroove/groove.json"), groove("9a8b7c6d5e4f3a2b", "Groove", r#""drums""#));
        a.library_rescan().unwrap();
        assert!(a.export_library_item("9a8b7c6d5e4f3a2b", one.to_str().unwrap(), false, &Default::default()).unwrap().is_empty(), "a pattern exported");
        let packed = a.archive_contents(one.to_str().unwrap()).unwrap();
        assert!(packed.items.len() == 1 && packed.items[0].kind == PATTERN, "listed by its type");
    }
    let (mut b, at) = device(&home, "b");
    b.install_archive(grooves.to_str().unwrap(), true, &[], true, None).unwrap();
    let installed = b.install_archive(one.to_str().unwrap(), false, &[], true, None).unwrap();
    let found: Vec<_> = of_type(&mut b, PATTERN).into_iter().filter(|i| i.name == "Groove").collect();
    assert!(installed.added == 1 && found.len() == 1 && found[0].id != "9a8b7c6d5e4f3a2b" && found[0].origin.item == "9a8b7c6d5e4f3a2b", "installed as the user's own, under a new ID: {found:?}");
    assert_eq!(Path::new(&found[0].path).parent().unwrap().canonicalize().unwrap(), at.join("Items/com.example.grooves.pattern"), "in its type's folder");
    b.install_archive(one.to_str().unwrap(), true, &[], true, None).unwrap();
    let library = b.library_query(&LibraryQuery { source: "9a8b7c6d5e4f3a2b".into(), ..LibraryQuery::default() }).unwrap().items;
    assert!(library.len() == 1 && at.join("Libraries/9a8b7c6d5e4f3a2b/Items/com.example.grooves.pattern/Groove.ogroove/groove.json").exists(), "and as a library, in its type's folder there");
}

#[test]
fn a_type_stored_in_place_indexes_the_folders_chosen_where_they_are() {
    let home = Home::new("types-in-place").unwrap();
    let tracks = home.0.join("Tracks.olib");
    let track = r#"{"format":"oscairn.type","version":1,"id":"com.example.tracks.track","name":"Track","plural":"Tracks","recognize":{"extensions":[".wav"]},"storage":"in-place","folder":"Items/com.example.tracks.track","identity":"path"}"#;
    pack(&tracks, "com.example.tracks", &[("Types/com.example.tracks/track.json", track.into())], &[], "");
    let (mut c, _) = device(&home, "c");
    c.install_archive(tracks.to_str().unwrap(), true, &[], true, None).unwrap();
    let music = home.0.join("music");
    for (name, text) in [("Intro.wav", "a"), ("Loud.WAV", "b"), ("notes.txt", "c"), (".hidden.wav", "d"), ("set/Outro.wav", "e")] {
        put(&music.join(name), text);
    }
    assert!(c.add_library_folder(home.0.join("nothing").to_str().unwrap()).is_err(), "a folder that is not there is refused");
    c.add_library_folder(music.to_str().unwrap()).unwrap();
    let listed = of_type(&mut c, "com.example.tracks.track");
    assert_eq!(listed.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["Intro", "Loud", "Outro"], "its files listed where they are, by name, the rest left out");
    assert!(listed[0].in_place && listed[0].read_only && c.library_folders().unwrap().len() == 1);
    assert!(c.delete_library_item(&listed[0].id).is_err() && music.join("Intro.wav").exists(), "an item in place is never removed");
    assert!(c.export_library_item(&listed[0].id, home.0.join("Track.olib").to_str().unwrap(), false, &Default::default()).is_err(), "nor packed");
    c.library_rescan().unwrap();
    let again = of_type(&mut c, "com.example.tracks.track");
    assert!(again.len() == 3 && again[0].id == listed[0].id, "a rescan keeps each by its identity");
    let folder = c.library_folders().unwrap().remove(0);
    c.remove_library_folder(&folder).unwrap();
    assert!(of_type(&mut c, "com.example.tracks.track").is_empty() && music.join("Intro.wav").exists(), "the folder taken out, its files are no longer listed, and stay");
}

#[test]
#[cfg(unix)] // a FIFO and a symlink
fn a_fifo_is_not_opened_as_a_type_manifest_and_a_link_is_hashed_by_its_lexical_path() {
    use std::os::unix::fs::symlink;
    let home = Home::new("types-fifo").unwrap();
    // A FIFO under Types/ is rejected before it is opened, or the start would hang.
    let (s, at) = device(&home, "fifo");
    drop(s);
    put(&at.join("Libraries/org.example.organ.init/library.json"), r#"{"id":"org.example.organ.init","name":"Example"}"#);
    let fifo = at.join("Types/org.example.organ/fifo.json");
    fs::create_dir_all(fifo.parent().unwrap()).unwrap();
    assert!(std::process::Command::new("mkfifo").arg(&fifo).status().unwrap().success());
    let (mut s, _) = device(&home, "fifo");
    assert!(s.library_types().unwrap().iter().all(|t| t.owner != "org.example.organ"), "a FIFO was opened as a type manifest");
    drop(s);

    // RFC 0052 hashes the item-folder path, not a symlink's target.
    let (mut s, at) = device(&home, "assets");
    put(&at.join("Libraries/com.example.models/library.json"), r#"{"id":"com.example.models","name":"Models"}"#);
    put(&at.join("Types/com.example.models/model.json"), r#"{"format":"oscairn.type","version":1,"id":"com.example.models.model","name":"Model","plural":"Models","recognize":{"folder":".omodel","document":"model.json","format":"com.example.models.model"},"storage":"managed","folder":"Items/com.example.models.model","identity":"id"}"#);
    s.library_rescan().unwrap();
    let doc = r#"{"format":"com.example.models.model","version":1,"info":{"id":"link-id","name":"Link","description":"","tags":[],"color":"","revision":"r","parent":"","hash":"claimed","origin":null},"payload":"same"}"#;
    put(&at.join("Items/com.example.models.model/Link.omodel/model.json"), doc);
    put(&at.join("Items/com.example.models.model/Regular.omodel/model.json"), doc);
    put(&at.join("target.txt"), "auxiliary");
    symlink(at.join("target.txt"), at.join("Items/com.example.models.model/Link.omodel/payload.txt")).unwrap();
    put(&at.join("Items/com.example.models.model/Regular.omodel/payload.txt"), "auxiliary");
    s.library_rescan().unwrap();
    let items = s.asset_items("com.example.models.model", 0).unwrap().items;
    let hash = |name: &str| items.iter().find(|i| i.path.contains(name)).map(|i| i.hash.clone()).unwrap_or_default();
    assert!(!hash("Link.omodel").is_empty() && hash("Link.omodel") == hash("Regular.omodel"), "a symlink is hashed by its lexical item-folder path: {items:?}");
}
