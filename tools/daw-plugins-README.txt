Oscairn as a DAW plugin
=======================

One instance plays one Performance. Copy the formats your DAW loads into their folders, make a
folder that is not there, then have the DAW scan for plugins:

macOS
    Oscairn.clap         ~/Library/Audio/Plug-Ins/CLAP/
    Oscairn.vst3         ~/Library/Audio/Plug-Ins/VST3/
    Oscairn.component    ~/Library/Audio/Plug-Ins/Components/    (Audio Unit)

Linux
    Oscairn.clap         ~/.clap/    (with oscairn-plugin-worker beside it)
    Oscairn.vst3         ~/.vst3/

To remove a format, delete it from its folder.

The instruments and effects of a Performance run in a process of their own, oscairn-plugin-worker,
so that one that crashes does not take the DAW down. It is inside the bundles; on Linux,
Oscairn.clap looks for it in its own folder, and without it runs them in the DAW.

The plugin has no window yet, so a Performance cannot be picked in the DAW: until then it is for
trying whether a DAW loads it.

VST is a trademark of Steinberg Media Technologies GmbH, Audio Units of Apple Inc.
