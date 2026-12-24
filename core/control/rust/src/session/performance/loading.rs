// SPDX-License-Identifier: AGPL-3.0-or-later
//! What a Performance being opened says of itself (issue #20): its name, what the load is doing and how many of its
//! plugins are loaded. `session.status` carries it while the load runs, and each step goes out at once as
//! `performance.loading` to every connection following `status`, the one that asked for the load included. All on the
//! control thread, between two plugins: the audio thread has no part in it.

use super::super::Session;
use super::load;
use crate::json;
use std::path::Path;

/// The Performance being opened and how far it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Loading {
    pub name: String,
    /// `preparing` (what fits, room made), `plugins` (loaded and given their states), `opening` (the change itself) and,
    /// however the load ended, `done`.
    pub step: &'static str,
    /// Of its `total` plugins, those loaded with their state; it never goes down.
    pub loaded: u32,
    pub total: u32,
}

impl Loading {
    pub(crate) fn json(&self) -> String {
        format!(r#"{{"name":{},"step":"{}","loaded":{},"total":{}}}"#, json::quote(&self.name), self.step, self.loaded, self.total)
    }
}

impl Session {
    /// The Performance being opened now, if one is.
    pub fn loading(&self) -> Option<&Loading> {
        self.performance.loading.as_ref()
    }

    /// Runs `work`, which opens the Performance in `directory`, telling of it from before anything is estimated until it
    /// is over, whatever came of it. Within another (a reopen prepares and then loads) it is the outer one's. A document
    /// that cannot be read is told of only by the refusal it gets.
    pub(super) fn while_loading<R>(&mut self, directory: &str, work: impl FnOnce(&mut Self) -> R) -> R {
        let told = self.performance.loading.is_none().then(|| load::read_document(Path::new(directory)).ok()).flatten();
        let Some((info, nodes)) = told.and_then(|d| Some((load::read_info(&d).ok()?, load::array(d.member("nodes")?, 256).ok()?.len()))) else {
            return work(self);
        };
        self.performance.loading = Some(Loading { name: info.name, step: "preparing", loaded: 0, total: nodes as u32 });
        self.tell_loading();
        let result = work(self);
        self.load_step("done", 0);
        self.performance.loading = None;
        result
    }

    /// The load under way is at `step` with `loaded` plugins done; nothing when none is told of (a prepare ahead, a Sound).
    pub(super) fn load_step(&mut self, step: &'static str, loaded: usize) {
        let Some(l) = &mut self.performance.loading else { return };
        // A read made again after a worker failed counts from the first plugin; the player is not shown it going back.
        let next = Loading { name: l.name.clone(), step, loaded: l.loaded.max((loaded as u32).min(l.total)), total: l.total };
        if *l != next {
            *l = next;
            self.tell_loading();
        }
    }

    fn tell_loading(&self) {
        if let Some(l) = &self.performance.loading {
            crate::local_socket::notify_status_followers("performance.loading", &l.json());
        }
    }
}
