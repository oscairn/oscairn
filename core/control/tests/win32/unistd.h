// SPDX-License-Identifier: AGPL-3.0-or-later
//
// RFC 0041: the few POSIX calls the control tests that run on Windows make, for MSVC. Found as <unistd.h> and included
// first in each of those tests (core/control/CMakeLists.txt); not for the library's own sources.
#pragma once
#ifndef _WIN32
#error "tests/win32/unistd.h is for Windows"
#endif
#include <chrono>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <process.h> // getpid
#include <string>
#include <thread>

inline int usleep(unsigned microseconds) { std::this_thread::sleep_for(std::chrono::microseconds(microseconds)); return 0; }

// Setting a variable to "" removes it on Windows; no test here sets one empty.
inline int setenv(const char* name, const char* value, int overwrite) { return !overwrite && std::getenv(name) ? 0 : _putenv_s(name, value); }
// fs::path::c_str() is wide on Windows.
inline int setenv(const char* name, const wchar_t* value, int overwrite)
{
    const std::wstring wide(name, name + std::strlen(name)); // the tests' names are ASCII
    return !overwrite && _wgetenv(wide.c_str()) ? 0 : _wputenv_s(wide.c_str(), value);
}
inline int unsetenv(const char* name) { return _putenv_s(name, ""); }
#define popen _popen
#define pclose _pclose
