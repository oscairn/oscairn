// SPDX-License-Identifier: AGPL-3.0-or-later
//! Device profiles (RFC 0024), from hosts/common/Profile.{h,cpp}, where each field is described.
//! A file is refused whole for an unknown field, a wrong type or an impossible value. One rule more than the C++: it is UTF-8.

use oscairn_audio_host::channel_map::AudioConfiguration;
use oscairn_audio_host::json::Value;
use oscairn_audio_host::profile::{self as base, characters, count, fields, flag, names, numbers, present, text, MAX_PROFILE_BYTES};
use oscairn_hardware_timeline::capabilities::{self, Capabilities};
use std::collections::BTreeSet;
use std::io::Read;

#[derive(Clone, Debug)]
pub struct Profile {
    /// What a controller's profile has too, as hosts/audio matches and plays it: id, name, controls and ports.
    pub base: base::Profile,
    pub platform: Platform,
    pub compute: Compute,
    pub audio: Audio,
    pub screens: Vec<Screen>,
    pub midi: Midi,
    pub cv: Cv,
    pub panel: Panel,
    pub keyboard: Keyboard,
    pub input_keys: InputKeys,
    pub hardware: Capabilities,
    pub network: Network,
    pub battery: bool,
    pub on_screen_keyboard: bool,
    pub roland_next_boot: bool,
    pub install: Install,
    pub reliability: String,
    pub apps: Vec<String>,
    pub always_available: Vec<String>,
    pub repositories: Vec<Repository>,
    pub hide_official: bool,
    /// The most files of a package fetched at once, 1 to 4; 0: the engine's own 4 (RFC 0050).
    pub downloads: i32,
    pub estimated: Vec<String>,
}

