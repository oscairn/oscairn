// SPDX-License-Identifier: AGPL-3.0-or-later
//! Part Edit (#531) on the shell: the chain column beside the PART page or a plugin's page. The
//! column's cursor switches the pane to the chosen tile's editor; Confirm moves the dial into the
//! pane, Back out of it to the column, and Back again to where Part Edit was opened from.

use super::*;
use crate::edit::Kind;

impl App {
    pub(super) fn edit_shown(&mut self) {
        if let Some(ui) = self.ui() {
            self.edit.show(&ui);
        }
    }

    /// The column scrolled by its bar or a finger.
    pub(super) fn edit_scroll_to(&mut self, offset: i32) {
        self.edit.scroll_to(offset);
        self.edit_shown();
    }

    /// A part opened (Play, the Parts list, Routing): PART chosen, its page in the pane with the dial.
    pub(super) fn edit_open(&mut self, id: u32) {
        self.edit.open(id, &self.last_graph, None);
        self.edit.pane = true;
        self.on_part(|p| p.open(id));
        self.edit_part_page();
        self.edit_shown();
    }

    /// The PART page (#531): the part's settings drawn from the host's layout file by the plugin pages' renderer, its
    /// values the part's (part/page.rs), with the devices and the keys it lists asked for.
    fn edit_part_page(&mut self) {
        self.params_from = Screen::Params;
        self.params.open_local("PART", crate::part::PAGE_LAYOUT);
        self.send(Request::Part(part::Request::Status), "session.status", json!({}));
        self.send(Request::Part(part::Request::Harmony), "harmony.get", json!({}));
        self.go(Screen::Params);
        self.part_page();
    }

    /// A place that names a plugin (the chain, a Part row): Part Edit with that plugin chosen and its page in the pane.
    pub(super) fn edit_open_node(&mut self, node: u64, name: &str, from: Screen) {
        self.edit.choose_node(Some(node));
        self.edit.pane = true;
        self.open_params(node, name, from);
        self.edit_shown();
    }

    /// The pane shows the chosen tile's editor: a plugin's page, else the part's settings.
    pub(super) fn edit_show_chosen(&mut self) {
        match self.edit.chosen().cloned() {
            Some(t) if t.node != 0 => self.open_params(t.node, &t.name, Screen::Params),
            _ if self.screen == Screen::Params && self.params.is_local() => {}
            _ => self.edit_part_page(),
        }
        self.edit_shown();
    }

    /// Back from the chain screen (opened from a Part row or "+ Add"): the part's settings, a plugin opened from the chain let go.
    pub(super) fn edit_chain_back(&mut self) {
        if self.edit.chosen().is_some_and(|t| t.node != 0) {
            self.edit.choose_node(None);
        }
        self.edit_show_chosen();
    }

    /// The pane's own Back went past its top: the dial goes to the column, whose Back leaves Part Edit.
    pub(super) fn edit_back(&mut self) {
        if self.edit.tiles.is_empty() {
            // The graph not read yet: no column to go to.
            return self.go(self.part_from);
        }
        self.edit_focus_pane(false);
        self.show_bar();
    }

    pub(super) fn edit_focus_pane(&mut self, pane: bool) {
        self.edit.focus(pane);
        self.edit_shown();
    }

    pub(super) fn edit_graph(&mut self) {
        if self.edit.graph(&self.last_graph) && self.screen == Screen::Params {
            // What "+ Add" added is chosen and its editor opens.
            self.edit.pane = true;
            return self.edit_show_chosen();
        }
        self.edit_shown();
        self.edit_rebind();
    }

    /// A Performance loaded (Reload fresh too) gives every plugin a new node: the page open goes on with the plugin of its
    /// name (a Performance has each name once), and with none in the part it is the PART page.
    fn edit_rebind(&mut self) {
        let shown = self.screen == Screen::Params;
        let here = |n: &Value| n["id"].as_u64() == Some(self.params.node());
        if !(shown || self.library.picking().is_some()) || self.params.is_local() || self.edit.tiles.is_empty() || self.last_graph["nodes"].as_array().is_some_and(|n| n.iter().any(here)) {
            return;
        }
        if let Some(node) = self.edit.tiles.iter().find(|t| t.node != 0 && t.name == self.params.name()).map(|t| t.node) {
            self.params_plugin(node);
            self.on_params(|p| p.rebind(node));
        } else if shown {
            self.edit_show_chosen();
        }
    }

    /// "+ Add": the menu of what can be added where (edit::Column::add_menu).
    fn edit_add_menu(&mut self) {
        self.start_scan();
        self.edit_shown();
        let (items, adds) = self.edit.add_menu(&self.last_graph);
        self.open_menu(self.screen, "Add", items);
        self.edit_adds = adds;
    }

    /// "Sidechain" on the bar: the menu of what can feed the chosen plugin's side input (edit::Column::sidechain_menu).
    fn edit_sidechain_menu(&mut self) {
        let (items, adds) = self.edit.sidechain_menu(&self.last_graph);
        self.open_menu(self.screen, "Sidechain", items);
        self.edit_adds = adds;
    }

