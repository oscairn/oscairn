#![cfg(unix)]

use oscairn_control::session::Session;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

static NEXT: AtomicU64 = AtomicU64::new(0);
static CANDIDATE_ENV: Mutex<()> = Mutex::new(());

struct TestDir(PathBuf);
impl TestDir {
    fn new() -> Result<Self, String> {
        let path = std::env::temp_dir().join(format!("oscairn-candidate-test-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        std::fs::create_dir_all(&path).map_err(|e| e.to_string())?;
        Ok(TestDir(path))
    }
}
impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Restore(Option<std::ffi::OsString>);
impl Drop for Restore {
    fn drop(&mut self) {
        match &self.0 {
            Some(value) => std::env::set_var("OSCAIRN_DATA_HOME", value),
            None => std::env::remove_var("OSCAIRN_DATA_HOME"),
        }
    }
}

fn load_with_stored_candidate(dangling: bool) -> Result<(String, u64), String> {
    use std::os::unix::fs::symlink;

    let _guard = CANDIDATE_ENV.lock().unwrap_or_else(|e| e.into_inner());
    let folder = TestDir::new()?;
    let _restore = Restore(std::env::var_os("OSCAIRN_DATA_HOME"));
    let data = folder.0.join("data");
    std::env::set_var("OSCAIRN_DATA_HOME", &data);
    let root = folder.0.join("performance");
    let mut session = Session::new(48000.0, 256)?;
    // Start with the real serialized Performance, then add the node whose candidate is missing.
    session.save_performance(&root.to_string_lossy())?;
    let saved = std::fs::read_to_string(root.join("performance.json")).map_err(|e| e.to_string())?;
    let (id, version) = ("org.oscairn.missing", "1");
    let hint = folder.0.join("saved-missing.clap");
    let node = format!(
        r#"{{"key":"node-1","name":"missing","plugin":{{"format":"clap","id":"{id}","version":"{version}","pathHint":"{}"}},"engine":"node-1","inputs":[],"outputs":[],"noteInputs":0,"noteOutputs":0,"assets":[],"enabled":true,"sound":null}}"#,
        hint.to_string_lossy()
    );
    let document = saved.replace(r#""nodes":[]"#, &format!("\"nodes\":[{node}]"));
    assert_ne!(document, saved, "the saved document has its nodes section");
    std::fs::create_dir_all(root.join("nodes/node-1")).map_err(|e| e.to_string())?;
    std::fs::write(root.join("performance.json"), document).map_err(|e| e.to_string())?;
    std::fs::write(root.join("nodes/node-1/snapshot"), "parameters 1\n").map_err(|e| e.to_string())?;
    let store = data
        .join("Plugins")
        .join("clap")
        .join(oscairn_package::rules::plugin_folder_name(id, version))
        .join(oscairn_package::rules::platform());
    std::fs::create_dir_all(&store).map_err(|e| e.to_string())?;
    let candidate = store.join("candidate.clap");
    if dangling {
        symlink(folder.0.join("absent"), &candidate).map_err(|e| e.to_string())?;
    } else {
        std::fs::write(&candidate, b"not a plugin").map_err(|e| e.to_string())?;
    }
    session.load_performance(&root.to_string_lossy(), true)?;
    let reason = session.graph().nodes().next().ok_or("no node")?.1.host.failure().to_owned();
    let loaded = session.engine_timing(false).open.loaded;
    Ok((reason, loaded))
}

#[test]
fn missing_candidate_is_not_loaded() -> Result<(), String> {
    let (reason, loaded) = load_with_stored_candidate(true)?;
    assert!(reason.contains("not installed"), "{reason}");
    assert_eq!(loaded, 0);
    Ok(())
}

#[test]
fn failed_candidate_counts_as_loaded() -> Result<(), String> {
    let (reason, loaded) = load_with_stored_candidate(false)?;
    assert_eq!(loaded, 1, "{reason}");
    Ok(())
}
