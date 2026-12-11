// SPDX-License-Identifier: AGPL-3.0-or-later
#pragma once
// The oracle's stand-in for core/plugin-host/include/oscairn/assets.h: extract.cpp needs only this
// one function from it, and the real header pulls in the whole host (clap, samplepack).
#include <filesystem>
#include <string>
namespace oscairn::assets
{
    std::string sha256File(const std::filesystem::path& file, uint64_t offset, uint64_t length);
}