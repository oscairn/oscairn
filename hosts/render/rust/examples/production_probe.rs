// SPDX-License-Identifier: AGPL-3.0-or-later
//! One CLAP or LV2 plugin played through the engine's own adapter, for core/lv2-host/tests/production/run.py, which runs
//! each invocation in a timed process of its own. PATH ID alone lists its ports and parameters.
#![allow(unsafe_code, clippy::indexing_slicing)] // the process call, and buffers all `block` long

use oscairn_clap_host::event::Event;
use oscairn_engine_core::plugin::Plugin;
use oscairn_engine_core::transport::Transport;
use std::f64::consts::TAU;
use std::path::Path;
use std::process::ExitCode;

#[path = "../src/wav.rs"]
mod wav;

const USAGE: &str = "production_probe PATH ID [synth|effect|held RATE BLOCK offline|realtime PARAM|-1 VALUE OUT.wav]";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match probe(&args.iter().map(String::as_str).collect::<Vec<_>>()) {
        Ok(text) => {
            println!("{text}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("PROBE_ERROR {e}");
            ExitCode::FAILURE
        }
    }
}

fn number<T: std::str::FromStr>(s: &str) -> Result<T, String> {
    s.parse().map_err(|_| format!("not a number: {s}"))
}

fn probe(args: &[&str]) -> Result<String, String> {
    match *args {
        [path, id] => inspect(path, id),
        [path, id, kind, rate, block, mode, param, value, out] => {
            let (rate, block) = (number(rate)?, number(block)?);
            let host = Plugin::load(path, id, rate, block, mode == "offline", 0, None).map_err(|e| e.message)?;
            let param: i64 = number(param)?;
            if param >= 0 && !host.set_parameter(u32::try_from(param).map_err(|e| e.to_string())?, number(value)?) {
                return Err("parameter write rejected".into());
            }
            render(&host, kind, rate, block, Path::new(out))
        }
        _ => Err(USAGE.into()),
    }
}

fn inspect(path: &str, id: &str) -> Result<String, String> {
    let host = Plugin::load(path, id, 48000.0, 512, true, 0, None).map_err(|e| e.message)?;
    let mut lines = host.descriptor(|d| vec![format!("name={}", d.name.to_string_lossy()), format!("uri={}", d.id.to_string_lossy())]);
    lines.push(format!("inputs={}\noutputs={}\nnotes={}", host.ports(true, <[_]>::len), host.ports(false, <[_]>::len), host.note_input_ports()));
    host.parameters(|all| {
        lines.extend(all.iter().map(|p| format!("param={}\t{}\t{}\t{}\t{}\t{}", p.id, p.name.to_string_lossy(), p.minimum, p.maximum, p.default_value, p.flags)));
    });
    Ok(lines.join("\n"))
}

/// Two seconds: notes for a synth (`held`: without their ends), a tone that gets quieter and stops for an effect.
fn render(host: &Plugin, kind: &str, rate: f64, block: u32, out: &Path) -> Result<String, String> {
    let (held, synth) = (kind == "held", kind != "effect");
    let channels = |input| host.ports(input, |p| p.iter().map(|p| p.channels as usize).sum::<usize>());
    let (ni, no) = (channels(true), channels(false));
    if no == 0 || no > 8 || ni > 8 || (synth && host.note_input_ports() == 0) {
        return Err("unexpected port inventory".into());
    }
    let mut input = vec![vec![0f32; block as usize]; ni];
    let mut output = vec![vec![0f32; block as usize]; no];
    let into: Vec<_> = input.iter().map(|c| c.as_ptr()).collect();
    let outof: Vec<_> = output.iter_mut().map(|c| c.as_mut_ptr()).collect();
    let total = (rate * 2.0) as u32;
    let mut rendered: Vec<f32> = Vec::new();
    let (mut power, mut tail, mut difference, mut peak) = (0f64, 0f64, 0f64, 0f64);
    let mut transport = Transport::new(rate, 120.0);
    let mut offset = 0;
    while offset < total {
        let frames = block.min(total - offset);
        for (c, channel) in input.iter_mut().enumerate() {
            for (i, x) in channel.iter_mut().take(frames as usize).enumerate() {
                let time = f64::from(offset + i as u32) / rate;
                let tone = 0.2 * (TAU * if c == 0 { 220.0 } else { 330.0 } * time).sin() + 0.1 * (TAU * 1700.0 * time).sin();
                *x = if time < 1.2 { (tone * if time < 0.6 { 1.0 } else { 0.25 }) as f32 } else { 0.0 };
            }
        }
        let events: Vec<Event> = [(0.1, true, 60), (0.6, false, 60), (0.8, true, 67), (1.1, false, 67)]
            .into_iter()
            .map(|(at, on, key): (f64, bool, i32)| ((at * rate).round() as u32, on, key))
            .filter(|&(at, on, _)| synth && (on || !held) && at >= offset && at < offset + frames)
            .map(|(at, on, key)| Event::note(on, key, 0.8, at - offset, 0, 0, -1))
            .collect();
        let time = transport.current();
        // SAFETY: this thread is its only one; `ni` and `no` channels of `block` frames, the events and the transport outlive the call.
        let played = unsafe { host.process(into.as_ptr(), ni as u32, outof.as_ptr(), no as u32, frames, events.as_ptr(), events.len() as u32, &time) };
        if !played {
            return Err("process returned false".into());
        }
        for i in 0..frames as usize {
            for (c, channel) in output.iter().enumerate() {
                let sample = f64::from(channel[i]);
                if !sample.is_finite() {
                    return Err("nonfinite audio".into());
                }
                peak = peak.max(sample.abs());
                power += sample * sample;
                if f64::from(offset + i as u32) > rate * 1.8 {
                    tail += sample * sample;
                }
                if ni > 0 {
                    difference += (sample - f64::from(input[c % ni][i])).powi(2);
                }
                rendered.push(channel[i]);
            }
        }
        transport.advance(frames);
        host.service();
        offset += frames;
    }
    let stats = host.statistics();
    if peak < 1e-7 {
        return Err("silent output".into());
    }
    if stats.process_errors != 0 || stats.dropped_events != 0 {
        return Err("host reported process errors or dropped events".into());
    }
    wav::write(out, &rendered, no as u16, rate as u32).map_err(|e| e.to_string())?;
    let rms = |sum: f64, count: f64| (sum / count).sqrt();
    let count = rendered.len() as f64;
    Ok(format!(
        "RESULT peak={peak} rms={} tail_rms={} dry_difference_rms={} channels={no} blocks={}",
        rms(power, count),
        rms(tail, rate * 0.2 * no as f64),
        rms(difference, count),
        stats.blocks
    ))
}
