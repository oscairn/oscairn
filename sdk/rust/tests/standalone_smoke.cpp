// SPDX-License-Identifier: MIT
// The permissive standalone's smoke test (RFC 0048 step 11a, #407): clap-wrapper's standalone host, as the app links it,
// with the SDK's example instrument, but with an audio device and a MIDI port of this file's own in place of the
// system's, so it runs on CI and opens no real device. The host must open the plugin by id, open the device, open the
// MIDI port by default, play silence with no note, sound for a note-on sent on the port and fall back to silence after
// its note-off. clap-wrapper picks its backends with createAudioBackend() and createMidiBackend(), which this file
// defines: the linker then takes no backend of the library's.
#include <algorithm>
#include <atomic>
#include <chrono>
#include <cmath>
#include <cstdio>
#include <cstring>
#include <string>
#include <thread>
#include <vector>

#include "detail/standalone/entry.h"
#include "detail/standalone/standalone_audio.h"
#include "detail/standalone/standalone_host.h"
#include "detail/standalone/standalone_midi.h"

extern "C" const clap_plugin_entry clap_entry; // the plugin's, linked in as the app links it

namespace sa = freeaudio::clap_wrapper::standalone;

namespace
{
constexpr uint32_t rate{48000}, frames{256}, channels{2};
std::atomic<float> blockPeak{0.f}; // the last block's
std::atomic<uint64_t> blockCount{0};

class FakeAudio : public sa::AudioBackend
{
  std::vector<sa::AudioDevice> list;
  std::thread thread;
  std::atomic<bool> going{false};
  bool opened{false};
  uint32_t outputs{0};

 public:
  FakeAudio()
  {
    sa::AudioDevice device;
    device.id = "fake-out";
    device.name = "Fake Out";
    device.outputChannels = channels;
    device.sampleRates = {rate};
    device.currentSampleRate = rate;
    device.minBufferFrames = device.maxBufferFrames = frames;
    device.isDefaultOutput = true;
    list.push_back(device);
  }
  ~FakeAudio() override
  {
    stop();
  }
  std::string apiId() const override
  {
    return "fake";
  }
  std::string apiDisplayName() const override
  {
    return "Fake";
  }
  const std::vector<sa::AudioDevice> &devices() override
  {
    return list;
  }
  void refreshDevices() override {}
  std::string defaultInputDevice() override
  {
    return {};
  }
  std::string defaultOutputDevice() override
  {
    return "fake-out";
  }
  bool open(const sa::AudioStreamRequest &request, sa::AudioStreamInfo &granted, std::string &error) override
  {
    stop();
    if (request.outputDevice != "fake-out" || !request.inputDevice.empty() || request.outputChannels > channels)
    {
      error = "the fake device has two outputs and no input";
      return false;
    }
    outputs = request.outputChannels ? request.outputChannels : channels;
    granted = {};
    granted.sampleRate = rate;
    granted.bufferFrames = granted.maxFramesPerCallback = frames;
    granted.outputChannels = outputs;
    opened = true;
    return true;
  }
  bool start(sa::AudioStreamCallback &callback, std::string &error) override
  {
    if (!opened)
    {
      error = "not open";
      return false;
    }
    going = true;
    thread = std::thread(
        [this, &callback]
        {
          std::vector<float> buffer(channels * frames);
          float *out[channels]{buffer.data(), buffer.data() + frames};
          while (going)
          {
            std::fill(buffer.begin(), buffer.end(), 1.f); // the host must write every sample
            callback.process(nullptr, 0, out, outputs, frames);
            float peak{0.f};
            for (uint32_t c = 0; c < outputs; ++c)
              for (uint32_t i = 0; i < frames; ++i) peak = std::max(peak, std::fabs(out[c][i]));
            blockPeak = peak;
            ++blockCount;
            std::this_thread::sleep_for(std::chrono::microseconds(1000000 * frames / rate));
          }
        });
    return true;
  }
  void stop() override
  {
    going = false;
    if (thread.joinable()) thread.join();
    opened = false;
  }
  bool isOpen() const override
  {
    return opened;
  }
  bool isRunning() const override
  {
    return going;
  }
};

class FakeMidi : public sa::MidiBackend
{
 public:
  std::vector<std::string> opened;
  std::string apiId() const override
  {
    return "fake";
  }
  std::vector<sa::MidiPort> inputs() override
  {
    return {{"fake-in", "Fake In", "Fake In"}};
  }
  std::vector<sa::MidiPort> outputs() override
  {
    return {};
  }
  std::vector<std::string> openInputs(const std::vector<std::string> &ids) override
  {
    opened.clear();
    for (const auto &id : ids)
      if (id == "fake-in") opened.push_back(id);
    return opened;
  }
  std::vector<std::string> openOutputs(const std::vector<std::string> &) override
  {
    return {};
  }
  bool supportsVirtualPorts() const override
  {
    return false;
  }
  bool setVirtualInput(const std::string &) override
  {
    return false;
  }
  bool setVirtualOutput(const std::string &) override
  {
    return false;
  }
  void send(const uint8_t *, size_t) override {}
};

FakeMidi *midi{nullptr};

// Waits up to the timeout for a block after now whose peak passes the test.
template <typename Test>
bool waitFor(Test test, std::chrono::milliseconds timeout)
{
  const auto end = std::chrono::steady_clock::now() + timeout;
  const auto after = blockCount.load() + 2; // a block made wholly after the call
  while (std::chrono::steady_clock::now() < end)
  {
    if (blockCount.load() >= after && test(blockPeak.load())) return true;
    std::this_thread::sleep_for(std::chrono::milliseconds(2));
  }
  return false;
}

int fail(const char *what)
{
  std::fprintf(stderr, "FAIL: %s\n", what);
  return 1;
}
}  // namespace

