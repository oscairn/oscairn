// SPDX-License-Identifier: AGPL-3.0-or-later
#pragma once
// The fixture effect's embedded editor on Linux (KICK_FIXTURE_X11), as a JUCE plugin makes one: a window of its own X
// connection put in the host's, its events arriving by clap.posix-fd-support. libxcb is opened at run time (no headers
// needed to build the tests). A click sets the gain to its place across the window; the window's name says "embedded"
// once the host has sent XEMBED's welcome.
#include <cstdint>
#include <cstdlib>
#include <cstring>
#include <dlfcn.h>

struct X11Editor
{
    struct Cookie { unsigned sequence; };
    struct Screens { uint32_t* data; int rem, index; };
    struct Event { uint8_t type, detail; uint16_t sequence; uint32_t words[7]; };
    void* connection = nullptr;
    uint32_t window = 0, width = 320, height = 200, root = 0, xembed = 0, info = 0;

    template<class F> static F* call(const char* name)
    {
        static void* library = dlopen("libxcb.so.1", RTLD_NOW);
        auto* f = library ? dlsym(library, name) : nullptr;
        if (!f) std::abort();
        return reinterpret_cast<F*>(f);
    }
    uint32_t atom(const char* name)
    {
        const auto cookie = call<Cookie(void*, uint8_t, uint16_t, const char*)>("xcb_intern_atom")(connection, 0, uint16_t(std::strlen(name)), name);
        auto* reply = call<uint32_t*(void*, Cookie, void**)>("xcb_intern_atom_reply")(connection, cookie, nullptr);
        const uint32_t result = reply ? reply[2] : 0; std::free(reply); return result;
    }
    void property(uint32_t name, uint32_t type, uint8_t format, uint32_t count, const void* data)
    {
        call<Cookie(void*, uint8_t, uint32_t, uint32_t, uint32_t, uint8_t, uint32_t, const void*)>("xcb_change_property")(connection, 0, window, name, type, format, count, data);
    }
    void flush() { call<int(void*)>("xcb_flush")(connection); }
    bool open()
    {
        connection = call<void*(const char*, int*)>("xcb_connect")(nullptr, nullptr);
        if (call<int(void*)>("xcb_connection_has_error")(connection)) { close(); return false; }
        root = *call<Screens(const void*)>("xcb_setup_roots_iterator")(call<const void*(void*)>("xcb_get_setup")(connection)).data;
        xembed = atom("_XEMBED"); info = atom("_XEMBED_INFO");
        window = call<uint32_t(void*)>("xcb_generate_id")(connection);
        const uint32_t events = 1u << 2; // button presses
        call<Cookie(void*, uint8_t, uint32_t, uint32_t, int16_t, int16_t, uint16_t, uint16_t, uint16_t, uint16_t, uint32_t, uint32_t, const uint32_t*)>("xcb_create_window")(
            connection, 0, window, root, 0, 0, uint16_t(width), uint16_t(height), 0, 1, 0, 1u << 11, &events);
        const uint32_t mapped[]{0, 1}; property(info, info, 32, 2, mapped);
        return true;
    }
    int descriptor() { return call<int(void*)>("xcb_get_file_descriptor")(connection); }
    void embed(uint32_t parent) { call<Cookie(void*, uint32_t, uint32_t, int16_t, int16_t)>("xcb_reparent_window")(connection, window, parent, 0, 0); flush(); }
    void show(bool on) { call<Cookie(void*, uint32_t)>(on ? "xcb_map_window" : "xcb_unmap_window")(connection, window); flush(); }
    void size(uint32_t w, uint32_t h)
    {
        width = w; height = h; const uint32_t values[]{w, h};
        call<Cookie(void*, uint32_t, uint16_t, const uint32_t*)>("xcb_configure_window")(connection, window, 4 | 8, values); flush();
    }
    // The events waiting; where across the window the last click was, or -1.
    double clicked()
    {
        double at = -1;
        while (auto* e = static_cast<Event*>(call<void*(void*)>("xcb_poll_for_event")(connection)))
        {
            if ((e->type & 0x7f) == 4) at = double(int16_t(e->words[5] & 0xffff)) / width;
            if ((e->type & 0x7f) == 33 && e->words[1] == xembed && e->words[3] == 0) property(39, 31, 8, 8, "embedded");
            std::free(e);
        }
        flush(); return at;
    }
    void close() { if (connection) call<void(void*)>("xcb_disconnect")(connection); connection = nullptr; window = 0; }
};
