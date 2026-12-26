// SPDX-License-Identifier: AGPL-3.0-or-later
//! oscairn-update: the official way a device takes a system update (RFC 0028), from a drive or over the network. On the
//! FANTOM it is run by oscairn-fantom-update, outside the chroot. Nothing it does touches the running system: an update
//! is tried at the next power-on.
#[cfg(unix)]
fn main() -> std::process::ExitCode {
    unix::main()
}

#[cfg(not(unix))]
fn main() {
    eprintln!("oscairn-update: not for this system");
}

#[cfg(unix)]
mod unix {
    use oscairn_package::bundle::Device;
    use oscairn_package::write::Json;
    use oscairn_package::{Error, Result};
    use std::path::{Path, PathBuf};
    use std::process::ExitCode;

    const USAGE: &str = "usage: oscairn-update [--json] --device PROFILE [--base DIR] [--boot DIR] COMMAND
  status                   what runs, what the next power-on tries, how the last update went
  look DIR...              say whether the drives mounted at DIR have a newer update for this device
  usb DIR...               install the newest update for this device on the drives mounted at DIR
  install FILE [--older]   install FILE; --older: also one not newer than what runs
  check URL                say whether a newer release is published at URL
  download URL             download it from URL and install it
  previous                 go back to the system before the last update
An installed update is tried at the next power-on; if it does not start, the system before it does.
--json: what came of it and the status after it, as one line of JSON on standard output, a failure too.
";
    const AT: &str = "; it is tried at the next power-on";

    /// What a command came to: the words for a person, and for `--json` the newer release found and why other files are not it.
    #[derive(Default)]
    struct Said {
        text: String,
        available: String,
        skipped: Vec<String>,
    }

    fn said(text: String) -> Said {
        Said { text, ..Said::default() }
    }

    /// None: not a command.
    fn run(device: &Device, words: &[&str]) -> Result<Option<Said>> {
        let curl: Vec<String> = std::env::var("OSCAIRN_CURL").unwrap_or_else(|_| "curl".into()).split_whitespace().map(str::to_owned).collect();
        let installed = |release: String| said(format!("installed {release}{AT}\n"));
        Ok(Some(match words {
            ["status"] => said(device.status()?),
            ["install", file] => installed(device.install(Path::new(file), false)?),
            ["install", file, "--older"] => installed(device.install(Path::new(file), true)?),
            ["look" | "usb"] => return Err(Error::Other("no USB drive is mounted".into())),
            [command @ ("look" | "usb"), folders @ ..] => {
                let folders: Vec<PathBuf> = folders.iter().map(PathBuf::from).collect();
                let (found, skipped) = device.find(&folders)?;
                skipped.iter().for_each(|why| eprintln!("oscairn-update: {why}"));
                match found {
                    Some((release, _)) if *command == "look" => Said { text: format!("{release} is available\n"), available: release, skipped },
                    Some((_, file)) => installed(device.install(&file, false)?),
                    None if *command == "look" => Said { text: "no newer update for this device on the drive\n".into(), skipped, ..Said::default() },
                    None => return Err(Error::Other("no newer update for this device on the drive".into())),
                }
            }
            ["check", url] => match device.published(url, &curl)? {
                Some(release) => Said { text: format!("{release} is available\n"), available: release, ..Said::default() },
                None => said("up to date\n".into()),
            },
            ["download", url] => match device.published(url, &curl)? {
                Some(_) => installed(device.download(url, &curl)?),
                None => said("up to date\n".into()),
            },
            ["previous"] => said(format!("{} is next{AT}\n", device.previous()?)),
            _ => return Ok(None),
        }))
    }

    /// The line `--json` prints: Settings' Update page reads it (docs/control-protocol.md, `system.update`).
    fn json(device: &Device, did: &str, came: &Result<Said>) -> String {
        let s = |text: &str| Json::Str(text.to_owned());
        let (state, unread) = match device.state() {
            Ok(state) => (state, String::new()),
            Err(e) => (Vec::new(), e.to_string()),
        };
        let nothing = Said::default();
        let (said, error) = match came {
            Ok(said) => (said, unread),
            Err(e) => (&nothing, e.to_string()),
        };
        let mut all = vec![("did", s(did)), ("error", s(&error)), ("available", s(&said.available)), ("skipped", Json::Arr(said.skipped.iter().map(|w| s(w)).collect()))];
        all.extend(state.iter().map(|(name, value)| (*name, s(value))));
        Json::Obj(all).text()
    }

    pub fn main() -> ExitCode {
        let args: Vec<String> = std::env::args_os().skip(1).map(|a| a.to_string_lossy().into_owned()).collect();
        let (as_json, mut rest) = match args.as_slice() {
            [first, rest @ ..] if first == "--json" => (true, rest),
            all => (false, all),
        };
        let mut device = Device::default();
        while let [option, value, after @ ..] = rest {
            match option.as_str() {
                "--device" => device.profile = value.clone(),
                "--base" => device.base = PathBuf::from(value),
                "--boot" => device.boot = PathBuf::from(value),
                _ => break,
            }
            rest = after;
        }
        let words: Vec<&str> = rest.iter().map(String::as_str).collect();
        let came = if device.profile.is_empty() { Ok(None) } else { run(&device, &words) };
        let Some(came) = came.transpose() else {
            eprint!("{USAGE}");
            return ExitCode::from(2);
        };
        if as_json {
            println!("{}", json(&device, words.first().copied().unwrap_or_default(), &came));
        }
        match came {
            Ok(said) => {
                if !as_json {
                    print!("{}", said.text);
                }
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("oscairn-update: {e}");
                ExitCode::FAILURE
            }
        }
    }
}
