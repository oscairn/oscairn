// SPDX-License-Identifier: AGPL-3.0-or-later
//
// A motion sequence set in a Performance (#564): the motion sequencer's lanes (plugins/motion-sequencer) through controls,
// saved, loaded and played with the transport stopped. The fixture's instrument plays exactly its gain while a note is held,
// so each output is a parameter's value at every sample. A Super Knob sequence moves two parameters, each over its own
// range; a Part's lane moves one of its own; a switch a Part and one for them all; another sequence in a scene; the tempo.
//   oscairn-motion-test MOTION.clap FIXTURE.clap
#include "oscairn/session.h"
#include "../../plugin-host/src/StateFiles.h"

#include <array>
#include <cmath>
#include <cstdio>
#include <span>
#include <string>
#include <vector>

using namespace oscairn;

namespace
{
    int failures = 0;
    void check(bool ok, const std::string& what) { if(!ok) { std::fprintf(stderr, "FAIL: %s\n", what.c_str()); ++failures; } }

    constexpr double rate = 48000;
    constexpr uint32_t block = 100; // no step starts with a block
    constexpr clap_id gain = 7; // the fixture's
    // The motion sequencer's (plugins/README.md).
    constexpr clap_id motionSwitch = 1, motionSync = 3, speed = 4, length = 11, curveA = 17, step1 = 19;
    constexpr size_t note = 1040, sixteenth = 6000; // where the key goes down; a 1/16 at 120 BPM
    constexpr std::array<double, 4> knobSteps{.25, 1, .5, 0}, laneSteps{.1, .9, .3, .7}, otherSteps{.8, .2, .6, .4};
    const AudioLayout twoOutputs{{}, {{0, "Main", 2, 0}, {1, "B", 2, 0}}};

    void steps(Session& s, NodeId node, const std::array<double, 4>& values)
    {
        s.setParameter(node, length, 4); s.setParameter(node, curveA, 1); // Hold
        for(uint32_t i = 0; i < 4; ++i) s.setParameter(node, step1 + i, values[i]);
    }

    struct Take { std::vector<float> a, b; };
    // `seconds` of both outputs' left channels; `down`: the key pressed at sample `note`.
    Take render(Session& s, double seconds, bool down)
    {
        std::vector<float> l(block), r(block), bl(block), br(block);
        float* out[] = {l.data(), r.data(), bl.data(), br.data()};
        Take got;
        for(size_t at = 0; at < size_t(seconds * rate); at += block)
        {
            s.service();
            auto on = kick::clap::Event::midi(0x90, 60, 100, uint32_t(note % block));
            const bool now = down && at / block == note / block;
            check(s.process(nullptr, 0, out, 4, block, std::span<const kick::clap::Event>(&on, now ? 1 : 0)), "render");
            got.a.insert(got.a.end(), l.begin(), l.end()); got.b.insert(got.b.end(), bl.begin(), bl.end());
        }
        return got;
    }
    // One output at the first, a middle and the last sample of each step from `from`: low + range * the step's value.
    void follows(const std::vector<float>& x, size_t from, size_t step, const std::array<double, 4>& values, double low, double range, const std::string& what)
    {
        size_t k = 0;
        for(; from + (k + 1) * step <= x.size(); ++k)
            for(const size_t at : {from + k * step, from + k * step + step / 2, from + (k + 1) * step - 1})
                if(const double want = low + range * values[k % 4]; std::abs(x[at] - want) > 1e-6)
                    return check(false, what + ": sample " + std::to_string(at) + " (step " + std::to_string(k) + ") is " + std::to_string(x[at]) + ", not " + std::to_string(want));
        check(k >= 4, what + ": whole steps played");
    }
}

