// SPDX-License-Identifier: AGPL-3.0-or-later
//! Layout folders per plugin id (#699): a bundle of several plugins gives each its own `Layouts/<id>/`, the plain
//! `Layouts/` is the fallback, and an id that is not a safe path component never names a folder.
#![allow(clippy::unwrap_used)]

use oscairn_layout::{files, folder, folder_name_ok, widget_file};
use std::fs;

#[test]
fn each_plugin_of_a_bundle_reads_its_own_folder_and_the_rest_the_plain_one() {
    let root = std::env::temp_dir().join(format!("oscairn-layout-folders-{}", std::process::id()));
    let build = root.join("effects.clap");
    fs::create_dir_all(build.join("Layouts/org.example.reverb")).unwrap();
    fs::create_dir_all(build.join("Layouts/org.example.delay")).unwrap();
    // A folder a hostile id would reach by `..`: never read.
    fs::create_dir_all(build.join("evil")).unwrap();
    assert_eq!(folder(&build, "org.example.reverb"), build.join("Layouts/org.example.reverb"));
    assert_eq!(folder(&build, "org.example.delay"), build.join("Layouts/org.example.delay"));
    assert_eq!(folder(&build, "org.example.rotary"), build.join("Layouts"), "no folder of its own: the plain one");
    assert_eq!(folder(&build, "../evil"), build.join("Layouts"), "a separator never names a folder");
    // `widgets` is the plain layouts' widget folder, never a plugin's own.
    fs::create_dir_all(build.join("Layouts/widgets")).unwrap();
    assert_eq!(folder(&build, "widgets"), build.join("Layouts"), "a plugin called widgets reads the plain layouts");
    // A build file: the folder beside it.
    fs::write(root.join("single.so"), b"").unwrap();
    assert_eq!(folder(&root.join("single.so"), "org.example.single"), root.join("Layouts"));
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn an_id_names_a_folder_only_as_one_safe_path_component() {
    for good in ["org.oscairn.reverb", "a", "x-y_z.9", &"a".repeat(128)] {
        assert!(folder_name_ok(good), "{good}");
    }
    for bad in ["widgets", "Widgets", "a.", "con", "NUL.json", "com1", "", ".", "..", "...", "a/b", "..\\b", "/abs", "a:b", "a b", "é", "a\0b", &"a".repeat(129)] {
        assert!(!folder_name_ok(bad), "{bad:?}");
    }
}

#[test]
fn a_widget_source_stays_in_its_own_layout_folders_widgets() {
    let own = std::path::Path::new("/b/Layouts/org.example.reverb");
    assert_eq!(widget_file(own, "widgets/vowel.slint"), Some(own.join("widgets/vowel.slint")));
    assert_eq!(widget_file(own, "widgets/images/a.png"), Some(own.join("widgets/images/a.png")));
    for bad in ["vowel.slint", "widgets", "widgets/.. ", "widgets/...", "widgets/a.", "widgets/con", "widgets/aux.slint", "widgets/", "widgets//a", "widgets/../../org.example.delay/widgets/a.slint", "widgets/./a", "/widgets/a", "../org.example.delay/widgets/a.slint", "org.example.delay/widgets/a.slint", "widgets\\..\\a", "widgets/c:a"] {
        assert_eq!(widget_file(own, bad), None, "{bad:?}");
    }
}

// A folder named in another case than the id is not the id's: compared as listed, as on a case-sensitive device.
#[test]
fn an_id_folder_matches_its_case_exactly() {
    let build = std::env::temp_dir().join(format!("oscairn-layout-case-{}", std::process::id())).join("b.clap");
    fs::create_dir_all(build.join("Layouts/ORG.EXAMPLE.REVERB")).unwrap();
    assert_eq!(folder(&build, "org.example.reverb"), build.join("Layouts"));
    assert_eq!(folder(&build, "ORG.EXAMPLE.REVERB"), build.join("Layouts/ORG.EXAMPLE.REVERB"));
    fs::remove_dir_all(build.parent().unwrap()).unwrap();
}

// A link is never followed: not as a plugin's folder, not as a layout file, not as `Layouts/` itself.
#[cfg(unix)]
#[test]
fn links_are_not_followed() {
    use std::os::unix::fs::symlink;
    let root = std::env::temp_dir().join(format!("oscairn-layout-links-{}", std::process::id()));
    let outside = root.join("outside");
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("other.json"), "{}").unwrap();
    let build = root.join("a.clap");
    fs::create_dir_all(build.join("Layouts")).unwrap();
    symlink(&outside, build.join("Layouts/org.example.a")).unwrap();
    symlink(outside.join("other.json"), build.join("Layouts/linked.json")).unwrap();
    fs::write(build.join("Layouts/own.json"), "{}").unwrap();
    assert_eq!(folder(&build, "org.example.a"), build.join("Layouts"), "a linked folder is not the id's");
    assert_eq!(files(&build, "org.example.a"), [build.join("Layouts/own.json")], "a linked file is left out");
    let linked = root.join("b.clap");
    fs::create_dir_all(&linked).unwrap();
    symlink(&outside, linked.join("Layouts")).unwrap();
    assert!(files(&linked, "org.example.b").is_empty(), "a linked Layouts/ is not read");
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn directory_bundle_falls_back_to_parent_layouts_and_prefers_inside() {
    let root = std::env::temp_dir().join(format!("oscairn-layout-macos-fallback-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let build = root.join("fm.clap");
    fs::create_dir_all(build.join("Contents/MacOS")).unwrap();
    fs::create_dir_all(root.join("Layouts")).unwrap();
    fs::write(root.join("Layouts/fm.json"), "{}").unwrap();

    // Directory bundle without internal Layouts/ falls back to parent/Layouts/.
    assert_eq!(folder(&build, "org.example.fm"), root.join("Layouts"));
    assert_eq!(files(&build, "org.example.fm"), [root.join("Layouts/fm.json")]);

    // When both build/Layouts and parent/Layouts exist, build/Layouts wins.
    fs::create_dir_all(build.join("Layouts")).unwrap();
    fs::write(build.join("Layouts/inside.json"), "{}").unwrap();
    assert_eq!(folder(&build, "org.example.fm"), build.join("Layouts"));
    assert_eq!(files(&build, "org.example.fm"), [build.join("Layouts/inside.json")]);

    fs::remove_dir_all(&root).unwrap();
}
