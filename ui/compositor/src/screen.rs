// SPDX-License-Identifier: AGPL-3.0-or-later
//! The display: two frame buffers, one shown while the other is painted. The kernel's (DRM "dumb" buffers and page
//! flips, no GPU library), or memory for the tests.

use crate::paint::{Panel, Rect, Turn};
use drm::buffer::{Buffer, DrmFourcc};
use drm::control::{connector, crtc, framebuffer, Device as _, Event, Mode, ModeTypeFlags, PageFlipFlags};
use drm::Device as _;
use std::io::{Error, Result};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, RawFd};

struct Card(std::fs::File);
impl AsFd for Card {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}
impl drm::Device for Card {}
impl drm::control::Device for Card {}

struct Output {
    card: Card,
    connector: connector::Handle,
    crtc: crtc::Handle,
    mode: Mode,
    buffers: [framebuffer::Handle; 2],
    /// The mode is set with the first frame, so the splash stays until there is a picture.
    set: bool,
}

pub struct Screen {
    panels: [Panel; 2],
    back: usize,
    /// A flip is on its way: neither buffer may be painted.
    pub flipping: bool,
    /// None: memory only (the tests).
    output: Option<Output>,
}

impl Screen {
    /// The first card with a display connected.
    pub fn open(turn: Turn) -> Result<Screen> {
        let mut why = Error::other("no display");
        for n in 0..8 {
            let path = format!("/dev/dri/card{n}");
            if !std::path::Path::new(&path).exists() {
                continue;
            }
            match Screen::open_card(&path, turn) {
                Ok(screen) => return Ok(screen),
                Err(e) => why = Error::other(format!("{path}: {e}")),
            }
        }
        Err(why)
    }

    fn open_card(path: &str, turn: Turn) -> Result<Screen> {
        let card = Card(std::fs::OpenOptions::new().read(true).write(true).open(path)?);
        // Ours alone (the first to open it is made the master; asked for, another's hold on it is an error here).
        card.acquire_master_lock()?;
        let resources = card.resource_handles()?;
        let connector = resources
            .connectors()
            .iter()
            .filter_map(|&c| card.get_connector(c, false).ok())
            .find(|c| c.state() == connector::State::Connected)
            .ok_or_else(|| Error::other("nothing connected"))?;
        // The mode Slint's KMS backend takes: the preferred one, else the largest.
        let size = |m: &Mode| u32::from(m.size().0) * u32::from(m.size().1);
        let mode = *connector.modes().iter().max_by_key(|m| (m.mode_type().contains(ModeTypeFlags::PREFERRED), size(m))).ok_or_else(|| Error::other("no mode"))?;
        let current = connector.current_encoder().and_then(|e| card.get_encoder(e).ok()).and_then(|e| e.crtc());
        let possible = || connector.encoders().iter().filter_map(|&e| card.get_encoder(e).ok()).flat_map(|e| resources.filter_crtcs(e.possible_crtcs())).next();
        let crtc = current.or_else(possible).ok_or_else(|| Error::other("no crtc"))?;
        let (w, h) = (mode.size().0, mode.size().1);
        let make = || -> Result<(framebuffer::Handle, Panel)> {
            let mut buffer = card.create_dumb_buffer((w.into(), h.into()), DrmFourcc::Xrgb8888, 32)?;
            let handle = card.add_framebuffer(&buffer, 24, 32)?;
            let pitch = buffer.pitch() as usize / 4;
            let mut map = card.map_dumb_buffer(&mut buffer)?;
            map.fill(0);
            let pixels = map.as_mut_ptr().cast::<u32>();
            std::mem::forget(map); // mapped as long as the program runs, as its buffer lives as long as the card is open
            Ok((handle, Panel { pixels, pitch, w: w.into(), h: h.into(), turn }))
        };
        let ((first, a), (second, b)) = (make()?, make()?);
        eprintln!("oscairn-compositor: {path}, {w} x {h}, {turn:?}");
        let output = Output { connector: connector.handle(), crtc, mode, buffers: [first, second], set: false, card };
        Ok(Screen { panels: [a, b], back: 0, flipping: false, output: Some(output) })
    }

    pub fn picture(&self) -> Rect {
        self.panels[0].picture()
    }

    pub fn back(&mut self) -> &mut Panel {
        &mut self.panels[self.back]
    }

    pub fn events_fd(&self) -> Option<RawFd> {
        self.output.as_ref().map(|o| o.card.0.as_raw_fd())
    }

    /// Shows the back buffer; `flip_done` says when it is shown.
    pub fn flip(&mut self) -> Result<()> {
        if let Some(o) = &mut self.output {
            let buffer = o.buffers[self.back];
            if o.set {
                o.card.page_flip(o.crtc, buffer, PageFlipFlags::EVENT, None)?;
            } else {
                o.card.set_crtc(o.crtc, Some(buffer), (0, 0), &[o.connector], Some(o.mode))?;
                // The first flip, to the buffer just set, is for its event.
                o.card.page_flip(o.crtc, buffer, PageFlipFlags::EVENT, None)?;
                o.set = true;
            }
        }
        self.flipping = true;
        Ok(())
    }

    /// Whether the flip on its way is done; `ready`: the card has events to read.
    pub fn flip_done(&mut self, ready: bool) -> Result<bool> {
        match &self.output {
            None => Ok(self.flipping),
            Some(o) if ready => Ok(o.card.receive_events()?.any(|e| matches!(e, Event::PageFlip(_)))),
            Some(_) => Ok(false),
        }
    }

    pub fn flipped(&mut self) {
        self.flipping = false;
        self.back = 1 - self.back;
    }

    /// A display that is only memory.
    #[cfg(test)]
    pub fn memory(w: usize, h: usize, turn: Turn) -> Screen {
        let panel = || Panel { pixels: Box::leak(vec![0u32; w * h].into_boxed_slice()).as_mut_ptr(), pitch: w, w, h, turn };
        Screen { panels: [panel(), panel()], back: 0, flipping: false, output: None }
    }

    /// The panel's pixels as shown now.
    #[cfg(test)]
    pub fn front(&self) -> &[u32] {
        let p = &self.panels[1 - self.back];
        // SAFETY: a memory screen's panels are `pitch * h` pixels that live as long as the program.
        unsafe { std::slice::from_raw_parts(p.pixels, p.pitch * p.h) }
    }
}
