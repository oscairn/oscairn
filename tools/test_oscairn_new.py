#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Tests for tools/oscairn-new.py (RFC 0048 steps 2 and 12, issues #392 and #403)."""

from __future__ import annotations

import importlib.util
import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent
SCRIPT = REPO_ROOT / "tools" / "oscairn-new.py"

spec = importlib.util.spec_from_file_location("oscairn_new", SCRIPT)
assert spec and spec.loader
oscairn_new = importlib.util.module_from_spec(spec)
spec.loader.exec_module(oscairn_new)


def find_cxx() -> str | None:
    for candidate in (os.environ.get("CXX"), "clang++", "g++", "c++", "cl.exe", "cl"):
        if candidate and shutil.which(candidate):
            return candidate
    return None


def is_msvc(cxx: str) -> bool:
    return Path(cxx).name.lower() in ("cl", "cl.exe")


class OscairnNewTests(unittest.TestCase):
    def test_hostile_inputs_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            for bad_name in ("", "../escape", "MySynth", "1synth", "bad name", "a/b"):
                with self.assertRaises(ValueError):
                    oscairn_new.scaffold(bad_name, lang="rust", kind="instrument", out_dir=base / "x")
            for bad_id in ("", "nodot", "Com.Upper.Id", "a..b", "bad id"):
                with self.assertRaises(ValueError):
                    oscairn_new.scaffold("ok-synth", lang="cpp", kind="instrument", plugin_id=bad_id, out_dir=base / "y")
            for bad_vendor in ("", 'Evil";', "Line\nBreak", "Bad\\Slash", " leading", "x" * 65):
                with self.assertRaises(ValueError):
                    oscairn_new.scaffold("ok-synth", lang="rust", kind="instrument", vendor=bad_vendor, out_dir=base / "z")
            non_empty = base / "occupied"
            non_empty.mkdir()
            (non_empty / "keep.txt").write_text("hi", encoding="utf-8")
            with self.assertRaises(ValueError):
                oscairn_new.scaffold("ok-synth", lang="cpp", kind="effect", out_dir=non_empty)

    def test_cpp_instrument_and_effect_compile_and_expose_hints(self) -> None:
        cxx = find_cxx()
        if not cxx:
            self.skipTest("no C++ compiler found")

        with tempfile.TemporaryDirectory() as tmp:
            for kind, expected_params in (("instrument", 3), ("effect", 1)):
                out = Path(tmp) / f"demo-{kind}"
                oscairn_new.scaffold(f"demo-{kind}", lang="cpp", kind=kind, vendor="TestLab", out_dir=out)

                # Verify CI workflow and layout file exist and are well-formed.
                ci = (out / ".github/workflows/ci.yml").read_text(encoding="utf-8")
                for token in ("ubuntu-latest", "macos-15", "windows-latest", "oscairn-plugin-check", "oscairn-sign"):
                    self.assertIn(token, ci)
                layout = json.loads((out / f"Layouts/demo-{kind}.json").read_text(encoding="utf-8"))
                self.assertEqual(layout["format"], "oscairn.layout")
                self.assertEqual(len(layout["pages"][0]["elements"]), expected_params)

                # Compile the generated plugin + a tiny driver that checks clap_entry, params, and oscairn.ui hints.
                driver = out / "check_driver.cpp"
                driver.write_text(
                    f"""\
#include "src/plugin.cpp"
#include <cstdio>
#include <cstring>

int main() {{
    const auto* factory = static_cast<const clap_plugin_factory_t*>(clap_entry.get_factory(CLAP_PLUGIN_FACTORY_ID));
    if (!factory || factory->get_plugin_count(factory) != 1) return 1;
    const auto* desc = factory->get_plugin_descriptor(factory, 0);
    if (!desc || std::strcmp(desc->id, "com.testlab.demo-{kind}") != 0) return 2;
    const clap_host_t host{{CLAP_VERSION_INIT, nullptr, "test", "", "", "1",
        [](const clap_host_t*, const char*) -> const void* {{ return nullptr; }},
        [](const clap_host_t*) {{}}, [](const clap_host_t*) {{}}, [](const clap_host_t*) {{}}}};
    const clap_plugin_t* p = factory->create_plugin(factory, &host, desc->id);
    if (!p || !p->init(p)) return 3;
    const auto* params = static_cast<const clap_plugin_params_t*>(p->get_extension(p, CLAP_EXT_PARAMS));
    const auto* ui = static_cast<const oscairn_plugin_ui_t*>(p->get_extension(p, OSCAIRN_EXT_UI));
    if (!params || params->count(p) != {expected_params} || !ui) return 4;
    oscairn_param_hint_t h{{}};
    if (!ui->param_hint(p, 1, &h) || h.role != OSCAIRN_ROLE_LEVEL) return 5;
    p->destroy(p);
    std::printf("ok: demo-{kind}\\n");
    return 0;
}}
""",
                    encoding="utf-8",
                )
                exe = out / (f"check_{kind}.exe" if os.name == "nt" else f"check_{kind}")
                includes = [
                    str(REPO_ROOT / "sdk/cpp/include"),
                    str(REPO_ROOT / "core/clap-ext/include"),
                    str(REPO_ROOT / "core/clap-host/third_party/clap/include"),
                ]
                if is_msvc(cxx):
                    cmd = [
                        cxx,
                        "/nologo",
                        "/std:c++20",
                        "/EHsc",
                        "/W4",
                        "/WX",
                        *[f"/I{inc}" for inc in includes],
                        str(driver),
                        f"/Fe:{exe}",
                    ]
                else:
                    cmd = [
                        cxx,
                        "-std=c++20",
                        "-Wall",
                        "-Wextra",
                        "-Werror",
                        *[f"-I{inc}" for inc in includes],
                        str(driver),
                        "-o",
                        str(exe),
                    ]
                res = subprocess.run(cmd, cwd=out, capture_output=True, text=True)
                self.assertEqual(res.returncode, 0, f"compile failed:\n{res.stderr}")
                run = subprocess.run([str(exe)], capture_output=True, text=True)
                self.assertEqual(run.returncode, 0, f"driver failed:\n{run.stderr}")
                self.assertIn(f"ok: demo-{kind}", run.stdout)

    def test_rust_instrument_and_effect_build_and_pass_tests(self) -> None:
        cargo = shutil.which("cargo")
        if not cargo:
            self.skipTest("cargo not found")

        with tempfile.TemporaryDirectory() as tmp:
            target_dir = Path(tmp) / "shared-target"
            for kind, expected_params in (("instrument", 3), ("effect", 1)):
                out = Path(tmp) / f"rust-{kind}"
                oscairn_new.scaffold(
                    f"rust-{kind}",
                    lang="rust",
                    kind=kind,
                    vendor="TestLab",
                    out_dir=out,
                    sdk_path=REPO_ROOT,
                )

                ci = (out / ".github/workflows/ci.yml").read_text(encoding="utf-8")
                for token in ("ubuntu-latest", "macos-15", "windows-latest", "oscairn-plugin-check", "oscairn-sign"):
                    self.assertIn(token, ci)
                layout = json.loads((out / f"Layouts/rust-{kind}.json").read_text(encoding="utf-8"))
                self.assertEqual(len(layout["pages"][0]["elements"]), expected_params)

                # Copy the SDK's Cargo.lock so cargo runs completely offline with zero downloads.
                shutil.copy(REPO_ROOT / "sdk/rust/Cargo.lock", out / "Cargo.lock")
                res = subprocess.run(
                    [cargo, "test", "--offline", "--target-dir", str(target_dir)],
                    cwd=out,
                    capture_output=True,
                    text=True,
                )
                self.assertEqual(res.returncode, 0, f"cargo test failed:\n{res.stdout}\n{res.stderr}")


if __name__ == "__main__":
    unittest.main()
