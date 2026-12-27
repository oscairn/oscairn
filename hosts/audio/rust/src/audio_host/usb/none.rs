// SPDX-License-Identifier: AGPL-3.0-or-later
//! A build without USB device mode (OSCAIRN_USB_GADGET): no USB audio, so none of these is ever made.

use super::devices::Backend;
use crate::channel_map::AudioConfiguration;
use std::sync::Arc;

pub enum Line {}
pub enum UsbAudio {}
pub enum Source {}

impl Line {
    pub fn output(_: &AudioConfiguration) -> Option<Arc<Line>> {
        None
    }
    pub fn send(&self, _: &[&mut [f32]], _: usize, _: usize, _: f64, _: u32) {
        match *self {}
    }
}

impl UsbAudio {
    pub fn new(_: &AudioConfiguration) -> Option<Self> {
        None
    }
    pub fn line(&self) -> Arc<Line> {
        match *self {}
    }
    pub fn read(&mut self, _: usize, _: u32, _: f64) -> [&[f32]; 2] {
        match *self {}
    }
    pub fn play_direct(&mut self, _: &mut [&mut [f32]], _: bool, _: f32, _: f64) {
        match *self {}
    }
}

impl Source {
    pub fn new(_: &str, line: Arc<Line>) -> Self {
        match *line {}
    }
    pub fn output(_: &str, line: Arc<Line>) -> Self {
        match *line {}
    }
    pub fn is_open(&self) -> bool {
        match *self {}
    }
    pub fn service(&mut self, _: &Backend, _: bool, _: f64, _: u32) {
        match *self {}
    }
}
