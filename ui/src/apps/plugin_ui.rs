// SPDX-License-Identifier: AGPL-3.0-or-later
//! A plugin's own UI on a device (RFC 0048 step 7, "How a plugin's UI runs on a device"): its UI module, a program in the
//! plugin's package, run for one plugin node as a restricted app (RFC 0022) by the apps' host (`host.rs`), which supervises
//! it as it does apps: crash, hang (unanswered pings), memory over its declared budget and too many processes stop it, and
//! the shell's generated editor, under it, is what shows. It is started again when next asked, at most 3 times a minute.
//!
//! What differs from an app: its connection is bound to its node by the engine (`apps.connect`'s `node`), so it reaches
//! that plugin's parameters and UI channels only (docs/control-protocol.md); it has no data folder (all state is the
//! plugin's); on Linux nothing on the filesystem is writable to it but shared memory (`sandbox`, Landlock), and it runs at
//! a lower priority with at most half a core (`host.rs`'s cgroup). Its surface is a Wayland client's like an app's: the
//! device's compositor (ui/compositor) shows it below the top bar, which stays the shell's, and Cancel or Super always
//! comes back to the shell.

use super::{inside, Manifest};
use std::path::Path;

/// The most memory a UI module may declare (core/package/rust/src/ui.rs's MAX_MODULE_MEMORY).
const MAX_MEMORY: u64 = 4 << 30;

/// The app ID a plugin UI runs as: its log, its cgroup and its crashes are counted by it.
pub fn id(node: u32) -> String {
    format!("plugin-ui.{node}")
}

/// Whether `app` is a plugin UI's report (host.rs's `Report::app`).
#[cfg(test)] // the host tests tell its reports apart
pub fn is(app: &str) -> bool {
    app.strip_prefix("plugin-ui.").is_some_and(|n| n.parse::<u32>().is_ok())
}

/// The UI module of the plugin `name` (node `node`), installed in `package`: `module` is its manifest's path for this
/// platform (`{platform}` standing for it), `memory` its declared memory in bytes (0: none), `inputs` the performance
/// inputs declared in `ui.inputs` (RFC 0048 step 7a). Nothing is trusted: the path stays within the package, through no
/// link, to a file; the name is one short line; unknown or duplicate inputs are ignored.
pub fn manifest(node: u32, name: &str, package: &Path, module: &str, memory: u64, inputs: &[String]) -> Result<Manifest, String> {
    let name: String = name.chars().filter(|c| !c.is_control()).take(64).collect();
    let name = if name.trim().is_empty() { "plugin".to_string() } else { name.trim().to_string() };
    if memory > MAX_MEMORY {
        return Err(format!("the {name} screen declares more than {} GB of memory", MAX_MEMORY >> 30));
    }
    let path = module.replace("{platform}", &super::platform());
    let executable = inside(package, &path).filter(|e| e.is_file()).ok_or_else(|| format!("the {name} screen's program is not a file within its package"))?;
    let mib = memory.div_ceil(1 << 20);
    let mut allowed = Vec::new();
    for input in inputs {
        if oscairn_package::ui::INPUTS.contains(&input.as_str()) && !allowed.iter().any(|x| x == input) {
            allowed.push(input.clone());
        }
    }
    Ok(Manifest {
        id: id(node),
        name: format!("The {name} screen"),
        folder: package.into(),
        executable: Some(executable),
        permissions: vec!["play".into(), "edit".into()],
        reserve: mib,
        maximum: mib,
        node: Some(node),
        inputs: allowed,
        ..Manifest::default()
    })
}

/// Linux's Landlock (5.13 and later): a ruleset made in the shell that leaves every file readable and only shared memory
/// (`/dev/shm`) and `/dev/null` writable, entered by the module's process before it runs (`enter`). None where the kernel
/// has no Landlock: the module then runs held as apps are (shortcut: no file sandbox on an older kernel; a mount namespace
/// would need privilege the shell does not have).
#[cfg(target_os = "linux")]
pub mod sandbox {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

    const WRITE_FILE: u64 = 1 << 1;
    const REMOVE_FILE: u64 = 1 << 5;
    const MAKE_REG: u64 = 1 << 8;
    /// Every right that changes the filesystem, of Landlock's first version.
    const CHANGES: u64 = WRITE_FILE | 1 << 4 | REMOVE_FILE | 1 << 6 | 1 << 7 | MAKE_REG | 1 << 9 | 1 << 10 | 1 << 11 | 1 << 12;
    const REFER: u64 = 1 << 13; // version 2
    const TRUNCATE: u64 = 1 << 14; // version 3

    #[repr(C)]
    struct Ruleset {
        handled_access_fs: u64,
    }
    #[repr(C, packed)]
    struct PathBeneath {
        allowed_access: u64,
        parent_fd: i32,
    }