impl Default for Profile {
    fn default() -> Self {
        Self {
            base: base::Profile::default(),
            platform: Platform::default(),
            compute: Compute::default(),
            audio: Audio::default(),
            screens: Vec::new(),
            midi: Midi::default(),
            cv: Cv::default(),
            panel: Panel::default(),
            keyboard: Keyboard::default(),
            input_keys: InputKeys::default(),
            hardware: Capabilities::default(),
            network: Network::default(),
            battery: false,
            on_screen_keyboard: true,
            roland_next_boot: false,
            install: Install::default(),
            reliability: "desktop".into(),
            apps: Vec::new(),
            always_available: Vec::new(),
            repositories: Vec::new(),
            hide_official: false,
            downloads: 0,
            estimated: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Platform {
    pub os: String,
    pub cpu: String,
    pub runtime: String,
    pub board: String,
}

/// Memory and storage in MiB, times in microseconds, capture in seconds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Compute {
    pub cores: i32,
    pub realtime_cores: i32,
    pub memory: i32,
    pub storage: i32,
    pub os_memory: i32,
    pub performance_memory: i32,
    pub audio_thread_cores: Vec<i32>,
    pub worker_allowance: i32,
    pub worker_spin: i32,
    pub worker_deadline: bool,
    pub deadline_slack: i32,
    pub plugin_hosts: i32,
    pub own_host: Vec<String>,
    /// -1: the profile names none.
    pub capture_seconds: i32,
    pub capture_buffer_max: i32,
    pub available_memory: i32,
    pub workers: String,
    pub worker_extra_block: String,
    pub engine_audio_cores: Vec<i32>,
    pub worker_audio_cores: Vec<i32>,
    pub reserved_app_memory: i32,
    /// Cap on streaming ring buffers per plugin worker (0: uncapped).
    pub max_stream_rings: u32,
}

impl Default for Compute {
    fn default() -> Self {
        Self {
            cores: 0,
            realtime_cores: 0,
            memory: 0,
            storage: 0,
            os_memory: 0,
            performance_memory: 0,
            audio_thread_cores: Vec::new(),
            worker_allowance: 0,
            worker_spin: 0,
            worker_deadline: false,
            deadline_slack: 0,
            plugin_hosts: 0,
            own_host: Vec::new(),
            capture_seconds: -1,
            capture_buffer_max: 0,
            available_memory: 0,
            workers: String::new(),
            worker_extra_block: String::new(),
            engine_audio_cores: Vec::new(),
            worker_audio_cores: Vec::new(),
            reserved_app_memory: 0,
            max_stream_rings: 0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Audio {
    pub inputs: i32,
    pub outputs: i32,
    pub rates: Vec<i32>,
    /// 0: the build's default.
    pub block: i32,
    pub headphones: bool,
    /// The input a computer's USB audio arrives on (#438); empty: none.
    pub usb_input: String,
    /// The output a computer's USB audio input is sent to (#435); empty: none.
    pub usb_output: String,
    pub device: Device,
}

impl Default for Audio {
    fn default() -> Self {
        Self { inputs: 0, outputs: 2, rates: Vec::new(), block: 0, headphones: false, usb_input: String::new(), usb_output: String::new(), device: Device::default() }
    }
}

/// Logical inputs or outputs by name with their device channels: `main` first, then the profile's order.
pub type Channels = Vec<(String, Vec<i32>)>;

/// An empty name: the default device.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Device {
    pub name: String,
    pub channels: i32,
    pub rate: i32,
    pub outputs: Channels,
    pub inputs: Channels,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Screen {
    pub width: i32,
    pub height: i32,
    pub touch: bool,
    pub surface: String,
    pub layout: String,
    /// Millimeters; 0: not known.
    pub diagonal: i32,
    pub theme: String,
    /// "keyboard" or "onScreen".
    pub text_entry: String,
}

impl Screen {
    /// Pixels per millimeter; 0 when its size is not known.
    pub fn density(&self) -> f64 {
        if self.diagonal > 0 {
            f64::from(self.width).hypot(f64::from(self.height)) / f64::from(self.diagonal)
        } else {
            0.0
        }
    }

    /// Pixels per design unit (RFC 0019): a touch target of 44 units is at least 6.5 mm across; never below 1.
    pub fn scale(&self) -> f32 {
        (6.5 * self.density() / 44.0).max(1.0) as f32
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Midi {
    pub din: i32,
    pub usb_device: bool,
    pub usb_host: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Cv {
    pub inputs: i32,
    pub outputs: i32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Panel {
    pub protocol: String,
    pub device: String,
    pub map: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Keyboard {
    pub protocol: String,
    pub device: String,
    pub local_off: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InputKeys {
    pub protocol: String,
    pub name: String,
    pub keys: Vec<(String, i32)>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Network {
    pub ethernet: bool,
    pub wifi: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Install {
    pub method: String,
    pub update: String,
    pub user_data: String,
    pub systems: i32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Repository {
    pub address: String,
    pub key: String,
    pub name: String,
}

const MIB: u64 = 1 << 20;

fn bytes(mib: i32) -> u64 {
    u64::try_from(mib).unwrap_or(0) * MIB
}

fn require(ok: bool, why: &str) -> Result<(), String> {
    if ok {
        Ok(())
    } else {
        Err(format!("profile: {why}"))
    }
}

fn array<'a>(value: &'a Value, most: usize, why: &str) -> Result<&'a [Value], String> {
    value.as_array().filter(|items| items.len() <= most).ok_or_else(|| format!("profile: {why}"))
}

fn one_of(value: &str, allowed: &[&str], why: &str) -> Result<(), String> {
    require(allowed.contains(&value), why)
}

/// A whole number from 0, below `end`.
fn index(value: &Value, end: i32) -> Option<i32> {
    value.as_i64().and_then(|n| i32::try_from(n).ok()).filter(|n| (0..end).contains(n))
}

impl Profile {
    pub fn parse(source: &str) -> Result<Profile, String> {
        let (root, base) = base::parse_header(source)?;
        let controller = base::is_controller(&root);
        let mut p = Profile { base, ..Profile::default() };
        if let Some(v) = present(&root, "platform") {
            fields(v, &["os", "cpu", "runtime", "board"], "platform")?;
            p.platform =
                Platform { os: text(v, "os", true)?, cpu: text(v, "cpu", true)?, runtime: text(v, "runtime", false)?, board: text(v, "board", false)? };
        }
        if let Some(v) = present(&root, "compute") {
            p.compute = compute(v)?;
        }
        if let Some(v) = present(&root, "audio") {
            p.audio = audio(v)?;
        }
        if controller {
            base::parse_controller(&root, &mut p.base)?;
        } else if let Some(v) = present(&root, "controls") {
            for v in array(v, 64, "controls must be a list")? {
                p.base.controls.push(base::parse_control(v)?);
                require(present(v, "midi").is_none(), "only a controller's controls say how they talk MIDI")?;
            }
        }
        if let Some(v) = present(&root, "screens") {
            for v in array(v, 8, "screens must be a list")? {
                p.screens.push(screen(v)?);
            }
        }
        if let Some(v) = present(&root, "midi").filter(|_| !controller) {
            fields(v, &["din", "usbDevice", "usbHost"], "midi")?;
            p.midi = Midi { din: count(v, "din", 64)?, usb_device: flag(v, "usbDevice")?, usb_host: flag(v, "usbHost")? };
        }
        if let Some(v) = present(&root, "cv") {
            fields(v, &["inputs", "outputs"], "cv")?;
            p.cv = Cv { inputs: count(v, "inputs", 256)?, outputs: count(v, "outputs", 256)? };
        }
        if let Some(v) = present(&root, "network") {
            fields(v, &["ethernet", "wifi"], "network")?;
            p.network = Network { ethernet: flag(v, "ethernet")?, wifi: flag(v, "wifi")? };
        }
        if let Some(v) = present(&root, "power") {
            fields(v, &["battery"], "power")?;
            p.battery = flag(v, "battery")?;
        }
        if present(&root, "hardware").is_some() {
            p.hardware = hardware(source)?;
        }
        if let Some(v) = present(&root, "panel") {
            fields(v, &["protocol", "device", "map"], "panel")?;
            p.panel = Panel { protocol: text(v, "protocol", true)?, device: text(v, "device", true)?, map: text(v, "map", true)? };
            require(p.panel.protocol == "roland-i2c-slave", "a panel's protocol is roland-i2c-slave")?;
            require(p.panel.device.starts_with("/dev/"), "a panel's device is in /dev")?;
            require(!p.panel.map.is_empty(), "a panel names its message map")?;
        }
        if let Some(v) = present(&root, "keyboard") {
            fields(v, &["protocol", "device", "localOff"], "keyboard")?;
            p.keyboard = Keyboard { protocol: text(v, "protocol", true)?, device: text(v, "device", true)?, local_off: flag(v, "localOff")? };
            require(p.keyboard.protocol == "roland-bmc-stock", "a keyboard's protocol is roland-bmc-stock")?;
            require(p.keyboard.device.starts_with("/dev/"), "a keyboard's device is in /dev")?;
        }
        if let Some(v) = present(&root, "inputKeys") {
            p.input_keys = input_keys(v)?;
        }
        if controller {
            p.reliability.clear();
        } else {
            p.reliability = text(&root, "reliability", true)?;
            one_of(&p.reliability, &["desktop", "instrument", "pass-through"], "reliability is desktop, instrument or pass-through")?;
        }
        p.apps = names(&root, "apps")?;
        p.on_screen_keyboard = if root.has("onScreenKeyboard") {
            flag(&root, "onScreenKeyboard")?
        } else {
            !p.base.controls.iter().any(|c| c.kind == "keys" && c.role == "notes")
        };
        p.roland_next_boot = flag(&root, "rolandNextBoot")?;
        if let Some(v) = present(&root, "screenKnobs") {
            // Checked here, read by the UI only.
            fields(v, &["count", "edge"], "screenKnobs")?;
            require(count(v, "count", 32)? >= 1, "screenKnobs' count is a whole number from 1 to 32")?;
            if present(v, "edge").is_some() {
                one_of(&text(v, "edge", true)?, &["bottom", "right"], "screenKnobs' edge is bottom or right")?;
            }
        }
        if present(&root, "clock").is_some() {
            // Checked here, read by the UI only.
            one_of(&text(&root, "clock", true)?, &["rtc", "network", "none"], "clock is rtc, network or none")?;
        }
        if let Some(v) = present(&root, "install") {
            p.install = install(v)?;
        }
        if root.has("alwaysAvailable") {
            p.always_available = names(&root, "alwaysAvailable")?;
            if let Some(app) = p.always_available.iter().find(|app| !p.offers(app)) {
                return Err(format!("profile: alwaysAvailable names an app in apps: {app}"));
            }
        } else {
            p.always_available = ["oscairn.performance", "oscairn.library"].into_iter().filter(|app| p.offers(app)).map(String::from).collect();
        }
        if p.memory_classes() {
            // RFC 0024: the OS and the floor must fit its memory (set_up_session adds what the apps' manifests reserve).
            let need = i64::from(p.compute.os_memory) + i64::from(p.compute.performance_memory);
            if need > i64::from(p.compute.memory) {
                return Err(format!("profile: osMemory and performanceMemory ({need} MiB) exceed memory ({} MiB)", p.compute.memory));
            }
        }
        if let Some(v) = present(&root, "repositories") {
            fields(v, &["list", "hideOfficial", "downloads"], "repositories")?;
            p.hide_official = flag(v, "hideOfficial")?;
            p.downloads = count(v, "downloads", 4)?;
            if p.downloads == 0 && present(v, "downloads").is_some() {
                return Err("profile: repositories.downloads is 1 to 4".into());
            }
            if let Some(list) = present(v, "list") {
                for v in array(list, 64, "repositories.list must be a list")? {
                    p.repositories.push(repository(v)?);
                }
            }
        }
        p.estimated = names(&root, "estimated")?;
        for section in &p.estimated {
            if !["platform", "compute", "audio", "controls", "screens", "midi", "cv", "network", "power"].contains(&section.as_str()) {
                return Err(format!("profile: estimated names a section: {section}"));
            }
        }
        Ok(p)
    }

    pub fn offers(&self, app: &str) -> bool {
        self.apps.iter().any(|a| a == app)
    }

    /// The screen the app draws on: the first; a headless profile has none.
    pub fn screen(&self) -> Option<&Screen> {
        self.screens.first()
    }

    /// The engine's share of one audio thread's time (RFC 0025), by reliability level.
    pub fn cpu_budget(&self) -> f64 {
        match self.reliability.as_str() {
            "pass-through" => 0.6,
            "instrument" => 0.75,
            _ => 0.9,
        }
    }

    /// 80% of its memory, in bytes; 0 (not checked) when the profile does not say.
    pub fn memory_budget(&self) -> u64 {
        bytes(self.compute.memory) * 8 / 10
    }

    /// Whether it has RFC 0025's memory classes.
    pub fn memory_classes(&self) -> bool {
        self.compute.os_memory > 0
    }

    /// The memory classes' margin kept free, in bytes: 5%.
    pub fn memory_margin(&self) -> u64 {
        bytes(self.compute.memory) / 20
    }

    /// audio.device as the engine's audio options (RFC 0024); nothing without it.
    pub fn configure_audio(&self, config: &mut AudioConfiguration) -> Result<(), String> {
        let d = &self.audio.device;
        if d.name.is_empty() {
            return Ok(());
        }
        let list = |logical: &Channels| join(logical.iter().flat_map(|(_, channels)| channels));
        let mut set = |name: &str, value: &str| config.set_option(name, value).map_err(|e| e.message().to_string());
        set("--output-device", &d.name)?;
        if !d.outputs.is_empty() {
            set("--audio-outputs", &list(&d.outputs))?;
        }
        if !d.inputs.is_empty() {
            set("--input-device", &d.name)?;
            set("--audio-inputs", &list(&d.inputs))?;
        }
        if d.channels != 0 {
            set("--device-channels", &d.channels.to_string())?;
        }
        if d.rate != 0 {
            set("--sample-rate", &d.rate.to_string())?;
        }
        Ok(())
    }
}

/// Numbers as a list separated by commas.
pub(crate) fn join<'a>(list: impl IntoIterator<Item = &'a i32>) -> String {
    list.into_iter().map(i32::to_string).collect::<Vec<_>>().join(",")
}

fn compute(v: &Value) -> Result<Compute, String> {
    const FIELDS: &[&str] = &[
        "cores",
        "realtimeCores",
        "memory",
        "storage",
        "osMemory",
        "performanceMemory",
        "audioThreadCores",
        "workerAllowance",
        "workerSpin",
        "workerDeadline",
        "deadlineSlack",
        "pluginHosts",
        "ownHost",
        "captureSeconds",
        "captureBufferMax",
        "availableMemory",
        "workers",
        "workerExtraBlock",
        "engineAudioCores",
        "workerAudioCores",
        "reservedAppMemory",
        "maxStreamRings",
    ];
    fields(v, FIELDS, "compute")?;
    let c = Compute {
        cores: count(v, "cores", 1024)?,
        realtime_cores: count(v, "realtimeCores", 1024)?,
        memory: count(v, "memory", 1 << 24)?,
        storage: count(v, "storage", 1 << 30)?,
        os_memory: count(v, "osMemory", 1 << 24)?,
        performance_memory: count(v, "performanceMemory", 1 << 24)?,
        audio_thread_cores: numbers(v, "audioThreadCores", 63)?,
        worker_allowance: count(v, "workerAllowance", 1_000_000)?,
        worker_spin: count(v, "workerSpin", 1_000_000)?,
        worker_deadline: flag(v, "workerDeadline")?,
        deadline_slack: count(v, "deadlineSlack", 1_000_000)?,
        plugin_hosts: count(v, "pluginHosts", 64)?,
        own_host: names(v, "ownHost")?,
        capture_seconds: if v.has("captureSeconds") { count(v, "captureSeconds", 3600)? } else { -1 },
        capture_buffer_max: count(v, "captureBufferMax", 3600)?,
        available_memory: count(v, "availableMemory", 1 << 24)?,
        reserved_app_memory: count(v, "reservedAppMemory", 1 << 24)?,
        workers: text(v, "workers", false)?,
        worker_extra_block: text(v, "workerExtraBlock", false)?,
        engine_audio_cores: numbers(v, "engineAudioCores", 63)?,
        worker_audio_cores: numbers(v, "workerAudioCores", 63)?,
        max_stream_rings: u32::try_from(count(v, "maxStreamRings", 65_536)?).unwrap_or(0),
    };
    one_of(&c.workers, &["", "plugin", "chain", "pool"], "workers is plugin, chain or pool")?;
    let within = |list: &[i32]| list.iter().all(|core| *core < c.cores);
    require(within(&c.engine_audio_cores) && within(&c.worker_audio_cores), "an audio core list names a core past cores")?;
    require(c.memory == 0 || c.available_memory < c.memory, "availableMemory is less than memory")?;
    require(c.realtime_cores <= c.cores, "more realtime cores than cores")?;
    require(within(&c.audio_thread_cores), "audioThreadCores names a core past cores")?;
    require(v.has("osMemory") == v.has("performanceMemory"), "osMemory and performanceMemory come together")?;
    require(c.os_memory != 0 || !v.has("osMemory"), "osMemory is more than 0")?;
    Ok(c)
}

fn audio(v: &Value) -> Result<Audio, String> {
    fields(v, &["inputs", "outputs", "rates", "block", "headphones", "usbInput", "usbOutput", "device"], "audio")?;
    let mut a = Audio {
        inputs: count(v, "inputs", 256)?,
        outputs: count(v, "outputs", 256)?,
        block: count(v, "block", 8192)?,
        headphones: flag(v, "headphones")?,
        usb_input: if v.has("usbInput") { text(v, "usbInput", true)? } else { String::new() },
        usb_output: if v.has("usbOutput") { text(v, "usbOutput", true)? } else { String::new() },
        ..Audio::default()
    };
    require(!a.usb_input.is_empty() || !v.has("usbInput"), "audio.usbInput names its device")?;
    require(!a.usb_output.is_empty() || !v.has("usbOutput"), "audio.usbOutput names its device")?;
    require(a.block == 0 || a.block >= 16, "block is at least 16 frames")?;
    if let Some(rates) = present(v, "rates") {
        for rate in array(rates, usize::MAX, "rates must be a list")? {
            a.rates.push(index(rate, 384_001).filter(|rate| *rate >= 8000).ok_or("profile: rates are sample rates in Hz")?);
        }
    }
    let Some(v) = present(v, "device") else { return Ok(a) };
    fields(v, &["name", "channels", "rate", "outputs", "inputs"], "audio.device")?;
    let d = &mut a.device;
    d.name = text(v, "name", true)?;
    require(!d.name.is_empty(), "audio.device names its device")?;
    d.channels = count(v, "channels", 256)?;
    d.rate = count(v, "rate", 384_000)?;
    require(d.channels > 0 || !v.has("channels"), "audio.device's channels are at least 1")?;
    require(d.rate >= 8000 || !v.has("rate"), "audio.device's rate is a sample rate in Hz")?;
    let end = if d.channels != 0 { d.channels } else { 256 };
    d.outputs = channels(v, "outputs", end)?;
    d.inputs = channels(v, "inputs", end)?;
    Ok(a)
}

fn channels(device: &Value, key: &str, end: i32) -> Result<Channels, String> {
    let Some(v) = present(device, key) else { return Ok(Vec::new()) };
    let mut list = Channels::new();
    let mut used = BTreeSet::new();
    for (name, channels) in v.as_object().ok_or_else(|| format!("profile: audio.device.{key} must be an object"))? {
        let channels = channels.as_array().filter(|c| (1..=256).contains(&c.len()));
        let mut mapped = Vec::new();
        for c in channels.ok_or_else(|| format!("profile: each of audio.device.{key} lists its device channels"))? {
            let c = index(c, end).ok_or("profile: audio.device's channels are numbered from 0, below its channel count")?;
            require(used.insert(c), "audio.device maps a device channel twice")?;
            mapped.push(c);
        }
        list.push((name.clone(), mapped));
    }
    let main = list.iter().position(|(name, channels)| name == "main" && channels.len() == 2);
    let main = main.ok_or_else(|| format!("profile: audio.device.{key} has main, left and right"))?;
    let main = list.remove(main);
    list.insert(0, main);
    Ok(list)
}

fn screen(v: &Value) -> Result<Screen, String> {
    // frameRate, topBar, rotation, subWindows, touchFeedback, reorderControl and gpu are the Rust UI's and the start script's (docs/rust-ui.md).
    fields(v, &["width", "height", "touch", "diagonal", "surface", "layout", "theme", "textEntry", "frameRate", "topBar", "rotation", "subWindows", "touchFeedback", "reorderControl", "gpu"], "a screen")?;
    flag(v, "gpu")?;
    let s = Screen {
        width: count(v, "width", 16384)?,
        height: count(v, "height", 16384)?,
        touch: flag(v, "touch")?,
        surface: text(v, "surface", true)?,
        layout: text(v, "layout", true)?,
        diagonal: count(v, "diagonal", 10000)?,
        theme: text(v, "theme", false)?,
        text_entry: if v.has("textEntry") { text(v, "textEntry", true)? } else { "keyboard".into() },
    };
    one_of(&s.text_entry, &["keyboard", "onScreen"], "a screen's textEntry is keyboard or onScreen")?;
    if v.has("subWindows") {
        one_of(&text(v, "subWindows", true)?, &["small", "medium", "large"], "a screen's subWindows is small, medium or large")?;
    }
    if v.has("touchFeedback") {
        one_of(&text(v, "touchFeedback", true)?, &["overlay", "tint", "none"], "a screen's touchFeedback is overlay, tint or none")?;
    }
    if v.has("reorderControl") {
        one_of(&text(v, "reorderControl", true)?, &["drag", "arrows", "both"], "a screen's reorderControl is drag, arrows or both")?;
    }
    require(s.theme.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-'), "a screen's theme is a theme's ID")?;
    require(s.width > 0 && s.height > 0, "a screen has a size")?;
    one_of(&s.surface, &["desktop", "panel"], "surface is desktop or panel")?;
    Ok(s)
}

/// RFC 0004: its accelerators and device clocks, read by the core's parser. Written out again first, as the C++ does: of a
/// repeated name this reader takes the last and the core's the first.
fn hardware(source: &str) -> Result<Capabilities, String> {
    let root = crate::json::parse(source.as_bytes()).map_err(|_| "profile: not valid JSON")?;
    let mut one = b"{\"hardware\":".to_vec();
    crate::json::write(root.get("hardware"), &mut one);
    one.push(b'}');
    capabilities::from_profile_bytes(&one).map_err(|e| format!("profile: {e}"))
}

fn input_keys(v: &Value) -> Result<InputKeys, String> {
    fields(v, &["protocol", "name", "keys"], "inputKeys")?;
    let mut k = InputKeys { protocol: text(v, "protocol", true)?, name: text(v, "name", true)?, keys: Vec::new() };
    require(k.protocol == "linux-input", "inputKeys' protocol is linux-input")?;
    require(!k.name.is_empty(), "inputKeys names its input device")?;
    let mut codes = BTreeSet::new();
    for (function, code) in v.get("keys").and_then(Value::as_object).ok_or("profile: inputKeys' keys must be an object")? {
        let code = index(code, 768).filter(|_| !function.contains(['=', ',']));
        let code = code.ok_or("profile: an input key is a function and its code, 0 to 767")?;
        require(codes.insert(code), "two input keys share a code")?;
        k.keys.push((function.clone(), code));
    }
    require((1..=64).contains(&k.keys.len()), "inputKeys has 1 to 64 keys")?;
    Ok(k)
}

fn install(v: &Value) -> Result<Install, String> {
    fields(v, &["method", "update", "systems", "userData"], "install")?;
    let i =
        Install { method: text(v, "method", true)?, update: text(v, "update", true)?, user_data: text(v, "userData", true)?, systems: count(v, "systems", 2)? };
    one_of(&i.method, &["desktop", "app-and-boot-hook", "image"], "install.method is desktop, app-and-boot-hook or image")?;
    one_of(&i.update, &["none", "bundle-swap", "ab"], "install.update is none, bundle-swap or ab")?;
    one_of(&i.user_data, &["with-system", "separate"], "install.userData is with-system or separate")?;
    require(i.systems >= 1, "install.systems is 1 or 2")?;
    require(i.update != "ab" || i.systems == 2, "install.update ab needs room for two systems (install.systems 2)")?;
    Ok(i)
}

fn repository(v: &Value) -> Result<Repository, String> {
    fields(v, &["address", "key", "name"], "a repository")?;
    let address = v
        .get("address")
        .and_then(Value::as_str)
        .filter(|a| a.starts_with("https://") && (9..=4096).contains(&characters(a)) && !a.contains(['\0', ' ', '\t', '\r', '\n']));
    let r = Repository {
        address: address.ok_or("profile: a repository's address is https://")?.to_string(),
        key: text(v, "key", true)?,
        name: text(v, "name", true)?,
    };
    require(r.key.len() == 64 && r.key.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f')), "a repository's key is its root key, 64 lowercase hex digits")?;
    require(!r.name.is_empty(), "a repository needs a name")?;
    Ok(r)
}

/// A built-in profile of either kind by id, or a profile file by path; "desktop" is the computer's.
pub fn read_profile(name_or_file: &str) -> Result<Profile, String> {
    if name_or_file == "desktop" {
        return Ok(crate::desktop_profile::desktop_profile());
    }
    if let Some((_, json)) = base::BUILT_INS.iter().find(|(id, _)| *id == name_or_file) {
        return Profile::parse(json);
    }
    // is_file first: opening a pipe would wait for its writer.
    let missing = || format!("profile: no profile named {name_or_file} and no such file");
    if !std::path::Path::new(name_or_file).is_file() {
        return Err(missing());
    }
    let mut source = Vec::new();
    let file = std::fs::File::open(name_or_file).map_err(|_| missing())?;
    file.take(MAX_PROFILE_BYTES as u64 + 1).read_to_end(&mut source).map_err(|e| format!("profile: {name_or_file}: {e}"))?;
    require(source.len() <= MAX_PROFILE_BYTES, "larger than 64 KiB")?;
    Profile::parse(std::str::from_utf8(&source).map_err(|_| "profile: not valid JSON")?)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The clock field (RFC 0030). No built-in profile has it yet.
    #[test]
    fn a_profiles_clock_is_one_the_shell_knows() {
        let with = |clock: &str| {
            let text = include_str!("../../profiles/fantom-07.json").replacen('{', &format!("{{\"clock\": {clock},"), 1);
            Profile::parse(&text).map(|_| ())
        };
        for known in ["\"rtc\"", "\"network\"", "\"none\""] {
            assert_eq!(with(known), Ok(()));
        }
        for bad in ["\"sun\"", "\"\"", "1", "{}"] {
            assert!(with(bad).is_err_and(|e| e.contains("clock")), "{bad}");
        }
    }
}
