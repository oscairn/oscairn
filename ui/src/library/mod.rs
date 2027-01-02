// SPDX-License-Identifier: AGPL-3.0-or-later
//! The Library app (RFC 0021; hosts/standalone/LibraryPane.cpp and Catalog.cpp are the reference, ui/LIBRARY-APP.md
//! the checklist): the saved Performances, Sounds and setlists, found by typing, by where they are from (the user's
//! own or an installed library), by tags and by favorites, and what is done with them: a Performance is opened, a
//! Sound made a new part, either tried in place, and each item edited, colored, duplicated or deleted.
//!
//! On the shared list screen (`browser.rs`, the Part screen's component): under the top bar one row, the kinds as
//! tabs (the shared tab family, `slint/library.slint`) and the search box; under it a sidebar (`side.rs`: Favorites,
//! Recent, the libraries and the tags) and the items. Audition and Options are the top bar's actions. Without touch:
//! the dial walks the row of tabs and the search box, then the list; left and right move between the sidebar and the
//! list (the left knob is the sidebar's, the right knob the list's), a press on a Performance opens it, a press on
//! anything else lists what can be done with it, Cancel goes back one level.
//!
//! Nothing here waits on the engine: a request goes out and its answer comes back as `reply`. A Performance takes
//! seconds to open (`open.rs`), and the engine answers anything else as busy meanwhile, so each step of the
//! opening is asked again until it is not refused, and the screen shows what is loading.

pub(crate) mod actions;
mod catalog;
mod catalog_flow;
mod export;
pub mod files;
mod filters;
mod import;
mod install;
mod item;
mod jobs;
mod libraries;
pub(crate) mod missing;
mod open;
mod pick;
mod removal;
pub(crate) mod setlist;
mod side;
pub(crate) mod version_plan;

pub use filters::Installed;
pub use catalog::{offers, older, CodeQuestion, Installed as InstalledPackage, Listing, Offer, Package};
pub use catalog_flow::{install_ended, install_params, progress_text, trust_params, Ctx as InstallCtx, Ended, CANCELED};
#[cfg(test)]
pub use catalog_flow::AddPartCtx;
pub use catalog_flow::{AVAILABLE, INSTALLED, UPDATES};
pub use pick::{Pick, PluginKind, PluginPick};
pub use install::{describe_signer, fingerprint, Signer, Tap as PreinstallTap};
pub use item::{count, empty_saying, library_line, wrap, Item, Kind, INFO_WIDTH};
pub use libraries::platform;
pub use open::Aud;
#[cfg(test)]
pub use open::Step;

use crate::browser::{Browser, Nav};
use crate::client::{Error, BUSY};
use crate::menu;
use crate::nav::{Action, Cursor};
use crate::setlist::color;
use crate::tabs;
use crate::topbar::Tool;
use crate::{InfoLine, LibraryState, SettingData, Shell, SideGeo, TabLabel};
use filters::{Filters, Offered};
use serde_json::{json, Value};
use slint::{ComponentHandle, ModelRc, VecModel};
use std::rc::Rc;
use std::time::Duration;

#[derive(Clone, Debug, PartialEq)]
pub enum Request {
    /// library.query: the generation it was asked in, so a late answer to an older query is let go.
    Query(u64),
    /// library.query without the tag chosen, in the same generation: the tags to choose from (#923).
    Tags(u64),
    /// library.query of every kind: whether any item is inactive, which shows their tab.
    Inactive,
    /// library.libraries: the installed libraries, for the Library filter.
    Libraries,
    /// packages.installed: the plugin packages installed, which the empty list and Home's line count.
    Plugins,
    /// packages.preinstalled: the packages that come with the release.
    Setup,
    /// A step of opening a Performance.
    Open(open::Step),
    /// A step of adding a Performance to a setlist.
    Setlist(setlist::Step),
    /// What installing, exporting and managing ask (libraries.rs).
    Lib(libraries::Req),
    /// A long request: an install, an export, a build copied in (jobs.rs).
    Job(jobs::Job),
    /// The Catalog's reads and installs (catalog_flow.rs).
    Pkg(catalog_flow::Req),
    /// audition.start, audition.stop, audition.get.
    Audition(open::Aud),
    /// An edit of an item or a tag: the answer says what happened.
    Do(Do),
    /// plugins.compatibilityReport: which library items can move to a newer version.
    Compat,
    /// versions.plan or versions.move: the job has started.
    VersionStart,
    /// versions.job: polling a plan or move in progress.
    VersionPoll(u64),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Do {
    Favorite,
    /// parts.fromSound, with the Sound's name.
    NewPart(String),
    /// library.edit, with the name it was saved under.
    Edit(String),
    /// library.copy: the name and whether it was the user's own.
    Copy(String, bool),
    /// library.delete, with the name.
    Delete(String),
    Tag,
}

/// What the screen asks the engine: the request, and when to ask it (a step refused as busy is asked again).
pub struct Send {
    pub request: Request,
    pub method: &'static str,
    pub params: Value,
    pub after: Option<Duration>,
}

pub type Out = Send;

#[derive(Debug, PartialEq)]
pub enum Outcome {
    Stay,
    Back,
    /// Text asked for on the keyboard: its title and what it starts with; `entered` takes it.
    Prompt(String, String),
    /// The picker's choice (pick.rs): an item's id and hash, both empty for the built-in.
    Picked(String, String),
    /// A plugin chosen in the universal plugin picker (pick.rs, #1010).
    PickedPlugin(crate::scan::Plugin),
    /// The Performance or Sound a block is to be imported from (`source`): its title and folder.
    Source(String, String),
    /// The open Performance is to be loaded again, its missing plugins installed; its screen is the one that asked.
    Reload,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Row {
    Item(usize),
    /// A picker's built-in choice, pinned first (pick.rs).
    Builtin,
    /// A picker's list being asked: a calm row, never a warning.
    Loading,
    /// The empty list's button to the Catalog.
    Browse,
    /// Row `n` of the page the mode shows (the file chooser, the install and export choices).
    Page(usize),
    EditName,
    EditDescription,
    EditTags,
    EditSave,
    EditCancel,
}

/// An item's name, description and tags being edited (the JUCE editor's three fields).
#[derive(Clone, Debug, PartialEq)]
struct Draft {
    id: String,
    name: String,
    description: String,
    tags: String,
    color: String,
}

#[derive(Clone, Debug, PartialEq)]
enum Mode {
    List,
    Edit(Draft),
    /// The file chooser (files.rs).
    Files(files::Files),
    /// An item's export (export.rs).
    Export(export::Export),
    /// The library's export.
    ExportLibrary(export::Whole),
    /// Another Performance's parts and scenes to bring in (import.rs).
    Import(import::Import),
    /// The Package Manager: what the repositories offer and what is installed (catalog_flow.rs, #991).
    Catalog(Box<catalog_flow::Catalog>),
    /// The open Performance's missing plugins (missing.rs).
    Missing(Box<missing::Missing>),
}

/// What the keyboard is open for.
#[derive(Clone, Debug, PartialEq)]
enum Asking {
    Search,
    EditName,
    EditDescription,
    EditTags,
    /// The name a Performance never saved is saved under before another is opened.
    SaveName,
    /// A file's name, in the file chooser.
    FileName,
    /// A new signing key's name.
    KeyName,
    /// The exported library's name.
    LibraryName,
    /// What the Catalog is searched for.
    CatalogSearch,
}

/// What a menu the screen asked for is about.
#[derive(Clone, Debug, PartialEq)]
enum MenuFor {
    Item(String),
    Tag(String),
    /// A menu of libraries.rs.
    Library(libraries::Menus),
    /// Which app a Performance is added to a setlist with, where several take Performances (setlist.rs).
    Answerer(String, Vec<crate::apps::Offer>),
    /// The optional parts of a package in the Package Manager (RFC 0050).
    Parts(Box<catalog::Offer>),
}

/// What a question the screen asked for is about.
#[derive(Clone, Debug, PartialEq)]
enum NoticeFor {
    SaveFirst,
    Delete(String),
    /// A problem, with one answer.
    Alert,
    /// A file that exists is to be written over: the path and what it is for.
    Overwrite(std::path::PathBuf, files::After),
    RemovePlugin(Box<libraries::PluginRef>),
    /// A library to uninstall: its ID and name.
    Uninstall(String, String),
    /// An optional part to remove (RFC 0050): its package's ID, its own, and its name.
    RemovePart(String, String, String),
    /// A different build installed: the repository's is offered over it.
    Replace(Box<catalog::Offer>),
    /// An install or update from the Package Manager, asked about first.
    InstallOffer(Box<catalog::Offer>),
    /// A package's removal, while what uses it is being checked (removal.rs).
    Checking(removal::Item),
    /// A package's removal, its questions (removal.rs).
    Removal(Box<removal::Asking>),
    /// Code this device does not trust: the install and the question.
    Code(catalog_flow::Ctx, Box<catalog::CodeQuestion>),
    /// A missing plugin whose publisher does not recommend it is ticked (missing.rs).
    Yanked,
    /// The install prompt (#710): the install it holds back, and the prompt at the page shown.
    Apps(AppsAfter, Box<crate::apps::prompt::Prompt>),
    /// The version plan dialog: Move or Cancel (RFC 0043 step 7).
    VersionPlan,
    /// A catalog install ended and items can move: Update or Not now (RFC 0043 step 7).
    CatalogUpgrade(version_plan::UpgradeInfo),
}

/// The install an app's install prompt holds back, sent again with the person's yes.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum AppsAfter {
    /// A repository's package (packages.install).
    Catalog(catalog_flow::Ctx),
    /// An optional part of an installed package (packages.addPart, #718).
    AddPart(catalog_flow::AddPartCtx),
    /// An archive (library.install): its request.
    Archive(Value),
}

/// What the top bar's actions are, in order.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Act {
    Audition,
    Keep,
    Options,
    Install,
    Libraries,
    /// Stops the package install under way.
    Cancel,
}

/// The Performance or Sound being tried, as `audition.get` says.
#[derive(Clone, Debug, Default, PartialEq)]
struct Auditioning {
    id: String,
    kind: String,
    part: u32,
}

type TabsShown = (u8, usize, Option<usize>, String, bool, bool, Vec<String>, String);

