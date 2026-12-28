// SPDX-License-Identifier: AGPL-3.0-or-later
//! When the app's audio stream is open: from the activity's Start to its Stop. Pause comes with every loss of focus
//! (a split screen, a notification shade), so closing there would cut the sound mid-performance; Stop means the app
//! is no longer seen, and Android may then end a background app's audio or the app itself.

/// What the activity reported, as far as audio cares (android-activity's MainEvent, mapped in android.rs).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Start,
    Stop,
    Destroy,
    /// Anything else: Resume, Pause, focus, window and input changes leave the stream as it is.
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Open,
    Close,
    Nothing,
}

/// Whether the stream should be open, and what each event asks of it.
#[derive(Default)]
pub struct Audio {
    open: bool,
}

impl Audio {
    pub fn on(&mut self, event: Event) -> Action {
        match (event, self.open) {
            (Event::Start, false) => {
                self.open = true;
                Action::Open
            }
            (Event::Stop | Event::Destroy, true) => {
                self.open = false;
                Action::Close
            }
            _ => Action::Nothing,
        }
    }

    /// A stream that failed to open counts as closed, so the next Start tries again.
    pub fn failed(&mut self) {
        self.open = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn start_opens_once_and_stop_closes() {
        let mut audio = Audio::default();
        assert_eq!(audio.on(Event::Start), Action::Open);
        assert_eq!(audio.on(Event::Start), Action::Nothing);
        assert_eq!(audio.on(Event::Stop), Action::Close);
        assert_eq!(audio.on(Event::Stop), Action::Nothing);
        assert_eq!(audio.on(Event::Start), Action::Open);
        assert_eq!(audio.on(Event::Destroy), Action::Close);
    }

    #[test]
    fn pause_and_resume_leave_the_stream_open() {
        let mut audio = Audio::default();
        audio.on(Event::Start);
        assert_eq!(audio.on(Event::Other), Action::Nothing);
        assert_eq!(audio.on(Event::Stop), Action::Close);
    }

    #[test]
    fn a_failed_open_is_tried_again_at_the_next_start() {
        let mut audio = Audio::default();
        audio.on(Event::Start);
        audio.failed();
        assert_eq!(audio.on(Event::Stop), Action::Nothing);
        assert_eq!(audio.on(Event::Start), Action::Open);
    }
}
