// Minimal macOS stand-in for <linux/input.h>, only the ABI InputKeys.cpp and the oracle use:
// struct input_event (a 16-byte timeval, then type u16, code u16, value i32; 24 bytes, as on the
// unit's 64-bit Linux) and EV_KEY. EVIOCGNAME is only referenced by find(), which the oracle never
// calls. On Linux the system header is used instead (the Rust test adds this dir only off Linux).
#pragma once
#include <cstdint>
struct input_event { uint64_t sec; uint64_t usec; uint16_t type; uint16_t code; int32_t value; };
#define EV_KEY 1
#define EVIOCGNAME(len) (0x80000000u | (len))
