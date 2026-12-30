// SPDX-License-Identifier: AGPL-3.0-or-later
//! The shell's glue for the Library app (library/): the requests it asks sent (a step the engine refused as busy
//! is sent again after its delay), the menu and the question it has ready opened over it, and the question's answer.

use super::*;

/// What the universal plugin picker (#1010) will do with the chosen plugin.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum PluginPickTarget {
    /// Routing "+ Plugin": add the chosen plugin outside the parts.
    Routing,
    /// Routing "+ Insert Plugin" on a selected wire (#1012): splice the chosen plugin into `wire_id`.
    RoutingWire(u64),
    /// Part Edit "+ Add": insert the chosen plugin into `part` after/before `node`.
    EditPlugin { part: u32, node: u64, after: bool },
    /// Part Edit "+ Add" -> Zone -> Split/Layer: add a zone with the chosen instrument.
    EditZone { part: u32, from: Option<i64> },
}

impl App {
    /// Something for the Library, then what it asks the engine sent, and the menu or question it has ready opened.
    pub(super) fn on_library<R>(&mut self, f: impl FnOnce(&mut library::Screen) -> R) -> R {
        self.library.part = self.part.id();
        let r = f(&mut self.library);
        for send in std::mem::take(&mut self.library.out) {
            let request = Request::LibraryApp(send.request);
            match send.after {
                None => self.send(request, send.method, send.params),
                Some(after) => {
                    let (method, params) = (send.method, send.params);
                    let id = me();
                    slint::Timer::single_shot(after, move || with_app(id, |a| a.send(request, method, params)));
                }
            }
        }
        self.send_to_apps();
        if let Some((title, items)) = self.library.take_menu() {
            self.open_menu(Screen::Library, &title, items);
        }
        if let Some((title, message, choices)) = self.library.take_notice() {
            self.open_notice(Screen::Library, &title, &message, &choices.iter().map(String::as_str).collect::<Vec<_>>());
            let warning = self.library.take_notice_warning();
            self.notice_warning(&warning);
        }
        self.show_install();
        if self.screen == Screen::Library {
            self.show_bar();
        }
        self.refresh_wait();
        if self.library.take_scan() {
            self.library_scan();
        }
        if self.library.take_rescan_plugins() {
            self.rescan_plugins();
        }
        // The Package Manager's sidebar: the Settings app's Package repositories page, from the event loop.
        if let Some(add) = self.library.take_repositories() {
            let id = me();
            slint::Timer::single_shot(std::time::Duration::ZERO, move || with_app(id, |a| a.open_repositories(add)));
        }
        #[cfg(feature = "widgets")]
        if crate::widgets::take_installed() {
            self.check_widgets();
        }
        r
    }

    /// The Settings app's Package repositories page, from the Package Manager's sidebar: adding one (true), or as it is.
    /// Not generic, so the hops between the Library and Settings do not instantiate each other without end.
    fn open_repositories(&mut self, add: bool) {
        self.go(Screen::Settings);
        self.settings_act(|s| s.open_repositories(add));
    }

    /// The Package Manager on `view`, from the Settings app's Packages page; its Back goes back there.
    pub(super) fn open_manager(&mut self, view: usize) {
        self.library_for(Screen::Settings, |l| l.packages_for(view));
    }

    /// The installed widgets checked off the UI thread (src/widgets.rs `check_installed`, this program's widget check in a
    /// child process), one check at a time: what was refused is said once and drawn as its fallback, and what passed is
    /// compiled while the shell is idle (`precompile`). After an install, at the first idle tick after the shell starts,
    /// and when a page asks for a widget with no verdict.
    #[cfg(feature = "widgets")]
    pub(super) fn check_widgets(&mut self) {
        let (Some(data), Some(program)) = (crate::settings::data_dir(), crate::widgets::checker()) else { return };
        if crate::widgets::checking() {
            crate::widgets::installed(); // asked again once this one ends
            return;
        }
        crate::widgets::set_checking(true);
        let (post, id) = (poster(), me());
        std::thread::spawn(move || {
            let (refused, passed) = crate::widgets::check_installed(&data, &program);
            post(Box::new(move || {
                crate::widgets::set_checking(false);
                crate::widgets::precompile(passed);
                if !refused.is_empty() {
                    let message = format!("These widgets are shown as plain controls:\n{}", refused.join("\n"));
                    with_app(id, |a| a.open_notice(a.screen, "Widgets", &message, &["OK"]));
                }
            }));
        });
    }

