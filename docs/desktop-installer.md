# Desktop installers

Each installs the Oscairn app, always, and the DAW plugin formats the user picks, all of them unless told
otherwise. A DAW finds a new format when it next scans for plugins. None of them touches the user's data
(Performances, libraries, settings), and neither does removing Oscairn.

| | macOS | Linux | Windows |
| --- | --- | --- | --- |
| File | `Oscairn-<version>-macos-arm64.pkg` | `install.sh` in the release tarball | `Oscairn-<version>-windows-x86_64-setup.exe` |
| Installs for | everyone on the Mac (asks for an administrator) | the user who runs it, no root | everyone on the PC (asks for an administrator) |
| App | `/Applications/Oscairn.app` | `~/.local/opt/oscairn`, a menu entry, `~/.local/bin/oscairn-ui` | `C:\Program Files\Oscairn`, a Start menu entry |
| CLAP | `/Library/Audio/Plug-Ins/CLAP/` | `~/.clap/` | `C:\Program Files\Common Files\CLAP\` |
| VST3 | `/Library/Audio/Plug-Ins/VST3/` | `~/.vst3/` | `C:\Program Files\Common Files\VST3\` |
| Audio Unit | `/Library/Audio/Plug-Ins/Components/` | | |
| Add a format | run the pkg again | `install.sh --formats clap,vst3` | run the setup again |
| Remove a format | `Uninstall Oscairn.command` | `install.sh --formats clap` | run the setup again without it |
| Remove everything | `Uninstall Oscairn.command` | `install.sh --remove` | Settings, Apps |
| Made by | `tools/installer/macos.sh` | `tools/installer/linux.sh` | `tools/installer/windows.iss` |

A format is offered only when the build made it. AAX comes with its build (#297).

## macOS

`Uninstall Oscairn.command` is in `/Library/Application Support/Oscairn/`. Opened in the Finder it asks what to
remove; it also takes `clap`, `vst3`, `au` or `all` as arguments. The Installer cannot remove what is not selected, so
the pkg never removes a format, and it starts with every format selected each time, also one removed before.

Plugins copied by hand from the disk image into `~/Library/Audio/Plug-Ins/` are not the pkg's: delete them, or a DAW
finds two.

The pkg is made from the disk image's files, so the app and the plugins in it carry the signatures
`tools/release-macos.sh` gave them. The pkg itself needs a second certificate, **Developer ID Installer**:
`OSCAIRN_INSTALLER_SIGN_IDENTITY` names it, and with `OSCAIRN_NOTARY_PROFILE` the pkg is notarized and stapled as
well. Without it the pkg is unsigned, and macOS stops it from opening until the user allows it in System Settings. In
the release workflow both identities go into the one imported `.p12`; the job finds the installer's there, or says
the pkg is unsigned.

## Linux

`install.sh` copies the whole folder, itself included, so `~/.local/opt/oscairn/install.sh` changes the formats or
removes Oscairn after the unpacked tarball is gone. The formats given are the ones that stay: one left out is
removed. Run from a newer tarball it updates the app; without `--formats` it installs every format again.

## Windows

An [Inno Setup](https://jrsoftware.org/isinfo.php) script (6.3 or later). The setup remembers the formats chosen and
offers them again on an update. CI builds the setup from the desktop app on every change, unsigned, as the artifact
`oscairn-windows-x86_64-setup`. It holds no plugin formats, since the plugin is not built on Windows yet
([RFC 0041](rfcs/0041-windows-desktop.md)); they become components when a build puts them into `DAW Plugins\`
beside the app's folder. It is not in the release workflow, which has no Windows target yet. To sign it and its
uninstaller, pass a sign tool (the top of the script).

## Tests

`tools/installer/test_installers.py` runs the scripts on small stand-ins in a scratch folder: the Linux script on
Linux and macOS, and on macOS the pkg (its choices, what goes where) and the uninstaller. It is the ctest
`desktop-installers`. With `--setup` it installs, changes and uninstalls with the real Windows setup; the Windows CI job does
that.

The release workflow installs what it built, on its runner. The macOS job installs the pkg, looks for the VST3 as a
host does, then removes one format and everything. The Linux jobs run `tools/installer/check-linux-release.sh` on the
tarball: every format, each alone, and none, in a scratch home folder, with Steinberg's validator as the host that
searches for the VST3 and loads it.