    /// The ruleset, made where nothing may yet be denied.
    pub fn ruleset() -> Option<OwnedFd> {
        // SAFETY: the version query takes no attribute.
        let version = unsafe { libc::syscall(libc::SYS_landlock_create_ruleset, std::ptr::null::<Ruleset>(), 0usize, 1u32) };
        if version < 1 {
            return None;
        }
        let truncate = if version >= 3 { TRUNCATE } else { 0 };
        let handled = Ruleset { handled_access_fs: CHANGES | if version >= 2 { REFER } else { 0 } | truncate };
        // SAFETY: a valid attribute of its own size; the result is a new descriptor (close-on-exec) or -1.
        let fd = unsafe { libc::syscall(libc::SYS_landlock_create_ruleset, &handled, std::mem::size_of::<Ruleset>(), 0u32) };
        let fd = i32::try_from(fd).ok().filter(|&fd| fd >= 0)?;
        // SAFETY: just made, ours alone.
        let ruleset = unsafe { OwnedFd::from_raw_fd(fd) };
        for (path, allowed) in [(c"/dev/shm", WRITE_FILE | REMOVE_FILE | MAKE_REG | truncate), (c"/dev/null", WRITE_FILE | truncate)] {
            // SAFETY: a constant path; the descriptor is closed below.
            let at = unsafe { libc::open(path.as_ptr(), libc::O_PATH | libc::O_CLOEXEC) };
            if at < 0 {
                continue; // a system without it: not writable either
            }
            // SAFETY: just opened, ours alone.
            let at = unsafe { OwnedFd::from_raw_fd(at) };
            let rule = PathBeneath { allowed_access: allowed, parent_fd: at.as_raw_fd() };
            // SAFETY: rule type 1 (path beneath) with its attribute; both descriptors open.
            if unsafe { libc::syscall(libc::SYS_landlock_add_rule, ruleset.as_raw_fd(), 1u32, &rule, 0u32) } != 0 {
                return None;
            }
        }
        Some(ruleset)
    }

    /// Enters `ruleset`: between fork and exec, so only async-signal-safe calls (prctl and the syscall).
    pub fn enter(ruleset: i32) -> std::io::Result<()> {
        // SAFETY: plain calls on this process; no memory is touched.
        unsafe {
            if libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0 || libc::syscall(libc::SYS_landlock_restrict_self, ruleset, 0u32) != 0 {
                return Err(std::io::Error::last_os_error());
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn package(name: &str) -> std::path::PathBuf {
        let root = std::env::temp_dir().join(format!("oscairn-plugin-ui-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("ui").join(super::super::platform())).unwrap();
        std::fs::write(root.join("ui").join(super::super::platform()).join("screen"), "#!/bin/sh\n").unwrap();
        root
    }

    #[test]
    fn a_ui_module_is_a_restricted_app_bound_to_its_node() {
        let root = package("bound");
        let inputs = vec!["notes".into(), "wheels".into(), "bogus".into(), "notes".into()];
        let m = manifest(7, "Juno", &root, "ui/{platform}/screen", 40 << 20, &inputs).unwrap();
        assert_eq!((m.id.as_str(), m.name.as_str(), m.node, m.reserve, m.maximum), ("plugin-ui.7", "The Juno screen", Some(7), 40, 40));
        assert_eq!(m.permissions, ["play", "edit"]);
        assert_eq!(m.inputs, ["notes", "wheels"]);
        assert_eq!(m.executable, Some(root.join("ui").join(super::super::platform()).join("screen")));
        assert!(is(&m.id) && !is("plugin-ui.x") && !is("com.example.gig"));
        // A declared size in bytes is counted in whole MiB, never less.
        assert_eq!(manifest(7, "Juno", &root, "ui/{platform}/screen", 1, &[]).unwrap().maximum, 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_hostile_module_path_name_or_size_is_refused() {
        let root = package("hostile");
        std::fs::write(root.join("outside"), "").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(root.join("ui"), root.join("linked")).unwrap();
        for path in ["/bin/sh", "../outside", "ui/../../outside", "~/screen", "ui", "ui/{platform}/missing", "", "linked/{platform}/screen"] {
            assert!(manifest(1, "Juno", &root, path, 0, &[]).is_err(), "{path}");
        }
        assert!(manifest(1, "Juno", &root, "ui/{platform}/screen", (4 << 30) + 1, &[]).is_err());
        let named = manifest(1, "\u{1b}[2J\n", &root, "ui/{platform}/screen", 0, &[]).unwrap();
        assert_eq!(named.name, "The [2J screen");
        assert_eq!(manifest(1, &"x".repeat(500), &root, "ui/{platform}/screen", 0, &[]).unwrap().name.chars().count(), 64 + "The  screen".len());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The sandbox: a process in it reads but writes nowhere, but shared memory.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_sandboxed_module_writes_nothing_on_disk() {
        use std::os::fd::AsRawFd;
        use std::os::unix::process::CommandExt;
        let Some(ruleset) = sandbox::ruleset() else { return eprintln!("this kernel has no Landlock: nothing to test") };
        let root = package("sandbox");
        let raw = ruleset.as_raw_fd();
        let script = format!("cat {0}/ui/*/screen >/dev/null && echo ok >/dev/null && echo x >/dev/shm/oscairn-ui-test-$$ && rm /dev/shm/oscairn-ui-test-$$ && ! echo x > {0}/written 2>/dev/null && ! mkdir {0}/made 2>/dev/null", root.display());
        let mut command = std::process::Command::new("/bin/sh");
        command.arg("-c").arg(&script);
        // SAFETY: only the async-signal-safe calls of `enter`.
        unsafe { command.pre_exec(move || sandbox::enter(raw)) };
        let status = crate::apps::spawn(&mut command).unwrap().wait().unwrap();
        assert!(status.success(), "the sandboxed shell read, wrote shared memory and was refused the package");
        assert!(!root.join("written").exists() && !root.join("made").exists());
        let _ = std::fs::remove_dir_all(&root);
    }
}
