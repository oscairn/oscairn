// SPDX-License-Identifier: AGPL-3.0-or-later
// Saving and exporting the open Performance, and the question before what would lose its unsaved changes
// (Save, Don't Save, Cancel). Moved out of LibraryPane.cpp when the JUCE Library app was deleted (#285).
#include "SavePerformance.h"
#include "SigningKeys.h"

namespace oscairn::standalone
{
    namespace
    {
        juce::String text(const std::string& s) { return juce::String::fromUTF8(s.c_str()); }
    }

    ExportChoices::ExportChoices(Engine& engine, bool performance) : engine_(engine), performance_(performance)
    {
        signWith.setTooltip("Signing shows others the export came from you; it is off unless you choose a key");
        signWith.onChange = [this] {
            const int id = signWith.getSelectedId();
            if(id != 1000) { chosen_ = id; return; }
            signWith.setSelectedId(chosen_, juce::dontSendNotification); // until a key is made
            askToMakeKey(engine_, this, [safe = juce::Component::SafePointer<ExportChoices>(this)](const std::string& name) { if(safe) safe->chooseKey(name); });
        };
        for(auto* c : std::initializer_list<juce::Component*>{&signWith, &go, &cancel}) addAndMakeVisible(c);
        if(performance_) addAndMakeVisible(editedSounds);
        chooseKey({});
        setSize(480, performance_ ? 250 : 200);
    }

    std::string ExportChoices::key() const { return chosen_ >= 2 && size_t(chosen_ - 2) < keys_.size() ? keys_[size_t(chosen_ - 2)].name : std::string(); }

    void ExportChoices::chooseKey(const std::string& name)
    {
        keys_ = engine_.signingKeys();
        signWith.clear(juce::dontSendNotification);
        signWith.addItem("Not signed", 1);
        chosen_ = 1;
        for(size_t i = 0; i < keys_.size(); ++i)
        {
            signWith.addItem("Sign with " + text(keys_[i].name), int(i) + 2);
            if(keys_[i].name == name) chosen_ = int(i) + 2;
        }
        signWith.addSeparator();
        signWith.addItem("Make a key...", 1000);
        signWith.setSelectedId(chosen_, juce::dontSendNotification);
    }

    void ExportChoices::resized()
    {
        const int control = desktopMode(*this) == 2 ? 44 : 30;
        auto area = getLocalBounds().reduced(20, 16);
        note_ = performance_ ? area.removeFromTop(control) : juce::Rectangle<int>();
        if(performance_) { editedSounds.setBounds(area.removeFromTop(control)); area.removeFromTop(10); }
        signLabel_ = area.removeFromTop(22);
        signWith.setBounds(area.removeFromTop(control).removeFromLeft(300));
        auto bar = area.removeFromBottom(control);
        go.setBounds(bar.removeFromRight(110)); bar.removeFromRight(8); cancel.setBounds(bar.removeFromRight(100));
    }

    void ExportChoices::paint(juce::Graphics& g)
    {
        g.fillAll(ink(Ink::Background));
        const int m = std::max(1, desktopMode(*this));
        g.setColour(ink(Ink::Muted));
        if(performance_) drawInked(g, "Samples and the Sounds of unedited parts always go.", note_, juce::Font(juce::FontOptions(textSize(TextRole::Body, m))));
        drawInked(g, "Signature", signLabel_, juce::Font(juce::FontOptions(textSize(TextRole::Small, m), juce::Font::bold)));
    }

    void showExport(Engine& engine, juce::Component* over, const juce::String& title, bool performance, std::function<void(bool, const std::string&)> start)
    {
        auto* content = new ExportChoices(engine, performance);
        if(over) setDesktopMode(*content, std::max(1, desktopMode(*over)));
        juce::DialogWindow::LaunchOptions options;
        options.dialogTitle = title;
        options.content.setOwned(content); options.componentToCentreAround = over; options.useNativeTitleBar = true; options.resizable = false;
        options.dialogBackgroundColour = ink(Ink::Background); // JUCE's default is light gray, under the theme's text
        auto* dialog = launchDialog(options);
        content->cancel.onClick = [dialog] { dialog->exitModalState(0); };
        content->go.onClick = [dialog, content, then = std::move(start)] {
            const bool edited = content->editedSounds.getToggleState(); const auto key = content->key();
            dialog->exitModalState(0);
            then(edited, key);
        };
    }

    void savePerformance(Engine& engine, juce::Component* over, bool asNew, std::function<void(const std::string&)> done)
    {
        // Said here: a Save the engine would drop must not look saved.
        const auto why = engine.refusal();
        const auto info = why.empty() ? engine.performanceNow() : std::nullopt; // not the polled one, empty until first read
        if(!info) { juce::AlertWindow::showMessageBoxAsync(juce::MessageBoxIconType::WarningIcon, "Not saved", why.empty() ? "The engine is not answering. Try again in a moment." : juce::String(why)); return; }
        if(!asNew && !info->id.empty()) { SoundAction save; save.kind = SoundAction::SaveToLibrary; save.done = std::move(done); engine.soundAction(std::move(save)); return; }
        auto* w = new juce::AlertWindow(asNew ? "Save As New" : "Save", "The Performance's name:", juce::MessageBoxIconType::NoIcon, over);
        w->addTextEditor("name", text(info->name), "Name");
        w->addButton("Save", 1, juce::KeyPress(juce::KeyPress::returnKey)); w->addButton("Cancel", 0, juce::KeyPress(juce::KeyPress::escapeKey));
        keepInScreen(*w);
        w->enterModalState(true, juce::ModalCallbackFunction::create([&engine, safe = juce::Component::SafePointer<juce::Component>(over), w, asNew, done = std::move(done)](int result) mutable {
            if(!safe || result != 1) return;
            if(const auto why = engine.refusal(); !why.empty()) { juce::AlertWindow::showMessageBoxAsync(juce::MessageBoxIconType::WarningIcon, "Not saved", juce::String(why)); return; } // busy since the name was asked
            SoundAction save; save.kind = SoundAction::SaveToLibrary; save.asNew = asNew; save.choice.name = w->getTextEditorContents("name").trim().toStdString(); save.done = std::move(done);
            engine.soundAction(std::move(save));
        }), true);
    }

    juce::Component* askToSave(Engine& engine, juce::Component* over, const juce::String& what, std::function<void()> then)
    {
        const auto info = engine.performanceNow();
        if(!info || !info->unsaved) { then(); return nullptr; } // nothing unsaved, or the engine does not answer
        auto* w = new juce::AlertWindow("Save changes to " + text(info->name.empty() ? "Untitled" : info->name) + " before " + what + "?",
                                        "Your changes will be lost if you don't save them.", juce::MessageBoxIconType::WarningIcon, over);
        w->addButton("Save", 1, juce::KeyPress(juce::KeyPress::returnKey));
        w->addButton("Don't Save", 2, juce::KeyPress('d', juce::ModifierKeys::commandModifier, 0));
        w->addButton("Cancel", 0, juce::KeyPress(juce::KeyPress::escapeKey));
        keepInScreen(*w);
        w->enterModalState(true, juce::ModalCallbackFunction::create([&engine, safe = juce::Component::SafePointer<juce::Component>(over), then = std::move(then)](int result) {
            if(result == 2) then();
            if(result != 1 || !safe) return;
            savePerformance(engine, safe.getComponent(), false, [then](const std::string& error) {
                if(error.empty()) then();
                else juce::AlertWindow::showMessageBoxAsync(juce::MessageBoxIconType::WarningIcon, "Not saved", text(error));
            });
        }), true);
        return w;
    }
}