    /// The shell's idle tick for widgets: a check asked for runs once the person has paused.
    #[cfg(feature = "widgets")]
    pub(super) fn widget_tick(&mut self) {
        if crate::widgets::quiet() && !crate::widgets::checking() && crate::widgets::take_installed() {
            self.check_widgets();
        }
    }

    /// The plugins that come with the app, by ID and version, for the Catalog's "Built in": the plugin scanner run as the
    /// chain's is (scan.rs), off the UI thread; with no scanner beside the program none are known.
    fn library_scan(&mut self) {
        let (dir, helper) = (crate::scan::plugin_dir(super::PLUGIN_DIR.with(|d| d.borrow().clone()).as_deref()), crate::scan::scanner());
        if !helper.is_file() {
            self.library.scanned(Default::default());
            return;
        }
        let (post, id) = (poster(), me());
        std::thread::spawn(move || {
            let found: std::collections::BTreeMap<String, String> = crate::scan::scan_versions(&dir, &helper, crate::scan::TIMEOUT).into_iter().collect();
            post(Box::new(move || with_app(id, |a| a.on_library(|l| l.scanned(found)))));
        });
    }

    /// A navigation action or tap for the Library, and where it takes the shell.
    pub(super) fn library_act(&mut self, f: impl FnOnce(&mut library::Screen) -> library::Outcome) {
        match self.on_library(f) {
            // An item picker closes onto its plugin's page: Back with nothing changed, a choice with one assets.choose.
            library::Outcome::Back if self.library.picking().is_some() => self.go_picker_return(),
            // Universal plugin picker (#1010): Back returns cleanly without changing anything; a choice runs the target action.
            library::Outcome::Back if self.library.picking_plugin().is_some() => {
                let back = self.library_from.unwrap_or(if self.embedded { Screen::Play } else { Screen::Home });
                self.plugin_pick_for = None;
                self.go(back);
            }
            library::Outcome::PickedPlugin(plugin) => {
                let target = self.plugin_pick_for.take();
                let back = self.library_from.unwrap_or(if self.embedded { Screen::Play } else { Screen::Home });
                self.go(back);
                self.apply_picked_plugin(target, plugin);
            }
            // Over the Setlist: back to it, with the Performance chosen for its slot or none.
            library::Outcome::Back if self.library.picking_for_slot() => self.slot_picked(None),
            library::Outcome::Picked(id, _) if self.library.picking_for_slot() => {
                let name = self.library.name_of(&id);
                self.slot_picked(Some((id, name)));
            }
            library::Outcome::Picked(id, sha256) => {
                let picker = self.library.picking().map(|p| p.picker.clone()).unwrap_or_default();
                self.go_picker_return();
                self.on_params(|p| p.choose_item(&picker, &id, &sha256));
            }
            library::Outcome::Source(name, path) => {
                self.go(Screen::Chain);
                self.on_chain(|c| c.source(&name, &path));
            }
            library::Outcome::Reload => {
                let fallback = if self.embedded { Screen::Play } else { Screen::Home };
                self.go(self.library_from.unwrap_or(fallback));
                self.send(super::Request::ReloadCheck, "performance.info", serde_json::json!({}));
            }
            library::Outcome::Back => {
                let fallback = if self.embedded { Screen::Play } else { Screen::Home };
                self.go(self.library_from.unwrap_or(fallback));
            }
            library::Outcome::Prompt(title, text) => self.open_keyboard(Screen::Library, &title, &text),
            library::Outcome::Stay => {}
        }
    }

    /// One of the Library's flows (`open`: importing, the missing plugins), opened from `from` and closed back onto it; in
    /// separate windows, in the Library's own.
    pub(super) fn library_for(&mut self, from: Screen, open: impl FnOnce(&mut library::Screen)) {
        self.go(Screen::Library);
        if self.screen == Screen::Library {
            self.library_from = Some(from);
            self.on_library(open);
        } else {
            with_app(crate::windows::window_of(Screen::Library), |a| a.on_library(open));
        }
    }

    fn slot_picked(&mut self, chosen: Option<(String, String)>) {
        self.go(Screen::Setlist);
        self.on_setlist(|s| s.performance_chosen(chosen));
    }

