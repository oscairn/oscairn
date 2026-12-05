/* SPDX-License-Identifier: AGPL-3.0-or-later
 *
 * A stand-in for <lv2/urid/urid.h>, which this machine has no copy of. Urids.h needs only LV2_URID;
 * LV2_URID_Map and LV2_URID_Unmap are declared too, as the C++ host uses them, so the same header
 * serves the oracle and any other C++ that includes Urids.h without the LV2 development package.
 */
#ifndef LV2_URID_URID_H_SHIM
#define LV2_URID_URID_H_SHIM

#include <stdint.h>

typedef uint32_t LV2_URID;

typedef struct LV2_URID_Map {
    void* handle;
    LV2_URID (*map)(void* handle, const char* uri);
} LV2_URID_Map;

typedef struct LV2_URID_Unmap {
    void* handle;
    const char* (*unmap)(void* handle, LV2_URID urid);
} LV2_URID_Unmap;

#endif