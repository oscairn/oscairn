// SPDX-License-Identifier: AGPL-3.0-or-later
#pragma once
#include "oscairn/control_surface.h"
#include "oscairn/session.h"
#include <cstdint>
#include <functional>
#include <map>
#include <mutex>
#include <string>
#include <tuple>
#include <vector>

namespace oscairn::host
{
    /// Control surfaces the engine drives (RFC 0024), whatever UI runs: a Mackie Control port is
    /// read (its input's messages come from the engine's MIDI inputs, by source number) and played
    /// on the session, and its LEDs, faders and names, and the values of knobs whose profile takes
    /// them, go back through `send` to the outputs of the port's name. Matched by ControllerPorts.
    class ControllerSurfaces
    {
    public:
        explicit ControllerSurfaces(Session& session) : session_(session) {}
        struct Key { std::string device; uint32_t port = 1; bool operator<(const Key& o) const { return std::tie(device, port) < std::tie(o.device, o.port); } };
        /// Main thread: the Mackie ports by their input's source number, which of them have a
        /// display, and whether any output takes feedback. Their state starts again.
        void bind(const std::map<uint8_t, Key>& sources, const std::map<Key, bool>& displays, bool feedback);
        /// A MIDI input thread: a message from the input numbered `source`; ignored unless it is a bound Mackie port's.
        void midi(uint8_t source, const uint8_t* bytes, size_t size) noexcept;
        using Send = std::function<void(const Key&, const uint8_t* bytes, size_t size)>;
        /// Main thread, often: the messages taken, played on the session, and what changed sent back.
        void service(const Send& send);

    private:
        double value(const Assignment&);
        void apply(const ControllerMapping::Action&);
        void feedback(const Send& send);
        bool playing();
        std::vector<Control::ParamInfo> parametersOf(NodeId);

        Session& session_;
        double sourceTime_ = -1;
        bool outputs_ = false;
        // MIDI input threads queue messages under the lock; the main thread takes them.
        struct Incoming { Key port; uint8_t bytes[3]; };
        std::mutex lock_;
        std::map<uint8_t, Key> sources_;
        std::vector<Incoming> queue_;
        // Main thread.
        Control::GraphState graph_;
        Control::LiveValues values_;
        AssignmentSource source_;
        Control::SurfaceView view_;
        std::map<NodeId, std::pair<std::string, std::vector<Control::ParamInfo>>> parameters_;
        std::map<std::tuple<int, NodeId, uint32_t, uint32_t>, std::pair<double, double>> recent_; // value, when
        std::map<Key, std::pair<MackieControl, bool>> surfaces_;
        KnobFeedback knobs_;
    };
}
