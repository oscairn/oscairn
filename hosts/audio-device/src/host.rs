// SPDX-License-Identifier: AGPL-3.0-or-later
//! cpal's devices and streams (`list`, `describe`, `open`, `Stream`): names as the engine's earlier JUCE layer listed them (an ALSA device by its description,
//! or its address), a stream per direction opened stopped, errors counted for the engine to read.

use crate::core::{block_frames, input_block, Core, Process, Ring, Sample, Stats, MAX_CHANNELS};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{BufferSize, Device, Error, ErrorKind, InputCallbackInfo, OutputCallbackInfo, SampleFormat, StreamConfig, SupportedBufferSize, SupportedStreamConfigRange};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering::*};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

const RATES: [u32; 11] = [8000, 11025, 16000, 22050, 32000, 44100, 48000, 88200, 96000, 176400, 192000];

pub struct Caps {
    pub max_channels: u32,
    pub default_rate: u32,
    pub rate_count: u32,
    pub rates: [u32; 16],
    pub buffer_min: u32,
    pub buffer_max: u32,
}

/// Called once on each input stream's own thread, at its first block: a capture thread left at normal priority overruns
/// whenever real-time threads hold the cores for its two periods (#937). Made off that thread; it must not allocate.
pub type Join = Arc<dyn Fn() + Send + Sync>;

/// A stream to open: names as listed (or an address; empty: the default); 0 for the device's own rate or frames.
pub struct Request<'a> {
    pub output: &'a str,
    pub input: &'a str,
    pub output_channels: u32,
    pub input_channels: u32,
    pub exact_channels: bool,
    pub rate: u32,
    pub frames: u32,
}

/// What was opened.
pub struct Info {
    pub output: String,
    pub input: String,
    pub output_channels: u32,
    pub input_channels: u32,
    pub rate: u32,
    pub frames: u32,
    pub format: &'static str,
}

pub struct StatsOut {
    pub callbacks: u64,
    /// -1: this host reports none.
    pub xruns: i64,
    pub input_short: u64,
    pub errors: u64,
    pub latency_ns: u64,
    pub lost: i32,
}

/// An open stream. Dropping it waits for the callback to end.
pub struct Stream {
    // Dropped in this order: the output (which reads the ring) first.
    _output: cpal::Stream,
    _input: Option<cpal::Stream>,
    stats: Arc<Stats>,
    error: Arc<Mutex<Option<Error>>>,
}

impl Stream {
    /// Callbacks begin.
    pub fn start(&self) -> Result<(), String> {
        if let Some(input) = &self._input {
            input.play().map_err(|e| e.to_string())?;
        }
        self._output.play().map_err(|e| e.to_string())
    }

    pub fn stats(&self) -> StatsOut {
        let s = &self.stats;
        StatsOut {
            callbacks: s.callbacks.load(Relaxed),
            xruns: if s.reports_xruns.load(Relaxed) != 0 { s.xruns.load(Relaxed) as i64 } else { -1 },
            input_short: s.input_short.load(Relaxed),
            errors: s.errors.load(Relaxed),
            latency_ns: s.latency_ns.load(Relaxed),
            lost: s.lost.load(Relaxed),
        }
    }

    /// The last error the device reported other than an xrun, or "".
    pub fn last_error(&self) -> String {
        self.error.lock().ok().and_then(|e| e.as_ref().map(Error::to_string)).unwrap_or_default()
    }
}

struct Entry {
    /// The name as the hint describes it, which two devices may share.
    raw: String,
    name: String,
    id: String,
    device: Device,
}

