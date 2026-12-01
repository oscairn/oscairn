// SPDX-License-Identifier: AGPL-3.0-or-later
#pragma once
// The block sizes offered to choose from for a device whose range is [low, high] frames (0, 0: it cannot say): the common ones,
// 32 to 2048 in powers of two, that the range takes, with what the device reports at its ends.

#include <algorithm>
#include <cstdint>
#include <vector>

namespace oscairn::host
{
    inline std::vector<uint32_t> commonBufferSizes( uint32_t low, uint32_t high )
    {
        std::vector<uint32_t> sizes;
        for( uint32_t size = 32; size <= 2048; size *= 2 ) if( high == 0 || ( size >= low && size <= high ) ) sizes.push_back( size );
        if( high != 0 ) { sizes.push_back( low ); sizes.push_back( high ); }
        std::sort( sizes.begin(), sizes.end() );
        sizes.erase( std::unique( sizes.begin(), sizes.end() ), sizes.end() );
        return sizes;
    }
}
