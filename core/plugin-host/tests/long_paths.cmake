# SPDX-License-Identifier: AGPL-3.0-or-later
# PROGRAM carries src/long_paths.manifest, as MSVC's tools merge it into the program (oscairn_long_paths, core/CMakeLists.txt).
file(STRINGS "${PROGRAM}" found REGEX "longPathAware[^>]*>true<")
if(NOT found)
    message(FATAL_ERROR "${PROGRAM} has no manifest with longPathAware: Windows refuses it paths over 260 characters")
endif()