/// Every device of a direction, the default first, named as JUCE listed ALSA's: the hint's description lines joined
/// by "; " (a CoreAudio device by its name).
fn raw_entries(input: bool) -> Vec<Entry> {
    let host = cpal::default_host();
    let mut list: Vec<Entry> = Vec::new();
    let named = |d: Device| {
        let desc = d.description().ok()?;
        let lines: Vec<&str> = desc.extended().collect();
        let raw = if lines.len() > 1 { lines.join("; ") } else { desc.name().to_string() };
        let id = d.id().map(|i| i.to_string()).unwrap_or_default();
        Some(Entry { name: raw.clone(), raw, id, device: d })
    };
    if let Some(entry) = (if input { host.default_input_device() } else { host.default_output_device() }).and_then(named) {
        list.push(entry);
    }
    if let Ok(devices) = host.devices() {
        for d in devices {
            if !(if input { d.supports_input() } else { d.supports_output() }) {
                continue;
            }
            if let Some(entry) = named(d) {
                if !list.iter().any(|e| e.id == entry.id) {
                    list.push(entry);
                }
            }
        }
    }
    list
}

/// A card addressed by its number (`hw:CARD=1,DEV=0`), which cpal lists beside the hint that names the same card.
fn numbered(id: &str) -> bool {
    id.split("CARD=").nth(1).and_then(|t| t.split(',').next()).is_some_and(|c| !c.is_empty() && c.bytes().all(|b| b.is_ascii_digit()))
}

/// The devices as listed: a numbered card with a hint of the same description left out, and a name two still share
/// carrying its address too.
fn entries(input: bool) -> Vec<Entry> {
    let all = raw_entries(input);
    let keep: Vec<bool> = all.iter().map(|e| !(numbered(&e.id) && all.iter().any(|o| o.raw == e.raw && !numbered(&o.id)))).collect();
    let mut list: Vec<Entry> = all.into_iter().zip(keep).filter(|(_, k)| *k).map(|(e, _)| e).collect();
    let mut count: HashMap<String, usize> = HashMap::new();
    for e in &list {
        *count.entry(e.raw.clone()).or_default() += 1;
    }
    for e in &mut list {
        if count[&e.raw] > 1 {
            e.name = format!("{} ({})", e.raw, e.id);
        }
    }
    list
}

/// The ALSA/system address a name may carry, in `hw:CARD=n,DEV=m` form (`hw:0` is `CARD=0,DEV=0`).
/// The names a listing gives two shared-description devices carry their addresses; a bare `hw:...` address is one too.
fn address_of(name: &str) -> Option<String> {
    for token in name.split(char::is_whitespace) {
        let token = token.trim_matches(['(', ')', '[', ']']);
        let Some(rest) = token.strip_prefix("hw:") else { continue };
        let Some((card, dev)) = card_dev(rest) else { continue };
        return Some(format!("hw:CARD={card},DEV={dev}"));
    }
    None
}

/// An `hw:` body as card and device: `CARD=n,DEV=m`, or `n,m` (a lone `n` is device 0); None if not one.
fn card_dev(rest: &str) -> Option<(String, String)> {
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let (card, dev) = if let Some(t) = rest.strip_prefix("CARD=") {
        let (card, dev) = t.split_once(",DEV=")?;
        (card.to_string(), dev.to_string())
    } else if digits(rest) || (rest.contains(',') && rest.split(',').all(digits)) {
        let mut parts = rest.split(',');
        let card = parts.next()?.to_string();
        let dev = parts.next().unwrap_or("0").to_string();
        (card, dev)
    } else {
        return None;
    };
    (digits(&card) && digits(&dev)).then_some((card, dev))
}

/// A name folded for comparing: each run of whitespace is one space, and a space before punctuation vanishes
/// (JUCE listed `"nocodec, ; Direct hardware"` where cpal lists `"nocodec,; Direct hardware"`).
fn canon(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut space = false;
    for c in name.chars() {
        if c.is_whitespace() {
            space = true;
        } else if c.is_ascii_punctuation() {
            out.push(c);
            space = false;
        } else {
            if space && !out.ends_with(' ') {
                out.push(' ');
            }
            out.push(c);
            space = false;
        }
    }
    out
}

