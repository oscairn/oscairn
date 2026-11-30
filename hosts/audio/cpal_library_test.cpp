// SPDX-License-Identifier: AGPL-3.0-or-later
//
// The audio device library loads and answers with this engine's table (CpalBackend.cpp): found where this build put it, its
// version checked. No device is listed, asked about or opened.
#include "CpalBackend.h"

#include <cstdio>
#include <exception>

int main()
{
    try
    {
        const auto backend = oscairn::host::makeCpalBackend();
        if( !backend ) { std::fprintf( stderr, "FAIL: no backend\n" ); return 1; }
    }
    catch( const std::exception& e ) { std::fprintf( stderr, "FAIL: %s\n", e.what() ); return 1; }
    std::printf( "ok: the audio device library loads\n" );
    return 0;
}