pub struct Screen {
    ui: slint::Weak<Shell>,
    b: Browser,
    kind: Kind,
    /// Some item's plugin is not installed: the tab of inactive items shows.
    inactive: bool,
    /// What the inactive items come from and are tagged with.
    inactive_offered: Offered,
    filters: Filters,
    mode: Mode,
    /// The query asked last, and the last one answered (a picker shows a loading row between).
    generation: u64,
    answered: u64,
    /// A plugin's item picker is open (pick.rs): the list is its type's.
    pick: Option<Pick>,
    /// The universal plugin picker is open (pick.rs, #1010): the list is the scanned plugins.
    plugin_pick: Option<PluginPick>,
    /// Open over the Setlist to choose a Performance for a slot (issue #353): the kind the Library showed before.
    for_slot: Option<Kind>,
    /// The chain's "Import block...": a press on an item names it as the source, and nothing else is done to it (#17).
    sourcing: bool,
    items: Vec<Item>,
    /// A DAW's editor (#954): there is no Setlist to add to.
    pub embedded: bool,
    /// The standalone's one plugin (RFC 0048 step 11): no Performance opened or imported, no part or Performance made.
    pub pinned: bool,
    #[cfg(test)]
    pub row_builds: std::cell::Cell<usize>,
    total: u64,
    /// The tags of the matches with their counts, as the engine gave them.
    tags: Vec<(String, u64)>,
    /// The libraries and tags the items of the kind shown have.
    offered: Offered,
    /// The colors the user gave tags (`tagColors`), and the tags they hid (`hiddenTags`).
    tag_colors: Vec<(String, String)>,
    hidden: Vec<String>,
    libraries: Vec<Installed>,
    /// The plugin packages installed.
    plugins: usize,
    /// The packages that come with the release are installing: the line that says so, or its error.
    setup: String,
    /// The stop of the row under the top bar the cursor is on (a tab, the search box, its cross), when it is on the row.
    tab_at: Option<usize>,
    /// The sidebar's cursor and view, whether the cursor is on it, and the lines it shows.
    side_cursor: Cursor,
    /// How far the sidebar is scrolled, in pixels: continuous, any value from 0 to its content less its view.
    side_off: f32,
    side_focus: bool,
    side_rows: Rc<VecModel<SettingData>>,
    side_geo: Rc<VecModel<SideGeo>>,
    /// The sidebar as bubbles (library-view.txt's "pills", the JUCE pane's word), not a line to an entry: kept for the next time.
    bubbles: bool,
    /// Compact rows and entries (library-view.txt's "compact"): kept for the next time.
    compact: bool,
    /// The sidebar's sections folded (the libraries, the tags, the templates' tags): the session's, not kept.
    folded: [bool; 3],
    /// The panel is shown, in the sidebar's place (until the screen is left for good: a session's choice, not saved).
    info_on: bool,
    /// The item last pressed or under the cursor: what Options is about.
    selected: Option<String>,
    auditioning: Auditioning,
    /// The part a Sound is tried in: the one the Part screen shows, 0 for none.
    pub part: u32,
    /// The Performance being opened, and the one chosen meanwhile (opened next, the last chosen).
    job: Option<open::Open>,
    waiting: Option<open::Open>,
    /// The Performance this screen last opened and when: pressed again soon after, it opens fresh (issue 333).
    last_opened: Option<(String, std::time::Instant)>,
    message: String,
    asking: Option<Asking>,
    menu: Option<(String, Vec<menu::Item>)>,
    menu_for: Option<MenuFor>,
    notice: Option<(String, String, Vec<String>)>,
    /// The notice's warning, said apart and marked (notice.rs `warn`): an app of an unknown publisher.
    notice_warning: String,
    notice_for: Option<NoticeFor>,
    /// Whether this screen is the one shown: the list and the tabs are written only then.
    active: bool,
    /// The row under the top bar as last written: the tabs set, which, the cursor, the search text, whether the list is the
    /// kinds', the tab names and the panel's button.
    tabs_shown: Option<TabsShown>,
    /// The Package Manager's sidebar asked for the Settings app's Package repositories page: adding one (true) or not.
    repositories: Option<bool>,
    /// The Setlist app's state file, which says which setlist is open (setlist.rs).
    state_file: Option<std::path::PathBuf>,
    /// The apps and the musician's choice of which answers an action (RFC 0022 step 3), read when the screen opens.
    pub(crate) apps: crate::apps::Registry,
    /// Requests for apps' processes, for the shell to send: the app, the action, its argument, and the token its answer
    /// comes back with (`app_answered`).
    pub to_apps: Vec<(crate::apps::Manifest, &'static str, String, u64)>,
    /// The requests out to apps, by token: the app's name.
    asked_apps: std::collections::HashMap<u64, String>,
    next_ask: u64,
    /// The modes this one was entered from (libraries.rs `enter`, `leave`).
    stack: Vec<Mode>,
    /// Another screen opened the page shown: closing it goes back there, not to the list.
    asker: bool,
    /// The folder the file chooser last chose in.
    files_dir: Option<std::path::PathBuf>,
    /// The archive whose contents were asked for.
    install_file: Option<std::path::PathBuf>,
    /// The key being made.
    made_key: Option<String>,
    /// What the Libraries menu waits for.
    waiting_menu: Option<libraries::Waiting>,
    /// The Performance's graph, for the plugins it uses.
    graph: Value,
    /// The Catalog being read: which, and the plugins the scanner found that come with the app.
    catalog_generation: u64,
    scanned: bool,
    bundled: std::collections::BTreeMap<String, String>,
    want_scan: bool,
    /// A package or plugin was installed, removed, or updated: the shell re-runs the plugin scanner (#1008).
    want_rescan_plugins: bool,
    /// Keys still being trusted before an install is tried again.
    trusting_left: usize,
    /// The job of the package install under way, while it can be canceled.
    installing: Option<u64>,
    /// Its steps, for the modal over the screen while it runs (#986).
    install_progress: Option<install::Progress>,
    /// An archive's contents and the choices before it installs: the modal over the list (install.rs, #990).
    preinstall: Option<Box<install::Install>>,
    /// The lookups of missing plugins asked for so far (missing.rs).
    lookups: u64,
    /// The Performance whose parts and scenes are being read: its name and folder.
    importing: Option<(String, String)>,
    /// Which library items can move to a newer plugin version (RFC 0043 step 7).
    upgrades: Vec<version_plan::UpgradeInfo>,
    /// A version plan or move in progress.
    plan: Option<version_plan::PlanCtx>,
    /// The plugin ID just installed, to check for upgradeable items after a catalog install.
    catalog_just_installed: Option<String>,
    /// Sequential "Update all" batch in the Package Manager (#1037).
    update_batch: Option<catalog_flow::UpdateBatch>,
    /// True while a `plugins.removeUnused` cleanup request is in flight (#1037).
    cleaning_unused: bool,
    pub out: Vec<Out>,
}

impl Screen {
    pub fn new(ui: &Shell) -> Screen {
        Screen {
            ui: ui.as_weak(),
            b: Browser::new(ui),
            kind: Kind::Performance,
            inactive: false,
            inactive_offered: Offered::default(),
            filters: Filters::default(),
            mode: Mode::List,
            generation: 0,
            answered: 0,
            pick: None,
            plugin_pick: None,
            for_slot: None,
            sourcing: false,
            items: vec![],
            embedded: false,
            pinned: false,
            #[cfg(test)]
            row_builds: Default::default(),
            total: 0,
            tags: vec![],
            offered: Offered::default(),
            tag_colors: vec![],
            hidden: vec![],
            libraries: vec![],
            plugins: 0,
            setup: String::new(),
            tab_at: None,
            side_cursor: Cursor::new(0, 1),
            side_off: 0.,
            side_focus: false,
            side_rows: Rc::new(VecModel::default()),
            side_geo: Rc::new(VecModel::default()),
            bubbles: crate::settings::library_view().1,
            compact: crate::settings::library_view().0,
            folded: [false, false, true],
            info_on: false,
            selected: None,
            auditioning: Auditioning::default(),
            part: 0,
            job: None,
            waiting: None,
            last_opened: None,
            message: String::new(),
            asking: None,
            menu: None,
            menu_for: None,
            notice: None,
            notice_warning: String::new(),
            notice_for: None,
            active: false,
            tabs_shown: None,
            repositories: None,
            state_file: None,
            apps: Default::default(),
            to_apps: vec![],
            asked_apps: Default::default(),
            next_ask: 0,
            stack: vec![],
            asker: false,
            files_dir: None,
            install_file: None,
            made_key: None,
            waiting_menu: None,
            graph: Value::Null,
            catalog_generation: 0,
            scanned: false,
            bundled: Default::default(),
            want_scan: false,
            want_rescan_plugins: false,
            trusting_left: 0,
            installing: None,
            install_progress: None,
            preinstall: None,
            lookups: 0,
            importing: None,
            upgrades: vec![],
            plan: None,
            catalog_just_installed: None,
            update_batch: None,
            cleaning_unused: false,
            out: vec![],
        }
    }

    fn push(&mut self, request: Request, method: &'static str, params: Value) {
        self.out.push(Send { request, method, params, after: None });
    }

    fn push_after(&mut self, after: Duration, request: Request, method: &'static str, params: Value) {
        self.out.push(Send { request, method, params, after: Some(after) });
    }

    fn query(&mut self) {
        if self.plugin_pick.is_some() {
            self.show();
            return;
        }
        self.generation = self.generation.wrapping_add(1);
        if self.pick.is_some() {
            // A loading picker never shows stale items, tags or Details from the previous query.
            self.items.clear();
            self.total = 0;
            self.tags.clear();
            self.tag_colors.clear();
            self.hidden.clear();
        }
        if self.pick.as_ref().is_some_and(|p| p.filter_pending()) {
            // A filter without a value is still a filter. Wait for assets.chosen/params.get rather than list every item.
            self.show();
            return;
        }
        self.ask_list(None);
    }

    /// Asks for the list, and first, while a tag narrows it, for the tags of all it was narrowed from.
    fn ask_list(&mut self, after: Option<Duration>) {
        let params = self.query_params();
        if !self.filters.chosen.is_empty() {
            self.ask_tags(after);
        }
        self.out.push(Send { request: Request::Query(self.generation), method: "library.query", params, after });
    }

    fn ask_tags(&mut self, after: Option<Duration>) {
        let mut params = self.query_params();
        if let Some(p) = params.as_object_mut() {
            p.remove("tags");
        }
        if !self.lists_inactive() {
            params["limit"] = json!(1); // the counts are over every match; the inactive items' are counted here, from the items
        }
        self.out.push(Send { request: Request::Tags(self.generation), method: "library.query", params, after });
    }

    fn lists_inactive(&self) -> bool {
        self.kind == Kind::Inactive && self.pick.is_none()
    }

    fn query_params(&self) -> Value {
        let params = self.filters.params(self.kind);
        match &self.pick {
            Some(p) => p.query(params),
            None => params,
        }
    }

    /// The Library opened as a plugin's item picker (RFC 0052): `open` then lists the picker's type.
    pub fn pick(&mut self, pick: Pick) {
        self.forget_list();
        self.pick = Some(pick);
        self.b.turns = true;
    }

    /// The Library opened to choose what a block is imported from: `open` then lists the Performances or the Sounds.
    pub fn source(&mut self) {
        self.sourcing = true;
        if self.kind == Kind::Inactive {
            self.kind = Kind::Performance;
        }
    }

    pub fn sourcing(&self) -> bool {
        self.sourcing
    }

    /// Whether the screen is a plugin's item picker.
    pub fn picking(&self) -> Option<&Pick> {
        self.pick.as_ref()
    }

    /// The Library opened as the universal plugin picker (#1010): local search, sidebar category/vendor filters, recent first.
    pub fn pick_plugin(&mut self, pick: PluginPick) {
        self.forget_list();
        self.plugin_pick = Some(pick);
        self.b.turns = true;
    }

    /// Whether the screen is the universal plugin picker.
    pub fn picking_plugin(&self) -> Option<&PluginPick> {
        self.plugin_pick.as_ref()
    }

    /// Updates the universal plugin picker's list when the background plugin scanner finishes.
    pub fn set_plugins(&mut self, found: &[crate::scan::Plugin]) {
        if let Some(pp) = self.plugin_pick.as_mut() {
            pp.set_plugins(found.to_vec());
            self.show();
        }
    }

    /// The Library opened over the Setlist to choose a Performance for a slot: its list, search, sidebar and Details as they
    /// are, the Performances alone, and a press chooses.
    pub fn pick_for_slot(&mut self) {
        self.for_slot = Some(std::mem::replace(&mut self.kind, Kind::Performance));
        self.forget_list();
    }

    /// Whether it is open over the Setlist for a slot.
    pub fn picking_for_slot(&self) -> bool {
        self.for_slot.is_some()
    }

    /// The name of an item listed.
    pub fn name_of(&self, id: &str) -> String {
        self.items.iter().find(|i| i.id == id).map_or(String::new(), |i| i.name.clone())
    }

    /// The list, its filters and what it was narrowed by dropped: the Library's own and a picker's are not each other's, and
    /// a late answer fills neither.
    fn forget_list(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.answered = 0;
        self.filters = Filters::default();
        self.items.clear();
        self.total = 0;
        self.tags.clear();
        self.offered = Offered::default();
        self.tag_colors.clear();
        self.hidden.clear();
        self.selected = None;
    }

    /// The filter parameter's value changed while the picker is open: the list is asked again for it.
    pub fn refit(&mut self, value: i64) {
        let Some(p) = self.pick.as_mut() else { return };
        let Some(field) = p.filter.clone() else { return };
        if p.fits.as_ref().is_some_and(|(_, v)| *v == value) {
            return;
        }
        // None -> Some is the recovery from an unknown filter value, not a reason to leave the old query in place.
        p.fits = Some((field, value));
        self.query();
        self.show();
    }

