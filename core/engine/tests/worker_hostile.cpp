// SPDX-License-Identifier: AGPL-3.0-or-later
//
// A plugin worker is untrusted: what it writes into its shared block, the file under that block, its description and
// its control replies must not crash, corrupt or hold the engine. Each case runs oscairn-protocol-hostile-worker in one
// of its ways (OSCAIRN_TEST_WORKER_HOSTILE, hostile.rs) and checks the engine contains it.
//   oscairn-worker-hostile-test HOSTILE-WORKER SYSEX-FIXTURE pools|truncate|channels|parameters|flood|trickle|drip|deaf|asset|assetgrow|assetfifo|assetlink
#include <oscairn/plugin_host.h>
#include <oscairn/assets.h>
#include <chrono>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <filesystem>
#include <fstream>
#include <iterator>
#include <sstream>
#include <string>
#include <thread>
#include <vector>
#ifndef _WIN32
#include <sys/stat.h>
#include <unistd.h>
#endif

namespace
{
    int failures = 0;
    void check(bool ok, const std::string& what) { if(!ok) { std::fprintf(stderr, "FAIL: %s\n", what.c_str()); ++failures; } }
    constexpr uint32_t frames = 64;
    const char* echo = "org.oscairn.test.sysex-echo"; // no audio ports; SysEx in and out

    // Blocks of one SysEx message each through the echo: every message comes back whole.
    void echoes(oscairn::PluginHost& p, uint32_t blocks, const std::string& what)
    {
        for(uint32_t block = 0; block < blocks; ++block)
        {
            uint8_t bytes[]{0xF0, 0x7D, uint8_t(block & 0x7F), 0xF7};
            clap_event_midi_sysex_t x{};
            x.header = {sizeof(x), 0, CLAP_CORE_EVENT_SPACE_ID, CLAP_EVENT_MIDI_SYSEX, 0};
            x.buffer = bytes; x.size = sizeof bytes;
            const auto e = kick::clap::Event::from(x);
            check(p.process(nullptr, 0, nullptr, 0, frames, &e, 1, nullptr), what + ": block " + std::to_string(block));
            bool back = false; uint32_t count = 0;
            const auto* outputs = p.outputEvents(count);
            for(uint32_t i = 0; i < count; ++i)
            {
                const auto* h = outputs[i].header();
                if(h->space_id != CLAP_CORE_EVENT_SPACE_ID || h->type != CLAP_EVENT_MIDI_SYSEX) continue;
                const auto& y = *reinterpret_cast<const clap_event_midi_sysex_t*>(h);
                back = back || (y.size == sizeof bytes && std::memcmp(y.buffer, bytes, sizeof bytes) == 0);
            }
            check(back, what + ": block " + std::to_string(block) + "'s message echoed");
        }
    }

    // The block's places and its file are the engine's own: the worker's writes over the pools' offsets, and its cut of
    // the file, leave the engine running and the plugin echoing.
    void survives(const std::string& worker, const std::string& fixture, const std::string& way)
    {
        auto p = oscairn::loadPluginInWorker(worker, fixture, echo, 48000, frames, oscairn::ProcessingMode::Offline);
        echoes(*p, 20, way);
        check(p->failure().empty(), way + ": the worker kept running: " + p->failure());
    }

    // A description the block cannot be made for is refused at load.
    void refused(const std::string& worker, const std::string& fixture, const std::string& way)
    {
        std::string why;
        try { oscairn::loadPluginInWorker(worker, fixture, echo, 48000, frames, oscairn::ProcessingMode::Offline); }
        catch(const std::exception& e) { why = e.what(); }
        check(why.find("too many") != std::string::npos, way + ": the load refused: " + why);
    }

