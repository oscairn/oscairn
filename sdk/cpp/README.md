# oscairn-sdk: Oscairn plugins in C++

The C++ SDK of [RFC 0048](../../docs/rfcs/0048-plugin-sdk.md#4-the-sdk) (step 2, issue 392), MIT. One header,
`include/oscairn-sdk/plugin.hpp`, that turns a C++ class into a CLAP plugin with the Oscairn extensions a plugin needs
to behave well on the instrument ([the porting guide](../../docs/plugin-porting.md#the-c-sdk)). New Oscairn-native
plugins are better written on [the Rust SDK](../rust/README.md); this one is for C++ code that exists.

```text
sdk/cpp/
  include/oscairn-sdk/plugin.hpp   the SDK
  examples/sine/sine.cpp           a sixteen-voice instrument: voice budget, an envelope view, pages and tabs, presets
  tests/sdk_test.cpp               the SDK's tests, through the example's clap_entry
```

## A plugin

```cpp
#include <oscairn-sdk/plugin.hpp>

struct Gain
{
    static constexpr const char* features[] = {CLAP_PLUGIN_FEATURE_AUDIO_EFFECT, CLAP_PLUGIN_FEATURE_STEREO, nullptr};
    static constexpr clap_plugin_descriptor_t descriptor{CLAP_VERSION_INIT, "com.example.gain", "Gain", "Example", "", "", "",
        "0.1.0", "", features};
    static constexpr oscairn::sdk::Param params[] = {
        oscairn::sdk::Param(1, "Gain", -60, 12, -6).module("Output").unit("dB").role(OSCAIRN_ROLE_MIX).priority(1)};
    static constexpr uint32_t audioInputs = 2; // a stereo main input; audioOutputs is 2 unless set

    void render(oscairn::sdk::Block& b)
    {
        const float gain = float(std::pow(10.0, b.param(1) / 20));
        for(uint32_t ch = 0; ch < 2; ++ch)
            if(const float* in = b.input(0, ch); float* out = in ? b.output(0, ch) : nullptr)
                for(uint32_t i = 0; i < b.frames; ++i) out[i] = in[i] * gain;
    }
};

OSCAIRN_SDK_ENTRY(Gain);
```

Build it as a shared module named `Gain.clap`. In this repository's CMake:

```cmake
add_library(gain MODULE gain.cpp)
target_link_libraries(gain PRIVATE oscairn_sdk)
set_target_properties(gain PROPERTIES PREFIX "" SUFFIX ".clap" CXX_VISIBILITY_PRESET hidden VISIBILITY_INLINES_HIDDEN ON)
```

In a repository of its own, put `sdk/cpp/include`, `core/clap-ext/include` and the CLAP headers
(`core/clap-host/third_party/clap/include`) on the include path; nothing else is needed, so it builds offline. C++20.
Then check it as the host will: `oscairn-plugin-check Gain.clap com.example.gain effect --param 1=-12`.

## What the class may declare

Everything but `descriptor`, `params` and `render` is optional; the SDK finds each member by its name and signature.

| Member | What it adds |
|---|---|
| `static constexpr clap_plugin_descriptor_t descriptor` | the plugin's id, name, version and features |
| `static constexpr oscairn::sdk::Param params[]` | `clap.params`, value texts, `oscairn.ui` hints, the state's values |
| `void render(Block&)` | the sound, for each run of frames between two events; an instrument's outputs start silent |
| `static constexpr uint32_t audioInputs, audioOutputs` | channels of the main input and output port (default 0 and 2; 0: no port) |
| `static constexpr bool noteInput` | a note input port, CLAP and MIDI dialects |
| `static constexpr oscairn_ui_tab_t tabs[]` | pages and tabs (`oscairn.ui` draft 6); `Param::tab(id)` places a parameter |
| `static constexpr uint32_t stateVersion` | the version of the state body (default 1); a newer state is refused |
| `bool activate(double rate, uint32_t maxFrames)`, `void deactivate()`, `void reset()` | main thread; allocate in `activate` |
| `void event(const clap_event_header_t&, Block&)` | every event but a parameter value, at its own frame |
| `clap_process_status status(bool inputSilent) const` | after each block; `CLAP_PROCESS_SLEEP` when silent |
| `void save(std::vector<uint8_t>& body) const` | the plugin's own state, after the parameters |
| `bool load(uint32_t version, const uint8_t* body, size_t size, Params&)` | reads it back |
| `bool loadForeign(const uint8_t* bytes, size_t size, Params&)` | a state of another format (an earlier build's) |
| `using Presets = ...` | preset discovery (`oscairn-clap/preset-discovery-plugin.hpp` says what it provides) |
| `bool loadPreset(uint32_t kind, const char* location, const char* key, Params&)` | `clap.preset-load` |
| `oscairn::sdk::VoicePool<N> voices` | `oscairn.voice-budget` drafts 1 and 2 from the pool |

`Param`'s builders: `module`, `unit`, `stepped`, `labels`, `hidden`, `withFlags`, `widget`, `priority`, `group`,
`role`, `rangeHigh`, `view(view, field, index)` and `tab`; the constants are `oscairn-clap/ui.h`'s. A table with a
zero or repeated id, a default outside its range, or labels that do not fill a stepped range does not compile.

A state is `"OSCS"`, a format byte (1), the `stateVersion`, the parameter values by id and the body, little-endian:
the same bytes the Rust SDK writes, so a plugin may move between the two and keep its sounds.

## The voice pool

`voices.start(context)` returns the slot for a new note (or -1: every voice is kept, as a held mono key is), its
candidate fresh and its note address still the last note's, so a plugin can send a cut voice its NOTE_END before it
sets the new one. Past the instance's or the context's limit it first marks the voice the budget's order picks
`c.ending`; the plugin fades a voice marked so (2 to 5 ms) and then sets `active` false. At each block's start the SDK
gives up the voices past a limit the host lowered, those the last importance list named first. While it renders the
plugin keeps each voice's `c.held`, `c.pedaled`, `c.loudness` (its gain at the output) and `c.ageMs` current. A plugin
without sound contexts plays every voice in context 0.

## Quick start (`oscairn new`)

Scaffold a new C++ plugin (with `CMakeLists.txt`, `src/plugin.cpp`, `Layouts/`, and multi-platform CI + signing in
`.github/workflows/ci.yml`):

```sh
python3 tools/oscairn-new.py my-synth --lang cpp --kind instrument --vendor Example
cmake -S my-synth -B my-synth/build -DCMAKE_BUILD_TYPE=Release -DOSCAIRN_DIR=/path/to/oscairn
cmake --build my-synth/build
oscairn-plugin-check my-synth/build/my-synth.clap com.example.my-synth synth
```

## Not yet

Sound contexts (`oscairn-clap/sound-contexts-plugin.hpp` has them, apart from this header); `oscairn.ui`'s algorithms,
stage seconds and value icons; latency, tail, render mode and the other Oscairn extensions the Rust SDK has. A plugin
that needs one meanwhile writes its CLAP side by hand.