    /// Opens `Screen::Library` in universal plugin pick mode (#1010) from `from`, pre-filtered to `kind`.
    pub(super) fn open_plugin_picker(&mut self, from: Screen, target: PluginPickTarget, title: impl Into<String>, kind: library::PluginKind) {
        self.start_scan();
        let (plugins, scanning) = self.chain.found();
        let pick = library::PluginPick::new(title, kind, plugins.to_vec(), scanning, self.recent_plugins.clone());
        self.plugin_pick_for = Some(target);
        self.library.pick_plugin(pick);
        self.go(Screen::Library);
        if self.screen == Screen::Library {
            self.library_from = Some(from);
        }
    }

    /// Applies the plugin chosen from the universal plugin picker (#1010) via the caller's existing add path.
    fn apply_picked_plugin(&mut self, target: Option<PluginPickTarget>, plugin: crate::scan::Plugin) {
        let Some(target) = target else { return };
        self.recent_plugins.retain(|r| *r != plugin.id);
        self.recent_plugins.insert(0, plugin.id.clone());
        match target {
            PluginPickTarget::Routing => {
                self.on_routing(|r| r.add_plugin(&plugin));
            }
            PluginPickTarget::RoutingWire(wire_id) => {
                self.on_routing(|r| r.insert_plugin_on_wire(wire_id, &plugin));
            }
            PluginPickTarget::EditPlugin { part, node, after } => {
                self.edit_adding = true;
                self.on_chain(|c| c.insert(part, node, after, &plugin));
            }
            PluginPickTarget::EditZone { part, from } => {
                self.edit_adding = true;
                self.on_chain(|c| c.add_zone(part, from, &plugin));
            }
        }
    }

    /// A question over `screen`, which gets the answer.
    /// The install modal (#986) follows the Library's install job: open while it runs, its steps as they go, the active
    /// one in view until the dial moves the list; gone when the job ends.
    pub(super) fn show_install(&mut self) {
        let Some(ui) = self.ui() else { return };
        let state = ui.global::<crate::InstallState>();
        let Some(p) = self.library.install_progress() else {
            if self.install_view.take().is_some() {
                state.set_open(false);
            }
            return;
        };
        let active = p.steps.iter().position(|s| s.state != "done").unwrap_or(p.steps.len().saturating_sub(1));
        let first = match self.install_view {
            Some((at, first)) if at == active => first,
            _ => active.saturating_sub(1) as i32,
        };
        self.install_view = Some((active, first));
        let steps: Vec<crate::InstallStep> = p
            .steps
            .iter()
            .map(|s| crate::InstallStep { kind: s.kind.as_str().into(), label: s.label.as_str().into(), detail: s.detail.as_str().into(), size: s.size.as_str().into(), state: s.state.as_str().into() })
            .collect();
        let segments: Vec<crate::InstallSegment> = p.segments.iter().map(|(s, fill)| crate::InstallSegment { state: s.as_str().into(), fill: *fill }).collect();
        state.set_title(p.title.as_str().into());
        state.set_percent(i32::from(p.percent));
        state.set_step_kind(p.step_kind.as_str().into());
        state.set_step_line(p.step_line.as_str().into());
        state.set_bytes(p.bytes.as_str().into());
        state.set_steps(slint::ModelRc::new(slint::VecModel::from(steps)));
        state.set_segments(slint::ModelRc::new(slint::VecModel::from(segments)));
        state.set_first(first);
        state.set_open(true);
    }

    /// The dial, the knobs and the arrows over the install modal: a move scrolls its steps; a press, Enter or Cancel
    /// cancels the install (its Cancel is the only control, under the cursor). Nothing else is reached under it.
    pub(super) fn install_act(&mut self, action: Action) {
        let Some((at, first)) = self.install_view else { return };
        let by = match action {
            Action::Move { by, .. } | Action::Arrow { dy: by, .. } => by,
            Action::Page(by) => 4 * by,
            Action::End(by) => by * i32::MAX / 2,
            Action::Confirm(_) | Action::Cancel(_) => return self.on_library(|l| l.cancel_install()),
            Action::Reset => return,
        };
        let rows = self.library.install_progress().map_or(0, |p| p.steps.len()) as i32;
        let first = first.saturating_add(by).clamp(0, (rows - 1).max(0));
        self.install_view = Some((at, first));
        if let Some(ui) = self.ui() {
            ui.global::<crate::InstallState>().set_first(first);
        }
    }

