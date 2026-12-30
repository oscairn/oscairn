// SPDX-License-Identifier: AGPL-3.0-or-later
//! The device's item picker (RFC 0052 "The device's picker"): the Library's list screen opened for one item type over a
//! plugin's page, its tab row, search and sidebar as they are. The built-in choice is pinned as the first row of every
//! list and filter; the list is asked off the frame (`library.query` with the picker's `type`, `maxVersion` and `fits`)
//! and a calm loading row shows until it answers; the dial and the knobs move the cursor and nothing is chosen until a
//! press. Nothing is auditioned on a cursor move.

use crate::scan::Plugin;
use serde_json::{json, Value};

/// Category filter for the universal plugin picker (#1010).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PluginKind {
    #[default]
    All,
    Instrument,
    Effect,
    MidiEffect,
}

impl PluginKind {
    pub const ALL: [PluginKind; 4] = [PluginKind::All, PluginKind::Instrument, PluginKind::Effect, PluginKind::MidiEffect];

    /// Whether a scanned plugin is a MIDI / note effect (`note-effect` CLAP feature).
    pub fn is_midi_effect(p: &Plugin) -> bool {
        p.features.iter().any(|f| f == "note-effect")
    }

    /// The category of a scanned plugin.
    pub fn category_of(p: &Plugin) -> PluginKind {
        if p.is_instrument() {
            PluginKind::Instrument
        } else if Self::is_midi_effect(p) {
            PluginKind::MidiEffect
        } else {
            PluginKind::Effect
        }
    }

    /// Whether `p` matches this filter kind.
    pub fn matches(self, p: &Plugin) -> bool {
        match self {
            PluginKind::All => true,
            PluginKind::Instrument => p.is_instrument(),
            PluginKind::MidiEffect => Self::is_midi_effect(p),
            PluginKind::Effect => !p.is_instrument() && !Self::is_midi_effect(p),
        }
    }

    /// Plural heading / tab label for this category.
    pub fn plural(self) -> &'static str {
        match self {
            PluginKind::All => "Plugins",
            PluginKind::Instrument => "Instruments",
            PluginKind::Effect => "Effects",
            PluginKind::MidiEffect => "MIDI Effects",
        }
    }

    /// Sidebar label for this category.
    pub fn side_label(self) -> &'static str {
        match self {
            PluginKind::All => "All",
            PluginKind::Instrument => "Instruments",
            PluginKind::Effect => "Effects",
            PluginKind::MidiEffect => "MIDI Effects",
        }
    }

    /// Singular category name for rows and detail panel.
    pub fn singular(self) -> &'static str {
        match self {
            PluginKind::All => "Plugin",
            PluginKind::Instrument => "Instrument",
            PluginKind::Effect => "Effect",
            PluginKind::MidiEffect => "MIDI Effect",
        }
    }

    /// Format name inferred from a plugin's binary path, if recognizable.
    pub fn format_of(p: &Plugin) -> &'static str {
        if p.path.ends_with(".clap") {
            "CLAP"
        } else if p.path.ends_with(".lv2") {
            "LV2"
        } else {
            ""
        }
    }
}

/// The universal searchable plugin picker (#1010): opened in `Screen::Library` from Part Edit `+ Add` or Routing `+ Plugin`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PluginPick {
    /// Breadcrumb / header title (e.g., "Add a plugin outside the parts", "Effect after Rhodes", "Instrument").
    pub title: String,
    /// Single tab label (e.g., "Plugins", "Instruments", "Effects", "MIDI Effects").
    pub label: String,
    /// Fixed filter kind (`All` enables the sidebar Category filter; any other kind restricts to that category).
    pub kind: PluginKind,
    /// Scanned plugins (excluding Split and Join).
    pub plugins: Vec<Plugin>,
    /// True while the background plugin scanner is still running.
    pub scanning: bool,
    /// Recently added plugin IDs, most recent first.
    pub recent: Vec<String>,
    /// Active sidebar Category filter (used when `kind == PluginKind::All`).
    pub category: PluginKind,
    /// Active sidebar Vendor filter (empty = all vendors).
    pub vendor: String,
}

impl PluginPick {
    pub fn new(title: impl Into<String>, kind: PluginKind, plugins: Vec<Plugin>, scanning: bool, recent: Vec<String>) -> PluginPick {
        let mut pick = PluginPick {
            title: title.into(),
            label: kind.plural().into(),
            kind,
            plugins: Vec::new(),
            scanning,
            recent,
            category: PluginKind::All,
            vendor: String::new(),
        };
        pick.set_plugins_raw(plugins, scanning);
        pick
    }