/// Which listed device a saved name picks: the exact listed name or address first, then by its ALSA/system
/// address when the name carries one, then by its name once whitespace collapses and spaces before punctuation
/// vanish. A genuinely different device matches none.
fn pick(name: &str, listed: &[(&str, &str)]) -> Option<usize> {
    if let Some(at) = listed.iter().position(|(n, id)| *n == name || *id == name) {
        return Some(at);
    }
    if let Some(address) = address_of(name) {
        if let Some(at) = listed.iter().position(|(_, id)| *id == address) {
            return Some(at);
        }
    }
    let want = canon(name);
    listed.iter().position(|(n, _)| canon(n) == want)
}

/// A device by its listed name, its address (`hw:1,0`, `hw:CARD=X,DEV=0`) or cpal's identifier; empty: the default.
/// Found by an address, it is the device as listed.
fn find(name: &str, input: bool) -> Result<Entry, String> {
    let list = entries(input);
    if name.is_empty() {
        return list.into_iter().next().ok_or_else(|| format!("no audio {} device", if input { "input" } else { "output" }));
    }
    let listed: Vec<(&str, &str)> = list.iter().map(|e| (e.name.as_str(), e.id.as_str())).collect();
    if let Some(at) = pick(name, &listed) {
        return Ok(list.into_iter().nth(at).unwrap());
    }
    let host = cpal::default_host();
    let prefix = host.id().to_string();
    let device = format!("{prefix}:{name}").parse().ok().and_then(|id| host.device_by_id(&id)).ok_or_else(|| format!("no audio {} device is named {name}", if input { "input" } else { "output" }))?;
    let id = device.id().map(|i| i.to_string()).unwrap_or_default();
    let raw = raw_entries(input).into_iter().find(|e| e.id == id).map(|e| e.raw);
    // Its twin in the list, the same hardware by another address, or itself.
    if let Some(twin) = raw.as_ref().and_then(|r| list.into_iter().find(|e| &e.raw == r)) {
        return Ok(twin);
    }
    Ok(Entry { raw: raw.unwrap_or_else(|| name.to_string()), name: name.to_string(), id, device })
}

fn rank(f: SampleFormat) -> Option<u8> {
    match f {
        SampleFormat::F32 => Some(0),
        SampleFormat::I32 => Some(1),
        SampleFormat::I16 => Some(2),
        _ => None,
    }
}

fn ranges(device: &Device, input: bool) -> Result<Vec<SupportedStreamConfigRange>, String> {
    let r = if input { device.supported_input_configs().map(|i| i.collect::<Vec<_>>()) } else { device.supported_output_configs().map(|i| i.collect::<Vec<_>>()) };
    r.map(|v| v.into_iter().filter(|c| rank(c.sample_format()).is_some()).collect()).map_err(|e| e.to_string())
}

/// The devices of a direction by name, the default first.
pub fn list(input: bool) -> Vec<String> {
    entries(input).into_iter().map(|e| e.name).collect()
}

/// What a device offers, asked without playing; None if it cannot say (busy, gone).
pub fn describe(name: &str, input: bool) -> Option<Caps> {
    find(name, input).ok().and_then(|e| device_caps(&e.device, input))
}

fn device_caps(device: &Device, input: bool) -> Option<Caps> {
    let ranges = ranges(device, input).ok()?;
    if ranges.is_empty() {
        return None;
    }
    let mut caps = Caps { max_channels: 0, default_rate: 0, rate_count: 0, rates: [0; 16], buffer_min: 0, buffer_max: 0 };
    caps.max_channels = ranges.iter().map(|r| u32::from(r.channels())).max().unwrap_or(0);
    for rate in RATES {
        if ranges.iter().any(|r| r.min_sample_rate() <= rate && rate <= r.max_sample_rate()) {
            caps.rates[caps.rate_count as usize] = rate;
            caps.rate_count += 1;
        }
    }
    caps.default_rate = (if input { device.default_input_config() } else { device.default_output_config() }).map(|c| c.sample_rate()).unwrap_or(caps.rates[0]);
    for r in &ranges {
        if let SupportedBufferSize::Range { min, max } = *r.buffer_size() {
            caps.buffer_min = if caps.buffer_min == 0 { min } else { caps.buffer_min.min(min) };
            caps.buffer_max = caps.buffer_max.max(max);
        }
    }
    Some(caps)
}