    pub(super) fn open_notice(&mut self, screen: Screen, title: &str, message: &str, choices: &[&str]) {
        self.close_notice(); // cancel any pending confirmation before opening a new notice
        if let Some(ui) = self.ui() {
            self.question = Some((screen, notice::Notice::open(&ui, title, message, choices)));
        }
    }

    /// The question up is answered by no one now: what its answer would do goes with it, or the next one's would do it.
    fn question_gone(&mut self) {
        (self.closing, self.app_offer_asking, self.reload_asking) = (None, false, false);
        if self.quit == super::Quit::Asking {
            self.quit = super::Quit::Idle;
        }
    }

    /// The open notice's warning, marked apart from its message (empty: none).
    pub(super) fn notice_warning(&self, warning: &str) {
        if let Some(ui) = self.ui() {
            notice::Notice::warn(&ui, warning);
        }
    }

    pub(super) fn close_notice(&mut self) {
        if let Some((screen, mut n)) = self.question.take() {
            n.close();
            if screen == Screen::Library {
                self.on_library(super::library::Screen::not_answered);
            }
            if screen == Screen::Parts {
                self.parts_act(|p| p.noticed(None));
            }
            if screen == Screen::Setlist {
                self.on_setlist(|s| s.noticed(None));
            }
            if screen == Screen::Settings {
                self.on_settings(|s| s.noticed(None));
            }
            if screen == Screen::Recorder {
                self.on_recorder(|s| s.noticed(None));
            }
        }
        self.question_gone();
    }

    pub(super) fn notice_act(&mut self, action: Action) {
        let outcome = self.question.as_mut().map(|(_, n)| n.act(action));
        self.notice_outcome(outcome);
    }

    pub(super) fn notice_tap(&mut self, i: usize) {
        let outcome = self.question.as_mut().map(|(_, n)| n.tap(i));
        self.notice_outcome(outcome);
    }

    /// Choice `i` of the open notice is held, not pressed.
    pub(super) fn notice_hold(&mut self, i: usize) {
        if let Some((_, n)) = self.question.as_mut() {
            n.hold(i);
        }
    }

    pub(super) fn notice_press(&mut self) {
        if let Some((_, n)) = self.question.as_mut() {
            n.press();
        }
    }

    pub(super) fn notice_release(&mut self) {
        if let Some((_, n)) = self.question.as_mut() {
            n.release();
        }
    }

    pub(crate) fn notice_held(&mut self) {
        let outcome = self.question.as_mut().map(|(_, n)| n.held());
        self.notice_outcome(outcome);
    }

    /// The notice's scroll bar or a finger drag asked for the window starting at choice `first`.
    pub(super) fn notice_scroll_to(&mut self, first: i32) {
        if let Some((_, n)) = self.question.as_mut() {
            n.scroll_to(first);
        }
    }

    /// The window's size changed while a notice was up: the view reshown, so the cursor stays on a choice it shows.
    pub(super) fn notice_reshown(&mut self) {
        if let Some((_, n)) = self.question.as_mut() {
            n.reshown();
        }
    }

    /// What a question came to: a choice goes to the screen that asked, a close is no choice.
    fn notice_outcome(&mut self, outcome: Option<notice::Outcome>) {
        let choice = match outcome {
            Some(notice::Outcome::Choose(i)) => Some(i),
            Some(notice::Outcome::Close) => None,
            _ => return,
        };
        if let Some((screen, _)) = self.question.take() {
            if self.app_offer_asking {
                return self.app_offer_answered(choice);
            }
            if std::mem::take(&mut self.reload_asking) {
                if choice == Some(0) {
                    self.send(super::Request::Reload, "performance.reload", serde_json::json!({}));
                }
                return;
            }
            if self.quit == super::Quit::Asking {
                return self.quit_answered(choice);
            }
            if let Some(app) = self.closing.take() {
                if choice == Some(0) {
                    self.close_app(app, true);
                }
                return;
            }
            if screen == Screen::Library {
                self.library_act(|l| l.noticed(choice));
            }
            if screen == Screen::Parts {
                self.parts_act(|p| p.noticed(choice));
            }
            if screen == Screen::Setlist {
                self.on_setlist(|s| s.noticed(choice));
            }
            if screen == Screen::Settings {
                self.on_settings(|s| s.noticed(choice));
            }
            if screen == Screen::Recorder {
                self.on_recorder(|s| s.noticed(choice));
            }
        }
    }
}