    /// Replaces the plugin list (filtering out Split and Join and normalizing names) and updates the scanning flag.
    pub fn set_plugins(&mut self, plugins: Vec<Plugin>) {
        self.set_plugins_raw(plugins, false);
        if !self.vendor.is_empty() && !self.plugins.iter().any(|p| p.vendor == self.vendor) {
            self.vendor.clear();
        }
    }

    fn set_plugins_raw(&mut self, plugins: Vec<Plugin>, scanning: bool) {
        self.plugins = crate::scan::choices(plugins)
            .into_iter()
            .filter(|p| p.id != crate::chain::SPLIT_PLUGIN && p.id != crate::chain::JOIN_PLUGIN)
            .collect();
        self.scanning = scanning;
    }

    /// Effective category filter (the fixed kind, or the sidebar category when `kind == All`).
    pub fn active_kind(&self) -> PluginKind {
        if self.kind == PluginKind::All { self.category } else { self.kind }
    }

    /// Total number of scanned plugins eligible for this picker's fixed kind.
    pub fn total_for_kind(&self) -> usize {
        self.plugins.iter().filter(|p| self.kind.matches(p)).count()
    }

    /// Counts per category (only shown in the sidebar when `kind == All`).
    pub fn category_counts(&self) -> Vec<(PluginKind, usize)> {
        PluginKind::ALL
            .into_iter()
            .map(|k| (k, self.plugins.iter().filter(|p| k.matches(p)).count()))
            .collect()
    }

    /// Distinct non-empty vendors for the currently active category, sorted alphabetically with counts.
    pub fn vendors(&self) -> Vec<(String, usize)> {
        let active = self.active_kind();
        let mut counts: std::collections::BTreeMap<String, usize> = std::collections::BTreeMap::new();
        for p in self.plugins.iter().filter(|p| active.matches(p)) {
            if !p.vendor.is_empty() {
                *counts.entry(p.vendor.clone()).or_insert(0) += 1;
            }
        }
        counts.into_iter().collect()
    }

    /// Plugins matching the fixed kind, sidebar category/vendor filters, and search query.
    /// Empty search orders recent plugins first (then alphabetical); non-empty search orders alphabetically.
    pub fn filtered(&self, search: &str) -> Vec<&Plugin> {
        let active = self.active_kind();
        let q = search.trim().to_lowercase();
        let mut list: Vec<&Plugin> = self
            .plugins
            .iter()
            .filter(|p| active.matches(p))
            .filter(|p| self.vendor.is_empty() || p.vendor == self.vendor)
            .filter(|p| {
                q.is_empty()
                    || p.name.to_lowercase().contains(&q)
                    || p.vendor.to_lowercase().contains(&q)
                    || p.id.to_lowercase().contains(&q)
            })
            .collect();
        if q.is_empty() {
            list.sort_by(|a, b| {
                let ra = self.recent.iter().position(|r| *r == a.id).unwrap_or(usize::MAX);
                let rb = self.recent.iter().position(|r| *r == b.id).unwrap_or(usize::MAX);
                ra.cmp(&rb)
                    .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
                    .then_with(|| a.name.cmp(&b.name))
                    .then_with(|| a.id.cmp(&b.id))
            });
        } else {
            list.sort_by(|a, b| {
                a.name.to_lowercase().cmp(&b.name.to_lowercase())
                    .then_with(|| a.name.cmp(&b.name))
                    .then_with(|| a.id.cmp(&b.id))
            });
        }
        list
    }
}

/// A plugin's `item-picker` being chosen for.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Pick {
    pub node: u64,
    pub picker: String,
    pub item_type: String,
    /// The element's label (the tab's name) and its built-in name (`Oscairn` for models).
    pub label: String,
    pub none: String,
    /// 0: any.
    pub max_version: u32,
    /// The filter's field, even before its value is known. Empty when the picker has no filter.
    pub filter: Option<String>,
    /// The filter's field and its parameter's current plain value, once known.
    pub fits: Option<(String, i64)>,
    /// The item playing now, by id and content hash (both empty: the built-in): its row is lit.
    pub chosen: String,
    pub chosen_hash: String,
}

impl Pick {
    /// The Library's query made the picker's: its type in place of the kind, and its version cap and filter.
    pub fn query(&self, mut params: Value) -> Value {
        if let Some(p) = params.as_object_mut() {
            p.remove("kind");
            p.insert("type".into(), json!(self.item_type));
            if self.max_version > 0 {
                p.insert("maxVersion".into(), json!(self.max_version));
            }
            if let Some((field, value)) = &self.fits {
                p.insert("fits".into(), json!({"field": field, "value": value}));
            }
        }
        params
    }

