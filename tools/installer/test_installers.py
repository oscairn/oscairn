"""The desktop installers (docs/desktop-installer.md) on small stand-ins for a release's files, in a scratch folder.

  test_installers.py          the Linux script, on any POSIX system; on macOS also the package and its uninstaller
  test_installers.py --setup  Windows: compiles the setup, then really installs, changes and uninstalls it (CI only)
"""
import os
import pathlib
import plistlib
import re
import shutil
import subprocess
import sys
import tempfile
import xml.etree.ElementTree as ET

HERE = pathlib.Path(__file__).resolve().parent


def write(path, text="x", mode=0o644):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text)
    path.chmod(mode)


def linux(scratch):
    tree = scratch / "oscairn 0.1"  # a space on purpose, as in HOME
    write(tree / "bin/oscairn-ui", "#!/bin/sh\n", 0o755)
    write(tree / "share/applications/oscairn.desktop", (HERE.parent / "linux/oscairn.desktop").read_text())
    write(tree / "share/icons/hicolor/1024x1024/apps/oscairn.png")
    shutil.copy(HERE / "linux.sh", tree / "install.sh")
    home = scratch / "a home"
    data = home / ".local/share/oscairn/Performances/mine"
    other = home / ".clap/Other.clap"
    write(data)
    write(other)
    app, clap, vst3 = home / ".local/opt/oscairn", home / ".clap/Oscairn.clap", home / ".vst3/Oscairn.vst3"
    worker = home / ".clap/oscairn-plugin-worker"
    entry, link = home / ".local/share/applications/oscairn.desktop", home / ".local/bin/oscairn-ui"
    env = {"HOME": str(home), "PATH": os.environ["PATH"]}

    def run(folder, *args, ok=True):
        done = subprocess.run(["sh", folder / "install.sh", *args], env=env, capture_output=True, text=True)
        assert (done.returncode == 0) == ok, (args, done.stdout, done.stderr)

    run(tree)  # without plugins in it: the app alone
    assert app.exists() and not clap.exists() and not vst3.exists()
    write(tree / "daw-plugins/Oscairn.clap", "clap")
    write(tree / "daw-plugins/oscairn-plugin-worker", "worker")
    write(tree / "daw-plugins/Oscairn.vst3/Contents/x86_64-linux/Oscairn.so", "vst3")
    run(tree)
    assert clap.read_text() == "clap" and worker.read_text() == "worker" and (vst3 / "Contents/x86_64-linux/Oscairn.so").read_text() == "vst3"
    assert link.resolve() == (app / "bin/oscairn-ui").resolve() and (app / "bin/oscairn-ui").exists()
    assert re.findall("^Exec=.*", entry.read_text(), re.M) == [f'Exec="{app}/bin/oscairn-ui"']

    # An update replaces the app whole; later the formats change from the installed copy alone.
    write(app / "bin/left-over")
    run(tree)
    assert not (app / "bin/left-over").exists()
    shutil.rmtree(tree)
    run(app, "--formats", "vst3")
    assert not clap.exists() and not worker.exists() and vst3.exists() and app.exists()
    for wrong in (["--formats", "aax"], ["--formats", "clap,aax"], ["--formats", ""], ["--formats"], ["--help"]):
        run(app, *wrong, ok=False)
        assert not clap.exists() and vst3.exists(), wrong
    run(app, "--formats", "clap")
    assert clap.exists() and worker.exists() and not vst3.exists()
    run(app, "--formats", "none")
    assert not clap.exists() and not vst3.exists() and app.exists()

    run(app)
    run(app, "--remove")
    assert not any(p.exists() or p.is_symlink() for p in (app, clap, worker, vst3, entry, link))
    assert data.exists() and other.exists()


def bundle(path, identifier):
    write(path / "Contents/MacOS/Oscairn", "code", 0o755)
    (path / "Contents/Info.plist").write_bytes(plistlib.dumps({
        "CFBundleIdentifier": identifier, "CFBundleExecutable": "Oscairn", "CFBundleShortVersionString": "0.1.0", "CFBundleVersion": "0.1.0"}))