    /// The choice playing now changed while the picker is open (`assets.chosen` answered again). The hash distinguishes
    /// revisions with the same id; a newly reported filter value also releases a pending filtered query.
    pub fn set_chosen(&mut self, id: String, sha256: String, filter_value: Option<i64>) {
        let Some(p) = self.pick.as_mut() else { return };
        let choice_changed = p.chosen != id || p.chosen_hash != sha256;
        let mut filter_changed = false;
        if let (Some(field), Some(value)) = (p.filter.clone(), filter_value) {
            let wanted = (field, value);
            if p.fits.as_ref() != Some(&wanted) {
                p.fits = Some(wanted);
                filter_changed = true;
            }
        }
        if !choice_changed && !filter_changed {
            return;
        }
        p.chosen = id;
        p.chosen_hash = sha256;
        if filter_changed {
            self.query();
        }
        self.show();
    }

    /// The screen opens: what it lists, which libraries are installed, what is installing.
    pub fn open(&mut self) {
        self.mode = Mode::List;
        self.preinstall = None;
        self.stack.clear();
        self.tab_at = None;
        self.side_focus = false;
        self.side_cursor = Cursor::new(0, 1);
        self.b.reset();
        if self.plugin_pick.is_none() {
            self.connected();
        }
    }

    /// Connected while it shows: what it lists asked, as nothing `open` asked before was sent.
    pub fn connected(&mut self) {
        self.query();
        self.push(Request::Libraries, "library.libraries", json!({}));
        self.push(Request::Plugins, "packages.installed", json!({}));
        self.push(Request::Setup, "packages.preinstalled", json!({}));
        self.push(Request::Compat, "plugins.compatibilityReport", json!({"open": false}));
        self.look_inactive();
    }

    /// Asks whether any item is inactive (a picker never lists them).
    fn look_inactive(&mut self) {
        if self.pick.is_none() {
            self.push(Request::Inactive, "library.query", Filters::default().params(Kind::Inactive));
        }
    }

    /// The kinds with a tab: the inactive items' only while there are some.
    fn kinds(&self) -> &'static [Kind] {
        const WITH_INACTIVE: [Kind; 3] = [Kind::Performance, Kind::Sound, Kind::Inactive];
        if self.inactive && !self.sourcing { &WITH_INACTIVE } else { &Kind::ALL }
    }

    /// How many plugin packages are installed (`packages.installed`), as Home's line counts them.
    pub fn plugins(&self) -> usize {
        self.plugins
    }

    /// The kind shown, and the screen's own state when the engine was asked something that no longer matters.
    pub fn show_page(&mut self, page: usize) {
        if matches!(self.mode, Mode::Catalog(_)) {
            self.tab_at = None;
            self.catalog_tab(page);
            return self.show();
        }
        let Some(kind) = self.kinds().get(page).copied().filter(|_| self.pick.is_none() && self.plugin_pick.is_none() && self.for_slot.is_none()) else { return self.show() };
        self.tab_at = None;
        if kind != self.kind {
            // The tags chosen for another kind are cleared (LibraryPane.cpp `showKind`).
            self.filters.chosen.clear();
            // Nor are the old tab's tags and libraries offered while the engine reads the new one's (#896, #925).
            self.tags.clear();
            self.offered = Offered::default();
            self.kind = kind;
            self.side_cursor = Cursor::new(0, 1);
            self.b.reset_cursor();
            self.query();
        }
        self.show();
    }

    pub fn at_top(&self) -> bool {
        if self.tabs_visible() {
            self.tab_at == Some(0)
        } else {
            self.b.at_top()
        }
    }

    fn tabs_visible(&self) -> bool {
        matches!(self.mode, Mode::List | Mode::Catalog(_))
    }

    /// The tabs of the mode shown: the kinds, or the Catalog's four; and the one chosen.
    fn tab_names(&self) -> Vec<String> {
        match &self.mode {
            Mode::List if self.pick.is_some() => self.pick.iter().map(|p| p.label.clone()).collect(),
            Mode::List if self.plugin_pick.is_some() => self.plugin_pick.iter().map(|p| p.label.clone()).collect(),
            Mode::List if self.for_slot.is_some() => vec![self.kind.plural().to_string()],
            Mode::List => self.kinds().iter().map(|k| k.plural().to_string()).collect(),
            Mode::Catalog(c) => c.tab_names(),
            _ => vec![],
        }
    }

    fn tab_current(&self) -> usize {
        match &self.mode {
            Mode::Catalog(c) => c.view,
            _ if self.pick.is_some() || self.plugin_pick.is_some() || self.for_slot.is_some() => 0,
            _ => self.kinds().iter().position(|k| *k == self.kind).unwrap_or(0),
        }
    }

    /// The bar's title: the Library, the kind, and the list or the item open in it.
    pub fn path(&self) -> Vec<String> {
        if self.for_slot.is_some() {
            return vec!["Setlist".into(), "Choose a Performance".into()];
        }
        if let Some(pp) = &self.plugin_pick {
            return vec!["Plugins".into(), pp.title.clone()];
        }
        let mut path = vec!["Library".to_string()];
        if let (Some(p), Mode::List) = (&self.pick, &self.mode) {
            path.push(format!("Choose {}", p.label));
            return path;
        }
        if self.sourcing {
            path.push("Import a block from".into());
            return path;
        }
        match &self.mode {
            Mode::List => path.push(self.kind.plural().to_string()),
            Mode::Edit(d) => path.extend([self.kind.plural().to_string(), format!("Edit {}", if d.name.is_empty() { "Untitled" } else { &d.name })]),
            Mode::Files(f) => path.extend([self.kind.plural().to_string(), f.title.clone()]),
            Mode::Export(e) => path.extend([self.kind.plural().to_string(), format!("Export {}", if e.name.is_empty() { "Untitled" } else { &e.name })]),
            Mode::ExportLibrary(_) => path.extend([self.kind.plural().to_string(), "Export library".into()]),
            Mode::Import(i) => path.extend([self.kind.plural().to_string(), format!("Import from {}", if i.name.is_empty() { "Untitled" } else { &i.name })]),
            Mode::Catalog(_) => path.push("Packages".into()),
            Mode::Missing(_) => path.push("Missing plugins".into()),
        }
        path
    }

    pub fn hidden(&mut self) {
        self.active = false;
        self.drop_preinstall();
        self.b.hidden();
        self.tab_at = None;
        self.side_focus = false;
        self.mode = Mode::List;
        self.menu = None;
        self.menu_for = None;
        self.asking = None;
        self.stack.clear();
        self.asker = false;
        self.waiting_menu = None;
        self.sourcing = false;
        let for_slot = self.for_slot.take();
        if self.pick.take().is_some() || self.plugin_pick.take().is_some() || for_slot.is_some() {
            self.b.turns = false;
            self.forget_list();
        }
        self.kind = for_slot.unwrap_or(self.kind);
    }

    pub fn shown(&mut self) {
        self.active = true;
        self.b.install();
        self.show();
    }

    fn say(&mut self, text: impl Into<String>) {
        self.message = text.into();
        if self.active {
            self.b.say(&self.message);
        }
    }

    // ---- what is shown ----

    /// An item's detail as the reference's row writes it: its tags and description, behind what is said first.
    /// Its tags and states (what the row's value says) and, apart, its description (which the row gives room last).
    fn detail(&self, item: &Item) -> String {
        let sep = "  ·  ";
        let mut detail = item.tags.join(sep);
        let first = |what: &str, detail: String| if detail.is_empty() { what.to_string() } else { format!("{what}{sep}{detail}") };
        if item.inactive() {
            detail = first(item::NEEDS_PLUGIN, detail);
        } else if !item.library.is_empty() {
            detail = first("Locked", detail);
        }
        if item.id == self.auditioning.id && !item.id.is_empty() {
            detail = first("Auditioning", detail);
        }
        detail
    }

    fn tag_color(&self, tag: &str) -> Option<slint::Color> {
        self.tag_colors.iter().find(|(t, _)| t == tag).and_then(|(_, c)| color(c))
    }

    /// Whether the list is empty with nothing narrowing it, and its one row leads to the Catalog.
    fn offers_catalog(&self) -> bool {
        self.total == 0 && !self.filters.narrowed() && !self.sourcing
    }

    /// The Library's list has had no answer since it was opened: at start it is refused as busy until the last Performance
    /// is open, and it is not empty until an answer says so (#944).
    fn unlisted(&self) -> bool {
        self.pick.is_none() && self.plugin_pick.is_none() && self.answered == 0
    }

    /// The number of rows without constructing any of their contents.
    fn row_count(&self) -> usize {
        if self.mode == Mode::List {
            if let Some(pp) = &self.plugin_pick {
                if pp.scanning && pp.plugins.is_empty() {
                    return 1;
                }
                return pp.filtered(&self.filters.search).len();
            }
            if self.pick.is_some() {
                return 1 + if self.answered != self.generation { 1 } else { self.items.len() };
            }
            if self.unlisted() {
                return 1;
            }
            return self.items.len() + usize::from(self.offers_catalog() && self.for_slot.is_none());
        }
        self.rows().len()
    }

    /// One row, built on demand. List rows are the virtualized path: a frame asks for only its visible page.
    fn row(&self, at: usize) -> Option<(Row, SettingData)> {
        #[cfg(test)]
        self.row_builds.set(self.row_builds.get() + 1);
        if self.mode != Mode::List {
            return self.rows().into_iter().nth(at);
        }
        let row = |label: String, value: String, kind: i32| SettingData { label: label.into(), value: value.into(), kind, ..Default::default() };
        if let Some(pp) = &self.plugin_pick {
            if pp.scanning && pp.plugins.is_empty() {
                return (at == 0).then(|| (Row::Loading, SettingData { busy: true, fluid: true, ..row("Finding plugins…".into(), String::new(), 2) }));
            }
            let list = pp.filtered(&self.filters.search);
            let p = list.get(at)?;
            let mut parts: Vec<&str> = Vec::new();
            if pp.recent.iter().any(|r| r == &p.id) {
                parts.push("Recent");
            }
            if pp.kind == PluginKind::All {
                parts.push(PluginKind::category_of(p).singular());
            }
            if !p.vendor.is_empty() {
                parts.push(&p.vendor);
            }
            let fmt = PluginKind::format_of(p);
            let detail = if fmt.is_empty() { p.id.clone() } else { format!("{fmt}  ·  {}", p.id) };
            return Some((Row::Item(at), SettingData { fluid: true, detail: detail.into(), ..row(p.name.clone(), parts.join("  ·  "), 2) }));
        }
        if let Some(p) = &self.pick {
            if at == 0 {
                let builtin = format!("{}, built in{}", p.none, if p.chosen.is_empty() { ", playing now" } else { "" });
                return Some((Row::Builtin, SettingData {
                    on: p.chosen.is_empty(),
                    fluid: true,
                    value: if p.chosen.is_empty() { "Playing".into() } else { Default::default() },
                    status: "Built in".into(),
                    accessible: builtin.into(),
                    ..row(p.none.clone(), String::new(), 2)
                }));
            }
            if self.answered != self.generation {
                return (at == 1).then(|| (Row::Loading, SettingData { busy: true, fluid: true, ..row("Loading…".into(), String::new(), 2) }));
            }
            let i = at.checked_sub(1)?;
            let item = self.items.get(i)?;
            let playing = !p.chosen.is_empty() && item.id == p.chosen && item.hash == p.chosen_hash;
            return Some((Row::Item(i), SettingData { on: playing, fluid: true, detail: item.description.as_str().into(), value: if playing { "Playing".into() } else { self.detail(item).into() }, ..row(item.title().into(), String::new(), 2) }));
        }
        if self.unlisted() {
            return (at == 0).then(|| (Row::Loading, SettingData { busy: true, fluid: true, ..row("Loading…".into(), String::new(), 2) }));
        }
        if let Some(item) = self.items.get(at) {
            let tint = color(&item.color);
            return Some((Row::Item(at), SettingData { tint: tint.unwrap_or_default(), tinted: tint.is_some(), detail: item.description.as_str().into(), warn: !item.unfit.is_empty(), star: item.favorite, off: item.inactive(), accessible: if item.inactive() { format!("{}, {}", item.title(), item::NEEDS_PLUGIN).into() } else { Default::default() }, reason: item.unfit.as_str().into(), fluid: true, busy: self.opening_name().is_some() && self.job.as_ref().is_some_and(|j| j.id == item.id), ..row(item.title().into(), self.detail(item), 2) }));
        }
        // Nothing of the kind and nothing narrowing it: a way to the Catalog (LibraryPane.cpp: "Browse the Catalog").
        (at == self.items.len() && self.offers_catalog()).then(|| (Row::Browse, row("Browse the Catalog".into(), String::new(), 2)))
    }

