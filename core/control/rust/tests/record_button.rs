// SPDX-License-Identifier: AGPL-3.0-or-later
//! The panel's record button and its lamp (issue 345, #815): a press starts and ends a take as in the C++, a release does
//! nothing, and the lamp follows the take, set off once on startup. `record_button.txt` replays the same against the C++.
//! Its own test binary: the data folder is the process's.
mod common;
use common::*;
use oscairn_control::session::{ControlInput, ControlInputKind, Lamp, Lamps, Navigation};
use std::sync::{Arc, Mutex};

#[test]
fn the_record_button_toggles_a_take_and_its_lamp() -> Res {
    let _home = Home::new("record-button")?;
    let mut s = session(FRAMES)?;
    let lit = Arc::new(Mutex::new(Vec::new()));
    let seen = lit.clone();
    s.set_lamp_host(Some(Box::new(move |lamps: &[Lamp]| {
        seen.lock().map_err(|e| e.to_string())?.extend(lamps.iter().filter(|l| l.control == "record").map(|l| (l.control.clone(), l.on)));
        Ok(Lamps { supported: true, ..Lamps::default() })
    })));
    let lamps = || lit.lock().map(|mut l| std::mem::take(&mut *l)).unwrap_or_default();
    let record = |on: bool| vec![("record".to_owned(), on)];
    let switch = |value: f64| ControlInput { kind: ControlInputKind::Switch, value };

    block(&mut s, FRAMES)?;
    assert_eq!(lamps(), record(false), "off once on startup, for one an engine before left lit");
    assert!(!s.controller_control("record", switch(0.0)), "a release plays nothing");
    block(&mut s, FRAMES)?;
    assert!(s.record_takes().is_empty() && lamps().is_empty(), "nor does it start a take");

    assert!(s.controller_control("record", switch(1.0)), "the press is played");
    block(&mut s, FRAMES)?;
    s.controller_control("record", switch(0.0));
    blocks(&mut s, FRAMES, 4)?;
    assert_eq!((s.record_takes().len(), lamps()), (1, record(true)), "a take, its lamp lit once, the release leaving it");

    // Where the host's panel moves lists too, the button records and does not move them.
    assert!(s.controller_control_with_navigation("record", switch(1.0), Navigation::default()), "the next press");
    blocks(&mut s, FRAMES, 4)?;
    assert_eq!((s.record_takes().len(), lamps()), (1, record(false)), "ends it, its lamp off");

    let client = s.record_start(&[], "Client", Default::default()).map_err(|e| format!("{e:?}"))?;
    block(&mut s, FRAMES)?;
    assert_eq!(lamps(), record(true), "a client's take lights it");
    s.record_stop(client).map_err(|e| format!("{e:?}"))?;
    block(&mut s, FRAMES)?;
    assert_eq!(lamps(), record(false), "and its end puts it out");
    Ok(())
}

/// The panel's PLAY and STOP buttons (the FANTOM-07's), by the names its panel reader gives: the press starts and stops
/// the transport, a release plays nothing.
#[test]
fn the_transport_buttons_play_and_stop() -> Res {
    let _home = Home::new("transport-buttons")?;
    let mut s = session(FRAMES)?;
    let switch = |value: f64| ControlInput { kind: ControlInputKind::Switch, value };
    let playing = |s: &mut Rig| block(s, FRAMES).map(|_| s.transport_state().playing);
    assert!(!playing(&mut s)?, "the transport is stopped at start");
    assert!(s.controller_control("play", switch(1.0)) && playing(&mut s)?, "PLAY pressed starts the transport");
    assert!(!s.controller_control("play", switch(0.0)) && playing(&mut s)?, "its release plays nothing and leaves it playing");
    assert!(s.controller_control_with_navigation("stop", switch(1.0), Navigation::default()) && !playing(&mut s)?, "STOP pressed stops it, in list mode too");
    assert!(!s.controller_control("stop", switch(0.0)) && !playing(&mut s)?, "and its release plays nothing");
    Ok(())
}

/// A device with no "record" lamp: the host answers unknown for it and sends nothing; a take's start and stop pass whole.
#[test]
fn a_device_without_a_record_lamp_answers_unknown() -> Res {
    let _home = Home::new("record-lamp-unknown")?;
    let mut s = session(FRAMES)?;
    let asked = Arc::new(Mutex::new(Vec::new()));
    let seen = asked.clone();
    s.set_lamp_host(Some(Box::new(move |lamps: &[Lamp]| {
        seen.lock().map_err(|e| e.to_string())?.extend(lamps.iter().map(|l| l.control.clone()));
        Ok(Lamps { supported: true, sent: 0, unknown: vec!["record".into()] })
    })));
    block(&mut s, FRAMES)?; // the idle engine names the record lamp it keeps off too
    let take = s.record_start(&[], "Take", Default::default()).map_err(|e| format!("{e:?}"))?;
    block(&mut s, FRAMES)?;
    s.record_stop(take).map_err(|e| format!("{e:?}"))?;
    block(&mut s, FRAMES)?;
    let asked = asked.lock().map_err(|e| e.to_string())?;
    assert!(asked.iter().any(|c| c == "record") && asked.iter().all(|c| c == "record" || c == "tempo"), "only the record and tempo lamps are asked for: {asked:?}");
    Ok(())
}