/// The channel count to open of those a device offers: exactly `want`, or not exactly: the most it has up to the request (a mono device
/// folds), else the fewest above it (an 8-channel interface plays the request in its first channels and leaves the rest silent, as the
/// engine's channel map does).
pub fn pick_channels(have: &[u32], want: u32, exact: bool) -> Option<u32> {
    if exact {
        return have.iter().copied().find(|&c| c == want);
    }
    have.iter().copied().filter(|&c| c <= want).max().or_else(|| have.iter().copied().filter(|&c| c > want).min())
}

/// The buffers are made for every channel a device opens, so the count it reports is bounded.
fn check_channels(channels: u32, direction: &str) -> Result<(), String> {
    if channels as usize > MAX_CHANNELS {
        return Err(format!("it opens {channels} {direction} channels, more than the {MAX_CHANNELS} this engine takes"));
    }
    Ok(())
}

/// The block asked for, within the device's range (even one reported backward).
pub fn pick_frames(min: u32, max: u32, want: u32) -> u32 {
    want.max(min).min(max)
}

/// The configuration to open `device` in: channels (exactly, or as many as it has up to them), rate and buffer.
fn choose(device: &Device, input: bool, want: u32, exact: bool, rate: u32, frames: u32) -> Result<(StreamConfig, SampleFormat), String> {
    let ranges = ranges(device, input)?;
    let direction = if input { "input" } else { "output" };
    if ranges.is_empty() {
        return Err(format!("it offers no {direction} format this engine plays (f32, 32-bit or 16-bit integers)"));
    }
    let have: Vec<u32> = ranges.iter().map(|r| u32::from(r.channels())).collect();
    let channels = pick_channels(&have, want, exact);
    let Some(channels) = channels else {
        return Err(format!("it has no {want}-channel {direction} (it offers {})", have.iter().map(u32::to_string).collect::<Vec<_>>().join(", ")));
    };
    check_channels(channels, direction)?;
    let rate = if rate > 0 { rate } else { (if input { device.default_input_config() } else { device.default_output_config() }).map(|c| c.sample_rate()).unwrap_or(48000) };
    let best = ranges
        .iter()
        .filter(|r| u32::from(r.channels()) == channels && r.min_sample_rate() <= rate && rate <= r.max_sample_rate())
        .min_by_key(|r| rank(r.sample_format()).unwrap_or(u8::MAX))
        .ok_or_else(|| format!("{rate} Hz is not a sample rate it offers"))?;
    let size = match (*best.buffer_size(), frames) {
        (_, 0) => BufferSize::Default,
        (SupportedBufferSize::Range { min, max }, f) => BufferSize::Fixed(pick_frames(min, max, f)),
        (SupportedBufferSize::Unknown, f) => BufferSize::Fixed(f),
    };
    Ok((StreamConfig { channels: channels as u16, sample_rate: rate, buffer_size: size }, best.sample_format()))
}

/// May run on the audio thread (ALSA's loop reports there): the error is kept as it came, its text made by who reads it, and
/// not kept while one is being read.
fn on_error(stats: &Stats, error: &Mutex<Option<Error>>, e: Error) {
    match e.kind() {
        ErrorKind::Xrun => {
            stats.xruns.fetch_add(1, Relaxed);
        }
        ErrorKind::DeviceChanged | ErrorKind::RealtimeDenied => {}
        kind => {
            if matches!(kind, ErrorKind::DeviceNotAvailable | ErrorKind::StreamInvalidated) {
                stats.lost.store(1, Relaxed);
            }
            stats.errors.fetch_add(1, Relaxed);
            if let Ok(mut last) = error.try_lock() {
                *last = Some(e);
            }
        }
    }
}

