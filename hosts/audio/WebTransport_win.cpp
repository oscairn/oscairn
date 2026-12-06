// SPDX-License-Identifier: AGPL-3.0-or-later
// Package repositories on the web (RFC 0031) on Windows: none yet. Linux has libcurl (WebTransport.cpp), macOS NSURLSession.
// shortcut: no transport is set, so a repository on the web cannot be reached on Windows; a local one and the packages
// that come with the release can. Port it with WinHTTP (RFC 0041).
#include "WebTransport.h"

namespace oscairn::host
{
    void useWebTransport() {}
}
