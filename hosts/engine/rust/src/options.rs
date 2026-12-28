// SPDX-License-Identifier: AGPL-3.0-or-later
//! The command line, as hosts/engine/main.cpp takes it.

use oscairn_audio_host::channel_map::AudioConfiguration;
use std::ffi::OsString;

pub const HELP: &str = "oscairn-engine --socket /private/directory/control.sock [--plugins DIR]
  [--input-device NAME] [--output-device NAME]
  [--audio-inputs none|0,1,...] [--audio-outputs 0,1,...]
  [--device-channels N] [--sample-rate HZ] [--buffer-frames N]
  [--usb-audio NAME] [--usb-audio-out NAME] (a computer's USB audio in/out; built with OSCAIRN_USB_GADGET)
  [--panel-device /dev/NAME --panel-map FILE] [--keyboard-device /dev/NAME [--keyboard-local off]] (built with OSCAIRN_ROLAND_FANTOM0)
  [--input-keys NAME --input-key-map CODE=FUNCTION,...] (an input device's keys, by name; built with OSCAIRN_ROLAND_FANTOM0, Linux)
  [--device-profile ID|FILE] (the device's control groups, which its panel plays by, until an app sends its own)
  [--controller FILE]... (a controller's profile, beside the built-in ones)
  [--audio null] (a device that writes nowhere, at real-time pace, and no MIDI device: for tests)
  [--startup-performance] (the startup Performance, not the one last open)
  [--play] (the startup Performance, its sequencer playing)
  [--standalone FILE [--standalone-id ID]] (the Oscairn-shell standalone: one part playing that plugin, ID in a file of several)
Channel indices are zero-based; list order defines logical graph channels.";

#[derive(Debug, Default)]
pub struct Options {
    pub socket: String,
    pub plugins: String,
    pub managed: bool,
    pub startup: bool,
    pub play: bool,
    /// `--standalone`: the plugin file and ID a standalone opens with in place of the last Performance (RFC 0048 step 11).
    pub standalone: String,
    pub standalone_id: String,
    pub audio: AudioConfiguration,
}

impl Options {
    /// None: help was asked for.
    pub fn parse(args: impl Iterator<Item = OsString>) -> Result<Option<Options>, String> {
        let mut o = Options::default();
        let mut args = args.map(|a| a.into_string().map_err(|a| format!("Unknown or incomplete argument: {}", a.to_string_lossy())));
        while let Some(arg) = args.next().transpose()? {
            let mut value = || args.next().unwrap_or_else(|| Err(format!("Unknown or incomplete argument: {arg}")));
            match arg.as_str() {
                "--managed" => o.managed = true,
                "--startup-performance" => o.startup = true,
                "--play" => o.play = true,
                "--help" => return Ok(None),
                "--socket" => o.socket = value()?,
                "--plugins" => o.plugins = value()?,
                "--standalone" => o.standalone = value()?,
                "--standalone-id" => o.standalone_id = value()?,
                name if AudioConfiguration::is_option(name) => o.audio.set_option(name, &value()?).map_err(|e| e.message().to_owned())?,
                _ => return Err(format!("Unknown or incomplete argument: {arg}")),
            }
        }
        if o.socket.is_empty() {
            return Err("--socket is required; its parent must be a private directory owned by this user".into());
        }
        if !o.standalone_id.is_empty() && o.standalone.is_empty() {
            return Err("--standalone-id needs --standalone".into());
        }
        Ok(Some(o))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn parse(line: &str) -> Result<Option<Options>, String> {
        Options::parse(line.split_whitespace().map(OsString::from))
    }

    #[test]
    fn reads_the_options() {
        let line = "--socket /run/e.sock --plugins /p --buffer-frames 64 --audio-outputs 2,3 --managed --play --device-profile desktop --controller a --controller b";
        let o = parse(line).unwrap().unwrap();
        assert_eq!((o.socket.as_str(), o.plugins.as_str(), o.managed, o.startup, o.play), ("/run/e.sock", "/p", true, false, true));
        assert_eq!((o.audio.buffer_frames, o.audio.outputs), (64, vec![2, 3]));
        assert_eq!((o.audio.profile.as_str(), o.audio.controllers.len(), o.audio.null_device), ("desktop", 2, false));
        assert!(parse("--help").unwrap().is_none());
        let o = parse("--socket s --standalone /p/synth.clap --standalone-id org.x.synth").unwrap().unwrap();
        assert_eq!((o.standalone.as_str(), o.standalone_id.as_str()), ("/p/synth.clap", "org.x.synth"));
    }

    #[test]
    fn refuses_what_it_does_not_know() {
        for (line, why) in [
            ("--socket", "Unknown or incomplete argument: --socket"),
            ("--loud", "Unknown or incomplete argument: --loud"),
            ("--audio null", "--socket is required"),
            ("--socket s --buffer-frames 0", "--buffer-frames is 16 to 8192"),
            ("--socket s --managed --keyboard-device", "Unknown or incomplete argument: --keyboard-device"),
            ("--socket s --standalone-id org.x.synth", "--standalone-id needs --standalone"),
        ] {
            let e = parse(line).err().unwrap_or_default();
            assert!(e.starts_with(why), "{line}: {e}");
        }
    }
}