    /// A declared filter still waiting for its value must not turn into an unfiltered query.
    pub fn filter_pending(&self) -> bool {
        self.filter.is_some() && self.fits.is_none()
    }

    /// Whether two snapshots name the same picker, independent of its current filter value.
    pub fn same_picker(&self, other: &Pick) -> bool {
        self.node == other.node
            && self.picker == other.picker
            && self.item_type == other.item_type
            && self.max_version == other.max_version
            && self.filter == other.filter
    }

    /// Whether the filter identity and value agree. An unresolved value in the request is filled in by
    /// `assets.chosen`; a known value must still match exactly (the request generation guards later changes).
    pub fn same_filter(&self, other: &Pick) -> bool {
        if self.filter != other.filter {
            return false;
        }
        match (&self.fits, &other.fits) {
            (Some(a), Some(b)) => a == b,
            (None, None) => true,
            (None, Some(_)) => self.filter.is_some(),
            (Some(_), None) => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_query_names_the_type_the_cap_and_the_filter() {
        let mut p = Pick { item_type: "org.example.reverb-model".into(), ..Pick::default() };
        assert_eq!(p.query(json!({"kind": "sound", "limit": 1000, "text": "hall"})), json!({"type": "org.example.reverb-model", "limit": 1000, "text": "hall"}));
        p.max_version = 2;
        p.fits = Some(("mode".into(), 4));
        assert_eq!(p.query(json!({"kind": "sound", "limit": 1000})), json!({"type": "org.example.reverb-model", "limit": 1000, "maxVersion": 2, "fits": {"field": "mode", "value": 4}}));
    }

    #[test]
    fn plugin_pick_filters_by_kind_category_vendor_search_and_orders_recent_first() {
        let p = |id: &str, name: &str, vendor: &str, feat: &str, path: &str| Plugin {
            id: id.into(),
            name: name.into(),
            vendor: vendor.into(),
            path: path.into(),
            features: if feat.is_empty() { vec![] } else { vec![feat.into()] },
        };
        let plugins = vec![
            p("org.oscairn.split", "Split", "Oscairn", "", "/p/split.clap"),
            p("org.oscairn.join", "Join", "Oscairn", "", "/p/join.clap"),
            p("org.acme.piano", "Grand Piano", "Acme", "instrument", "/p/piano.clap"),
            p("org.oscairn.synth", "Oscairn Basic Synth", "Oscairn", "instrument", "/p/synth.clap"),
            p("org.oscairn.reverb", "Hall Reverb", "Oscairn", "audio-effect", "/p/reverb.lv2"),
            p("org.acme.arp", "Step Arp", "Acme", "note-effect", "/p/arp.clap"),
        ];
        let mut pick = PluginPick::new(
            "Add a plugin",
            PluginKind::All,
            plugins,
            false,
            vec!["org.oscairn.reverb".into()],
        );
        // Split and Join are excluded; recent plugin comes first when search is empty, then alphabetical.
        let names = |pick: &PluginPick, q: &str| pick.filtered(q).into_iter().map(|p| p.name.clone()).collect::<Vec<_>>();
        assert_eq!(names(&pick, ""), ["Hall Reverb", "Basic Synth", "Grand Piano", "Step Arp"]);
        assert_eq!(pick.category_counts(), [
            (PluginKind::All, 4),
            (PluginKind::Instrument, 2),
            (PluginKind::Effect, 1),
            (PluginKind::MidiEffect, 1),
        ]);
        assert_eq!(pick.vendors(), [("Acme".into(), 2), ("Oscairn".into(), 2)]);
        // Search matches by name, vendor, or ID (case-insensitive) and orders alphabetically.
        assert_eq!(names(&pick, "acme"), ["Grand Piano", "Step Arp"]);
        assert_eq!(names(&pick, "org.oscairn.synth"), ["Basic Synth"]);
        assert_eq!(names(&pick, "reverb"), ["Hall Reverb"]);
        // Sidebar category filter narrows to Instruments.
        pick.category = PluginKind::Instrument;
        assert_eq!(names(&pick, ""), ["Basic Synth", "Grand Piano"]);
        // Sidebar vendor filter narrows further.
        pick.vendor = "Acme".into();
        assert_eq!(names(&pick, ""), ["Grand Piano"]);
        // Format inference.
        assert_eq!(PluginKind::format_of(pick.filtered("")[0]), "CLAP");
        pick.category = PluginKind::Effect;
        pick.vendor.clear();
        assert_eq!(PluginKind::format_of(pick.filtered("")[0]), "LV2");
    }
}
