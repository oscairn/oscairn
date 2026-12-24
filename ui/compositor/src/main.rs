// SPDX-License-Identifier: AGPL-3.0-or-later
//! The device shell's Wayland compositor (docs/rust-ui.md, "The device's compositor"):
//!   oscairn-compositor [--rotation 0|90|180|270] [--socket wayland-0] -- oscairn-ui ...
//! It opens the display and the input devices, starts the UI as its one trusted client, and listens for apps on the
//! socket (in XDG_RUNTIME_DIR). It ends with the UI, with the UI's status. Status 69: it could show nothing (no display
//! it may use, or no picture from the UI in time), and the start script runs the UI straight on the display instead.

// The pure parts are built and tested everywhere.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod control;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod paint;

#[cfg(target_os = "linux")]
mod input;
#[cfg(target_os = "linux")]
mod screen;
#[cfg(target_os = "linux")]
mod server;
#[cfg(all(test, target_os = "linux"))]
mod tests;

/// The status that says the display could not be used (sysexits' EX_UNAVAILABLE).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
const NO_PICTURE: i32 = 69;

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("oscairn-compositor: only Linux has the display it draws on");
    std::process::exit(1);
}

#[cfg(target_os = "linux")]
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let at = args.iter().position(|a| a == "--").unwrap_or(args.len());
    let (own, command) = (&args[..at], args.get(at + 1..).unwrap_or_default());
    let option = |name: &str| own.iter().position(|a| a == name).and_then(|i| own.get(i + 1)).map(String::as_str);
    let turn = paint::Turn::from_degrees(option("--rotation").unwrap_or("0"));
    let (Some(turn), false) = (turn, command.is_empty()) else {
        eprintln!("usage: oscairn-compositor [--rotation 0|90|180|270] [--socket NAME] -- COMMAND [ARGUMENT...]");
        std::process::exit(2);
    };
    if let Err(e) = linux::run(turn, option("--socket").unwrap_or("wayland-0"), command) {
        eprintln!("oscairn-compositor: {e}");
        std::process::exit(NO_PICTURE);
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use crate::{input::Input, paint::Turn, screen::Screen, server::*};
    use smithay::reexports::wayland_server::{Display, ListeningSocket};
    use std::os::fd::{AsRawFd, RawFd};
    use std::os::unix::net::{UnixDatagram, UnixStream};
    use std::os::unix::process::{CommandExt, ExitStatusExt};
    use std::process::{Command, ExitStatus};
    use std::time::Duration;

    type Any = Box<dyn std::error::Error>;

    /// Runs until the UI ends (which ends the program) or the display is lost.
    pub fn run(turn: Turn, socket: &str, command: &[String]) -> Result<(), Any> {
        let screen = Screen::open(turn)?;
        let display = Display::new()?;
        let listener = ListeningSocket::bind(socket)?;
        let input = Input::open();
        if input.is_none() {
            eprintln!("oscairn-compositor: no input devices (udev's seat0): touch does nothing");
        }
        let (ours, uis) = UnixDatagram::pair()?;
        ours.set_nonblocking(true)?;
        let (server_end, client_end) = UnixStream::pair()?;
        let mut server = Server::new(&display, screen, Some(ours));
        server.connect(server_end, true)?;
        // The UI may be this long with a window and no picture on it (0: as long as it likes), as under the KMS backend.
        let limit = std::env::var("OSCAIRN_FIRST_FRAME_SECS").ok().and_then(|s| s.parse().ok()).unwrap_or(8);
        start(command, socket, client_end, uis)?;
        let mut shell = Shell::new(display, server, Some(listener), input);
        loop {
            shell.turn(Duration::from_secs(1))?;
            if limit > 0 && shell.server.blank() > Duration::from_secs(limit) {
                return Err(format!("the UI drew nothing in {limit} s").into());
            }
        }
    }

    /// Starts the UI with its two sockets; it ends with this program, and this program with it.
    fn start(command: &[String], socket: &str, wayland: UnixStream, control: UnixDatagram) -> Result<(), Any> {
        let (program, args) = command.split_first().ok_or("no command")?;
        let fds: [RawFd; 2] = [wayland.as_raw_fd(), control.as_raw_fd()];
        let mut ui = Command::new(program);
        ui.args(args)
            .env("WAYLAND_SOCKET", fds[0].to_string())
            .env("OSCAIRN_COMPOSITOR_FD", fds[1].to_string())
            // For the apps it starts.
            .env("WAYLAND_DISPLAY", socket)
            .env("SLINT_BACKEND", "winit-software");
        // SAFETY: between fork and exec only async-signal-safe calls: fcntl and prctl.
        unsafe {
            ui.pre_exec(move || {
                let kept = fds.iter().all(|&fd| libc::fcntl(fd, libc::F_SETFD, 0) == 0);
                if kept && libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM) == 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }
            });
        }
        let mut ui = ui.spawn().map_err(|e| format!("{program}: {e}"))?;
        std::thread::spawn(move || {
            let status = ui.wait().unwrap_or(ExitStatus::from_raw(1 << 8));
            eprintln!("oscairn-compositor: the UI ended ({status})");
            std::process::exit(status.code().or(status.signal().map(|s| 128 + s)).unwrap_or(1));
        });
        Ok(())
    }
}
