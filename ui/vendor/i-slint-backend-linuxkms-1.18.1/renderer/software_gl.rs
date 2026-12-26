// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

//! Oscairn's: whether an OpenGL is a GPU's. No dependency, so the UI's tests (ui/src/tests.rs) take
//! this file as it is on any computer.

/// Whether GL_RENDERER names one of Mesa's drivers that draw on the CPU, which Mesa gives where a
/// display has no GPU driver (also behind another: "zink Vulkan 1.4(llvmpipe ...)"). One is
/// no GPU: Slint's software renderer, made for the CPU, draws there instead.
pub fn is_software(gl_renderer: &str) -> bool {
    let name = gl_renderer.to_ascii_lowercase();
    ["llvmpipe", "softpipe", "swrast", "software rasterizer"].iter().any(|s| name.contains(s))
}
