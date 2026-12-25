// SPDX-License-Identifier: AGPL-3.0-or-later
//! The neighbors of the slot playing, loaded while it plays so that going to one only switches (issue 475, RFC 0021): the next
//! slot, the previous, then outward. After each switch the engine is asked for one more at a time (`performance.prepare`, the
//! nearest first), so a slot pressed meanwhile waits behind one of them at most, until one does not fit beside what plays; the
//! engine gives the farthest up first when it needs the memory. The slots it holds ready show the warm icon, as it reports them.

use super::*;

/// How many slots each way are asked for: the next and the previous, then two more, as far as the memory goes.
const NEAR: usize = 3;

#[derive(Default)]
pub(super) struct Ahead {
    /// The neighbors' folders, nearest first; those before `first` could not be read; `asked` of the rest were asked for.
    near: Vec<String>,
    first: usize,
    asked: usize,
    /// A `performance.prepare` is not answered yet.
    preparing: bool,
    /// A switch was made here: an edit that changes the neighbors prepares the new ones.
    begun: bool,
    /// The folders the engine said it holds ready, the open Performance's too.
    warm: HashSet<String>,
    /// The engine was asked what it holds since it connected (it may have prepared them for a UI before this one).
    known: bool,
    /// What the engine last said its prepared entries take (`memory.state`): a change is one given up or made.
    memory: (u64, bool),
}

impl Screen {
    fn folder(&self, index: usize) -> Option<&str> {
        let slot = self.setlist.as_ref()?.slot(index)?;
        self.performances.get(&slot.id).map(|p| p.path.as_str()).filter(|p| !p.is_empty())
    }

    pub(super) fn is_warm(&self, index: usize) -> bool {
        self.folder(index).is_some_and(|f| self.ahead.warm.contains(f))
    }

    /// The folders of the slots around the one playing, nearest first, the next before the previous: each once, none that
    /// does not open.
    fn neighbors(&self) -> Vec<String> {
        let (Some(s), Some(current)) = (self.setlist.as_ref(), self.current) else { return vec![] };
        let (playing, mut near) = (self.folder(current), vec![]);
        let mut at = [(Some(current), 1), (Some(current), -1)];
        for _ in 0..NEAR {
            for (i, by) in &mut at {
                *i = std::iter::successors(s.step(*i, *by).filter(|_| i.is_some()), |i| s.step(Some(*i), *by)).find(|i| self.folder(*i).is_some());
                if let Some(folder) = i.and_then(|i| self.folder(i)).filter(|f| Some(*f) != playing && !near.iter().any(|n| n == f)) {
                    near.push(folder.to_string());
                }
            }
        }
        near
    }

    pub(super) fn ahead_connected(&mut self) {
        self.ahead = Ahead::default();
    }

    /// Another Performance is open: the engine let the entries for the one before go.
    pub(super) fn switched(&mut self) {
        self.ahead.warm.clear();
        if let Some(open) = self.current.and_then(|i| self.folder(i)).map(str::to_string) {
            self.ahead.warm.insert(open);
        }
        (self.ahead.begun, self.ahead.known) = (true, true);
        self.prepare_neighbors();
    }

    /// The setlist was read again: after an edit the neighbors may be others.
    pub(super) fn neighbors_read(&mut self) {
        if self.ahead.begun && self.neighbors() != self.ahead.near {
            self.prepare_neighbors();
        }
        self.ask_warmth_once();
    }

    fn prepare_neighbors(&mut self) {
        (self.ahead.near, self.ahead.first, self.ahead.asked) = (self.neighbors(), 0, 0);
        self.prepare_more();
    }

    /// One more neighbor asked for, beside those before it; not while a slot opens, whose neighbors are asked for then.
    fn prepare_more(&mut self) {
        let a = &mut self.ahead;
        if a.preparing || self.opening || a.first + a.asked >= a.near.len() {
            return;
        }
        a.asked += 1;
        a.preparing = true;
        let folders = a.near[a.first..a.first + a.asked].to_vec();
        self.out.push((Request::Prepare(folders.clone()), "performance.prepare", json!({"directories": folders})));
    }

    /// What the engine holds of the folders asked for, or why it holds none: the first could not be read (busy: another
    /// client's long request runs; the next switch asks again).
    pub(super) fn prepared(&mut self, folders: &[String], result: Result<Value, crate::client::Error>) {
        self.ahead.preparing = false;
        let a = &mut self.ahead;
        let mine = a.near[a.first..a.first + a.asked] == *folders;
        match result {
            Ok(r) => {
                let held = |i: usize| r["held"][i] == true;
                // Those it was not asked for are let go: the open one stays.
                let open = self.current.and_then(|i| self.folder(i)).map(str::to_string);
                self.ahead.warm = folders.iter().enumerate().filter(|(i, _)| held(*i)).map(|(_, f)| f.clone()).chain(open).collect();
                // The next may not fit beside this one where the previous does; past those, one that does not fit ends it.
                if !mine || held(folders.len() - 1) || folders.len() < 2 {
                    self.prepare_more();
                }
            }
            Err(e) if e.code == crate::client::BUSY => {}
            Err(_) => {
                if mine {
                    (a.first, a.asked) = (a.first + 1, 0);
                }
                self.prepare_more();
            }
        }
        self.show();
    }

    /// What `memory.state` says the prepared entries take: whether that changed, so what is still warm is worth asking.
    pub fn memory(&mut self, state: &Value) -> bool {
        let now = (state["opportunistic"].as_u64().unwrap_or(0), state["nextPrepared"] == true);
        std::mem::replace(&mut self.ahead.memory, now) != now && !self.ahead.preparing
    }

    /// Asks which of the slots around the one playing the engine holds ready, and the one playing.
    pub fn ask_warmth(&mut self) {
        let folders: Vec<String> = self.current.and_then(|i| self.folder(i)).map(str::to_string).into_iter().chain(self.neighbors()).collect();
        if !folders.is_empty() {
            self.ahead.known = true;
            self.out.push((Request::Warmth(folders.clone()), "performance.warmth", json!({"directories": folders})));
        }
    }

    /// Asked once the setlist and the library's Performances are both read: a UI started again finds them warm.
    pub(super) fn ask_warmth_once(&mut self) {
        if !self.ahead.known && !self.opening {
            self.ask_warmth();
        }
    }

    pub(super) fn warmth(&mut self, folders: &[String], r: &Value) {
        self.ahead.warm = folders.iter().enumerate().filter(|(i, _)| r["warm"][*i] == true).map(|(_, f)| f.clone()).collect();
        self.show();
    }
}
