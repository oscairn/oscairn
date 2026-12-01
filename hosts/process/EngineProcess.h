// SPDX-License-Identifier: AGPL-3.0-or-later
#pragma once
#include <string>

namespace oscairn::host
{
    /// Lifetime lock for an engine started by the desktop. Under this lock only,
    /// a refused connection permits removing a stale socket, never another file.
    class EngineLease
    {
    public:
        explicit EngineLease(const std::string& socketPath);
        ~EngineLease();
        EngineLease(const EngineLease&)=delete;
        EngineLease& operator=(const EngineLease&)=delete;
    private:
        int lock_=-1;
    };
}