    fn row_kind(&self, at: usize) -> Option<Row> {
        if self.mode == Mode::List {
            return self.row(at).map(|r| r.0);
        }
        self.rows().get(at).map(|r| r.0)
    }

    fn rows(&self) -> Vec<(Row, SettingData)> {
        if self.mode == Mode::List {
            return (0..self.row_count()).filter_map(|at| self.row(at)).collect();
        }
        let row = |label: String, value: String, kind: i32| SettingData { label: label.into(), value: value.into(), kind, ..Default::default() };
        match &self.mode {
            Mode::List => vec![],
            Mode::Import(i) => i.rows().into_iter().enumerate().map(|(k, r)| (Row::Page(k), r)).collect(),
            Mode::Catalog(c) => c.rows().into_iter().enumerate().map(|(i, r)| (Row::Page(i), r)).collect(),
            Mode::Missing(m) => m.rows().into_iter().enumerate().map(|(k, r)| (Row::Page(k), r)).collect(),
            Mode::Files(f) => f.rows().into_iter().enumerate().map(|(i, r)| (Row::Page(i), r)).collect(),
            Mode::Export(e) => e.rows().into_iter().enumerate().map(|(k, r)| (Row::Page(k), r)).collect(),
            Mode::ExportLibrary(w) => w.rows().into_iter().enumerate().map(|(k, r)| (Row::Page(k), r)).collect(),
            Mode::Edit(d) => {
                let shown = |s: &str| if s.is_empty() { "none ›".to_string() } else { format!("{s} ›") };
                vec![
                    (Row::EditName, row("Name".into(), shown(&d.name), 2)),
                    (Row::EditDescription, row("Description".into(), shown(&d.description), 2)),
                    (Row::EditTags, row("Tags".into(), shown(&d.tags), 2)),
                    (Row::EditSave, row("Save".into(), String::new(), 2)),
                    (Row::EditCancel, row("Cancel".into(), String::new(), 2)),
                ]
            }
        }
    }

    /// What only the panel said of the item under the cursor, for the line under the list: why it does not fit this device,
    /// which library it is locked in, that it is a folder indexed in place.
    fn cursor_note(&self) -> String {
        let Some(item) = self.cursor_item().and_then(|i| self.items.get(i)) else { return String::new() };
        let mut parts = Vec::new();
        if !item.unfit.is_empty() {
            parts.push(format!("Does not fit this device: {}", item.unfit));
        }
        if item.inactive() {
            parts.push(item::NEEDS_PLUGIN.to_string());
        }
        if !item.own() {
            parts.push(format!("Locked: {}", self.filters.source_name(&item.library, &self.libraries)));
        }
        if item.in_place {
            parts.push("A folder indexed in place".to_string());
        }
        parts.join("  ·  ")
    }

    /// The item the cursor is on.
    fn cursor_item(&self) -> Option<usize> {
        let at = self.b.cursor.at?;
        match self.row_kind(at)? {
            Row::Item(i) => Some(i),
            _ => None,
        }
    }

    fn info(&self) -> Vec<InfoLine> {
        let head = |t: &str| InfoLine { head: true, text: t.into(), ..Default::default() };
        let line = |t: String| InfoLine { head: false, text: t.into(), ..Default::default() };
        match &self.mode {
            Mode::Import(i) => return i.info(),
            Mode::Catalog(c) => return c.info_at(self.b.cursor.at),
            Mode::Missing(m) => return m.info(),
            Mode::Files(f) => return f.info(),
            Mode::Export(e) => return e.info(),
            Mode::ExportLibrary(w) => return w.info(),
            _ => {}
        }
        let mut lines = Vec::new();
        if let Some(pp) = &self.plugin_pick {
            let list = pp.filtered(&self.filters.search);
            let shown = self.cursor_item().and_then(|i| list.get(i).copied()).or_else(|| list.first().copied());
            if let Some(p) = shown {
                let cat = PluginKind::category_of(p);
                lines.push(head(cat.singular()));
                lines.push(line(p.name.clone()));
                if !p.vendor.is_empty() {
                    lines.push(line(format!("Vendor: {}", p.vendor)));
                }
                lines.push(line(format!("Category: {}", cat.singular())));
                let fmt = PluginKind::format_of(p);
                if !fmt.is_empty() {
                    lines.push(line(format!("Format: {fmt}")));
                }
                lines.push(line(format!("ID: {}", p.id)));
                if !p.path.is_empty() {
                    lines.extend(wrap(&p.path, INFO_WIDTH).into_iter().map(line));
                }
            }
            lines.push(head("Plugins"));
            if pp.scanning && pp.plugins.is_empty() {
                lines.push(line("Finding plugins…".into()));
            } else {
                lines.push(line(format!("{} of {} plugins", list.len(), pp.total_for_kind())));
                if list.is_empty() {
                    lines.push(line("Nothing matches".into()));
                }
            }
            return lines;
        }
        // The item the cursor is on; with the cursor on the filters row, the one chosen before, else the first: what the panel
        // shows follows the cursor and moving it asks for nothing (looking is not an edit).
        let shown = self.cursor_item().and_then(|i| self.items.get(i)).or_else(|| self.selected.as_ref().and_then(|s| self.items.iter().find(|i| i.id == *s))).or_else(|| self.items.first());
        if let (Mode::List, Some(item)) = (&self.mode, shown) {
            let noun = self.pick.as_ref().map_or(self.kind.singular(), |p| p.label.as_str());
            lines.push(head(noun));
            lines.push(line(item.title().into()));
            if item.favorite {
                lines.push(line("\u{2605} Favorite".into()));
            }
            if !item.tags.is_empty() {
                lines.push(line(item.tags.join(", ")));
            }
            lines.extend(wrap(&item.description, INFO_WIDTH).into_iter().map(line));
            let from = if item.own() { "My own".to_string() } else { format!("Locked: {}", self.filters.source_name(&item.library, &self.libraries)) };
            lines.push(line(from));
            if item.inactive() {
                lines.push(line(item::NEEDS_PLUGIN.into()));
            }
            if item.in_place {
                lines.push(line("A folder indexed in place".into()));
            }
            if !item.unfit.is_empty() {
                lines.push(head("Does not fit this device"));
                lines.extend(wrap(&item.unfit, INFO_WIDTH).into_iter().map(line));
            }
            if self.job.as_ref().is_some_and(|j| j.id == item.id) {
                lines.push(head("Opening"));
            }
            if item.id == self.auditioning.id {
                lines.push(head("Auditioning"));
            }
        }
        if self.pick.is_some() {
            lines.push(head("Picker"));
            if self.answered != self.generation {
                lines.push(line("Loading choices…".into()));
            } else {
                lines.push(line(format!("{} of {} Choices", self.items.len(), self.total)));
                if self.total == 0 {
                    lines.push(line("Nothing matches".into()));
                }
            }
        } else {
            lines.push(head("Library"));
            match &self.mode {
                Mode::List if self.unlisted() => lines.push(line(format!("Loading {}…", self.kind.plural()))),
                Mode::List => {
                    lines.push(line(format!("{} of {}", self.items.len(), count(self.total, self.kind))));
                    if self.total == 0 && !self.filters.narrowed() && !self.setup.is_empty() {
                        lines.extend(wrap(&self.setup, INFO_WIDTH).into_iter().map(line));
                    } else if self.total == 0 && !self.filters.narrowed() {
                        lines.extend(wrap(&empty_saying(self.kind, self.plugins), INFO_WIDTH).into_iter().map(line));
                    } else if self.total == 0 {
                        lines.push(line("Nothing matches".into()));
                    }
                }
                _ => lines.push(line(self.kind.plural().into())),
            }
            if !self.setup.is_empty() && self.total != 0 {
                lines.extend(wrap(&self.setup, INFO_WIDTH).into_iter().map(line));
            }
        }
        lines
    }

    /// The text in the search box: the list's, or the Catalog's.
    fn search_text(&self) -> &str {
        match &self.mode {
            Mode::Catalog(c) => &c.search,
            _ => &self.filters.search,
        }
    }

    /// How many stops the row under the top bar has for the cursor: each tab, the search box, and its cross when it has text.
    fn head_stops(&self) -> usize {
        self.tab_names().len() + 1 + usize::from(!self.search_text().is_empty()) + if self.mode == Mode::List { 3 } else { usize::from(matches!(self.mode, Mode::Catalog(_))) }
    }

    /// The Package Manager's Install .olib... is the last stop of the row (#991).
    fn olib_stop(&self) -> Option<usize> {
        matches!(self.mode, Mode::Catalog(_)).then(|| self.head_stops() - 1)
    }

    /// The panel's button is the last stop of the row, in the kinds' list.
    fn info_stop(&self) -> Option<usize> {
        (self.mode == Mode::List).then(|| self.head_stops() - 1)
    }

    /// Compact is the stop before it, the sidebar's view (bubbles or lines) the one before that.
    fn compact_stop(&self) -> Option<usize> {
        (self.mode == Mode::List).then(|| self.head_stops() - 2)
    }

    fn view_stop(&self) -> Option<usize> {
        (self.mode == Mode::List).then(|| self.head_stops() - 3)
    }

    /// Compact rows and entries, or as they were.
    pub fn toggle_compact(&mut self) {
        self.compact = !self.compact;
        let _ = crate::settings::keep_library_view(self.compact, self.bubbles);
        self.side_off = 0.;
        self.show();
    }

    /// The sidebar as bubbles, or as lines again.
    pub fn toggle_bubbles(&mut self) {
        self.bubbles = !self.bubbles;
        let _ = crate::settings::keep_library_view(self.compact, self.bubbles);
        self.side_off = 0.;
        self.show();
    }

    /// The panel shown, or the sidebar again.
    pub fn toggle_info(&mut self) {
        self.info_on = !self.info_on;
        self.side_focus = false;
        self.show();
    }

    fn show_tabs(&mut self) {
        let Some(ui) = self.ui.upgrade().filter(|_| self.active) else { return };
        let set = match &self.mode {
            Mode::List if self.pick.is_some() => 3,
            Mode::List if self.plugin_pick.is_some() => 6,
            Mode::List if self.for_slot.is_some() => 5,
            Mode::List if self.inactive && !self.sourcing => 4,
            Mode::List => 1,
            Mode::Catalog(_) => 2,
            _ => 0,
        };
        let n = self.tab_names().len();
        let stop = self.tab_at.filter(|_| self.tabs_visible());
        let catalog = matches!(self.mode, Mode::Catalog(_));
        let action = self.offer_shown().and_then(|o| catalog_flow::action_of(&o)).unwrap_or_default().to_string();
        let state = (set, self.tab_current(), stop, self.search_text().to_string(), self.mode == Mode::List, self.info_on, self.tab_names(), action);
        if self.tabs_shown.as_ref() == Some(&state) {
            return;
        }
        let was = self.tabs_shown.replace(state.clone());
        let lib = ui.global::<LibraryState>();
        lib.set_side_on(state.4 || catalog);
        lib.set_olib(catalog);
        lib.set_olib_cursor(stop.is_some() && stop == self.olib_stop());
        ui.global::<crate::PartState>().set_action(state.7.as_str().into());
        if was.map(|w| (w.0, w.6)) != Some((state.0, state.6.clone())) {
            let names: Vec<String> = self.tab_names();
            let tabs::Abbreviated { heading, shorts } = tabs::abbreviate(&names);
            let labels: Vec<TabLabel> = shorts
                .into_iter()
                .map(|short| {
                    let (top, bottom) = tabs::two_lines(&short);
                    TabLabel { short: short.into(), top: top.into(), bottom: bottom.into() }
                })
                .collect();
            lib.set_pages(ModelRc::new(VecModel::from(names.iter().map(|n| n.as_str().into()).collect::<Vec<slint::SharedString>>())));
            lib.set_page_labels(ModelRc::new(VecModel::from(labels)));
            lib.set_page_heading(heading.into());
        }
        lib.set_page(state.1 as i32);
        lib.set_page_cursor(stop.filter(|s| *s < n).map_or(-1, |c| c as i32));
        lib.set_header(self.tabs_visible());
        lib.set_list_only(state.4);
        lib.set_popup(self.for_slot.is_some());
        lib.set_search(state.3.as_str().into());
        lib.set_search_cursor(stop == Some(n));
        lib.set_clear_cursor(stop.is_some_and(|s| s == n + 1 && !state.3.is_empty()));
        lib.set_view_cursor(stop.is_some() && stop == self.view_stop());
        lib.set_compact_cursor(stop.is_some() && stop == self.compact_stop());
        lib.set_info_on(state.5);
        lib.set_info_cursor(stop.is_some() && stop == self.info_stop());
    }

