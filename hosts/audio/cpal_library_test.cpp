// SPDX-License-Identifier: AGPL-3.0-or-later
//
// The audio device library loads and answers with this engine's table (CpalBackend.cpp): found where this build put it, its
// version checked. No device is listed, asked about or opened.
#include "BufferSizes.h"
#include "CpalBackend.h"

#include <cstdio>
#include <exception>

int main()
{
    using Sizes = std::vector<uint32_t>;
    if( oscairn::host::commonBufferSizes( 0, 0 ) != Sizes{ 32, 64, 128, 256, 512, 1024, 2048 } ||
        oscairn::host::commonBufferSizes( 16, 4096 ) != Sizes{ 16, 32, 64, 128, 256, 512, 1024, 2048, 4096 } ||
        oscairn::host::commonBufferSizes( 48, 600 ) != Sizes{ 48, 64, 128, 256, 512, 600 } )
    { std::fprintf( stderr, "FAIL: the block sizes offered\n" ); return 1; }
    try
    {
        const auto backend = oscairn::host::makeCpalBackend();
        if( !backend ) { std::fprintf( stderr, "FAIL: no backend\n" ); return 1; }
    }
    catch( const std::exception& e ) { std::fprintf( stderr, "FAIL: %s\n", e.what() ); return 1; }
    std::printf( "ok: the audio device library loads\n" );
    return 0;
}
