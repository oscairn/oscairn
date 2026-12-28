// SPDX-License-Identifier: AGPL-3.0-or-later
//! `android_main`: the activity's thread, from MainActivity's onCreate (it sets HOME and OSCAIRN_NATIVE_LIB_DIR first).

use crate::lifecycle::{self, Action, Event};
use crate::profile;
use oscairn_audio_device::core::Process;
use oscairn_audio_device::{Request, Stream};
use slint::android::android_activity::{MainEvent, PollEvent};
use slint::android::AndroidApp;
use slint::ComponentHandle;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

slint::slint! {
    export component Status inherits Window {
        in property <string> profile;
        in property <string> audio;
        in property <string> plugins;
        background: #101014;
        VerticalLayout {
            padding: 32px;
            spacing: 16px;
            alignment: start;
            Text { text: "Oscairn"; font-size: 32px; color: #f0f0f0; }
            Text { text: root.profile; font-size: 18px; color: #c8c8c8; wrap: word-wrap; }
            Text { text: root.audio; font-size: 18px; color: #c8c8c8; wrap: word-wrap; }
            Text { text: root.plugins; font-size: 18px; color: #c8c8c8; wrap: word-wrap; }
        }
    }
}

/// The open stream and what its line says.
#[derive(Default)]
struct Audio {
    state: lifecycle::Audio,
    stream: Option<Stream>,
    opened: String,
}

#[no_mangle]
fn android_main(app: AndroidApp) {
    let wanted = profile::shipped();
    let audio = Rc::new(RefCell::new(Audio::default()));
    let listener = {
        let (audio, wanted) = (audio.clone(), wanted.as_ref().ok().map(|a| (a.rate, a.frames, a.outputs)));
        move |event: &PollEvent<'_>| {
            let event = match event {
                PollEvent::Main(MainEvent::Start) => Event::Start,
                PollEvent::Main(MainEvent::Stop) => Event::Stop,
                PollEvent::Main(MainEvent::Destroy) => Event::Destroy,
                _ => Event::Other,
            };
            let Ok(mut audio) = audio.try_borrow_mut() else { return };
            match audio.state.on(event) {
                Action::Open => match wanted.map_or_else(|| Err("no profile".into()), |(rate, frames, outputs)| open(rate, frames, outputs)) {
                    Ok((stream, opened)) => (audio.stream, audio.opened) = (Some(stream), opened),
                    Err(e) => {
                        audio.state.failed();
                        audio.opened = format!("Audio did not open: {e}");
                    }
                },
                Action::Close => {
                    audio.stream = None; // waits for the callback to end
                    audio.opened = "Audio closed while the app is not seen".into();
                }
                Action::Nothing => {}
            }
        }
    };
    if slint::android::init_with_event_listener(app, listener).is_err() {
        return;
    }
    let Ok(ui) = Status::new() else { return };
    ui.set_profile(
        match &wanted {
            Ok(a) => format!("Profile {}: {}, {} Hz, {} frames, {} outputs", profile::ID, a.name, a.rate, a.frames, a.outputs),
            Err(e) => e.clone(),
        }
        .into(),
    );
    ui.set_plugins(plugins().into());
    let timer = slint::Timer::default();
    let weak = ui.as_weak();
    let refresh = move || {
        let (Some(ui), Ok(audio)) = (weak.upgrade(), audio.try_borrow()) else { return };
        let line = match &audio.stream {
            Some(stream) => {
                let s = stream.stats();
                format!("{}; {} callbacks, {} xruns, {} errors (silence: the engine is not in this build)", audio.opened, s.callbacks, s.xruns, s.errors)
            }
            None => audio.opened.clone(),
        };
        ui.set_audio(line.into());
    };
    refresh();
    timer.start(slint::TimerMode::Repeated, Duration::from_secs(1), refresh);
    let _ = ui.run();
}

/// The default output, as the profile asks, playing silence.
fn open(rate: u32, frames: u32, outputs: u32) -> Result<(Stream, String), String> {
    let request = Request { output: "", input: "", output_channels: outputs, input_channels: 0, exact_channels: false, rate, frames };
    let silence: Process = Box::new(|_inputs, outputs, _frames| outputs.iter_mut().for_each(|channel| channel.fill(0.0)));
    let (stream, info) = oscairn_audio_device::open(&request, silence, Arc::new(|| {}))?;
    stream.start()?;
    Ok((stream, format!("AAudio: {} channels, {} Hz, {} frames, {}", info.output_channels, info.rate, info.frames, info.format)))
}

/// What the CLAP scan's folders hold (it is not run: the scan helper is a program, which the app does not ship yet).
fn plugins() -> String {
    let roots = oscairn_clap_host::discovery::default_search_paths();
    let found = oscairn_clap_host::discovery::find_binaries(&roots, ".clap");
    let names: Vec<String> = found.iter().take(8).filter_map(|p| p.file_name()).map(|n| n.to_string_lossy().chars().take(64).collect()).collect();
    let more = found.len().saturating_sub(names.len());
    format!(
        "{} CLAP plugins in {} folders{}{}{}",
        found.len(),
        roots.len(),
        if names.is_empty() { "" } else { ": " },
        names.join(", "),
        if more > 0 { format!(" and {more} more") } else { String::new() }
    )
}