    /// The line under the list counts the items (LibraryPane.cpp: "N Performances"): row k is item k.
    fn view_line(&self) -> String {
        let shown = self.b.cursor.whole();
        let (from, to) = (shown.start + 1, shown.end);
        if self.unlisted() {
            return "Loading…".into();
        }
        if let Some(pp) = &self.plugin_pick {
            if pp.scanning && pp.plugins.is_empty() {
                return "Finding plugins…".into();
            }
            let count = pp.filtered(&self.filters.search).len();
            return if to >= from {
                format!("Plugins {from}–{to} of {count}")
            } else if count == 0 {
                "No matching plugins".into()
            } else {
                String::new()
            };
        }
        let loading = self.pick.is_some() && self.answered != self.generation;
        let (noun, count) = if self.pick.is_some() { ("Choices", if loading { 2 } else { self.items.len() + 1 }) } else { (self.kind.plural(), self.items.len()) };
        let text = if to >= from { format!("{noun} {from}–{to} of {count}") } else { String::new() };
        let text = if self.total > self.items.len() as u64 { format!("{text}, {} in all", self.total) } else { text };
        // With the panel hidden, what it would say that nothing else does follows the line while the cursor is on the row.
        let note = self.cursor_note();
        if note.is_empty() || self.info_on { text } else { format!("{text}   ·   {note}") }
    }

    /// The list, the tabs and the panel, each row set only when it changed.
    pub fn show(&mut self) {
        self.keep_chosen();
        self.show_tabs();
        self.show_preinstall();
        if !self.active {
            return;
        }
        if !self.side_visible() {
            self.side_focus = false;
        }
        if self.tab_at.is_some() || self.side_focus {
            self.b.cursor = self.b.cursor.clear();
        }
        if self.tab_at.is_some() {
            self.side_focus = false;
        }
        self.show_side();
        let noun = match self.mode {
            Mode::List if self.pick.is_some() => "Choices",
            Mode::List if self.plugin_pick.is_some() => "Plugins",
            Mode::List => self.kind.plural(),
            Mode::Edit(_) => "Fields",
            Mode::Files(_) => "Files",
            Mode::Import(_) => "Choices",
            Mode::Catalog(_) => "Packages",
            Mode::Export(_) | Mode::ExportLibrary(_) | Mode::Missing(_) => "Choices",
        };
        let info = self.info();
        let title = self.path().last().cloned().unwrap_or_default();
        if self.mode == Mode::List {
            let count = self.row_count();
            if let Some(cursor) = self.b.cursor_for(count) {
                let range = cursor.range();
                let at = cursor.at;
                let editing = self.b.editing;
                let rows = (range.start..range.end).map(|i| {
                    let mut data = self.row(i).map(|r| r.1).unwrap_or_default();
                    data.cursor = at == Some(i);
                    data.editing = editing && at == Some(i);
                    data
                }).collect();
                self.b.cursor = cursor;
                let view = self.view_line();
                self.b.show_prepared("", &title, view, count, cursor, rows, info);
            }
        } else {
            let rows: Vec<SettingData> = self.rows().into_iter().map(|r| r.1).collect();
            self.b.show("", &title, noun, rows, info);
        }
        let message = self.message.clone();
        self.b.say(&message);
    }

    /// The modal of the choices before an archive installs (#990), open while there are some and the screen shows.
    fn show_preinstall(&mut self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let state = ui.global::<crate::PreinstallState>();
        let Some(i) = self.preinstall.as_deref().filter(|_| self.active) else {
            state.set_open(false);
            return;
        };
        let lines = |l: Vec<InfoLine>| ModelRc::new(VecModel::from(l));
        let needs: Vec<crate::PreinstallNeed> = i.needs_shown().into_iter().map(|n| crate::PreinstallNeed { name: n.name.as_str().into(), detail: n.detail.as_str().into(), state: n.state.as_str().into(), badge: n.badge().into() }).collect();
        let (note, warn) = i.note();
        state.set_title(i.title().into());
        state.set_subtitle(i.subtitle().into());
        state.set_destination(!i.package());
        state.set_own(i.own);
        state.set_helper(i.helper().into());
        state.set_warnings(lines(i.warnings()));
        state.set_contents_head(i.contents_head().into());
        state.set_rows(ModelRc::new(VecModel::from(i.rows())));
        state.set_needs_head(format!("Dependencies ({})", i.needs.len()).into());
        state.set_needs(ModelRc::new(VecModel::from(needs)));
        state.set_details(lines(i.details()));
        state.set_note(note.into());
        state.set_note_warn(warn);
        state.set_install_label(i.install_label().into());
        state.set_cursor(match i.focused() {
            Some(install::Choice::Own) => 0,
            Some(install::Choice::Locked) => 1,
            Some(install::Choice::Cancel) => 3,
            Some(install::Choice::Install) => 4,
            _ => 2,
        });
        state.set_first(i.first as i32);
        state.set_open(true);
    }

    /// The choices before an archive installs put away unanswered: the screen left or the engine lost (#990).
    pub fn drop_preinstall(&mut self) {
        self.preinstall = None;
        self.show_preinstall();
    }

    /// The choices before an archive installs, while they are asked (#990).
    pub fn preinstall(&self) -> Option<&install::Install> {
        self.preinstall.as_deref()
    }

    /// The dial, the knobs and the keys over the choices: they walk its stops, a press presses one, Back cancels.
    fn preinstall_act(&mut self, action: Action) -> Outcome {
        let (per_view, most_first) = self.ui.upgrade().map_or((1, 0), |ui| {
            let state = ui.global::<crate::PreinstallState>();
            (state.get_per_view().max(1) as usize, state.get_most_first().max(0) as usize)
        });
        let pressed = self.preinstall.as_mut().and_then(|i| i.act(action, per_view, most_first));
        self.preinstall_did(pressed)
    }

    /// A stop of the choices touched: the destination (`own`), a row of the list, Cancel or Install.
    pub fn preinstall_tap(&mut self, what: install::Tap) -> Outcome {
        let pressed = self.preinstall.as_mut().and_then(|i| {
            let stops = i.choices();
            let want = match what {
                install::Tap::Own(true) => Some(install::Choice::Own),
                install::Tap::Own(false) => Some(install::Choice::Locked),
                install::Tap::Row(k) => i.content().get(k).copied(),
                install::Tap::Cancel => Some(install::Choice::Cancel),
                install::Tap::Install => Some(install::Choice::Install),
            };
            let at = stops.iter().position(|c| Some(*c) == want)?;
            i.press(at)
        });
        self.preinstall_did(pressed)
    }

    fn preinstall_did(&mut self, pressed: Option<install::Choice>) -> Outcome {
        let outcome = match pressed {
            Some(install::Choice::Install) => {
                self.install_chosen();
                Outcome::Stay
            }
            Some(install::Choice::Cancel) => {
                self.preinstall = None;
                self.for_asker(Outcome::Stay)
            }
            _ => Outcome::Stay,
        };
        self.show();
        outcome
    }

    // ---- the top bar ----

    fn acts(&self) -> Vec<Act> {
        let mut acts = vec![Act::Audition];
        if !self.auditioning.id.is_empty() {
            acts.push(Act::Keep);
        }
        acts.extend([Act::Options, Act::Install, Act::Libraries]);
        if self.installing.is_some() {
            acts.push(Act::Cancel);
        }
        acts
    }

    /// The screen's actions on the top bar.
    pub fn bar_tools(&self) -> Vec<Tool> {
        if matches!(self.mode, Mode::Catalog(_)) {
            return self.catalog_acts();
        }
        // A picker has no actions: nothing is auditioned, edited or installed from it.
        if self.mode != Mode::List || self.pick.is_some() || self.plugin_pick.is_some() || self.for_slot.is_some() || self.sourcing {
            return vec![];
        }
        let target = self.target().is_some() || self.tag_under_cursor().is_some();
        self.acts()
            .into_iter()
            .map(|a| match a {
                Act::Audition => Tool { label: if self.auditioning.id.is_empty() { "Audition" } else { "Stop" }.into(), enabled: !self.auditioning.id.is_empty() || self.can_audition(), on: !self.auditioning.id.is_empty(), icon: if self.auditioning.id.is_empty() { crate::topbar::icon::PLAY } else { crate::topbar::icon::STOP } },
                Act::Keep => Tool::new("Keep"),
                Act::Options => Tool { label: "Options".into(), enabled: target, on: false, icon: 0 },
                Act::Install => Tool::new("Install..."),
                Act::Libraries => Tool::new("Libraries..."),
                Act::Cancel => Tool::new("Cancel install"),
            })
            .collect()
    }

    /// The bar's "More" has New Performance: on the list of Performances, not while something is picked from it.
    pub fn offers_new(&self) -> bool {
        self.kind == Kind::Performance && !self.bar_tools().is_empty()
    }

    /// The line under the list.
    pub fn said(&self) -> &str {
        &self.message
    }

    /// Does bar action `i`.
    pub fn tool(&mut self, i: usize) -> Outcome {
        if matches!(self.mode, Mode::Catalog(_)) {
            self.catalog_tool(i);
            self.show();
            return Outcome::Stay;
        }
        let Some(act) = self.acts().get(i).copied().filter(|_| self.pick.is_none() && self.plugin_pick.is_none() && self.for_slot.is_none() && !self.sourcing) else { return Outcome::Stay };
        match act {
            Act::Audition => self.audition_toggle(),
            Act::Keep => self.stop_audition(true),
            Act::Options => {
                if let Some(tag) = self.tag_under_cursor() {
                    self.tag_menu(&tag);
                } else if let Some(id) = self.target() {
                    self.item_menu(&id);
                }
            }
            Act::Install => self.install_menu(),
            Act::Libraries => self.libraries_menu_start(),
            Act::Cancel => self.cancel_install(),
        }
        self.show();
        Outcome::Stay
    }

    /// The item Options is about: the one under the cursor, else the one last pressed (a tap leaves no cursor).
    fn target(&self) -> Option<String> {
        if self.mode != Mode::List || self.side_focus {
            return None;
        }
        self.cursor_item().and_then(|i| self.items.get(i)).map(|i| i.id.clone()).or_else(|| self.selected.clone().filter(|s| self.items.iter().any(|i| i.id == *s)))
    }

    // ---- what the engine answers ----

