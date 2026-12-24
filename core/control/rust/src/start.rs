// SPDX-License-Identifier: AGPL-3.0-or-later
//! What an engine does at its start before anything reads the data folder (RFC 0038): the factory reset asked for
//! (`system.reset`), then the restore staged (`system.restore`).
use crate::files::data_home;
use crate::session::{adopt_pack, install_waveforms};
use oscairn_package::backup;
use std::path::Path;

/// What was done and what could not be, to log. What of a restore fails is tried again at the next start. `config`: the
/// configuration folder.
pub fn finish_reset_and_restore(config: &Path) -> Result<Vec<String>, String> {
    let data = data_home()?;
    let mut said = Vec::new();
    if let Some((mode, left)) = oscairn_factory_reset::apply(&data, config) {
        said.push(format!("factory reset done ({})", mode.word()));
        said.extend(left.iter().map(|why| format!("factory reset: not removed: {why}")));
    }
    if let Some(backup::apply::Applied { mut notes, packs, waveforms }) = backup::apply::apply(&data, Some(config)) {
        let assets = data.join("assets");
        // One at a time: a damaged one is left out and named, and the others come in.
        notes.extend(packs.iter().filter_map(|pack| adopt_pack(&assets, pack).err()));
        notes.extend(waveforms.into_iter().filter_map(|file| install_waveforms(&assets, &[file]).err()));
        notes.extend(backup::apply::finish(&data).err().map(|e| e.to_string()));
        said.extend(notes.iter().map(|note| format!("restore: {note}")));
    }
    Ok(said)
}
