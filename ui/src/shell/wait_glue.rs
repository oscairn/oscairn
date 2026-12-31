// SPDX-License-Identifier: AGPL-3.0-or-later
//! The shell's waits: what the player sees while the engine does something that takes a moment, and when something is
//! wrong. Opening a Performance takes a fraction of a second to a few seconds (4 to 20 s for a big one on the FANTOM:
//! docs/control-protocol.md, "Long requests") and is normal: the top bar shows a calm loading chip (a yellow pill), "Loading NAME", from
//! the moment the player asks until it has opened, and nothing else changes. The banner under the bar is only for what is
//! unexplained: the engine not answering, a wait far past what it ever takes, the connection gone.
//!
//! What the UI knows of a load: it asked for it and for which name (the Setlist's slot, the Library's row), the engine
//! answered another request as busy and said what it is busy with (`Event::Busy`, then `engine.busy` when it is over: a
//! load another client asked for), or a `performance.reopen` is out. The engine's `performance.loading` (issue #20) names
//! the Performance being opened, whoever asked, and counts its plugins as they load: the chip's bar fills with them. An
//! engine that does not tell it (the C++ Session), or a load with nothing counted yet, has a bar that sweeps.

use super::*;

/// A wait is far past its usual after this long: 20 s is the slowest measured load (the FANTOM, docs/control-protocol.md),
/// and half as long again is something the player should be told is not usual.
pub(super) const LONG_WAIT: Duration = Duration::from_secs(30);

/// A request nothing explains (it is no load, no install) with no answer after this long: give brief disk I/O or
/// plugin work room before alarming the player (#1007).
pub(super) const NO_ANSWER: Duration = Duration::from_secs(5);

/// Grace window before a startup race or brief reconnect escalates from a calm chip to a red fault banner (#1007).
pub(super) const LOST_GRACE: Duration = Duration::from_secs(4);

/// A busy answer's `engine.busy` that never came is forgotten after this long, so the chip cannot stay for ever.
const BUSY_STALE: Duration = Duration::from_secs(120);

#[derive(Default)]
pub(super) struct Wait {
    /// When the wait the chip names began.
    since: Option<Instant>,
    /// What another client's long request is, as the last busy answer named it, and when.
    busy: Option<(String, Instant)>,
    /// The Performance the engine says it is opening.
    loading: Option<Loading>,
    /// Why the connection is lost and when it dropped, until it is made again (#1007).
    lost: Option<(String, Instant)>,
    /// True once this UI has connected to the engine at least once (distinguishes startup from reconnect, #1007).
    ever_connected: bool,
    /// Tests: the limits (`long`, `no_answer`, also used for `lost_grace`), shortened so a test need not wait.
    limits: Option<(Duration, Duration)>,
}

/// The engine's last `performance.loading`.
struct Loading {
    name: String,
    /// Of its plugins, those loaded: 0 to 1, negative while none is, so a load of one plugin does not look stuck.
    progress: f32,
    done: bool,
    at: Instant,
}

impl Request {
    /// A wait on this request is expected: the chip names it. Reading a setlist is not one.
    pub(super) fn expected(&self) -> bool {
        self.waited_on() && !matches!(self, Request::Setlist(setlist::Request::Get(_)))
    }

    /// A synchronous Library or Package read/scan query (`library.query`, `library.libraries`,
    /// `packages.installed`, `packages.preinstalled`, `plugins.compatibilityReport`, catalog/library reads)
    /// that can legitimately take several seconds on large collections (#1021).
    pub(super) fn is_library_query(&self) -> bool {
        matches!(
            self,
            Request::Library(_)
                | Request::LibraryApp(
                    library::Request::Query(_)
                        | library::Request::Tags(_)
                        | library::Request::Inactive
                        | library::Request::Libraries
                        | library::Request::Plugins
                        | library::Request::Setup
                        | library::Request::Compat
                        | library::Request::Pkg(_)
                        | library::Request::Lib(_)
                )
        )
    }
}

impl Wait {
    fn long(&self) -> Duration {
        self.limits.map_or(LONG_WAIT, |l| l.0)
    }

    fn no_answer(&self) -> Duration {
        self.limits.map_or(NO_ANSWER, |l| l.1)
    }