    // A request the worker never finishes answering ends within the reply timeout (1 s here), the worker failed and
    // restarted; drip's under a ReplyBound (an open's), whose wait for each of the worker's requests must not start the
    // clock again.
    void bounded(const std::string& worker, const std::string& fixture, const std::string& way)
    {
        auto p = oscairn::loadPluginInWorker(worker, fixture, echo, 48000, frames, oscairn::ProcessingMode::Offline);
        const auto pidBefore = p->workerPid();
        const auto failuresBefore = oscairn::workerFailures();
        std::string threw;
        const auto began = std::chrono::steady_clock::now();
        try
        {
            const oscairn::ReplyBound bound(std::chrono::milliseconds(way == "drip" ? 500 : 0));
            p->parameterText(0, 0);
        }
        catch(const std::exception& e) { threw = e.what(); }
        const double seconds = std::chrono::duration<double>(std::chrono::steady_clock::now() - began).count();
        // The supervisor restarts a failed worker on its own thread and clears failure() once it is back, so reading
        // failure() alone races with recovery; wait for the restart instead (as worker_recovery's lostReply does).
        for(int i = 0; i < 500 && p->statistics().restarts == 0; ++i) std::this_thread::sleep_for(std::chrono::milliseconds(10));
        const auto failure = p->failure();
        const auto restarts = p->statistics().restarts;
        const auto failuresAfter = oscairn::workerFailures();
        const auto pidAfter = p->workerPid();
        const auto detail = "threw=\"" + threw + "\" failure=\"" + failure + "\" restarts=" + std::to_string(restarts) +
            " workerFailures=" + std::to_string(failuresBefore) + "->" + std::to_string(failuresAfter) +
            " pid=" + std::to_string(pidBefore) + "->" + std::to_string(pidAfter) +
            " elapsed=" + std::to_string(seconds) + "s";
        check(seconds < 10, way + ": the request ended after " + std::to_string(seconds) + " s (" + detail + ")");
        check(threw.find("stopped answering") != std::string::npos, way + ": the request failed as a lost worker (" + detail + ")");
        check(failuresAfter > failuresBefore, way + ": the worker failure was counted (" + detail + ")");
        check(restarts >= 1, way + ": the worker restarted (" + detail + ")");
    }

    // Under a root engine the worker is a user of its own: the folder's files become its own, as if it had written them.
    void give([[maybe_unused]] const std::filesystem::path& folder, [[maybe_unused]] long pid)
    {
#ifdef __linux__
        if(geteuid() != 0) return;
        std::ifstream status("/proc/" + std::to_string(pid) + "/status");
        uid_t user = 0;
        for(std::string word; status >> word;) if(word == "Uid:") { status >> user; break; }
        check(user != 0, "the worker is not root");
        check(::lchown(folder.c_str(), user, user) == 0, "the folder given");
        for(const auto& f : std::filesystem::directory_iterator(folder)) check(::lchown(f.path().c_str(), user, user) == 0, "given: " + f.path().string());
#endif
    }

    // A worker's asset is made only of a file in the temporary folder and of a bounded size: a file elsewhere and a huge
    // (sparse) one are refused at once, nothing copied, and a small one is made.
    void asset(const std::string& worker, const std::string& fixture)
    {
        namespace fs = std::filesystem;
        const auto temp = fs::temp_directory_path() / ("oscairn-hostile-asset-" + std::to_string(std::chrono::steady_clock::now().time_since_epoch().count()));
        struct Gone { fs::path p; ~Gone() { std::error_code e; fs::remove_all(p, e); } } gone{temp};
        fs::create_directories(temp);
        const auto huge = temp / "huge.wav", small = temp / "small.wav";
        std::ofstream(huge).close();
        fs::resize_file(huge, uint64_t(1) << 40); // 1 TiB, sparse: no disk used
        std::ofstream(small) << "made";
        const auto elsewhere = fs::canonical(worker).string(); // the build folder
        const bool outside = elsewhere.find(fs::canonical(fs::temp_directory_path()).string()) != 0;
        const auto files = elsewhere + "\n" + huge.string() + "\n" + small.string();
#ifdef _WIN32
        _putenv_s("OSCAIRN_TEST_HOSTILE_ASSETS", files.c_str());
#else
        setenv("OSCAIRN_TEST_HOSTILE_ASSETS", files.c_str(), 1);
#endif
        oscairn::assets::Store store(temp / "store");
        auto p = oscairn::loadPluginInWorker(worker, fixture, echo, 48000, frames, oscairn::ProcessingMode::Offline);
        p->setAssets(&store);
        give(temp, p->workerPid());
        const auto began = std::chrono::steady_clock::now();
        std::string text;
        try { text = p->parameterText(0, 0); } catch(const std::exception& e) { text = e.what(); }
        const double seconds = std::chrono::duration<double>(std::chrono::steady_clock::now() - began).count();
        check(seconds < 10, "asset: the requests ended after " + std::to_string(seconds) + " s");
        std::vector<std::string> lines; std::string line;
        for(std::istringstream in(text); std::getline(in, line);) lines.push_back(line);
        check(lines.size() == 3, "asset: three answers: " + text);
        if(lines.size() != 3) return;
        if(outside) check(lines[0].find("temporary folder") != std::string::npos, "asset: a file outside refused: " + lines[0]);
        check(lines[1].find("too large") != std::string::npos, "asset: the huge file refused: " + lines[1]);
        check(lines[2] == "made", "asset: the small file made: " + lines[2]);
        size_t copies = 0;
        for(const auto& f : fs::recursive_directory_iterator(temp / "store")) copies += f.is_regular_file() && f.path().filename() == "huge.wav";
        check(copies == 0, "asset: no copy of the huge file");
        check(p->failure().empty(), "asset: the worker kept running: " + p->failure());
    }