    /// An answer. True when the Performance changed under the screen (the shell reads it again).
    pub fn reply(&mut self, request: Request, result: Result<Value, Error>) -> bool {
        // What the screen reads by itself, refused as busy, is no message: asked again in a moment, as the list below (#920).
        if result.as_ref().is_err_and(|e| e.code == BUSY) {
            let method = match request {
                Request::Libraries => "library.libraries",
                Request::Plugins => "packages.installed",
                Request::Setup => "packages.preinstalled",
                Request::Audition(open::Aud::Get) => "audition.get",
                _ => "",
            };
            if !method.is_empty() {
                self.push_after(Duration::from_millis(500), request, method, json!({}));
                return false;
            }
        }
        let changed = match request {
            Request::Query(generation) => {
                match result {
                    Ok(r) if generation == self.generation => {
                        self.answered = generation;
                        self.listed(&r)
                    }
                    Err(e) if e.code == BUSY && generation == self.generation => {
                        // The engine is busy with a load: the list is asked again in a moment (the JUCE pane's timer).
                        self.generation += 1;
                        self.ask_list(Some(Duration::from_millis(500)));
                    }
                    Err(e) if e.code != 0 && generation == self.generation => {
                        self.answered = generation;
                        self.say(crate::client::refusal(&e))
                    }
                    _ => {}
                }
                false
            }
            Request::Tags(generation) => {
                match result {
                    Ok(r) if generation == self.generation => self.tags = self.tags_of(&r),
                    Err(e) if e.code == BUSY && generation == self.generation => self.ask_tags(Some(Duration::from_millis(500))),
                    _ => {}
                }
                false
            }
            Request::Inactive => {
                if let Ok(r) = result {
                    // shortcut: seen among the first 1000 items by name (`library.query`'s most); a larger library needs a filter in the engine.
                    let items: Vec<Item> = r["items"].as_array().into_iter().flatten().filter_map(Item::from_json).filter(Item::inactive).collect();
                    self.inactive = !items.is_empty();
                    // The engine has no kind for them: what they come from and are tagged with is read off them.
                    self.inactive_offered = Offered {
                        sources: items.iter().map(|i| if i.library.is_empty() { "mine".to_string() } else { i.library.clone() }).collect(),
                        tags: items.into_iter().flat_map(|i| i.tags).collect(),
                    };
                    if !self.inactive && self.kind == Kind::Inactive {
                        self.show_page(0); // their plugins came, or they went
                    } else if self.kind == Kind::Inactive && self.pick.is_none() {
                        self.offer(self.inactive_offered.clone());
                    }
                }
                false
            }
            Request::Libraries => {
                if let Ok(r) = result {
                    self.libraries = r["libraries"].as_array().into_iter().flatten().filter_map(|l| Some(Installed { id: l["id"].as_str()?.to_string(), name: l["name"].as_str().unwrap_or_default().to_string(), items: l["items"].as_u64().unwrap_or(0) })).collect();
                    // A library uninstalled while it was chosen: everything shows (LibraryPane.cpp `timerCallback`).
                    let source = self.filters.source.clone();
                    if !source.is_empty() && source != "mine" && !self.libraries.iter().any(|l| l.id == source) {
                        self.filters.source.clear();
                        self.query();
                    }
                }
                false
            }
            Request::Plugins => {
                if let Ok(r) = &result {
                    self.plugins = r["packages"].as_array().into_iter().flatten().filter(|p| p["kind"] == "plugin").count();
                }
                // Read again after a job: the Package Manager's rows follow what is installed now.
                if let (Mode::Catalog(c), Ok(_)) = (&self.mode, &result) {
                    let g = c.generation();
                    self.pkg_reply(catalog_flow::Req::Installed(g), result);
                    true
                } else {
                    false
                }
            }
            Request::Setup => {
                self.setup_read(result);
                false
            }
            Request::Open(step) => self.opened(step, result),
            Request::Setlist(step) => self.setlisted(step, result),
            Request::Lib(r) => {
                self.lib_reply(r, result);
                false
            }
            Request::Job(job) => self.job_reply(job, result),
            Request::Pkg(r) => self.pkg_reply(r, result),
            Request::Audition(what) => self.auditioned(what, result),
            Request::Do(what) => self.done(what, result),
            Request::Compat => {
                if let Ok(r) = result {
                    self.upgrades = version_plan::parse_compat(&r);
                    if let Some(id) = self.catalog_just_installed.take() {
                        if let Some(upgrade) = self.upgrades.iter().find(|u| u.id == id).cloned() {
                            let n = upgrade.items.len();
                            self.notice = Some((
                                format!("Update sounds using {} {}?", upgrade.name, upgrade.to),
                                format!("{n} items use an older version."),
                                vec!["Update".into(), "Not now".into()],
                            ));
                            self.notice_for = Some(NoticeFor::CatalogUpgrade(upgrade));
                        }
                    }
                }
                false
            }
            Request::VersionStart => {
                match result {
                    Ok(r) => {
                        if let Some(job) = r["job"].as_u64() {
                            if let Some(plan) = self.plan.as_mut() {
                                plan.job = job;
                            }
                            self.push_after(Duration::from_millis(200), Request::VersionPoll(job), "versions.job", json!({"job": job}));
                        }
                    }
                    Err(e) => {
                        self.say(e.message);
                        self.plan = None;
                    }
                }
                false
            }
            Request::VersionPoll(_job) => {
                match result {
                    Ok(r) => self.version_polled(&r),
                    Err(e) => {
                        self.say(e.message);
                        self.plan = None;
                    }
                }
                false
            }
        };
        self.show();
        changed
    }

    /// The libraries and tags to offer. One chosen that nothing of this kind has is let go: it would list nothing (#925).
    fn offer(&mut self, offered: Offered) {
        self.offered = offered;
        if self.filters.keep_offered(&self.offered) {
            self.query();
        }
    }

    /// A list the engine gave.
    fn listed(&mut self, r: &Value) {
        // The cursor stays on the item it was on, by its ID, wherever the new list has it (LibraryPane.cpp `timerCallback`).
        let on = self.cursor_item().and_then(|i| self.items.get(i)).map(|i| i.id.clone());
        self.items = r["items"].as_array().into_iter().flatten().filter_map(Item::from_json).collect();
        self.total = r["total"].as_u64().unwrap_or(self.items.len() as u64);
        if self.lists_inactive() {
            // The engine gave every kind: the inactive ones are kept.
            self.items.retain(Item::inactive);
            self.total = self.items.len() as u64;
        }
        if self.filters.chosen.is_empty() {
            self.tags = self.tags_of(r); // with one chosen these are its matches' alone: `Request::Tags` brings the rest
        }
        if self.lists_inactive() {
            self.offer(self.inactive_offered.clone());
        } else {
            self.offer(Offered::from_json(r));
        }
        self.tag_colors = r["tagColors"].as_array().into_iter().flatten().filter_map(|t| Some((t["tag"].as_str()?.to_string(), t["color"].as_str().unwrap_or_default().to_string()))).collect();
        self.hidden = r["hiddenTags"].as_array().into_iter().flatten().filter_map(Value::as_str).map(String::from).collect();
        if let (Some(id), Mode::List) = (on, &self.mode) {
            if let Some(at) = self.items.iter().position(|i| i.id == id).and_then(|i| {
                let at = i + usize::from(self.pick.is_some());
                (self.row_kind(at) == Some(Row::Item(i))).then_some(at)
            }) {
                self.b.cursor.at = Some(at);
            }
        }
        // The row last pressed stays what Options is about while it is listed.
        if self.selected.as_ref().is_some_and(|s| !self.items.iter().any(|i| i.id == *s)) {
            self.selected = None;
        }
    }

    /// The tags an answer counts; of the inactive items' tab, where the engine gave every kind, the inactive ones' alone.
    fn tags_of(&self, r: &Value) -> Vec<(String, u64)> {
        let mut tags: Vec<(String, u64)> = r["tags"].as_array().into_iter().flatten().filter_map(|t| Some((t["tag"].as_str()?.to_string(), t["count"].as_u64().unwrap_or(0)))).collect();
        if self.lists_inactive() {
            let items: Vec<Item> = r["items"].as_array().into_iter().flatten().filter_map(Item::from_json).filter(Item::inactive).collect();
            for (tag, n) in &mut tags {
                *n = items.iter().filter(|i| i.tags.contains(tag)).count() as u64;
            }
            tags.retain(|t| t.1 > 0);
        }
        tags
    }

    /// The line while the packages that come with the release install, from `packages.preinstalled`.
    fn setup_read(&mut self, result: Result<Value, Error>) {
        let Ok(r) = result else { return };
        let running = r["state"] == "running";
        let error = r["error"].as_str().unwrap_or_default();
        let was = !self.setup.is_empty();
        self.setup = if running {
            "Setting up the instruments that come with Oscairn…".into()
        } else {
            error.to_string()
        };
        if running {
            // Asked again each second while it runs, and not otherwise: nothing wakes at rest.
            self.push_after(Duration::from_secs(1), Request::Setup, "packages.preinstalled", json!({}));
        } else if was {
            self.query(); // what it installed, listed
        }
        if running && self.message.is_empty() {
            let s = self.setup.clone();
            self.say(s);
        } else if !running && self.message == "Setting up the instruments that come with Oscairn…" {
            self.say("");
        }
    }

    // ---- the keys, a press and a tap ----

    fn press(&mut self, at: usize) -> Outcome {
        let Some(row) = self.row_kind(at) else { return Outcome::Stay };
        match row {
            Row::Item(i) if self.plugin_pick.is_some() => {
                return self
                    .plugin_pick
                    .as_ref()
                    .and_then(|pp| pp.filtered(&self.filters.search).get(i).copied().cloned())
                    .map_or(Outcome::Stay, Outcome::PickedPlugin);
            }
            Row::Item(i) if self.pick.is_some() || self.for_slot.is_some() => return self.items.get(i).map_or(Outcome::Stay, |i| Outcome::Picked(i.id.clone(), i.hash.clone())),
            Row::Item(i) if self.sourcing => return self.items.get(i).map_or(Outcome::Stay, |i| Outcome::Source(i.title().to_string(), i.path.clone())),
            Row::Builtin => return Outcome::Picked(String::new(), String::new()),
            Row::Loading => {}
            Row::Item(i) => return self.item_pressed(i),
            Row::Browse => self.catalog_open(catalog_flow::AVAILABLE),
            Row::Page(i) => return self.page_press(i),
            Row::EditName => return self.ask(Asking::EditName),
            Row::EditDescription => return self.ask(Asking::EditDescription),
            Row::EditTags => return self.ask(Asking::EditTags),
            Row::EditSave => self.edit_save(),
            Row::EditCancel => {
                self.mode = Mode::List;
                self.b.reset_cursor();
            }
        }
        Outcome::Stay
    }

    /// A row of the page a mode shows (files, install, export).
    fn page_press(&mut self, at: usize) -> Outcome {
        match &self.mode {
            Mode::Files(_) => return self.files_press(at),
            Mode::Import(_) => self.import_press(at),
            Mode::Missing(_) => return self.missing_press(at),
            Mode::Catalog(_) => self.catalog_press(at),
            Mode::Export(_) => self.export_press(at),
            Mode::ExportLibrary(_) => return self.export_library_press(at),
            _ => {}
        }
        Outcome::Stay
    }

    fn handle(&mut self, nav: Nav) -> Outcome {
        let outcome = match nav {
            Nav::Press(at) => self.press(at),
            Nav::Pane(by) => {
                self.b.scroll_info(by.signum());
                Outcome::Stay
            }
            Nav::Back => self.back_one(),
            Nav::Dial(..) | Nav::None => Outcome::Stay,
        };
        let outcome = self.for_asker(outcome);
        self.show();
        outcome
    }

    /// The last page of what another screen opened is closed: back to that screen.
    fn for_asker(&mut self, outcome: Outcome) -> Outcome {
        if self.asker && self.mode == Mode::List && outcome == Outcome::Stay {
            self.asker = false;
            return Outcome::Back;
        }
        outcome
    }

    /// Back from anywhere on the screen: up a level, else out of it.
    pub fn back(&mut self) -> Outcome {
        let outcome = self.back_one();
        let outcome = self.for_asker(outcome);
        self.show();
        outcome
    }

    fn back_one(&mut self) -> Outcome {
        self.tab_at = None;
        match self.mode {
            Mode::List => Outcome::Back,
            Mode::Edit(_) => {
                self.mode = Mode::List;
                self.b.reset_cursor();
                Outcome::Stay
            }
            Mode::Files(_) | Mode::Export(_) | Mode::ExportLibrary(_) | Mode::Import(_) | Mode::Catalog(_) | Mode::Missing(_) => {
                self.leave();
                Outcome::Stay
            }
        }
    }

    /// The cursor goes down from the row under the top bar to the list.
    fn leave_head(&mut self) {
        self.tab_at = None;
        self.b.cursor = self.b.cursor.moved(0);
    }

    /// The row under the top bar has the cursor: the dial walks its stops (the tabs, the search box, its cross) and leaves
    /// for the list past the last, left and right walk them, down leaves for the list.
    fn act_head(&mut self, action: Action, at: usize) -> Outcome {
        let last = self.head_stops().saturating_sub(1);
        match action {
            Action::Move { pane: None | Some(0), by } => {
                let to = at as i64 + i64::from(by);
                if to > last as i64 {
                    self.leave_head();
                } else {
                    self.tab_at = Some(to.max(0) as usize);
                }
            }
            Action::Arrow { dx, dy } => {
                if dy > 0 {
                    self.leave_head();
                } else if dx != 0 {
                    self.tab_at = Some((at as i64 + i64::from(dx)).clamp(0, last as i64) as usize);
                }
            }
            Action::End(by) => self.tab_at = Some(if by < 0 { 0 } else { last }),
            Action::Confirm(_) => return self.head_press(at),
            _ => {}
        }
        self.show();
        Outcome::Stay
    }

