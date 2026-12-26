// SPDX-License-Identifier: AGPL-3.0-or-later
//! What narrows the Library's list (LibraryPane.cpp `query_`): a search text, Favorites, Recent, the library the
//! items come from and the tags chosen (all of them must match). The Library's sidebar (side.rs) chooses them; the sound
//! chooser (sounds.rs) has its own rows for the same choices, and the query they make is the same.

use super::item::Kind;
use serde_json::{json, Value};

/// An installed library: its ID, name and the number of items it holds (`library.libraries`).
#[derive(Clone, Debug, PartialEq)]
pub struct Installed {
    pub id: String,
    pub name: String,
    pub items: u64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Filters {
    pub search: String,
    pub favorites: bool,
    pub recent: bool,
    /// "" everything, "mine" the user's own, or an installed library's ID.
    pub source: String,
    /// The tags chosen: all must match.
    pub chosen: Vec<String>,
}

/// What the items of the kind listed come from and are tagged with (`library.query`'s `sources` and `typeTags`): the only
/// libraries and tags worth offering for it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Offered {
    pub sources: Vec<String>,
    pub tags: Vec<String>,
}

impl Offered {
    pub fn from_json(r: &Value) -> Offered {
        let list = |key: &str| r[key].as_array().into_iter().flatten().filter_map(Value::as_str).map(String::from).collect();
        Offered { sources: list("sources"), tags: list("typeTags") }
    }
}

impl Filters {
    /// `library.query`'s parameters for `kind`: the most it takes (1000) at a time.
    pub fn params(&self, kind: Kind) -> Value {
        let mut params = json!({"limit": 1000});
        if kind != Kind::Inactive {
            params["kind"] = json!(kind.key());
        }
        if !self.search.is_empty() {
            params["text"] = json!(self.search);
        }
        if !self.chosen.is_empty() {
            params["tags"] = json!(self.chosen);
        }
        if self.favorites {
            params["favorites"] = json!(true);
        }
        if self.recent {
            params["recent"] = json!(true);
        }
        if !self.source.is_empty() {
            params["source"] = json!(self.source);
        }
        params
    }

    /// Whether anything narrows the list.
    pub fn narrowed(&self) -> bool {
        !self.search.is_empty() || !self.chosen.is_empty() || self.favorites || self.recent || !self.source.is_empty()
    }

    pub fn source_name(&self, id: &str, libraries: &[Installed]) -> String {
        match id {
            "" => "Everything".into(),
            "mine" => "My own".into(),
            _ => libraries.iter().find(|l| l.id == id).map_or(id.to_string(), |l| l.name.clone()),
        }
    }

    /// The libraries to choose from: everything, then the user's own and each installed one that `offered` names.
    pub fn sources(&self, libraries: &[Installed], offered: &Offered) -> Vec<(String, String, Option<u64>)> {
        let mut out = vec![("mine".into(), "My own".into(), None)];
        out.extend(libraries.iter().map(|l| (l.id.clone(), l.name.clone(), Some(l.items))));
        out.retain(|(id, ..)| offered.sources.contains(id));
        out.insert(0, (String::new(), "Everything".to_string(), None));
        out
    }

    /// Lets go of a library or a tag chosen that `offered` does not name; whether there was one.
    pub fn keep_offered(&mut self, offered: &Offered) -> bool {
        let before = (self.source.len(), self.chosen.len());
        if !offered.sources.contains(&self.source) {
            self.source.clear();
        }
        self.chosen.retain(|t| offered.tags.contains(t));
        before != (self.source.len(), self.chosen.len())
    }

    /// The tags to choose from: the chosen first, then the most used (stable).
    pub fn tag_list(&self, tags: &[(String, u64)]) -> Vec<(String, u64)> {
        let mut tags = tags.to_vec();
        tags.sort_by_key(|(t, count)| (!self.chosen.contains(t), std::cmp::Reverse(*count)));
        tags
    }

    /// A tag chosen or let go.
    pub fn toggle_tag(&mut self, tag: &str) {
        match self.chosen.iter().position(|t| t == tag) {
            Some(at) => {
                self.chosen.remove(at);
            }
            None => self.chosen.push(tag.to_string()),
        }
    }
}

