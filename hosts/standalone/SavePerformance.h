// SPDX-License-Identifier: AGPL-3.0-or-later
#pragma once
#include "Engine.h"
#include "Icons.h"
#include "Theme.h"
#include <juce_gui_basics/juce_gui_basics.h>

namespace oscairn::standalone
{
    /// An export's choices (RFC 0021, RFC 0006): for a Performance, its edited parts' Sounds too;
    /// and a signature, off unless a key is chosen (Make a key... makes one and chooses it).
    class ExportChoices : public juce::Component
    {
    public:
        ExportChoices(Engine& engine, bool performance);
        juce::ToggleButton editedSounds{"With edited parts' Sounds"};
        juce::ComboBox signWith;
        juce::TextButton go{"Export"}, cancel{"Cancel"};
        std::string key() const;                 // the key chosen to sign with; empty: not signed
        void chooseKey(const std::string& name); // the keys listed again, this one chosen
        void paint(juce::Graphics&) override;
        void resized() override;

    private:
        Engine& engine_;
        bool performance_;
        std::vector<Control::SigningKey> keys_;
        int chosen_ = 1;
        juce::Rectangle<int> note_, signLabel_;
    };
    /// The export's choices in a dialog over `over`; `start` gets them when Export is pressed.
    void showExport(Engine& engine, juce::Component* over, const juce::String& title, bool performance, std::function<void(bool editedSounds, const std::string& key)> start);
    /// Save (every Save comes this way): over the open library Performance, asking for a name over
    /// `over` only when it has never been saved there; Save As New always asks, and makes a new one.
    /// A refusal is said. `done` gets the save's error, or empty, once the engine has saved; not
    /// when it was refused or the name canceled.
    void savePerformance(Engine& engine, juce::Component* over, bool asNew, std::function<void(const std::string& error)> done = {});
    /// Before what would lose the open Performance's unsaved changes ("quitting", "opening X"):
    /// "Save changes to <name> before <what>?" with Save, Don't Save and Cancel (Esc). `then` runs
    /// once it is saved or not wanted, at once when nothing is unsaved or the engine does not
    /// answer; Cancel, a failed save (said) or a canceled name stays. Returns the prompt, or null.
    juce::Component* askToSave(Engine& engine, juce::Component* over, const juce::String& what, std::function<void()> then);
}