    /// A press on stop `at` of the row under the top bar.
    fn head_press(&mut self, at: usize) -> Outcome {
        let n = self.tab_names().len();
        if at < n {
            self.show_page(at);
            self.tab_at = Some(at);
        } else if at == n {
            return self.ask_search();
        } else if Some(at) == self.olib_stop() {
            self.tab_at = Some(at);
            self.import_file();
        } else if Some(at) == self.info_stop() {
            self.toggle_info();
            self.tab_at = Some(at);
        } else if Some(at) == self.view_stop() {
            self.toggle_bubbles();
            self.tab_at = Some(at);
        } else if Some(at) == self.compact_stop() {
            self.toggle_compact();
            self.tab_at = Some(at);
        } else {
            self.clear_search();
            self.tab_at = Some(n);
        }
        self.show();
        Outcome::Stay
    }

    /// The search box tapped or pressed: the text is asked for on the keyboard.
    pub fn ask_search(&mut self) -> Outcome {
        if let Mode::Catalog(c) = &self.mode {
            self.asking = Some(Asking::CatalogSearch);
            return Outcome::Prompt("Search the Catalog by name, tag or publisher".into(), c.search.clone());
        }
        if self.mode != Mode::List {
            return Outcome::Stay;
        }
        self.asking = Some(Asking::Search);
        if let Some(pp) = &self.plugin_pick {
            return Outcome::Prompt(format!("Search {}", pp.label), self.filters.search.clone());
        }
        let what = self.pick.as_ref().map_or_else(|| self.kind.plural().to_string(), |p| p.label.clone());
        Outcome::Prompt(format!("Search the {what}"), self.filters.search.clone())
    }

    /// The cross in the search box: the text goes and the list is whole again.
    pub fn clear_search(&mut self) {
        if let Mode::Catalog(c) = &mut self.mode {
            c.search.clear();
        } else if !self.filters.search.is_empty() {
            self.filters.search.clear();
            self.query();
        }
        self.b.reset_cursor();
        self.show();
    }

    /// What the screen's first and last knobs do here (issue #473).
    pub fn knobs(&self) -> [&'static str; 2] {
        let [list, info] = self.b.knobs();
        // The right knob is the list's, but for the open detail panel's; the left one the sidebar's where it shows.
        [if self.side_visible() { "↕" } else { list }, if self.info_on { info } else { list }]
    }

    pub fn act(&mut self, action: Action) -> Outcome {
        if self.preinstall.is_some() {
            return self.preinstall_act(action);
        }
        if let (Some(at), true) = (self.tab_at, self.tabs_visible()) {
            return self.act_head(action, at);
        }
        if self.side_focus && self.side_visible() {
            return self.act_side(action);
        }
        // Left (and the left knob) is the sidebar's.
        let left = matches!(action, Action::Arrow { dx, .. } if dx < 0) || matches!(action, Action::Move { pane: Some(0), .. });
        if left && self.side_visible() {
            // The first step shows the cursor on the sidebar's first line, as the first step into a list shows it on the first row:
            // one counted step, one line (it was two, the one that went in and the one that moved).
            self.enter_side();
            self.show();
            return Outcome::Stay;
        }
        // Moving up out of the first row reaches the row under the top bar.
        let up = matches!(action, Action::Move { pane: None | Some(0), by } if by < 0) || matches!(action, Action::Arrow { dy, .. } if dy < 0);
        if up && self.tabs_visible() && matches!(self.b.cursor.at, Some(0)) {
            self.b.cursor = self.b.cursor.clear();
            self.tab_at = Some(self.tab_current());
            self.show();
            return Outcome::Stay;
        }
        // The right knob under the screen is the list's, as the dial is (the left knob the sidebar's): pane 1 moves
        // the list cursor and the view follows, like the jog wheel. With the detail panel shown it scrolls the panel (A14).
        let action = match action {
            Action::Move { pane: Some(1), by } if !self.info_on => Action::Move { pane: None, by },
            other => other,
        };
        let nav = self.b.nav(action);
        self.handle(nav)
    }

    pub fn tap(&mut self, row: i32) -> Outcome {
        self.tab_at = None;
        self.side_focus = false;
        let nav = self.b.tap(row);
        // In the Package Manager a tap shows the package in the panel; its button does the action.
        let nav = if matches!(self.mode, Mode::Catalog(_)) { Nav::None } else { nav };
        self.handle(nav)
    }

    pub fn scroll_to(&mut self, first: i32) {
        self.b.scroll_to(first.max(0) as usize);
        self.show();
    }

    pub fn scroll_info(&mut self, by: i32) {
        self.b.scroll_info(by as i64);
        self.show();
    }

    pub fn step_row(&mut self, _row: i32, _by: i32) {}

    /// A tab tapped: its kind shown.
    pub fn tap_page(&mut self, page: usize) {
        self.show_page(page);
    }

    // ---- text ----

    fn ask(&mut self, what: Asking) -> Outcome {
        let (title, text) = match (&what, &self.mode) {
            (Asking::EditName, Mode::Edit(d)) => ("Name".to_string(), d.name.clone()),
            (Asking::EditDescription, Mode::Edit(d)) => ("Description".to_string(), d.description.clone()),
            (Asking::EditTags, Mode::Edit(d)) => ("Tags, separated by commas".to_string(), d.tags.clone()),
            _ => return Outcome::Stay,
        };
        self.asking = Some(what);
        Outcome::Prompt(title, text)
    }

    /// The keyboard's text, after Done.
    pub fn entered(&mut self, text: &str) {
        match self.asking.take() {
            Some(Asking::Search) => {
                self.filters.search = text.trim().to_string();
                self.b.reset_cursor();
                self.query();
            }
            Some(Asking::EditName) => {
                if let Mode::Edit(d) = &mut self.mode {
                    d.name = text.trim().to_string();
                }
            }
            Some(Asking::EditDescription) => {
                if let Mode::Edit(d) = &mut self.mode {
                    d.description = text.trim().to_string();
                }
            }
            Some(Asking::EditTags) => {
                if let Mode::Edit(d) = &mut self.mode {
                    d.tags = text.trim().to_string();
                }
            }
            Some(Asking::CatalogSearch) => {
                if let Mode::Catalog(c) = &mut self.mode {
                    c.search = text.trim().to_string();
                }
                self.b.reset_cursor();
            }
            Some(Asking::SaveName) => self.save_named(text.trim()),
            Some(other) => self.text_entered(other, text),
            None => {}
        }
        self.show();
    }

    pub fn not_entered(&mut self) {
        if self.asking.take() == Some(Asking::SaveName) {
            self.save_canceled();
        }
        self.show();
    }

    /// The question about unsaved changes left by going to another screen: as canceled, so the next opening does not wait on it.
    pub fn not_answered(&mut self) {
        if self.notice_for == Some(NoticeFor::SaveFirst) {
            self.notice_for = None;
            self.save_canceled();
        }
    }

    /// Whether `request` is a long one: the engine may take seconds, and the musician waits on it.
    pub fn waits(request: &Request) -> bool {
        match request {
            Request::Job(job) => !matches!(job.kind, jobs::Kind::InstallPoll(_)), // a question while a download runs, which Cancel ends
            _ => matches!(request, Request::Open(open::Step::Prepare | open::Step::Load | open::Step::Estimate | open::Step::Save) | Request::Audition(open::Aud::Start | open::Aud::Stop(_)) | Request::Do(Do::NewPart(_))),
        }
    }

    /// The menu the screen has ready, to open over it.
    pub fn take_menu(&mut self) -> Option<(String, Vec<menu::Item>)> {
        self.menu.take()
    }

    /// The install job under way that the modal over the screen shows (#986), until it ends.
    pub fn install_progress(&self) -> Option<&install::Progress> {
        self.install_progress.as_ref()
    }

    /// The question the screen has ready, to open over it: title, message and choices.
    pub fn take_notice(&mut self) -> Option<(String, String, Vec<String>)> {
        self.notice.take()
    }

    /// The warning for the notice just taken (empty: none).
    pub fn take_notice_warning(&mut self) -> String {
        std::mem::take(&mut self.notice_warning)
    }

    /// The install prompt's page shown, holding `after` back until it is answered.
    pub(crate) fn ask_apps(&mut self, after: AppsAfter, prompt: crate::apps::prompt::Prompt) {
        let page = prompt.page();
        self.notice = Some((page.title, page.message, page.choices));
        self.notice_warning = page.warning;
        self.notice_for = Some(NoticeFor::Apps(after, Box::new(prompt)));
    }

    /// The install prompt's page answered: the next page, the install again with the person's yes, or nothing installed.
    fn apps_answer(&mut self, after: AppsAfter, mut prompt: crate::apps::prompt::Prompt, choice: Option<usize>) {
        use crate::apps::prompt::Answer;
        match prompt.answer(choice) {
            Answer::Next(_) => self.ask_apps(after, prompt),
            Answer::Confirmed { grant, accept } => match after {
                AppsAfter::Catalog(ctx) => self.install_package(catalog_flow::Ctx { grant: crate::apps::prompt::merged(&ctx.grant, grant), accept: ctx.accept || accept, ..ctx }),
                AppsAfter::AddPart(ctx) => self.add_package_part(catalog_flow::AddPartCtx { grant: crate::apps::prompt::merged(&ctx.grant, grant), ..ctx }),
                AppsAfter::Archive(mut params) => {
                    params["grant"] = crate::apps::prompt::merged(&params["grant"], grant);
                    if accept {
                        params["acceptUnsignedCode"] = json!(true);
                    }
                    self.start_job(jobs::Kind::Install, "library.install", params, "Installing...");
                }
            },
            Answer::Declined => {
                if let AppsAfter::Catalog(ctx) = after {
                    if self.update_batch.is_some() {
                        self.update_batch_fail(format!("{}: app permissions declined", ctx.id));
                        return;
                    }
                }
                self.say("Nothing installed.");
                self.missing_next(false);
            }
        }
    }

    /// A new connection: the engine may be playing an item this UI, just started, knows nothing of.
    pub fn ask_audition(&mut self) {
        self.push(Request::Audition(open::Aud::Get), "audition.get", json!({}));
    }

    /// The Performance's changes come from the engine (`graph.changed`): an audition may have ended.
    pub fn changed(&mut self) {
        if !self.auditioning.id.is_empty() {
            self.push(Request::Audition(open::Aud::Get), "audition.get", json!({}));
        }
    }

    /// The Performance the engine is opening for this screen, for the top bar's loading chip: none while the question about
    /// unsaved changes is open (nothing has been asked of the engine yet; nothing switches until it is answered).
    pub fn opening_name(&self) -> Option<String> {
        self.job.as_ref().filter(|_| self.notice_for != Some(NoticeFor::SaveFirst)).map(|j| j.name.clone())
    }

    /// Elapsed time on what the engine is busy with, said on the line under the list.
    pub fn tick(&mut self) {
        if let Some(job) = &self.job {
            let line = job.saying();
            self.say(line);
            self.show();
        }
    }

    // ---- version plan (RFC 0043 step 7) ----

    pub(super) fn start_version_plan(&mut self, upgrade: &version_plan::UpgradeInfo, scope: Value) {
        let params = version_plan::plan_params(upgrade, scope);
        self.plan = Some(version_plan::PlanCtx {
            plugin: json!({"format": &upgrade.format, "id": &upgrade.id, "version": &upgrade.version}),
            to: upgrade.to.clone(),
            name: upgrade.name.clone(),
            job: 0,
            phase: version_plan::Phase::Planning,
            movable: vec![],
            summary: version_plan::PlanSummary { sound_changes: upgrade.sound_changes.clone(), ..Default::default() },
        });
        self.push(Request::VersionStart, "versions.plan", params);
        self.say(format!("Checking {}...", upgrade.name));
    }