int main(int argc, char** argv)
{
    if(argc != 3) return 2;
    try
    {
        state_files::TemporaryDirectory temp;
        const auto saved = (temp.path / "motion").string();
        uint32_t partSwitch = 0, allSwitch = 0, first = 0, second = 0;
        {
            Session s(rate, block, {}, twoOutputs);
            const auto a = s.add("a", argv[2]), b = s.add("b", argv[2]), knobLane = s.add("knobLane", argv[1]), partLane = s.add("partLane", argv[1]);
            for(const auto node : {a, b, knobLane, partLane}) s.connectNotes(graphInput, node);
            s.connectAudio(AudioConnection{{a, 0, 0}, {graphOutput, 0, 0}, 1});
            s.connectAudio(AudioConnection{{b, 0, 0}, {graphOutput, 1, 0}, 1});
            steps(s, knobLane, knobSteps); steps(s, partLane, laneSteps);
            // The Super Knob's targets, one falling, and its sequence; the Part's lane, on top of it at A (a relative target adds its point less .5).
            const auto superKnob = s.addMacro("Super Knob"), lane = s.addMacro("Lane 1");
            s.setMacroTargets(superKnob, {MacroTarget{.node = a, .param = gain, .start = .2, .end = .4}, MacroTarget{.node = b, .param = gain, .start = .6, .end = .2}});
            s.setMacroTargets(lane, {MacroTarget{.node = a, .param = gain, .start = .5, .end = .6, .relative = true}});
            s.setMacroSource(superKnob, knobLane, 0); s.setMacroSource(lane, partLane, 0);
            // The switches: the Part's own, and the one for all, which only turns off what it holds.
            partSwitch = s.addMacro("Part motion"); allSwitch = s.addMacro("Motion");
            s.setMacroTargets(partSwitch, {MacroTarget{.node = partLane, .param = motionSwitch}});
            s.setMacroTargets(allSwitch, {MacroTarget{.node = knobLane, .param = motionSwitch}, MacroTarget{.node = partLane, .param = motionSwitch}});
            s.commit();
            s.setMacro(partSwitch, 1); s.setMacro(allSwitch, 1);
            // The other sequence, in a scene of its own.
            first = s.addScene("One");
            steps(s, knobLane, otherSteps);
            second = s.addScene("Two");
            s.selectScene(first);
            s.savePerformance(saved);
        }
        const auto play = [&](const std::string& what, auto&& prepare, auto&& judge) {
            Session s(rate, block, {}, twoOutputs);
            s.loadPerformance(saved);
            prepare(s);
            render(s, .25, false); // it settles; the lanes run before any note
            const auto take = render(s, 1.5, true);
            judge(take, what);
            return 0;
        };
        const auto sum = [](const std::array<double, 4>& knob, const std::array<double, 4>& lane) {
            std::array<double, 4> x{};
            for(size_t i = 0; i < 4; ++i) x[i] = .2 + .2 * knob[i] + .1 * lane[i];
            return x;
        };
        play("loaded", [](Session&) {}, [&](const Take& t, const std::string& what) {
            follows(t.a, note, sixteenth, sum(knobSteps, laneSteps), 0, 1, what + ", A under both lanes");
            follows(t.b, note, sixteenth, knobSteps, .6, -.4, what + ", B under the Super Knob");
        });
        play("another tempo", [](Session& s) { s.setTempo(150); }, [&](const Take& t, const std::string& what) {
            follows(t.b, note, sixteenth * 4 / 5, knobSteps, .6, -.4, what);
        });
        play("the Part's switch off", [&](Session& s) { s.setMacro(partSwitch, 0); }, [&](const Take& t, const std::string& what) {
            follows(t.a, note, sixteenth, sum(knobSteps, {}), 0, 1, what + ", A");
            follows(t.b, note, sixteenth, knobSteps, .6, -.4, what + ", B");
        });
        play("every lane off", [&](Session& s) { s.setMacro(allSwitch, 0); }, [&](const Take& t, const std::string& what) {
            follows(t.a, note, sixteenth, {}, .2, 1, what + ", A");
            follows(t.b, note, sixteenth, {}, .6, 1, what + ", B");
        });
        play("the other scene", [&](Session& s) { s.selectScene(second); }, [&](const Take& t, const std::string& what) {
            follows(t.b, note, sixteenth, otherSteps, .6, -.4, what);
        });
        play("free", [&](Session& s) { const auto n = s.nodeId("knobLane"); s.setParameter(n, motionSync, 0); s.setParameter(n, speed, 10); }, [&](const Take& t, const std::string& what) {
            follows(t.b, note, size_t(rate / 10), knobSteps, .6, -.4, what);
        });
    }
    catch(const std::exception& e) { std::fprintf(stderr, "FAIL: %s\n", e.what()); return 1; }
    if(!failures) std::puts("motion sequences: ok");
    return failures ? 1 : 0;
}
