// SPDX-License-Identifier: AGPL-3.0-or-later
#pragma once
// Where the packages that come with a release are (RFC 0031): a repository snapshot in the app's
// Resources, beside Contents/MacOS (macOS), or in Preinstalled/ beside the programs, in bin/ (Linux).

#include "../common/Executable.h"
#include <filesystem>

namespace oscairn::host
{
    inline std::filesystem::path preinstalledFolder( const std::filesystem::path& executable )
    {
        const auto here = executable.parent_path();
        const auto shipped = here.parent_path() / "Resources" / "Preinstalled";
        std::error_code ec;
        return std::filesystem::is_directory( shipped, ec ) ? shipped : here / "Preinstalled";
    }
}