    fn version_polled(&mut self, result: &Value) {
        let Some(plan) = self.plan.as_mut() else { return };
        let action = match plan.phase {
            version_plan::Phase::Planning => version_plan::plan_reply(plan, result),
            version_plan::Phase::Moving => version_plan::move_reply(plan, result),
            _ => return,
        };
        match action {
            version_plan::PlanAction::Poll(job) => {
                self.push_after(Duration::from_millis(200), Request::VersionPoll(job), "versions.job", json!({"job": job}));
            }
            version_plan::PlanAction::ShowPlan(title, message, choices) => {
                self.notice = Some((title, message, choices));
                self.notice_for = Some(NoticeFor::VersionPlan);
            }
            version_plan::PlanAction::Done(msg) => {
                self.say(msg);
                self.plan = None;
                self.query();
                self.push(Request::Compat, "plugins.compatibilityReport", json!({"open": false}));
            }
            version_plan::PlanAction::Failed(msg) => {
                self.say(msg);
                self.plan = None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fresh library screen on a headless window (the tests' own folders, never the user's): `Screen::new`
    /// needs a `Shell` (for its weak reference), which `crate::tests::Screen::new` builds.
    fn screen() -> (crate::tests::Screen, Screen) {
        let t = crate::tests::Screen::new();
        let s = Screen::new(&t.ui);
        (t, s)
    }

    /// The long requests the musician waits on, and the short ones that return at once.
    #[test]
    fn waits_names_the_long_requests_only() {
        for r in [
            Request::Open(open::Step::Prepare), Request::Open(open::Step::Load), Request::Open(open::Step::Estimate),
            Request::Open(open::Step::Save), Request::Audition(open::Aud::Start), Request::Audition(open::Aud::Stop(true)),
            Request::Do(Do::NewPart("Piano".into())),
            Request::Job(jobs::Job { kind: jobs::Kind::Install, method: "library.install", params: json!({}) }),
        ] {
            assert!(Screen::waits(&r), "{r:?}");
        }
        for r in [
            Request::Query(0), Request::Tags(0), Request::Inactive, Request::Libraries, Request::Plugins, Request::Setup, Request::Open(open::Step::Info),
            Request::Audition(open::Aud::Get),
            Request::Job(jobs::Job { kind: jobs::Kind::InstallPoll(1), method: "library.install", params: json!({}) }),
            Request::Setlist(setlist::Step::Find(setlist::Add { id: "a".into(), name: "A".into(), current: None })),
            Request::Lib(libraries::Req::Folders),
            Request::Pkg(catalog_flow::Req::Installed(0)), Request::Do(Do::Favorite), Request::Do(Do::Edit("x".into())),
            Request::Do(Do::Copy("x".into(), true)), Request::Do(Do::Delete("x".into())), Request::Do(Do::Tag),
            Request::Compat, Request::VersionStart, Request::VersionPoll(1),
        ] {
            assert!(!Screen::waits(&r), "{r:?}");
        }
    }

    /// `library.query`'s answer: an empty list, a `total` of the wrong type, an item without an id, a tag
    /// counted as a string, and a `tagColors`/`hiddenTags` that are not arrays or hold non-strings: none panic,
    /// and each odd field is shown as best it can be.
    #[test]
    fn listed_survives_odd_answers() {
        let (_ui, mut s) = screen();
        // A `total` of the wrong type is not read: the list shows the items it was given.
        let odd: Value = json!({"total":"seven","tags":[],"tagColors":{},"hiddenTags":7});
        assert!(!s.reply(Request::Query(0), Ok(odd)));
        assert_eq!((s.items.len(), s.total, s.tags.len(), s.tag_colors.len(), s.hidden.len()), (0, 0, 0, 0, 0));

        // An item without an id is not listed. A tag without a string name is dropped,
        // a count of the wrong type reads as 0.
        let odd: Value = json!({"items":[{}, {"id":"x"}],"total":2,
            "tags":[{"tag":"soft","count":3},{"count":1},{"tag":5}],
            "tagColors":[{"tag":"hard","color":"#111"},{"color":"#222"}],
            "hiddenTags":["slow", 4]});
        s.reply(Request::Query(0), Ok(odd));
        assert_eq!(s.items.len(), 1); // {} no id dropped
        assert_eq!(s.items[0].id, "x");
        assert_eq!((s.tags.len(), s.hidden.len()), (1, 1));
        assert_eq!((s.tags[0].0.as_str(), s.tags[0].1), ("soft", 3));
        // The entry without a `tag` is dropped; the one with it is kept.
        assert_eq!(s.tag_colors.len(), 1);
        assert_eq!((s.tag_colors[0].0.as_str(), s.tag_colors[0].1.as_str()), ("hard", "#111"));
    }

    /// Before the first list comes back, also while it is refused as busy, the screen says Loading, not "0"; an empty
    /// answer is the first to say empty, and a later query keeps what was listed (#944).
    #[test]
    fn the_list_loads_calmly_until_its_first_answer() {
        let (_ui, mut s) = screen();
        let says = |s: &Screen| s.info().iter().map(|l| l.text.to_string()).collect::<Vec<_>>().join("\n");
        let loading = |s: &Screen| {
            assert_eq!((s.row_count(), s.row(0).map(|r| r.0)), (1, Some(Row::Loading)));
            assert!(says(s).contains("Loading Performances…") && !says(s).contains("0 of"), "{}", says(s));
            assert_eq!(s.view_line(), "Loading…");
        };
        loading(&s);
        s.query();
        loading(&s);
        s.out.clear();
        s.reply(Request::Query(s.generation), Err(Error { code: BUSY, message: String::new(), data: Default::default() }));
        loading(&s);
        assert!(s.out.iter().any(|o| o.method == "library.query" && o.after.is_some()), "asked again in a moment");
        s.reply(Request::Query(s.generation), Ok(json!({"items":[],"total":0})));
        assert_eq!(s.row(0).map(|r| r.0), Some(Row::Browse), "empty only once answered");
        assert!(says(&s).contains("0 of"), "{}", says(&s));
        s.query();
        assert_eq!(s.row(0).map(|r| r.0), Some(Row::Browse), "a later query does not flash Loading");
        s.reply(Request::Query(s.generation), Ok(json!({"items":[{"id":"a","name":"A"}],"total":1})));
        assert_eq!((s.row_count(), s.row(0).map(|r| r.0)), (1, Some(Row::Item(0))));
    }

    /// Unicode and very long text in an answer come through whole.
    #[test]
    fn listed_keeps_unicode_and_long_text() {
        let (_ui, mut s) = screen();
        let long = "x".repeat(5000);
        let values: Value = serde_json::json!({"items": [{"id": "é", "name": "Préset Ω", "tags": ["мф"], "favorite": true}],
            "total": 1, "tags": [], "tagColors": [], "hiddenTags": [long.clone()]});
        s.reply(Request::Query(0), Ok(values));
        assert_eq!(s.items[0].name, "Préset Ω");
        assert_eq!(s.items[0].tags, ["мф"]);
        let hidden: Vec<String> = s.hidden.clone();
        assert_eq!(hidden.len(), 1);
        assert_eq!(hidden[0], long);
    }

    /// `packages.preinstalled`: while it runs a re-read is asked in a second and the line says so; when it stops the
    /// error is the line, and a fresh stop asks nothing.
    #[test]
    fn setup_read_running_asks_again_and_stopped_shows_the_error() {
        let (_ui, mut s) = screen();
        s.setup_read(Ok(json!({"state": "running"})));
        assert_eq!(s.setup, "Setting up the instruments that come with Oscairn…");
        assert_eq!(s.out.len(), 1);
        let send = &s.out[0];
        assert_eq!(send.after, Some(Duration::from_secs(1)));
        assert!(matches!(send.request, Request::Setup));

        let (_ui, mut s) = screen();
        s.setup_read(Ok(json!({"state": "stopped", "error": "disk full"})));
        assert_eq!(s.setup, "disk full");
        assert!(s.out.is_empty());

        let (_ui, mut s) = screen();
        s.setup_read(Err(Error { code: -1, message: "unplugged".into(), data: Default::default() }));
        assert_eq!(s.setup, "");
        assert!(s.out.is_empty());
    }

    /// `packages.installed` counts only `"kind":"plugin"` packages; a non-array answer or an error counts nothing.
    #[test]
    fn plugins_count_only_plugin_packages() {
        let (_ui, mut s) = screen();
        s.reply(Request::Plugins, Ok(json!({"packages": [
            {"kind": "plugin"}, {"kind": "sound"}, {"kind": "plugin"}, {"kind": ""},
        ]})));
        assert_eq!(s.plugins(), 2);
        let (_ui, mut s) = screen();
        s.reply(Request::Plugins, Ok(json!({"packages": 3})));
        assert_eq!(s.plugins(), 0);
        s.reply(Request::Plugins, Err(Error { code: -1, message: "off".into(), data: Default::default() }));
        assert_eq!(s.plugins(), 0);
    }

    /// The row's value: tags joined with the dot, and "Locked" and "Auditioning" said before the rest, in that order.
    #[test]
    fn detail_says_the_library_and_an_audition_first() {
        let (_ui, mut s) = screen();
        let item = |tags: Vec<String>, id: &str, library: &str| Item { id: id.into(), tags, library: library.into(), ..Default::default() };
        assert_eq!(s.detail(&item(vec![], "", "")), "");
        assert_eq!(s.detail(&item(vec!["a".into(), "b".into()], "", "")), "a  ·  b");
        assert_eq!(s.detail(&item(vec![], "", "official")), "Locked");
        assert_eq!(s.detail(&item(vec!["a".into()], "", "official")), "Locked  ·  a");
        // Not being tried: the library's lock is said, and nothing is "Auditioning".
        assert_eq!(s.detail(&item(vec![], "try1", "official")), "Locked");
        s.auditioning = Auditioning { id: "try1".into(), ..Default::default() };
        assert_eq!(s.detail(&item(vec![], "try1", "")), "Auditioning");
        assert_eq!(s.detail(&item(vec!["a".into()], "try1", "")), "Auditioning  ·  a");
        assert_eq!(s.detail(&item(vec!["a".into()], "try1", "official")), "Auditioning  ·  Locked  ·  a");
        // Another item is not the one being tried.
        assert_eq!(s.detail(&item(vec!["a".into()], "other", "")), "a");
    }

    /// The bar's path: the kind, and "Untitled" for an edit of a Performance never named.
    #[test]
    fn path_names_untitled_edits() {
        let (_ui, mut s) = screen();
        assert_eq!(s.path(), ["Library", "Performances"]);
        s.mode = Mode::Edit(Draft {
            id: "p1".into(), name: String::new(), description: String::new(), tags: String::new(), color: String::new(),
        });
        assert_eq!(s.path().last().map(String::as_str), Some("Edit Untitled"));
        s.mode = Mode::Edit(Draft {
            id: "p2".into(), name: "Mine".into(), description: String::new(), tags: String::new(), color: String::new(),
        });
        assert_eq!(s.path().last().map(String::as_str), Some("Edit Mine"));
    }

    #[test]
    fn plugin_picker_shows_loading_until_scan_finishes_and_has_no_bar_tools() {
        let (_ui, mut s) = screen();
        s.pick_plugin(PluginPick::new("Add a plugin", PluginKind::All, vec![], true, vec![]));
        s.open();
        assert!(s.out.is_empty(), "plugin picker sends no library.query RPCs");
        assert!(s.bar_tools().is_empty(), "plugin picker has no Library bar tools");
        assert_eq!((s.row_count(), s.row(0).map(|r| r.0)), (1, Some(Row::Loading)));
        assert_eq!(s.view_line(), "Finding plugins…");
        s.set_plugins(&[crate::scan::Plugin {
            id: "org.oscairn.synth".into(),
            name: "Oscairn Basic Synth".into(),
            vendor: "Oscairn".into(),
            path: "/p/synth.clap".into(),
            features: vec!["instrument".into()],
        }]);
        assert_eq!((s.row_count(), s.row(0).map(|r| r.0)), (1, Some(Row::Item(0))));
        assert_eq!(s.row(0).unwrap().1.label.as_str(), "Basic Synth");
        assert_eq!(s.press(0), Outcome::PickedPlugin(crate::scan::Plugin {
            id: "org.oscairn.synth".into(),
            name: "Basic Synth".into(),
            vendor: "Oscairn".into(),
            path: "/p/synth.clap".into(),
            features: vec!["instrument".into()],
        }));
    }
}