    /// A choice of the "+ Add" menu: the plugin inserted, or the send made (at -6 dB, as a send's level starts); or of
    /// the Sidechain menu, in one commit, so one undo takes it back.
    pub(super) fn edit_add(&mut self, id: usize) {
        let Some(add) = std::mem::take(&mut self.edit_adds).into_iter().nth(id) else { return };
        let part = self.edit.part;
        match add {
            crate::edit::Add::PickPlugin { node, after, kind, title } => {
                self.open_plugin_picker(Screen::Params, super::library_glue::PluginPickTarget::EditPlugin { part, node, after }, title, kind);
            }
            crate::edit::Add::PickZone { from, title } => {
                self.open_plugin_picker(Screen::Params, super::library_glue::PluginPickTarget::EditZone { part, from }, title, library::PluginKind::Instrument);
            }
            crate::edit::Add::Send(bus) => {
                let name = self.last_graph["parts"].as_array().into_iter().flatten().find(|p| p["id"].as_u64() == Some(bus)).and_then(|p| p["name"].as_str()).unwrap_or("a bus");
                self.edit.want = Some((0, format!("Send to {name}")));
                self.send(Request::Chain(chain::Request::Edit), "parts.send", json!({"part": part, "bus": bus, "level": 0.5}));
                self.send(Request::Chain(chain::Request::Edit), "graph.commit", json!({}));
            }
            crate::edit::Add::Sidechain { disconnect, connect } => {
                if disconnect.is_empty() && connect.is_empty() {
                    return;
                }
                for wire in disconnect {
                    self.send(Request::Chain(chain::Request::Edit), "wires.disconnect", json!({"wire": wire}));
                }
                for wire in connect {
                    self.send(Request::Chain(chain::Request::Edit), "wires.connect", wire);
                }
                self.send(Request::Chain(chain::Request::Edit), "graph.commit", json!({}));
            }
        }
    }

    /// A tap on the column's row `row`, `x` across it: the tile there, if one is.
    pub(super) fn edit_tap_at(&mut self, row: i32, x: f32) {
        if let Some(i) = self.edit.tile_at(row, x) {
            self.edit_tap(i);
        }
    }

    /// A tap on a tile: it is chosen and the column has the dial; "+ Add" opens the insert effects.
    pub(super) fn edit_tap(&mut self, i: usize) {
        if self.edit.tiles.get(i).is_none_or(|t| t.kind == Kind::Zone) {
            return;
        }
        self.edit.go(i);
        self.edit.pane = false;
        self.on_params(params::Screen::drop_cursor); // one cursor: the column's
        self.edit_enter_or_show(false);
    }

    fn edit_enter_or_show(&mut self, enter: bool) {
        let Some(kind) = self.edit.chosen().map(|t| t.kind) else { return };
        if kind == Kind::Add {
            return self.edit_add_menu();
        }
        if enter {
            self.edit.pane = true;
        }
        self.edit_show_chosen();
    }

    /// The dial or buttons while the column has them.
    pub(super) fn edit_act(&mut self, action: Action) {
        let by = match action {
            Action::Move { by, .. } | Action::Arrow { dy: by, .. } => by,
            Action::Page(by) | Action::End(by) => by * self.edit.tiles.len() as i32,
            Action::Confirm(_) => return self.edit_enter_or_show(true),
            Action::Cancel(_) | Action::Reset => return,
        };
        if self.edit.step(by) {
            self.edit_show_chosen();
        } else {
            // At an end already: the chosen tile, scrolled away by a finger, comes back into view.
            self.edit_shown();
        }
    }

    /// The bar's own actions of Part Edit: Routing, Move up/down, Sidechain, Open plugin window, and Remove (#531, #830, #1020).
    pub(super) fn edit_tool(&mut self, i: usize) {
        use crate::edit::BarTool;
        match self.edit.tool_at(i) {
            Some(BarTool::Routing) => {
                self.routing.opened();
                if let Some(node) = self.edit.chosen().map(|t| t.node).filter(|&n| n != 0) {
                    self.routing.choose_node(node);
                }
                self.start_scan();
                self.go(Screen::Routing);
            }
            Some(BarTool::MoveUp | BarTool::MoveDown) => {
                let down = self.edit.tool_at(i) == Some(BarTool::MoveDown);
                if let Some(params) = self.edit.move_params(down) {
                    self.send(Request::Chain(chain::Request::Edit), "parts.move", params);
                    self.send(Request::Chain(chain::Request::Edit), "graph.commit", json!({}));
                }
            }
            Some(BarTool::Sidechain) => self.edit_sidechain_menu(),
            Some(BarTool::OpenWindow) => {
                if let Some(t) = self.edit.chosen().filter(|t| t.moves()).cloned() {
                    self.send(Request::Chain(chain::Request::Edit), "window.show", json!({"node": t.node, "show": true, "title": t.name}));
                }
            }
            Some(BarTool::Remove) => {
                if let Some(t) = self.edit.chosen().filter(|t| t.moves()).cloned() {
                    self.edit.want = self.edit.next_after_remove().map(|n| (n, String::new()));
                    self.edit.forget_window(t.node);
                    self.send(Request::Chain(chain::Request::Edit), "parts.removeNode", json!({"part": self.edit.part, "node": t.node}));
                    self.send(Request::Chain(chain::Request::Edit), "graph.remove", json!({"node": t.node, "userWires": "reconnect"}));
                    self.send(Request::Chain(chain::Request::Edit), "graph.commit", json!({}));
                }
            }
            None => {}
        }
    }
}
