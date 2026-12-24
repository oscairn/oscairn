// SPDX-License-Identifier: AGPL-3.0-or-later
//! Touch, a computer's mouse and its keyboard, through libinput, as Slint's KMS backend reads them. Touch is turned with
//! the picture by the udev rule the start script writes (LIBINPUT_CALIBRATION_MATRIX).

use crate::server::Server;
use input::event::keyboard::{KeyState, KeyboardEventTrait};
use input::event::pointer::{ButtonState, PointerEvent};
use input::event::touch::{TouchEvent, TouchEventPosition, TouchEventSlot};
use input::event::{Event, KeyboardEvent};
use input::{Libinput, LibinputInterface};
use std::os::fd::{AsRawFd, OwnedFd, RawFd};
use std::os::unix::fs::OpenOptionsExt;

struct Files;

impl LibinputInterface for Files {
    fn open_restricted(&mut self, path: &std::path::Path, flags: i32) -> Result<OwnedFd, i32> {
        let access = flags & libc::O_ACCMODE;
        std::fs::OpenOptions::new()
            .custom_flags(flags)
            .read(access != libc::O_WRONLY)
            .write(access != libc::O_RDONLY)
            .open(path)
            .map(OwnedFd::from)
            .map_err(|e| e.raw_os_error().unwrap_or(libc::EIO))
    }
    fn close_restricted(&mut self, fd: OwnedFd) {
        drop(fd);
    }
}

pub struct Input(Libinput);

impl Input {
    pub fn open() -> Option<Input> {
        let mut input = Libinput::new_with_udev(Files);
        input.udev_assign_seat("seat0").ok()?;
        Some(Input(input))
    }

    pub fn as_raw_fd(&self) -> RawFd {
        self.0.as_raw_fd()
    }

    pub fn read(&mut self, to: &mut Server) {
        if let Err(e) = self.0.dispatch() {
            eprintln!("oscairn-compositor: input: {e}");
        }
        let all = to.screen.picture();
        let (w, h) = (all.w as u32, all.h as u32);
        for event in &mut self.0 {
            match event {
                Event::Touch(TouchEvent::Down(e)) => to.touch_down(e.slot(), e.x_transformed(w), e.y_transformed(h)),
                Event::Touch(TouchEvent::Motion(e)) => to.touch_move(e.slot(), e.x_transformed(w), e.y_transformed(h)),
                Event::Touch(TouchEvent::Up(e)) => to.touch_up(e.slot()),
                Event::Touch(TouchEvent::Frame(_)) => to.touch_frame(),
                Event::Touch(TouchEvent::Cancel(_)) => to.touch_cancel(),
                Event::Pointer(PointerEvent::Motion(e)) => {
                    let (x, y) = to.pointer();
                    to.pointer_to(x + e.dx(), y + e.dy());
                }
                Event::Pointer(PointerEvent::MotionAbsolute(e)) => to.pointer_to(e.absolute_x_transformed(w), e.absolute_y_transformed(h)),
                Event::Pointer(PointerEvent::Button(e)) => to.button(e.button(), e.button_state() == ButtonState::Pressed),
                Event::Keyboard(KeyboardEvent::Key(e)) => to.key(e.key(), e.key_state() == KeyState::Pressed),
                _ => {}
            }
        }
    }
}
