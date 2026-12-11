// SPDX-License-Identifier: AGPL-3.0-or-later
//
// Plugin worker processes (RFC 0010; the worker is core/engine/rust/src/worker, its engine side worker_host): the layout's
// limits, and the control-socket encoding the C++ face reads (rust_worker_host.cpp). Internal to oscairn_plugin_host.
#pragma once
#include <kick_clap/Host.h>
#include "worker_shared.h"
#include <cstring>
#include <stdexcept>
#include <string>
#include <vector>

namespace oscairn::worker
{
    // The layout is worker_shared.h's, the one definition engine, worker and the Rust bindings share.
    constexpr uint32_t maxEvents = OSCAIRN_WORKER_MAX_EVENTS;
    constexpr uint32_t maxOutputEvents = OSCAIRN_WORKER_MAX_OUTPUT_EVENTS;
    constexpr uint32_t maxParameters = OSCAIRN_WORKER_MAX_PARAMETERS;
    constexpr uint32_t maxVoiceNotes = OSCAIRN_WORKER_MAX_VOICE_NOTES;
    static_assert(maxEvents == kick::clap::Host::maxProcessEvents && maxVoiceNotes == kick::clap::Host::maxBlockEvents);
    static_assert(sizeof(kick::clap::Event) == 64 && alignof(kick::clap::Event) == 8);
    static_assert(sizeof(oscairn_atomic_u32) == 4 && sizeof(oscairn_atomic_u64) == 8 && sizeof(oscairn_atomic_f64) == 8 &&
                  alignof(oscairn_atomic_u64) == 8 && alignof(oscairn_atomic_f64) == 8); // as the C view (bindgen) lays them out

    // The worker's replies and requests to the engine (worker_shared.h), by their C++ names.
    enum Reply : char
    {
        Failed = OSCAIRN_WORKER_FAILED, Done = OSCAIRN_WORKER_DONE, ResolveAsset = OSCAIRN_WORKER_RESOLVE_ASSET, Reserve = OSCAIRN_WORKER_RESERVE,
        Invalid = OSCAIRN_WORKER_INVALID, CreateAsset = OSCAIRN_WORKER_CREATE_ASSET, LibraryRoot = OSCAIRN_WORKER_LIBRARY_ROOT, ResolveSample = OSCAIRN_WORKER_RESOLVE_SAMPLE
    };

    // Length-prefixed messages over a stream socket.
    struct Writer
    {
        std::string data;
        Writer& u8(uint8_t v) { data.push_back(char(v)); return *this; }
        Writer& u32(uint32_t v) { data.append(reinterpret_cast<const char*>(&v), 4); return *this; }
        Writer& f64(double v) { data.append(reinterpret_cast<const char*>(&v), 8); return *this; }
        Writer& u64(uint64_t v) { data.append(reinterpret_cast<const char*>(&v), 8); return *this; }
        Writer& str(const std::string& v) { u32(uint32_t(v.size())); data += v; return *this; }
        Writer& bytes(const void* p, size_t n) { data.append(static_cast<const char*>(p), n); return *this; }
    };
    struct Reader
    {
        std::string data; size_t at = 0;
        void need(size_t n) { if(data.size() - at < n) throw std::runtime_error("Truncated worker message"); }
        uint8_t u8() { need(1); return uint8_t(data[at++]); }
        uint32_t u32() { uint32_t v; need(4); std::memcpy(&v, data.data() + at, 4); at += 4; return v; }
        double f64() { double v; need(8); std::memcpy(&v, data.data() + at, 8); at += 8; return v; }
        uint64_t u64() { uint64_t v; need(8); std::memcpy(&v, data.data() + at, 8); at += 8; return v; }
        // A record count, refused when the rest of the message cannot hold that many records of at least `minimum` bytes.
        uint32_t count(size_t minimum) { const auto n = u32(); if(n > (data.size() - at) / minimum) throw std::runtime_error("Worker sent an impossible count"); return n; }
        std::string str() { const auto n = u32(); need(n); std::string v = data.substr(at, n); at += n; return v; }
        void bytes(void* p, size_t n) { need(n); std::memcpy(p, data.data() + at, n); at += n; }
    };
    // A node's description as the worker writes it (worker/mod.rs's describe): its ports and its parameters.
    inline std::vector<kick::clap::Port> readPorts(Reader& r)
    {
        std::vector<kick::clap::Port> ports(r.count(16));
        for(auto& p : ports) { p.id = r.u32(); p.name = r.str(); p.channels = r.u32(); p.flags = r.u32(); }
        return ports;
    }
    inline std::vector<kick::clap::Parameter> readParameters(Reader& r)
    {
        std::vector<kick::clap::Parameter> parameters(r.count(84));
        for(auto& p : parameters)
        {
            p.id = r.u32(); p.name = r.str(); p.module = r.str(); p.minimum = r.f64(); p.maximum = r.f64(); p.defaultValue = r.f64(); p.flags = r.u32(); p.widget = r.u32(); p.priority = r.u32(); p.rangeHigh = r.u32(); p.group = r.u32(); p.role = r.u32();
            p.view = r.u32(); p.field = r.u32(); p.index = r.u32();
            const auto routings = r.u32();
            if(routings > 128) throw std::runtime_error("Worker sent too many algorithms");
            p.algorithms.resize(routings);
            for(auto& a : p.algorithms) for(auto& b : a) b = r.u8();
            const auto seconds = r.u32();
            if(seconds > 128) throw std::runtime_error("Worker sent too many times");
            p.seconds.resize(seconds);
            for(auto& s : p.seconds) s = r.f64();
        }
        return parameters;
    }
}
