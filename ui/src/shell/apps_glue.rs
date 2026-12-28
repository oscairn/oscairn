// SPDX-License-Identifier: AGPL-3.0-or-later
//! The shell's glue for apps that run as programs of their own (RFC 0022, apps/): a screen's requests for an app sent
//! through the host, made the first time one is needed, and its answers handed back on the UI thread as
//! `oscairn.app.answered` events through the same path as the engine's; what the host reports of an app (it crashed,
//! hung, used too much memory) as `oscairn.app.stopped`, said in the top bar. An app that opens only if the next song,
//! prepared ahead, is let go (`oscairn.app.offer`) is a question over the screen (notice.rs), chosen by the dial, the knobs,
//! the arrows or a tap; it waits for a question already up.

use super::*;

/// The event an app's answer comes back as (never the engine's: its methods have no `oscairn.` prefix).
pub(super) const ANSWERED: &str = "oscairn.app.answered";
pub(super) const STOPPED: &str = "oscairn.app.stopped";
pub(super) const OFFER: &str = "oscairn.app.offer";

/// What the device's compositor says of the apps' surfaces (compositor.rs).
#[cfg(unix)]
pub(super) const SURFACES: &str = "oscairn.app.surfaces";

/// The shell's way to the UI thread, shared by the engine's client and the apps' host.
pub(super) type Post = Arc<std::sync::Mutex<Box<dyn Fn(Event<Request>) + Send>>>;

pub(super) fn post(p: &Post, e: Event<Request>) {
    (p.lock().unwrap_or_else(|e| e.into_inner()))(e)
}

impl App {
    /// Sends the Library's requests for apps; one that could not be seen here is not started, and the Library says so.
    pub(super) fn send_to_apps(&mut self) {
        for (app, action, argument, token) in std::mem::take(&mut self.library.to_apps) {
            if self.no_screen() || !app.draws_on(self.surface()) {
                self.app_answered(&json!({"token": token, "error": "it cannot be shown here"}));
                continue;
            }
            self.ask_app(app, action, &argument, token);
        }
    }

    #[cfg(unix)]
    pub(super) fn ask_app(&mut self, app: crate::apps::Manifest, action: &str, argument: &str, token: u64) {
        let surface = self.surface();
        let host = self.apps_host.get_or_insert_with(|| {
            // One app may ask another through the host, which starts it: only among those that can be shown here.
            let registry = move || {
                let mut r = crate::apps::Registry::found();
                r.apps.retain(|m| m.draws_on(surface));
                r
            };
            let (p, r, o) = (self.post.clone(), self.post.clone(), self.post.clone());
            let answered = move |token, answer: crate::apps::host::Answer| {
                let params = match answer {
                    Ok(result) => json!({"token": token, "result": result}),
                    Err(error) => json!({"token": token, "error": error}),
                };
                post(&p, Event::Notification { method: ANSWERED.into(), params });
            };
            let stopped = move |report: crate::apps::host::Report| {
                post(&r, Event::Notification { method: STOPPED.into(), params: json!({"app": report.app, "text": report.text, "details": report.details}) });
            };
            let offer = move |offer: crate::apps::host::Offer| {
                post(&o, Event::Notification { method: OFFER.into(), params: json!({"app": offer.app, "name": offer.name, "reason": offer.reason}) });
            };
            crate::apps::host::Host::start(self.socket.clone(), crate::settings::data_dir(), registry, answered, stopped, offer)
        });
        host.ask(app, action, argument, token);
    }

    // shortcut: Windows has no descriptor passing for apps.connect (docs/control-protocol.md), so no app runs as a
    // process there yet (RFC 0041, #167).
    #[cfg(not(unix))]
    pub(super) fn ask_app(&mut self, app: crate::apps::Manifest, _action: &str, _argument: &str, token: u64) {
        let _ = app;
        self.app_answered(&json!({"token": token, "error": "apps run as programs of their own only on macOS and Linux"}));
    }

    /// Whether an app's surface covers this UI: the panel's navigation is the app's.
    pub(super) fn app_in_front(&self) -> bool {
        #[cfg(unix)]
        return self.compositor.front != 0;
        #[cfg(not(unix))]
        false
    }

    /// The compositor's word on which surface is in front and what is open: Home has a tile for each.
    #[cfg(unix)]
    pub(super) fn surfaces(&mut self, params: &Value) {
        self.compositor.front = params["front"].as_u64().and_then(|n| u32::try_from(n).ok()).unwrap_or(0);
        self.compositor.windows = crate::compositor::windows(params);
        // Its process, for the out-of-memory order (0: this UI, or not known).
        let shown = params["apps"].as_array().into_iter().flatten().find(|a| a["id"].as_u64() == Some(self.compositor.front.into()));
        if let Some(host) = &self.apps_host {
            host.front(shown.and_then(|a| u32::try_from(a["pid"].as_u64()?).ok()).unwrap_or(0));
        }
        self.home.set_open(crate::compositor::apps(params));
        self.own_surface();
        self.tell_bar();
        self.show_home();
    }

    /// The top bar's height in the display's pixels: an app's surface starts below it. Told again as a surface comes, as
    /// the window's scale may not be known before it is shown.
    #[cfg(unix)]
    pub(super) fn tell_bar(&mut self) {
        if let Some(ui) = self.ui() {
            let bar = ui.global::<crate::Theme>().get_bar_height() * ui.window().scale_factor();
            self.compositor.bar(bar.ceil() as i32);
        }
    }

    /// An app opens only if the next song is let go: kept until it can be asked.
    pub(super) fn app_offered(&mut self, params: &Value) {
        let app = params["app"].as_str().unwrap_or_default();
        if self.is_launcher(app) {
            #[cfg(unix)]
            if let Some(host) = &self.apps_host {
                host.let_next_go(app, false); // the next song stays; Home is the plain list
            }
            return;
        }
        let text = |k: &str| crate::apps::prompt::shown(params[k].as_str().unwrap_or_default(), 200);
        self.app_offers.push_back((params["app"].as_str().unwrap_or_default().into(), text("name"), text("reason")));
    }

    /// The first offer waiting, put as a question once nothing else is over the screen (asked after every event); it stays
    /// first until it is answered, so a question that takes its place, or another screen, only puts it off.
    pub(super) fn ask_app_offer(&mut self) {
        if self.question.is_some() || self.menu.is_some() || self.keyboard.is_some() || self.piano.is_some() {
            return;
        }
        let Some((_, name, reason)) = self.app_offers.front().cloned() else { return };
        self.open_notice(self.screen, &format!("Let the next song go to open {name}?"), &format!("{name} {reason}."), &["Let the next song go", "Cancel"]);
        self.app_offer_asking = self.question.is_some();
    }

    /// The question's answer: only its first choice lets the next song go.
    pub(super) fn app_offer_answered(&mut self, choice: Option<usize>) {
        self.app_offer_asking = false;
        let Some((_app, ..)) = self.app_offers.pop_front() else { return };
        #[cfg(unix)]
        if let Some(host) = &self.apps_host {
            host.let_next_go(&_app, choice == Some(0));
        }
        #[cfg(not(unix))]
        let _ = choice;
    }

    /// An app's answer, to the screen that asked.
    pub(super) fn app_answered(&mut self, params: &Value) {
        let Some(token) = params["token"].as_u64() else { return };
        let answer = match params["error"].as_str() {
            Some(e) => Err(e.to_string()),
            None => Ok(params["result"].as_str().unwrap_or_default().to_string()),
        };
        if !self.own_answered(token, &answer) && !self.installed_opened(token, &answer) {
            self.on_library(|l| l.app_answered(token, answer));
        }
    }
}
