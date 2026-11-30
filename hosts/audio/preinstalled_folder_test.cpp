// SPDX-License-Identifier: AGPL-3.0-or-later
//
// preinstalledFolder (PreinstalledFolder.h): Resources/Preinstalled beside the app's MacOS folder
// when there is one (macOS), otherwise Preinstalled beside the programs (the Linux tarball's bin/).
#include "PreinstalledFolder.h"

#include <cstdio>
#include <filesystem>
#include <unistd.h>

static int failures = 0;
static void check( bool ok, const char* what ) { if( !ok ) { std::fprintf( stderr, "FAIL: %s\n", what ); ++failures; } }

int main()
{
    namespace fs = std::filesystem;
    const auto root = fs::temp_directory_path() / ( "oscairn-preinstalled-folder-" + std::to_string( ::getpid() ) );

    // Linux: <root>/bin/Oscairn, the snapshot in <root>/bin/Preinstalled.
    const auto bin = root / "linux/bin";
    fs::create_directories( bin );
    check( oscairn::host::preinstalledFolder( bin / "Oscairn" ) == bin / "Preinstalled", "Linux: Preinstalled beside the programs" );

    // macOS: Oscairn.app/Contents/MacOS/Oscairn, the snapshot in Contents/Resources/Preinstalled.
    const auto mac = root / "Oscairn.app/Contents";
    fs::create_directories( mac / "MacOS" );
    fs::create_directories( mac / "Resources/Preinstalled" );
    check( oscairn::host::preinstalledFolder( mac / "MacOS/Oscairn" ) == mac / "Resources/Preinstalled", "macOS: Resources/Preinstalled" );

    fs::remove_all( root );
    if( failures == 0 ) std::fprintf( stderr, "ok\n" );
    return failures ? 1 : 0;
}