    fn lost_grace(&self) -> Duration {
        self.limits.map_or(LOST_GRACE, |l| l.1)
    }

    pub(super) fn forget_busy(&mut self) {
        self.busy = None;
    }

    /// The name of the Performance the engine is opening. Once it is done, only while what loaded it is still
    /// `waited` on, so the chip does not change its words for that moment.
    fn loading_name(&self, waited: bool) -> Option<&str> {
        let l = self.loading.as_ref().filter(|l| !l.name.is_empty() && l.at.elapsed() < BUSY_STALE)?;
        (!l.done || waited).then_some(l.name.as_str())
    }

    #[cfg(test)]
    pub(super) fn limit(&mut self, long: Duration, no_answer: Duration) {
        self.limits = Some((long, no_answer));
    }
}

impl App {
    pub(super) fn busy_with(&mut self, method: String) {
        self.wait.busy = Some((method, Instant::now()));
        self.refresh_wait();
    }

    /// `performance.loading`: how far the load under way is.
    pub(super) fn loading(&mut self, p: &Value) {
        let (loaded, total) = (p["loaded"].as_u64().unwrap_or(0), p["total"].as_u64().unwrap_or(0));
        self.wait.loading = Some(Loading {
            name: p["name"].as_str().unwrap_or_default().to_owned(),
            progress: if loaded == 0 || total == 0 { -1. } else { (loaded as f32 / total as f32).min(1.) },
            done: p["step"] == "done",
            at: Instant::now(),
        });
        self.refresh_wait();
    }

    /// `engine.busy`: the long request is over, so what was refused meanwhile is asked again.
    pub(super) fn busy_over(&mut self) {
        self.wait.busy = None;
        self.wait.loading = None;
        for request in std::mem::take(&mut self.refused) {
            self.ask_setup(request);
        }
        if self.stale {
            self.ask_performance();
        }
        self.on_setlist(setlist::Screen::busy_over);
        self.refresh_wait();
    }

    pub(super) fn connection(&mut self, lost: Option<String>) {
        self.wait.busy = None;
        self.wait.loading = None;
        self.launcher_engine(lost.is_none());
        if lost.is_some() {
            self.library.drop_preinstall();
        }
        if let Some(why) = lost {
            // Preserve the first drop timestamp across reconnect retries so the grace window is bounded (#1007).
            let since = self.wait.lost.as_ref().map_or_else(Instant::now, |(_, t)| *t);
            self.wait.lost = Some((why, since));
        } else {
            self.wait.ever_connected = true;
            self.wait.lost = None;
        }
        self.refresh_wait();
    }

    /// What the player waits on for what was expected: the chip's words, and the banner's subject if it lasts too long.
    fn expected_wait(&self) -> Option<(String, String)> {
        if let Some((_, since)) = &self.wait.lost {
            if since.elapsed() < self.wait.lost_grace() {
                let chip = if self.wait.ever_connected { "Reconnecting…" } else { "Starting sound engine…" };
                return Some((chip.into(), "Connecting to the sound engine".into()));
            }
        }
        let named = |n: String| Some((format!("Loading {n}"), format!("Opening {n}")));
        if let Some(n) = self.setlist.opening_name() {
            return named(n);
        }
        if let Some(n) = self.library.opening_name() {
            return named(n);
        }
        if self.client.waiting(|r| matches!(r, Request::Reload)).is_some() {
            let n = if self.performance_name.is_empty() { "the Performance".to_string() } else { self.performance_name.clone() };
            return Some((format!("Reloading {n}"), format!("Reloading {n}")));
        }
        let busy = self.wait.busy.as_ref().filter(|(_, at)| at.elapsed() < BUSY_STALE).map(|(method, _)| method.as_str());
        let reopening = self.client.waiting(|r| matches!(r, Request::Reopen)).is_some();
        if let Some(n) = self.wait.loading_name(reopening || busy.is_some_and(crate::client::is_load)) {
            return named(n.to_owned());
        }
        if reopening {
            return Some(("Loading the last Performance".into(), "Opening the last Performance".into()));
        }
        if let Some(method) = busy {
            return Some(if crate::client::is_load(method) { ("Loading a Performance".into(), "Opening a Performance".into()) } else { ("Working".into(), "What the engine is doing".into()) });
        }
        if self.client.waiting(|r| matches!(r, Request::Chain(r) if r.waited()) || matches!(r, Request::Routing(routing::Request::Add))).is_some() {
            return Some(("Loading the plugin".into(), "Loading the plugin".into()));
        }
        if let Some(wait) = self.client.waiting(Request::expected).map(|_| ("Working".into(), "What the engine is doing".into())) {
            return Some(wait);
        }
        // Legitimate Library / Package queries on large collections can block the engine's control thread for
        // several seconds: once past the short no-answer window, show a calm loading chip rather than flashing
        // the alarming "slow to answer" fault banner (#1021). Real stalls still escalate after LONG_WAIT.
        if self.client.waiting(Request::is_library_query).is_some()
            && self.client.waiting(|r| r.is_library_query() || (r.waited_on() && !r.expected())).is_some_and(|out| out >= self.wait.no_answer())
        {
            return Some(("Loading library…".into(), "Loading the library".into()));
        }
        None
    }