fn build_output<T: Sample + cpal::SizedSample>(device: &Device, config: StreamConfig, mut core: Core, stats: Arc<Stats>, error: Arc<Mutex<Option<Error>>>) -> Result<cpal::Stream, Error> {
    let (s, e) = (stats.clone(), error);
    device.build_output_stream::<T, _, _>(
        config,
        move |data: &mut [T], info: &OutputCallbackInfo| {
            let t = info.timestamp();
            stats.latency_ns.store(t.playback.duration_since(t.callback).as_nanos() as u64, Relaxed);
            core.output(data);
        },
        move |err| on_error(&s, &e, err),
        None::<Duration>,
    )
}

fn build_input<T: Sample + cpal::SizedSample>(device: &Device, config: StreamConfig, ring: Arc<Ring>, stats: Arc<Stats>, error: Arc<Mutex<Option<Error>>>, join: Join) -> Result<cpal::Stream, Error> {
    let (s, mut joined) = (stats.clone(), false);
    let block = move |data: &[T], _: &InputCallbackInfo| {
        if !joined {
            joined = true;
            join();
        }
        input_block(&ring, &s, data);
    };
    device.build_input_stream::<T, _, _>(config, block, move |err| on_error(&stats, &error, err), None::<Duration>)
}

fn format_name(f: SampleFormat) -> &'static str {
    match f {
        SampleFormat::F32 => "f32",
        SampleFormat::I32 => "i32",
        _ => "i16",
    }
}

/// Opens a stream, stopped. `process` is called on the device's thread until the stream is dropped, `join` on the input's.
pub fn open(r: &Request, process: Process, join: Join) -> Result<(Stream, Info), String> {
    let out = find(r.output, false)?;
    let (out_config, out_format) = choose(&out.device, false, r.output_channels, r.exact_channels, r.rate, r.frames)?;
    let in_side = if r.input_channels > 0 {
        let input = find(r.input, true)?;
        let (config, format) = choose(&input.device, true, r.input_channels, r.exact_channels, out_config.sample_rate, r.frames)?;
        if config.sample_rate != out_config.sample_rate {
            return Err("the input and output devices do not share a sample rate".into());
        }
        Some((input, config, format))
    } else {
        None
    };
    let frames = match out_config.buffer_size {
        BufferSize::Fixed(f) => f,
        BufferSize::Default => 0,
    };
    let in_channels = in_side.as_ref().map_or(0, |s| usize::from(s.1.channels));
    let stats = Arc::new(Stats::default());
    stats.reports_xruns.store(i64::from(reports_xruns(std::env::consts::OS)), Relaxed);
    let error = Arc::new(Mutex::new(None));
    let max_frames = block_frames(frames);
    let ring = (in_channels > 0).then(|| {
        let ring = Arc::new(Ring::new(in_channels * max_frames * 4));
        // Two blocks of silence ahead, so the output finds the input's blocks whatever their phase.
        let ahead = in_channels * (frames as usize).clamp(128, max_frames) * 2;
        ring.write(std::iter::repeat_n(0.0, ahead));
        ring
    });
    let core = Core::new(usize::from(out_config.channels), in_channels, max_frames, process, ring.clone(), stats.clone());
    let to_error = |e: Error| e.to_string();
    let input_stream = match (&in_side, &ring) {
        (Some((device, config, format)), Some(ring)) => Some(match format {
            SampleFormat::F32 => build_input::<f32>(&device.device, *config, ring.clone(), stats.clone(), error.clone(), join),
            SampleFormat::I32 => build_input::<i32>(&device.device, *config, ring.clone(), stats.clone(), error.clone(), join),
            _ => build_input::<i16>(&device.device, *config, ring.clone(), stats.clone(), error.clone(), join),
        }
        .map_err(to_error)?),
        _ => None,
    };
    let output_stream = match out_format {
        SampleFormat::F32 => build_output::<f32>(&out.device, out_config, core, stats.clone(), error.clone()),
        SampleFormat::I32 => build_output::<i32>(&out.device, out_config, core, stats.clone(), error.clone()),
        _ => build_output::<i16>(&out.device, out_config, core, stats.clone(), error.clone()),
    }
    .map_err(to_error)?;
    let actual = output_stream.buffer_size().unwrap_or(frames);
    let info = Info {
        output: out.name,
        input: in_side.map_or_else(String::new, |(device, ..)| device.name),
        output_channels: u32::from(out_config.channels),
        input_channels: in_channels as u32,
        rate: out_config.sample_rate,
        frames: actual,
        format: format_name(out_format),
    };
    Ok((Stream { _output: output_stream, _input: input_stream, stats, error }, info))
}