/// Whether a tag marks a starting point, not a sound: the word "init" or "template", or a package ID (three or more parts
/// between dots, "org.oscairn.organ"), which is what an engine's init Sound is tagged with.
pub fn is_template(tag: &str) -> bool {
    let id = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
    tag.split(|c: char| !c.is_alphanumeric()).any(|w| ["init", "template", "templates"].contains(&w.to_lowercase().as_str()))
        || (tag.split('.').count() > 2 && tag.split('.').all(|part| !part.is_empty() && part.chars().all(id)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_query_is_the_sound_choosers() {
        let mut f = Filters::default();
        assert_eq!(f.params(Kind::Sound), json!({"kind": "sound", "limit": 1000}));
        f.search = "warm".into();
        f.favorites = true;
        f.recent = true;
        f.source = "mine".into();
        f.toggle_tag("keys");
        assert_eq!(f.params(Kind::Performance), json!({"kind": "performance", "limit": 1000, "text": "warm", "tags": ["keys"], "favorites": true, "recent": true, "source": "mine"}));
        assert!(f.narrowed());
        f.toggle_tag("keys");
        assert!(f.chosen.is_empty());
    }

    #[test]
    fn tags_chosen_come_first_then_the_most_used() {
        let mut f = Filters::default();
        f.toggle_tag("pad");
        let tags = vec![("keys".to_string(), 5), ("bass".to_string(), 7), ("pad".to_string(), 1), ("lead".to_string(), 5)];
        let names: Vec<String> = f.tag_list(&tags).into_iter().map(|t| t.0).collect();
        assert_eq!(names, ["pad", "bass", "keys", "lead"]);
    }

    #[test]
    fn a_chosen_tag_comes_first_even_rare_and_nothing_chosen_is_most_used() {
        let mut f = Filters::default();
        f.toggle_tag("rare");
        let tags = vec![("hot".to_string(), 99), ("rare".to_string(), 1)];
        let names: Vec<String> = f.tag_list(&tags).into_iter().map(|t| t.0).collect();
        assert_eq!(names, ["rare", "hot"]);
        // nothing chosen: the most used lead, the ties keep their order.
        let tags = vec![("a".to_string(), 2), ("b".to_string(), 9), ("c".to_string(), 2)];
        let names: Vec<String> = Filters::default().tag_list(&tags).into_iter().map(|t| t.0).collect();
        assert_eq!(names, ["b", "a", "c"]);
        assert!(Filters::default().tag_list(&[]).is_empty(), "no tags at all lists none");
    }

    #[test]
    fn a_sources_name_is_everything_my_own_or_the_librarys() {
        let libraries = [Installed { id: "factory".into(), name: "Factory".into(), items: 40 }];
        let f = Filters::default();
        assert_eq!(f.source_name("", &libraries), "Everything");
        assert_eq!(f.source_name("mine", &libraries), "My own");
        assert_eq!(f.source_name("factory", &libraries), "Factory");
        // a source the engine no longer lists is shown by its id.
        assert_eq!(f.source_name("gone", &libraries), "gone");
    }

    #[test]
    fn the_libraries_to_choose_are_everything_my_own_then_each_installed_that_has_the_kind() {
        let f = Filters::default();
        let offered = |ids: &[&str]| Offered { sources: ids.iter().map(|s| s.to_string()).collect(), tags: vec![] };
        assert_eq!(f.sources(&[], &offered(&["mine"])), vec![
            (String::new(), "Everything".to_string(), None),
            ("mine".into(), "My own".to_string(), None),
        ]);
        let libraries = [Installed { id: "factory".into(), name: "Factory".into(), items: 40 }, Installed { id: "synths".into(), name: "Synths".into(), items: 9 }];
        assert_eq!(f.sources(&libraries, &offered(&["factory", "mine"])), vec![
            (String::new(), "Everything".to_string(), None),
            ("mine".into(), "My own".to_string(), None),
            ("factory".to_string(), "Factory".to_string(), Some(40)),
        ]);
        assert_eq!(f.sources(&libraries, &offered(&[])), vec![(String::new(), "Everything".to_string(), None)]);
    }

    #[test]
    fn a_choice_the_kind_does_not_have_is_let_go() {
        let offered = Offered { sources: vec!["factory".into()], tags: vec!["keys".into()] };
        let mut f = Filters { source: "factory".into(), chosen: vec!["keys".into()], search: "x".into(), ..Default::default() };
        assert!(!f.keep_offered(&offered));
        assert_eq!((f.source.as_str(), f.chosen.len()), ("factory", 1));
        f.toggle_tag("organ");
        assert!(f.keep_offered(&offered));
        assert_eq!((f.source.as_str(), f.chosen.join(" ").as_str(), f.search.as_str()), ("factory", "keys", "x"));
        f.source = "mine".into();
        assert!(f.keep_offered(&offered));
        assert_eq!(f.source, "");
        assert!(!Filters::default().keep_offered(&Offered::default()), "nothing chosen, nothing let go");
    }

    #[test]
    fn a_chosen_alone_narrows_and_leaves_the_other_fields_out_of_the_query() {
        assert_eq!(Filters { favorites: true, ..Default::default() }.params(Kind::Performance), json!({"kind": "performance", "limit": 1000, "favorites": true}));
        assert_eq!(Filters { source: "factory".into(), ..Default::default() }.params(Kind::Setlist), json!({"kind": "setlist", "limit": 1000, "source": "factory"}));
        assert_eq!(Filters { source: "factory".into(), chosen: vec!["keys".into()], ..Default::default() }.params(Kind::Setlist), json!({"kind": "setlist", "limit": 1000, "source": "factory", "tags": ["keys"]}));
    }

    #[test]
    fn a_starting_points_tag_is_told_from_a_musical_one() {
        for tag in ["init", "Init", "INIT patch", "template", "Templates", "org.oscairn.organ", "org.oscairn.la-perf"] {
            assert!(is_template(tag), "{tag}");
        }
        for tag in ["keys", "initial", "infinite", "contemplative", "lo-fi", "80s", "vol. 2", "a.b", "e. piano. soft", "..", ""] {
            assert!(!is_template(tag), "{tag}");
        }
    }

    #[test]
    fn anything_chosen_narrows_the_list() {
        assert!(!Filters::default().narrowed());
        assert!(Filters { search: "x".into(), ..Default::default() }.narrowed());
        assert!(Filters { recent: true, ..Default::default() }.narrowed());
        let mut f = Filters::default();
        f.toggle_tag("keys");
        assert!(f.narrowed());
    }
}
