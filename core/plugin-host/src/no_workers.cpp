// SPDX-License-Identifier: AGPL-3.0-or-later
//
// RFC 0041: where the plugin worker (RFC 0010) is not built yet, Windows, in place of WorkerHost.cpp: every plugin runs in
// the engine's process, a worker asked for is refused, and there are no worker processes to count, start or check.
#include "oscairn/plugin_host.h"
#include <atomic>
#include <stdexcept>

namespace oscairn
{
    namespace { std::atomic<int64_t> serviceInterval{0}; }
    uint64_t workerRequests() noexcept { return 0; }
    uint64_t workerFailures() noexcept { return 0; }
    ReplyBound::ReplyBound(std::chrono::milliseconds stall) noexcept : previous_(stall) {}
    ReplyBound::~ReplyBound() = default;
    void setWorkerServiceInterval(std::chrono::milliseconds interval) noexcept { serviceInterval.store(interval.count(), std::memory_order_relaxed); }
    std::chrono::milliseconds workerServiceInterval() noexcept { return std::chrono::milliseconds(serviceInterval.load(std::memory_order_relaxed)); }
    std::shared_ptr<PluginHost> loadPluginInWorker(const std::string&, const std::string&, const std::string& id, double, uint32_t, ProcessingMode, uint64_t, uint64_t)
    {
        throw std::runtime_error("Plugin workers are not available on this platform yet: " + id + " needs OSCAIRN_PLUGIN_WORKER unset");
    }
    void setPluginCost(const std::string&, double) {}
    size_t checkWorkers() { return 0; }
    void prestartWorkers(double, uint32_t, size_t) {}
    void dropSpareWorkers() {}
    std::vector<PluginHostInfo> pluginHosts() { return {}; }
}