/// An open input of its own, with no output beside it and on its own clock. Dropping it waits for its callback to end.
pub struct Input {
    _input: cpal::Stream,
    stats: Arc<Stats>,
    pub rate: u32,
    /// The device's block; 0: it does not say.
    pub frames: u32,
}

impl Input {
    /// The device is gone.
    pub fn lost(&self) -> bool {
        self.stats.lost.load(Relaxed) != 0
    }
}

/// Opens and starts a stereo input by itself: its samples go into `ring`, whose only producer it is. `rate` where the device
/// has it, else the device's own. `join` is called on its thread.
pub fn open_input(name: &str, rate: u32, frames: u32, ring: Arc<Ring>, join: Join) -> Result<Input, String> {
    let device = find(name, true)?.device;
    let (config, format) = choose(&device, true, 2, true, rate, frames).or_else(|_| choose(&device, true, 2, true, 0, frames))?;
    let (stats, error) = (Arc::new(Stats::default()), Arc::default());
    let input = match format {
        SampleFormat::F32 => build_input::<f32>(&device, config, ring, stats.clone(), error, join),
        SampleFormat::I32 => build_input::<i32>(&device, config, ring, stats.clone(), error, join),
        _ => build_input::<i16>(&device, config, ring, stats.clone(), error, join),
    }
    .map_err(|e| e.to_string())?;
    input.play().map_err(|e| e.to_string())?;
    let asked = if let BufferSize::Fixed(frames) = config.buffer_size { frames } else { 0 };
    Ok(Input { frames: input.buffer_size().unwrap_or(asked), _input: input, stats, rate: config.sample_rate })
}

/// Whether cpal tells of xruns on `os`: ALSA's, and AAudio's (Android) count; CoreAudio and WASAPI do not.
fn reports_xruns(os: &str) -> bool {
    matches!(os, "linux" | "android")
}

static GENERATION: AtomicU64 = AtomicU64::new(0);

/// What the devices are, cheaply: ALSA's cards and PCMs where there is /proc/asound, else the names.
fn signature() -> String {
    #[cfg(target_os = "linux")]
    if let (Ok(cards), Ok(pcm)) = (std::fs::read_to_string("/proc/asound/cards"), std::fs::read_to_string("/proc/asound/pcm")) {
        return cards + &pcm;
    }
    let mut names = list(false);
    names.push(String::new());
    names.extend(list(true));
    names.join("\n")
}

/// Changes whenever the devices come or go: looked at once a second from a thread of the library's own, which starts with the first ask.
pub fn generation() -> u64 {
    static POLL: OnceLock<()> = OnceLock::new();
    POLL.get_or_init(|| {
        let _ = std::thread::Builder::new().name("oscairn audio devices".into()).stack_size(512 << 10).spawn(|| {
            let mut last = signature();
            loop {
                std::thread::sleep(Duration::from_secs(1));
                let now = signature();
                if now != last {
                    last = now;
                    GENERATION.fetch_add(1, Relaxed);
                }
            }
        });
    });
    GENERATION.load(Relaxed)
}

