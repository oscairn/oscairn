// SPDX-License-Identifier: AGPL-3.0-or-later
#include "ControllerSurfaces.h"
#include <algorithm>
#include <chrono>

namespace oscairn::host
{
    namespace
    {
        double now() { return std::chrono::duration<double>(std::chrono::steady_clock::now().time_since_epoch()).count(); }
        auto key(const Assignment& a) { return std::tuple{int(a.kind), a.node, a.param, a.id}; }
    }

    void ControllerSurfaces::bind(const std::map<uint8_t, Key>& sources, const std::map<Key, bool>& displays, bool feedback)
    {
        {
            std::lock_guard lock(lock_);
            sources_ = sources;
            queue_.clear();
        }
        surfaces_.clear();
        for(const auto& [port, display] : displays) surfaces_[port].second = display;
        knobs_.reset();
        outputs_ = feedback;
    }

    void ControllerSurfaces::midi(uint8_t source, const uint8_t* bytes, size_t size) noexcept
    {
        if(size == 0 || size > 3) return;
        std::lock_guard lock(lock_);
        const auto port = sources_.find(source);
        if(port == sources_.end() || queue_.size() >= 1024) return;
        Incoming in{port->second, {}};
        std::copy_n(bytes, size, in.bytes); // channel pressure has two bytes; the third stays 0
        queue_.push_back(in);
    }

    void ControllerSurfaces::service(const Send& send)
    {
        std::vector<Incoming> taken;
        {
            std::lock_guard lock(lock_);
            taken.swap(queue_);
        }
        if(taken.empty() && !outputs_) return;
        // What the controls play, read again at most five times a second while they move, and ten
        // times a second for what goes back; and whenever a value changed, so motor faders and knobs follow at once.
        auto values = session_.liveValues();
        const bool moved = values != values_;
        values_ = std::move(values);
        const bool fresh = moved || now() - sourceTime_ > (taken.empty() ? .1 : .2);
        if(fresh)
        {
            graph_ = session_.graphState();
            view_ = session_.controllerSurface();
            source_ = assignmentSource(graph_, session_.assignments(), [this](NodeId n) { return parametersOf(n); });
            source_.screen = view_.screen; // screen knobs play the editor page shown
            sourceTime_ = now();
        }
        std::vector<ControllerMapping::Action> actions;
        // Applied once per target below, but read back at once: pickup compares each message with the
        // target's value, so it must see the one before it, not the last tick's.
        auto keep = [&](ControllerMapping::Action a) { recent_[key(a.target)] = {a.value, now()}; actions.push_back(std::move(a)); };
        for(const auto& in : taken)
        {
            const auto surface = surfaces_.find(in.port);
            if(surface == surfaces_.end()) continue;
            const MackieControl::State state{graph_.parts, playing()};
            for(const auto& a : surface->second.first.handle(state, source_, in.bytes, 3, [this](const Assignment& t) { return value(t); }))
                switch(a.kind)
                {
                case MackieControl::Action::Kind::Set: keep({{}, a.target, a.value}); break;
                case MackieControl::Action::Kind::Play: session_.setPlaying(true); break;
                case MackieControl::Action::Kind::Stop: session_.setPlaying(false); break;
                case MackieControl::Action::Kind::Solo:
                    try { session_.setPartSolo(a.part, a.on); session_.commit(); } catch(const std::invalid_argument&) {} // a part another client removed meanwhile
                    break;
                }
        }
        for(const auto& action : ControllerMapping::latest(std::move(actions))) apply(action);
        if(fresh || !taken.empty()) feedback(send);
    }

    bool ControllerSurfaces::playing() { return session_.transportState().playing; }

    void ControllerSurfaces::feedback(const Send& send)
    {
        if(!outputs_ || sourceTime_ < 0) return;
        const MackieControl::State state{graph_.parts, playing()};
        for(auto& [port, surface] : surfaces_)
            for(const auto& m : surface.first.feedback(state, surface.second)) send(port, m.data(), m.size());
        const auto resolved = resolveControls(source_, view_.groups, view_.part, view_.positions);
        for(const auto& m : knobs_.update(view_.groups, resolved, view_.positions, [this](const Assignment& a) { return value(a); }))
            send({m.device, m.port}, m.bytes.data(), m.bytes.size());
    }

    std::vector<Control::ParamInfo> ControllerSurfaces::parametersOf(NodeId node)
    {
        // Read once per plugin: a node replaced by another plugin is read again.
        std::string plugin;
        for(const auto& n : graph_.topology.nodes) if(n.id == node) plugin = n.plugin.id;
        auto& cached = parameters_[node];
        if(cached.first != plugin || plugin.empty()) { try { cached = {plugin, session_.parameters(node)}; } catch(const std::exception&) { cached = {plugin, {}}; } }
        return cached.second;
    }

    double ControllerSurfaces::value(const Assignment& t)
    {
        // A value set here in the last half second is newer than what reads back.
        if(const auto it = recent_.find(key(t)); it != recent_.end() && now() - it->second.second < .5) return it->second.first;
        switch(t.kind)
        {
        case Assignment::Kind::Parameter:
        {
            if(!session_.hasParameter(t.node, t.param)) return 0;
            const auto info = session_.parameterInfo(t.node, t.param);
            return info.maximum > info.minimum ? (session_.parameter(t.node, t.param) - info.minimum) / (info.maximum - info.minimum) : 0;
        }
        case Assignment::Kind::Control: for(const auto& m : graph_.macros) if(m.id == t.id) return m.value; return 0;
        case Assignment::Kind::PartLevel: for(const auto& p : graph_.parts) if(p.id == t.id) return p.level; return 0;
        case Assignment::Kind::PartMute: for(const auto& p : graph_.parts) if(p.id == t.id) return p.mute ? 1 : 0; return 0;
        case Assignment::Kind::Scene: return graph_.scene == t.id ? 1 : 0;
        case Assignment::Kind::None: case Assignment::Kind::Panic: break;
        }
        return 0;
    }

    void ControllerSurfaces::apply(const ControllerMapping::Action& a)
    {
        const auto& t = a.target;
        const double v = a.value;
        recent_[key(t)] = {v, now()};
        try
        {
            switch(t.kind)
            {
            case Assignment::Kind::Parameter:
                if(session_.hasParameter(t.node, t.param)) { const auto info = session_.parameterInfo(t.node, t.param); session_.setParameter(t.node, t.param, info.minimum + v * (info.maximum - info.minimum)); }
                break;
            case Assignment::Kind::Control: session_.setMacro(t.id, v); break;
            case Assignment::Kind::PartLevel: session_.setPartLevel(t.id, v, value({Assignment::Kind::PartMute, 0, 0, t.id}) >= .5); session_.commit(); break;
            case Assignment::Kind::PartMute: session_.setPartLevel(t.id, value({Assignment::Kind::PartLevel, 0, 0, t.id}), v >= .5); session_.commit(); break;
            case Assignment::Kind::Scene: session_.selectScene(t.id); break;
            case Assignment::Kind::Panic: session_.allNotesOff(); break;
            case Assignment::Kind::None: break;
            }
        }
        catch(const std::invalid_argument&) {} // a part or control another client removed meanwhile
    }
}
