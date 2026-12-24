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
    use oscairn_package::{Error, Result};
    use std::path::{Path, PathBuf};
    use std::process::ExitCode;

    const USAGE: &str = "usage: oscairn-update --device PROFILE [--base DIR] [--boot DIR] COMMAND
  status                   what runs, what the next power-on tries, how the last update went
  usb DIR...               install the newest update for this device on the drives mounted at DIR
  install FILE [--older]   install FILE; --older: also one not newer than what runs
  check URL                say whether a newer release is published at URL
  download URL             download it from URL and install it
  previous                 go back to the system before the last update
An installed update is tried at the next power-on; if it does not start, the system before it does.
";
    const AT: &str = "; it is tried at the next power-on";

    fn run(args: &[String]) -> Result<Option<String>> {
        let mut device = Device::default();
        let mut rest = args;
        while let [option, value, after @ ..] = rest {
            match option.as_str() {
                "--device" => device.profile = value.clone(),
                "--base" => device.base = PathBuf::from(value),
                "--boot" => device.boot = PathBuf::from(value),
                _ => break,
            }
            rest = after;
        }
        if device.profile.is_empty() {
            return Ok(None);
        }
        let curl: Vec<String> = std::env::var("OSCAIRN_CURL").unwrap_or_else(|_| "curl".into()).split_whitespace().map(str::to_owned).collect();
        let words: Vec<&str> = rest.iter().map(String::as_str).collect();
        let installed = |release: String| format!("installed {release}{AT}\n");
        Ok(Some(match words.as_slice() {
            ["status"] => device.status()?,
            ["install", file] => installed(device.install(Path::new(file), false)?),
            ["install", file, "--older"] => installed(device.install(Path::new(file), true)?),
            ["usb", first, more @ ..] => {
                let folders: Vec<PathBuf> = std::iter::once(first).chain(more).map(PathBuf::from).collect();
                let (found, not) = device.find(&folders)?;
                not.iter().for_each(|why| eprintln!("oscairn-update: {why}"));
                let file = found.ok_or_else(|| Error::Other("no newer update for this device on the drive".into()))?;
                installed(device.install(&file, false)?)
            }
            ["check", url] => device.published(url, &curl)?.map_or("up to date\n".into(), |r| format!("{r} is available\n")),
            ["download", url] => match device.published(url, &curl)? {
                Some(_) => installed(device.download(url, &curl)?),
                None => "up to date\n".into(),
            },
            ["previous"] => format!("{} is next{AT}\n", device.previous()?),
            _ => return Ok(None),
        }))
    }

    pub fn main() -> ExitCode {
        let args: Vec<String> = std::env::args_os().skip(1).map(|a| a.to_string_lossy().into_owned()).collect();
        match run(&args) {
            Ok(Some(text)) => {
                print!("{text}");
                ExitCode::SUCCESS
            }
            Ok(None) => {
                eprint!("{USAGE}");
                ExitCode::from(2)
            }
            Err(e) => {
                eprintln!("oscairn-update: {e}");
                ExitCode::FAILURE
            }
        }
    }
}
