// SPDX-License-Identifier: AGPL-3.0-or-later
//! hosts/common/SessionSetup.cpp: what a device profile and the user's settings say, applied to the Session, the audio
//! options and the compute environment, whichever UI runs.

use crate::app_manifest::{apps_folder, find_apps};
use crate::profile::{join, Profile};
use oscairn_audio_host::channel_map::AudioConfiguration;
use oscairn_control::files::packages::Repository;
use oscairn_control::session::{AppMemory, Budget, Session};
use std::io::Read;
use std::path::Path;

pub use oscairn_audio_host::controller_ports::configuration_folder;

const MIB: u64 = 1 << 20;

fn bytes(mib: i32) -> u64 {
    u64::try_from(mib).unwrap_or(0) * MIB
}

/// The capture buffer's choice (issue #19) at or below `seconds` and the device's maximum (0: 120); 0 is Off.
fn discrete_capture_seconds(seconds: f64, max: i32) -> f64 {
    let cap = seconds.min(f64::from(if max > 0 { max } else { 120 }));
    [120.0, 60.0, 30.0, 15.0, 10.0].into_iter().find(|choice| *choice <= cap).unwrap_or(0.0)
}

/// The Session's budget and memory classes (RFC 0025), always-available apps, shipped repositories (RFC 0031) and capture
/// buffer bounds. `shell`: the applying UI's own resident memory in bytes; 0 for the engine, which has none.
pub fn set_up_session(session: &mut Session, profile: &Profile, shell: u64) -> Result<(), String> {
    let c = &profile.compute;
    let mut budget = Budget { cpu: profile.cpu_budget(), memory: profile.memory_budget(), available: bytes(c.available_memory), ..Budget::default() };
    let mut always = Vec::new();
    if profile.memory_classes() {
        let classes = Budget {
            device: bytes(c.memory),
            system: bytes(c.os_memory),
            floor: bytes(c.performance_memory),
            margin: profile.memory_margin(),
            app_cap: bytes(c.reserved_app_memory),
            ..budget
        };
        if shell.saturating_add(classes.system + classes.floor + classes.margin) > classes.device {
            eprintln!("oscairn: memory classes off: the OS, the UI, the floor and the margin exceed the device's memory");
        } else {
            budget = classes;
            // An app that is a process, at its manifest's reservation; the UI's own apps run inside it, in the memory it says
            // itself (memory.shell).
            let manifests = find_apps(&apps_folder());
            for app in &profile.always_available {
                let manifest = manifests.iter().find(|m| m.id == app.as_bytes());
                let reserve = manifest.map_or(0, |m| m.reserve.saturating_mul(MIB));
                always.push(AppMemory { app: app.clone(), reserve, ..AppMemory::default() });
            }
        }
    }
    session.set_budget(budget)?;
    if shell != 0 {
        session.set_shell_memory(shell)?;
    }
    let shipped: Vec<_> = profile
        .repositories
        .iter()
        .map(|r| Repository { address: r.address.clone(), name: r.name.clone(), key: r.key.clone(), origin: "device".into(), enabled: true })
        .collect();
    session.set_device_repositories(&shipped, profile.hide_official).map_err(|e| e.to_string())?;
    session.set_downloads_at_once(usize::try_from(profile.downloads).unwrap_or(0));
    if !always.is_empty() {
        session.set_always_available(always)?; // after the budget they must fit
    }
    let (default, max) = (if c.capture_seconds >= 0 { c.capture_seconds } else { 30 }, c.capture_buffer_max);
    session.set_capture_buffer_policy(discrete_capture_seconds(f64::from(default), max), f64::from(if max > 0 { max } else { 120 }));
    Ok(())
}

/// What the engine takes from a profile that is not a device image's (an image passes all of this itself,
/// os/scripts/engine-args.py): the block, a computer's USB audio, the audio device, the panel and keys, each unless `audio` has its own, and the
/// compute environment (OSCAIRN_*, one already set wins). `program`: the engine's own file, whose panel maps are in
/// share/oscairn/panels beside its folder. It sets environment variables: call it before other threads start.
pub fn apply_device_profile(audio: &mut AudioConfiguration, profile: &Profile, program: &Path) -> Result<(), String> {
    if !profile.platform.runtime.is_empty() {
        return Ok(());
    }
    if audio.buffer_frames == 0 {
        audio.buffer_frames = u32::try_from(profile.audio.block).unwrap_or(0);
    }
    if audio.usb_audio.is_empty() {
        audio.usb_audio.clone_from(&profile.audio.usb_input);
    }
    if audio.usb_audio_out.is_empty() {
        audio.usb_audio_out.clone_from(&profile.audio.usb_output);
    }
    if audio.input_device.is_empty()
        && audio.output_device.is_empty()
        && !audio.explicit_outputs
        && audio.inputs.is_empty()
        && audio.device_channels == 0
        && audio.sample_rate == 0
    {
        profile.configure_audio(audio)?;
    }
    read_devices(audio, profile, program);

    let c = &profile.compute;
    let number = |n: i32| if n != 0 { n.to_string() } else { String::new() };
    for (name, value) in [
        ("OSCAIRN_RELIABILITY", profile.reliability.clone()),
        ("OSCAIRN_AUDIO_THREAD_CORES", join(&c.audio_thread_cores)),
        ("OSCAIRN_WORKER_BUDGET_US", number(c.worker_allowance)),
        ("OSCAIRN_WORKER_SPIN_US", number(c.worker_spin)),
        ("OSCAIRN_WORKER_DEADLINE", number(c.worker_deadline.into())),
        ("OSCAIRN_DEADLINE_SLACK_US", number(c.deadline_slack)),
        ("OSCAIRN_PLUGIN_HOSTS", number(c.plugin_hosts)),
        ("OSCAIRN_OWN_HOST", c.own_host.join(",")),
        ("OSCAIRN_WORKERS", c.workers.clone()),
        ("OSCAIRN_WORKER_EXTRA_BLOCK", c.worker_extra_block.clone()),
        ("OSCAIRN_ENGINE_AUDIO_CORES", join(&c.engine_audio_cores)),
        ("OSCAIRN_WORKER_AUDIO_CORES", join(&c.worker_audio_cores)),
        ("OSCAIRN_MAX_STREAM_RINGS", if c.max_stream_rings != 0 { c.max_stream_rings.to_string() } else { String::new() }),
    ] {
        if !value.is_empty() && std::env::var_os(name).is_none() {
            // set_var panics on a NUL, which a name in ownHost may hold: cut there, as C's setenv does.
            std::env::set_var(name, value.split('\0').next().unwrap_or_default());
        }
    }
    Ok(())
}

