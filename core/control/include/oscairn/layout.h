// SPDX-License-Identifier: AGPL-3.0-or-later
//
// The oscairn.layout file format (docs/layout-file.md, docs/layout-file.schema.json): a plugin's
// screen as versioned data, one file per screen mode, validated at the plugin check so the file
// cannot crash the Rust UI that renders it (RFC 0048, "Layout files"). This header is the
// reference implementation of the format's validation. The format names Oscairn's elements
// (knob, slider, drawbar, switch, list, label, image, table, detail, view) and binds parameters by module
// path, oscairn.ui field and index; every reference must resolve to a parameter the plugin
// really declares.
#pragma once
#include "oscairn/control.h"
#include <string>
#include <vector>


namespace oscairn
{
    // Validates one layout file's text against the oscairn.layout schema and a plugin's real
    // parameters: the format and version, the screen (a mode the RFC defines, with a minimum
    // size), every element, every rich view name, and every parameter reference (a binding, a
    // table's rows, a detail's bindings and a visibility rule's condition) resolving to a
    // parameter the plugin declares. Returns the first problem, naming the file, the JSON path
    // and the trouble, as "<file>: <path> <problem>"; empty when the layout is valid.
    std::string layoutError(const std::string& text, const std::string& file, const std::vector<Control::ParamInfo>& parameters);
}
