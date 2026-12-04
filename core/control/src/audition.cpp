// SPDX-License-Identifier: AGPL-3.0-or-later
//
// Audition (RFC 0021): a library item tried without keeping it. What it replaces is kept as the
// undo history keeps a removed plugin: the model before it, holding the plugins themselves, so
// stopping puts back the same instances with their state and prepared sounds, not copies.
// Comparing versions (RFC 0043) is an audition whose tried item plays at the newer versions (side
// b) beside what it set aside (side a); switching swaps which one plays, loading neither again.
#include "oscairn/session.h"

namespace oscairn
{
    void Session::auditionStart(const std::string& id, uint32_t part, const std::vector<Compared>& versions)
    {
        if(audition_) auditionStop(false);
        const auto* item = library().find(id);
        if(!item || (item->kind != "sound" && item->kind != "performance")) throw std::invalid_argument("no such Performance or Sound in the library");
        const auto found = *item;
        if(found.kind == "sound") findPart(part); // throws for one that is not there
        if(!versions.empty() && budget_.cpu > 0)
        {
            // Both sides stay loaded, so both must fit (RFC 0025); nothing is evicted for a compare.
            // shortcut: the tried item is counted at its saved versions, whose figures the newer build borrows until it is measured (measurementFor); count `to`'s own once it is.
            if(const auto e = estimate(found.path); !e.seamless)
            {
                std::string pair;
                for(const auto& v : versions) pair += (pair.empty() ? "" : ", ") + v.id + " " + v.from + " and " + v.to;
                const auto ceiling = memoryCeiling(), both = e.memory + estimate().memory;
                throw std::runtime_error("comparing " + found.name + " with " + pair + " needs both loaded at once, " +
                                         (ceiling && both > ceiling ? std::to_string((both - ceiling + (1 << 20) - 1) >> 20) + " MiB more than is free" : "more audio time than this device allows"));
            }
        }
        Auditioning a;
        a.what = {found.id, found.kind, found.kind == "sound" ? part : 0};
        record(); // an edit waiting for its step comes first
        a.before = std::make_shared<const Model>(model());
        a.undo = undo_; a.redo = redo_; a.floor = floor_; a.saved = saved_;
        a.info = info_; a.tempo = tempo_.load(); a.clock = clockSource_.load(); a.scene = scene_; a.mappingScene = mappingScene_;
        if(found.kind == "sound") loadSoundInto(part, found.path); // as loading it, but not marked used
        else
        {
            // This Performance stays loaded while the other plays: both must fit (RFC 0025).
            // shortcut: the estimate counts once an open instance a node would keep as it is (issue 330), which an audition never does; auditioning the open Performance itself undercounts, count it whole if that is ever offered.
            if(budget_.cpu > 0)
                if(const auto e = estimate(found.path); e.fits && !e.seamless)
                    throw std::runtime_error("auditioning " + found.name + " needs room for it and the open Performance together, more than this device allows");
            // As opening it, but not marked used, and taking over none of the instances set aside,
            // which stopping puts back as they were (RFC 0021).
            struct Keeping { bool& keep; ~Keeping() { keep = false; } } keeping{keepInstances_ = true};
            loadPerformance(found.path);
        }
        audition_ = std::move(a);
        if(versions.empty()) return;
        try
        {
            // The tried item's nodes move as parts.useVersion moves them: state, ports and claim checked, all or none.
            std::set<NodeId> tried;
            for(const auto& [n, name] : nodes_) if(!audition_->before->nodes.count(n)) tried.insert(n);
            const auto mark = undo_.size();
            for(const auto& v : versions)
            {
                std::vector<NodeId> nodes;
                for(const auto n : tried) if(const auto& d = graph_.host(n).descriptor(); d.id == v.id && d.version == v.from) nodes.push_back(n);
                if(nodes.empty()) throw std::invalid_argument(found.name + " does not play " + v.id + " " + v.from);
                useVersion({v.format, v.id, v.from}, v.to, nodes);
            }
            // One step, the audition's own: its item at the old versions is not held loaded for an undo, only side a is.
            if(undo_.size() > mark)
            {
                auto last = std::move(undo_.back());
                undo_.erase(undo_.begin() + static_cast<std::ptrdiff_t>(mark), undo_.end());
                if(mark) { undo_.back().after = last.after; undo_.back().serial = last.serial; }
                else floor_ = last.serial; // a Performance opens with no history: kept, it reads unsaved
            }
            audition_->other = audition_->before;
            audition_->side = 'b';
        }
        catch(...)
        {
            auditionStop(false);
            throw;
        }
    }

    void Session::auditionSwitch(const std::string& side)
    {
        if(side != "a" && side != "b") throw std::invalid_argument("side is a or b");
        if(!audition_ || !audition_->side) throw std::invalid_argument("no versions are being compared: start an audition with versions");
        if(audition_->side == side[0]) return;
        record(); // an edit waiting for its step comes first
        const auto to = audition_->other;
        audition_->other = std::make_shared<const Model>(model());
        // shortcut: only the model swaps; a compared Performance's info, tempo and scene stay side b's, the same item's but for its versions when comparing it with itself.
        soundInstead(*to);
        audition_->side = side[0];
        ++revision_; publish(ChangeKind::Resync);
    }

    void Session::soundInstead(const Model& to)
    {
        // What plays rings out where it is, as the last Performance's does after a change:
        // its sound stays, its notes drain, nothing new reaches it.
        std::set<NodeId> going;
        for(const auto& [n, name] : nodes_) if(!to.nodes.count(n)) going.insert(n);
        for(const auto n : going)
        {
            nodes_.erase(n); leaving_.insert(n); graph_.setRetiring(n, true);
            std::erase_if(observed_, [&](const auto& entry) { return entry.first.first == n; });
            valueRevisions_.erase(n);
        }
        for(const auto& e : graph_.describe().notes) if(going.count(e.second)) graph_.setDraining(e.first, e.second, true);
        // What was set aside sounds again: out of the leaving ones if it was still ringing.
        for(const auto& [n, named] : to.nodes) if(leaving_.erase(n)) graph_.setRetiring(n, to.disabled.count(n) != 0);
        apply(model(), to);
        observed_.clear(); valueRevisions_.clear();
        for(const auto& [n, name] : nodes_) for(const auto& p : graph_.host(n).parameters()) observed_[{n, p.id}] = graph_.host(n).parameterValue(p.id);
    }

    void Session::auditionStop(bool keep)
    {
        if(!audition_) return;
        if(audition_->side == 'a') keep = false; // keeping side a, what was set aside, is stopping
        auto a = std::move(*audition_);
        audition_.reset();
        if(keep) // kept: it was used; what was set aside goes (a Performance's is already ringing out)
        {
            library().used(a.what.id);
            if(const auto* item = library().find(a.what.id); item && a.what.kind == "performance") remember(item->path);
            return;
        }
        // The tried plugins ring out where they are; what was set aside sounds again.
        soundInstead(*a.before);
        undo_ = std::move(a.undo); redo_ = std::move(a.redo); floor_ = a.floor; saved_ = a.saved; mergeable_ = false;
        if(a.what.kind == "performance")
        {
            info_ = a.info; tempo_.store(a.tempo); clockSource_.store(a.clock);
            scene_ = a.scene; mappingScene_ = a.mappingScene; transition_.reset(); pendingScene_.reset();
            rungOut_ = disabled_; // as opening it: what is off has rung out
            syncWires(); commit();
        }
        ++revision_; publish(ChangeKind::Resync);
    }
}