/// The profile's panel, keyboard and input keys that are not MIDI, for the readers this build has.
#[cfg(feature = "roland-fantom0")]
fn read_devices(audio: &mut AudioConfiguration, profile: &Profile, program: &Path) {
    let panel = &profile.panel;
    if !panel.device.is_empty() {
        if audio.panel_device.is_empty() {
            audio.panel_device = panel.device.clone();
        }
        if audio.panel_map.is_empty() {
            audio.panel_map = if Path::new(&panel.map).is_absolute() {
                panel.map.clone()
            } else {
                let parent = |p: &Path| p.parent().unwrap_or(p).to_path_buf();
                lexically_normal(&parent(&parent(program)).join("share/oscairn/panels").join(&panel.map)).to_string_lossy().into_owned()
            };
        }
    }
    if !profile.keyboard.device.is_empty() && audio.keyboard_device.is_empty() {
        audio.keyboard_device = profile.keyboard.device.clone();
        audio.keyboard_local_off = profile.keyboard.local_off;
    }
    if !profile.input_keys.name.is_empty() {
        if !cfg!(target_os = "linux") {
            no_reader(profile, "input keys are", "them");
        } else if audio.input_keys.is_empty() {
            audio.input_keys = profile.input_keys.name.clone();
            for (function, code) in &profile.input_keys.keys {
                audio.input_key_map.insert(u16::try_from(*code).unwrap_or(0), function.clone());
            }
        }
    }
}

#[cfg(not(feature = "roland-fantom0"))]
fn read_devices(_: &mut AudioConfiguration, profile: &Profile, _: &Path) {
    if !profile.panel.device.is_empty() {
        no_reader(profile, "panel is", "it");
    }
    if !profile.keyboard.device.is_empty() {
        no_reader(profile, "keys are", "them");
    }
    if !profile.input_keys.name.is_empty() {
        no_reader(profile, "input keys are", "them");
    }
}

fn no_reader(profile: &Profile, what: &str, it: &str) {
    eprintln!("oscairn: {}'s {what} not read: this build has no reader for {it} (OSCAIRN_ROLAND_FANTOM0, Linux)", profile.base.name);
}

/// A path without its `.` and `..`, by its text alone (std::filesystem's `lexically_normal`).
#[cfg(feature = "roland-fantom0")]
fn lexically_normal(path: &Path) -> std::path::PathBuf {
    use std::path::Component::{CurDir, Normal, ParentDir, Prefix, RootDir};
    let mut out = std::path::PathBuf::new();
    for part in path.components() {
        match (part, out.components().next_back()) {
            (CurDir, _) | (ParentDir, Some(RootDir | Prefix(_))) => {}
            (ParentDir, Some(Normal(_))) => {
                out.pop();
            }
            _ => out.push(part),
        }
    }
    out
}

/// A kept length longer than this is not one.
const MAX_CAPTURE_BYTES: u64 = 4096;

/// The capture buffer's length in seconds (RFC 0020): the one kept in the configuration folder, else the device's own, else
/// 30, at a choice the device allows. 0 is Off.
pub fn read_capture_seconds(configuration: &Path, profile: &Profile) -> f64 {
    let (default, max) = (profile.compute.capture_seconds, profile.compute.capture_buffer_max);
    let seconds = kept_capture_seconds(&configuration.join("capture")).unwrap_or(if default >= 0 { f64::from(default) } else { 30.0 });
    discrete_capture_seconds(seconds, max)
}

fn kept_capture_seconds(file: &Path) -> Option<f64> {
    if !file.is_file() {
        return None;
    }
    let mut kept = String::new();
    std::fs::File::open(file).ok()?.take(MAX_CAPTURE_BYTES + 1).read_to_string(&mut kept).ok()?;
    let kept = kept.trim_matches([' ', '\t', '\r', '\n']);
    if kept.is_empty() || kept.len() as u64 > MAX_CAPTURE_BYTES || !kept.bytes().all(|c| c.is_ascii_digit() || c == b'.') {
        return None;
    }
    // The number it starts with, as strtod reads it: up to a second point.
    let end = kept.match_indices('.').nth(1).map_or(kept.len(), |(at, _)| at);
    Some(kept.get(..end)?.parse().unwrap_or(0.0))
}

pub fn write_capture_seconds(configuration: &Path, seconds: f64) -> std::io::Result<()> {
    oscairn_control::files::write_atomically(&configuration.join("capture"), &format!("{seconds:.0}\n")).map_err(std::io::Error::other)
}