    /// The banner: the connection lost, a wait far past its usual, a request no answer comes to, or a plugin that failed.
    fn banner(&self, expected: &Option<(String, String)>) -> String {
        if crate::desktop::given_up() {
            return "The sound engine stopped and would not stay up (four stops within a minute). Quit Oscairn and open it again; what it last said is in Settings, Diagnostics.".into();
        }
        if let Some((why, since)) = &self.wait.lost {
            if since.elapsed() >= self.wait.lost_grace() {
                return format!("Lost contact with the sound engine ({why}). Trying again; if this stays, restart the instrument.");
            }
        }
        if let (Some((_, subject)), Some(since)) = (expected, self.wait.since) {
            if since.elapsed() >= self.wait.long() {
                return format!("{subject} is taking much longer than usual. Wait for it, or restart the instrument if it never ends.");
            }
        }
        if expected.is_none() && self.client.waiting(|r| r.waited_on() && !r.expected()).is_some_and(|out| out >= self.wait.no_answer()) {
            return "The sound engine is slow to answer. This screen catches up when it does; restart the instrument if it never does.".into();
        }
        self.failed_banner()
    }

    /// Works out what the chip and the banner say from what is known now and sets what changed. Called whenever
    /// something that may change it happens, and every 250 ms by the watchdog, which runs only while a wait does.
    pub(super) fn refresh_wait(&mut self) {
        let expected = self.expected_wait();
        match (&expected, self.wait.since) {
            (Some(_), None) => self.wait.since = Some(Instant::now()),
            (None, Some(_)) => self.wait.since = None,
            _ => {}
        }
        if expected.is_none() {
            self.wait.loading = None; // over: the next wait starts with nothing counted
        }
        let banner = self.banner(&expected);
        // One message at a time: the banner says it all, the chip steps aside (a failed plugin is another matter than a wait).
        let chip = expected.as_ref().filter(|_| banner.is_empty() || banner == self.failed_banner()).map(|e| e.0.clone()).unwrap_or_default();
        // Counted only for the Performance the chip names: one waiting behind another client's load sweeps.
        let counted = self.wait.loading.as_ref().filter(|l| chip == format!("Loading {}", l.name) || chip == format!("Reloading {}", l.name));
        let progress = counted.map_or(-1., |l| l.progress);
        // The window's own properties are what is compared, so a change reaches it once and nothing is set at rest.
        if let Some(ui) = self.ui() {
            if ui.global::<Bar>().get_loading() != chip.as_str() {
                ui.global::<Bar>().set_loading(chip.as_str().into());
            }
            if ui.global::<Bar>().get_loading_progress() != progress {
                ui.global::<Bar>().set_loading_progress(progress);
            }
            if ui.get_engine() != banner.as_str() {
                ui.set_engine(banner.as_str().into());
            }
        }
        // The watchdog ticks only while something is out, waited on, or in reconnect grace, so the shell does not wake at rest.
        let needed = expected.is_some() || self.wait.lost.is_some() || self.client.waiting(|r| r.waited_on() || r.is_library_query()).is_some();
        if needed && !self.watchdog.running() {
            self.watchdog.start(slint::TimerMode::Repeated, Duration::from_millis(250), later(|a| a.watch()));
        } else if !needed && self.watchdog.running() {
            self.watchdog.stop();
        }
    }
}