namespace freeaudio::clap_wrapper::standalone
{
std::vector<AudioApi> audioApis()
{
  return {{"fake", "Fake"}};
}
std::unique_ptr<AudioBackend> createAudioBackend(const std::string &)
{
  return std::make_unique<FakeAudio>();
}
std::unique_ptr<MidiBackend> createMidiBackend()
{
  auto backend = std::make_unique<FakeMidi>();
  midi = backend.get();
  return backend;
}
#if MAC
// The app's own, in its Objective-C frontend. No settings folder here, so none is read or written (Linux's follows
// XDG_CONFIG_HOME, which the test points into the build tree), and no window appearance to choose.
std::optional<fs::path> getStandaloneSettingsPath()
{
  return std::nullopt;
}
uint32_t supportedScreenAppearances()
{
  return 0;
}
#endif
}  // namespace freeaudio::clap_wrapper::standalone

#ifndef OSCAIRN_STANDALONE_PLUGIN_ID
#define OSCAIRN_STANDALONE_PLUGIN_ID "org.oscairn.example.sine"
#endif
#ifndef OSCAIRN_STANDALONE_EXPECT_GUI
#define OSCAIRN_STANDALONE_EXPECT_GUI 0
#endif

int main(int, char **argv)
{
  auto plugin = sa::mainCreatePlugin(&clap_entry, OSCAIRN_STANDALONE_PLUGIN_ID, 0, 1, argv);
  if (!plugin) return fail("the standalone did not create the plugin");
  sa::mainStartAudio();
  auto *host = sa::getStandaloneHost();
  if (!host || !host->isAudioRunning()) return fail("the standalone did not start audio on the device");
  if (!midi || std::find(midi->opened.begin(), midi->opened.end(), "fake-in") == midi->opened.end())
    return fail("the standalone did not open the MIDI input");
  std::printf("ok: the plugin plays on the device, the MIDI input is open\n");
  const auto *gui = plugin->_ext._gui
                        ? plugin->_ext._gui
                        : (plugin->_plugin && plugin->_plugin->get_extension
                               ? static_cast<const clap_plugin_gui_t *>(
                                     plugin->_plugin->get_extension(plugin->_plugin, CLAP_EXT_GUI))
                               : nullptr);
  if (gui)
  {
    const char *api = nullptr;
    bool floating = false;
    if (!gui->get_preferred_api || !gui->is_api_supported ||
        !gui->get_preferred_api(plugin->_plugin, &api, &floating) || !api || !api[0] ||
        !gui->is_api_supported(plugin->_plugin, api, floating))
      return fail("the plugin's CLAP GUI did not report a supported API");
    std::printf("ok: the plugin has a CLAP GUI (%s, %s), which the window shows\n", api,
                floating ? "floating" : "embedded");
    std::printf("ok: the standalone verifies CLAP GUI support\n");
  }
  else if (OSCAIRN_STANDALONE_EXPECT_GUI)
  {
    return fail("expected the plugin to expose a CLAP GUI");
  }
  else
  {
    std::printf("note: the plugin has no CLAP GUI; the window shows the wrapper's own\n");
  }

  using namespace std::chrono_literals;
  if (!waitFor([](float peak) { return peak == 0.f; }, 2s)) return fail("not silent before a note");
  const uint8_t on[]{0x90, 69, 100}, off[]{0x80, 69, 0};
  midi->onMessage(on, sizeof on);
  if (!waitFor([](float peak) { return peak > 0.01f && peak <= 1.f; }, 2s))
    return fail("no sound for a note-on on the MIDI input");
  std::printf("ok: a note-on sounds (peak %.3f)\n", blockPeak.load());
  midi->onMessage(off, sizeof off);
  if (!waitFor([](float peak) { return peak < 1e-4f; }, 10s)) return fail("still sounding after the note-off");
  std::printf("ok: silent again after the note-off\n");

  plugin = nullptr;
  sa::mainFinish();
  std::printf("ok: the standalone plays the plugin with audio and MIDI\n");
  return 0;
}