#[cfg(test)]
mod tests {
    use super::{address_of, canon, check_channels, on_error, pick, reports_xruns};
    use crate::core::Stats;
    use cpal::{Error, ErrorKind};
    use std::sync::{atomic::Ordering::Relaxed, Mutex};

    #[test]
    fn alsa_and_aaudio_count_xruns() {
        assert!(reports_xruns("linux") && reports_xruns("android") && !reports_xruns("macos") && !reports_xruns("windows"));
    }

    // The callback neither waits for a reader of the last error nor loses count of the one it could not keep.
    #[test]
    fn an_error_is_kept_without_waiting() {
        let (stats, last) = (Stats::default(), Mutex::new(None));
        on_error(&stats, &last, Error::with_message(ErrorKind::BackendError, "first"));
        let reading = last.lock().unwrap();
        std::thread::scope(|s| {
            let (done, ended) = std::sync::mpsc::channel();
            let (stats, last) = (&stats, &last);
            s.spawn(move || {
                on_error(stats, last, Error::new(ErrorKind::DeviceNotAvailable));
                let _ = done.send(());
            });
            let ended = ended.recv_timeout(std::time::Duration::from_secs(5));
            assert_eq!(reading.as_ref().map(Error::to_string).as_deref(), Some("first"));
            drop(reading);
            assert!(ended.is_ok(), "the audio thread waited for a reader");
        });
        assert_eq!((stats.errors.load(Relaxed), stats.lost.load(Relaxed)), (2, 1));
    }

    // A saved name in the old listing's form (a space before the semicolon) still names the new listing's device.
    #[test]
    fn an_old_name_with_a_space_matches() {
        let listed = [("nocodec,; Direct hardware PCM0, Subdevice 0, no codec", "hw:CARD=3,DEV=0")];
        assert_eq!(pick("nocodec, ; Direct hardware PCM0, Subdevice 0, no codec", &listed), Some(0));
    }

    // A genuinely different device is not picked by the folded name.
    #[test]
    fn a_different_device_does_not_match() {
        let listed = [
            ("nocodec,; Direct hardware PCM0, Subdevice 0, no codec", "hw:CARD=3,DEV=0"),
            ("built-in Audio", "hw:CARD=1,DEV=0"),
        ];
        assert_eq!(pick("something else entirely", &listed), None);
    }

    // A saved name carrying the card address it was listed with matches after a rename.
    #[test]
    fn a_card_address_wins_over_a_renamed_description() {
        let listed = [("Direct hardware PCM0, Subdevice 0, no codec", "hw:CARD=3,DEV=0")];
        assert_eq!(pick("nocodec, ; Direct hardware (hw:CARD=3,DEV=0)", &listed), Some(0));
    }

    #[test]
    fn addressing_is_read_and_normalized() {
        assert_eq!(address_of("Cool (hw:CARD=3,DEV=0)").as_deref(), Some("hw:CARD=3,DEV=0"));
        assert_eq!(address_of("hw:3,0").as_deref(), Some("hw:CARD=3,DEV=0"));
        assert_eq!(address_of("hw:0").as_deref(), Some("hw:CARD=0,DEV=0"));
        assert_eq!(address_of("just a description").as_deref(), None);
    }

    #[test]
    fn a_device_of_too_many_channels_is_refused() {
        assert_eq!(check_channels(256, "output"), Ok(()));
        assert_eq!(check_channels(65535, "output").unwrap_err(), "it opens 65535 output channels, more than the 256 this engine takes");
    }

    #[test]
    fn whitespace_and_punct_names_fold_equal() {
        assert_eq!(canon("nocodec, ; Direct hardware"), "nocodec,; Direct hardware");
        assert_eq!(canon("a  b"), "a b");
    }
}
