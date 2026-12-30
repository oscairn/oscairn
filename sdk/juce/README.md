# oscairn-juce: `oscairn.ui` hints for JUCE CLAP plugins

The JUCE adapter of [RFC 0048](../../docs/rfcs/0048-plugin-sdk.md#4-the-sdk) (step 13, issue 404), MIT.

`oscairn-juce` adds `oscairn.ui` (drafts 4 to 6) hints to any JUCE plugin built as a CLAP via
[clap-juce-extensions](https://github.com/free-audio/clap-juce-extensions) **with zero changes to the plugin's C++
code**. On Oscairn hardware devices, the generated editor uses those hints to render switches, choice lists, and
draggable envelope views automatically.

## Integration

After `clap_juce_extensions_plugin(TARGET MySynth ...)`:

```cmake
set(OSCAIRN_CLAP_INCLUDE_DIR /path/to/oscairn/core/clap-ext/include)
include(/path/to/oscairn/sdk/juce/oscairn-juce.cmake)
oscairn_juce_clap(MySynth)
```

For `AudioParameterChoice` parameters to be emitted as `OSCAIRN_WIDGET_LIST`, configure `clap-juce-extensions` with
`CLAP_USE_JUCE_PARAMETER_RANGES DISCRETE` (or `ALL`) so CLAP ranges span `0..choices-1`.

See [`examples/basic/CMakeLists.txt`](examples/basic/CMakeLists.txt) for a complete example CMake setup and
[`docs/plugin-porting.md#juce-plugins`](../../docs/plugin-porting.md#juce-plugins) for the full list of inferred
hints.

## Tests

Oscairn's repository stays free of JUCE (`tools/check-no-juce.sh`). The adapter's unit tests (`tests/test.cpp`) compile
and run against minimal JUCE stand-in headers (`tests/juce_stubs.h`) via ctest's `oscairn-juce` target, covering
booleans, discrete choices, multi-envelope grouping, `seconds()` conversion, activation refresh, and hostile parameter
lists.