def macos(scratch):
    places = {"app": "Applications/Oscairn.app", "clap": "Library/Audio/Plug-Ins/CLAP/Oscairn.clap",
              "vst3": "Library/Audio/Plug-Ins/VST3/Oscairn.vst3", "au": "Library/Audio/Plug-Ins/Components/Oscairn.component",
              "uninstaller": "Library/Application Support/Oscairn/Uninstall Oscairn.command"}
    stage = scratch / "stage"
    bundle(stage / "Oscairn.app", "org.oscairn.test")

    def build(name):
        out, expanded = scratch / f"{name}.pkg", scratch / name
        subprocess.run([HERE / "macos.sh", stage, out], check=True, stdout=subprocess.DEVNULL)
        subprocess.run(["pkgutil", "--expand-full", out, expanded], check=True)
        distribution = ET.parse(expanded / "Distribution").getroot()
        return expanded, distribution, {c.get("id"): c for c in distribution.findall("choice")}

    # Only the formats the stage holds are choices.
    assert set(build("app-only")[2]) == {"app"}
    for name in ("clap", "vst3", "component"):
        bundle(stage / f"DAW Plugins/Oscairn.{name}", f"org.oscairn.test.{name}")
    expanded, distribution, choices = build("full")
    assert list(choices) == ["app", "clap", "vst3", "au"] == [line.get("choice") for line in distribution.find("choices-outline")]
    assert all(c.get("start_selected") == "true" for c in choices.values())
    assert [name for name, c in choices.items() if c.get("start_enabled") == "false"] == ["app"]
    # Installer.app prompts to close a running Oscairn.app before replacing it (#998).
    must_close = [a.get("id") for ref in distribution.findall("pkg-ref[@id='org.oscairn.installer.app']") for a in ref.findall("must-close/app")]
    assert must_close == ["org.oscairn.test"], must_close
    preinstall = expanded / "app.pkg/Scripts/preinstall"
    assert preinstall.is_file() and os.access(preinstall, os.X_OK), "app preinstall script missing"
    # As the system's own installer reads it: valid, and every choice on.
    shown = subprocess.run(["installer", "-showChoicesXML", "-pkg", scratch / "full.pkg", "-target", "/"], check=True, capture_output=True).stdout
    items = plistlib.loads(shown[shown.index(b"<?xml"):])
    while len(items) == 1 and items[0].get("childItems"):
        items = items[0]["childItems"]
    assert {i["choiceIdentifier"]: i["choiceIsSelected"] for i in items} == dict.fromkeys(choices, 1), items

    # What each package would put where, and never into a copy elsewhere or not at all.
    root = scratch / "root"
    for name, place in places.items():
        package = expanded / f"{name}.pkg"
        info = ET.parse(package / "PackageInfo").getroot()
        assert not info.findall("relocate/*") and not info.findall("bundle-version/*"), ET.tostring(info)
        target = root / info.get("install-location").lstrip("/")
        shutil.copytree(package / "Payload", target, dirs_exist_ok=True)
        assert (root / place).exists(), place

    def left():
        return {name for name, place in places.items() if (root / place).exists()}

    def uninstall(*args, answer="", ok=True):
        done = subprocess.run([root / places["uninstaller"], *args], input=answer, text=True, capture_output=True, cwd=scratch / "trap",
                              env={**os.environ, "OSCAIRN_UNINSTALL_ROOT": str(root)})
        assert (done.returncode == 0) == ok, (args, done.stdout, done.stderr)

    write(scratch / "trap/all")  # what an answer of * must not turn into
    write(root / "Library/Audio/Plug-Ins/VST3/Other.vst3")
    for args, answer in ((["vst"], ""), (["vst3", "aax"], ""), ([], "\n"), ([], "*\n")):
        uninstall(*args, answer=answer, ok=False)
        assert left() == set(places), (args, answer)
    uninstall("vst3")
    assert left() == set(places) - {"vst3"}
    uninstall(answer="clap au\n")
    assert left() == {"app", "uninstaller"}
    uninstall("all")
    assert left() == set() and (root / "Library/Audio/Plug-Ins/VST3/Other.vst3").exists()


def windows(scratch):
    found = shutil.which("iscc") or next(iter(pathlib.Path(os.environ["ProgramFiles(x86)"]).glob("Inno Setup */ISCC.exe")))
    write(scratch / "stage/Oscairn/oscairn-ui.exe")
    write(scratch / "stage/Oscairn/plugins/a/b.clap")
    for name in ("clap", "vst3"):
        write(scratch / f"stage/DAW Plugins/Oscairn.{name}")
    subprocess.run([found, "/Q", f"/DStage={scratch / 'stage'}", "/DVersion=0.1.0", f"/O{scratch}", HERE / "windows.iss"], check=True)
    setup = scratch / "Oscairn-0.1.0-windows-x86_64-setup.exe"
    common, app = pathlib.Path(os.environ["CommonProgramFiles"]), pathlib.Path(os.environ["ProgramFiles"]) / "Oscairn"
    places = {"app": app / "oscairn-ui.exe", "nested": app / "plugins/a/b.clap",
              "clap": common / "CLAP/Oscairn.clap", "vst3": common / "VST3/Oscairn.vst3"}
    quiet = ["/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART"]

    def left():
        return {name for name, place in places.items() if place.exists()}

    assert not left(), "Oscairn is installed here already"
    subprocess.run([setup, *quiet], check=True)
    assert left() == set(places), left()
    subprocess.run([setup, *quiet, "/COMPONENTS=app,vst3"], check=True)
    assert left() == set(places) - {"clap"}, left()
    subprocess.run([setup, *quiet], check=True)  # an update keeps the formats chosen before
    assert left() == set(places) - {"clap"}, left()
    subprocess.run([app / "unins000.exe", *quiet], check=True)
    assert left() == set(), left()


with tempfile.TemporaryDirectory() as folder:
    # Resolved: macOS's temporary folder is behind a link.
    scratch = pathlib.Path(folder).resolve()
    if sys.argv[1:] == ["--setup"]:
        windows(scratch)
    else:
        linux(scratch / "linux")
        if sys.platform == "darwin":
            macos(scratch)
print("installers: ok")