    // A worker's file read once through the engine's own descriptor: grown after the check it is refused at once, not read
    // to its new end; a FIFO swapped in does not hold the engine; a link swapped in is never followed, so a file outside
    // the temporary folder is never copied.
    void raced(const std::string& worker, const std::string& fixture, const std::string& way)
    {
        namespace fs = std::filesystem;
        const auto stamp = std::to_string(std::chrono::steady_clock::now().time_since_epoch().count());
        const auto temp = fs::temp_directory_path() / ("oscairn-hostile-" + way + "-" + stamp);
        const auto secret = fs::current_path() / ("oscairn-hostile-secret-" + stamp); // outside the temporary folder
        struct Gone { fs::path p, q; ~Gone() { std::error_code e; fs::remove_all(p, e); fs::remove(q, e); } } gone{temp, secret};
        fs::create_directories(temp);
        const auto name = temp / "made.wav", plain = temp / "plain.wav", fifo = temp / "fifo.wav";
        std::string files;
        if(way == "assetgrow") { std::ofstream(name).close(); fs::resize_file(name, uint64_t(128) << 20); files = name.string(); }
        else
        {
            std::ofstream(plain) << "made";
            std::ofstream(secret) << "secret " << stamp;
#ifndef _WIN32
            if(way == "assetfifo") check(::mkfifo(fifo.c_str(), 0600) == 0, way + ": the FIFO made");
#endif
            files = name.string() + "\n" + plain.string() + "\n" + (way == "assetfifo" ? fifo : secret).string();
        }
#ifdef _WIN32
        _putenv_s("OSCAIRN_TEST_HOSTILE_ASSETS", files.c_str());
#else
        setenv("OSCAIRN_TEST_HOSTILE_ASSETS", files.c_str(), 1);
#endif
        oscairn::assets::Store store(temp / "store");
        auto p = oscairn::loadPluginInWorker(worker, fixture, echo, 48000, frames, oscairn::ProcessingMode::Offline);
        p->setAssets(&store);
        give(temp, p->workerPid());
        const auto began = std::chrono::steady_clock::now();
        std::string text;
        try { text = p->parameterText(0, 0); } catch(const std::exception& e) { text = e.what(); }
        const double seconds = std::chrono::duration<double>(std::chrono::steady_clock::now() - began).count();
        check(seconds < 10, way + ": the requests ended after " + std::to_string(seconds) + " s: " + text);
        std::fprintf(stderr, "%s: %s (%.2f s)\n", way.c_str(), text.c_str(), seconds);
        if(way == "assetgrow") check(text.find("changed") != std::string::npos || text.find("in use") != std::string::npos || text.find("still open") != std::string::npos, way + ": the grown file refused: " + text);
        else check(text.rfind("made ", 0) == 0, way + ": the worker's count: " + text);
        std::ifstream in(secret); const std::string secretText((std::istreambuf_iterator<char>(in)), {});
        for(const auto& f : fs::recursive_directory_iterator(temp / "store"))
        {
            if(!f.is_regular_file()) continue;
            check(f.file_size() <= (uint64_t(128) << 20), way + ": no copy past the file's size: " + f.path().string());
            std::ifstream copy(f.path(), std::ios::binary); const std::string bytes((std::istreambuf_iterator<char>(copy)), {});
            check(secretText.empty() || bytes != secretText, way + ": the file outside never copied: " + f.path().string());
        }
        check(p->failure().empty(), way + ": the worker kept running: " + p->failure());
    }
}

int main(int argc, char** argv)
{
    if(argc != 4) { std::fprintf(stderr, "usage: %s HOSTILE-WORKER SYSEX-FIXTURE WAY\n", argv[0]); return 2; }
    const std::string worker = argv[1], fixture = argv[2], way = argv[3];
#ifdef _WIN32
    _putenv_s("OSCAIRN_TEST_WORKER_HOSTILE", way.c_str());
#else
    setenv("OSCAIRN_TEST_WORKER_HOSTILE", way.c_str(), 1); // the worker inherits it
#endif
    try
    {
        if(way == "pools" || way == "truncate") survives(worker, fixture, way);
        else if(way == "channels" || way == "parameters") refused(worker, fixture, way);
        else if(way == "flood" || way == "trickle" || way == "drip" || way == "deaf") bounded(worker, fixture, way);
        else if(way == "asset") asset(worker, fixture);
        else if(way == "assetgrow" || way == "assetfifo" || way == "assetlink") raced(worker, fixture, way);
        else { std::fprintf(stderr, "unknown way %s\n", way.c_str()); return 2; }
    }
    catch(const std::exception& e) { std::fprintf(stderr, "FAIL: %s\n", e.what()); return 1; }
    return failures ? 1 : 0;
}
