// SPDX-License-Identifier: AGPL-3.0-or-later
//
// Samples and waveforms as item types kept by handlers (RFC 0023, docs/library-archive.md), across
// devices (each its own OSCAIRN_DATA_HOME). The types package installs; an archive of samples made
// from synthetic audio and a waveform naming two of them installs in its order; installing again
// adds nothing; a second archive sharing ids adds only the new one; a damaged sample, a waveform
// whose id is not its name and one that fails its check are refused with nothing kept; a test
// instrument resolves each sample with resolve_sample and decodes its first block to the source's
// audio; a Sound's export carries exactly the samples and waveform it uses, which a device with an
// empty store installs and plays the same way; a Performance's export carries the required library of
// its plugin's package as published, with the samples and waveform kept in the device's stores (#803).
//   oscairn-sample-packs-test FIXTURE.clap SAMPLEPACK_CLI TYPES_FOLDER
#include "oscairn/session.h"
#include "oscairn/package.h"
#include "library_package4.h"
#include "../../plugin-host/src/StateFiles.h"
#include "../../engine/tests/sample_source.h"
#include <algorithm>
#include <cinttypes>
#include <cstdio>
#include <cstdlib>
#include <functional>
#include <set>
#include <sstream>
#include <unistd.h>

using namespace oscairn;
namespace fs = std::filesystem;
namespace ss = sample_source;

namespace
{
    int failures = 0;
    void check(bool ok, const std::string& what) { if(!ok) { std::fprintf(stderr, "FAIL: %s\n", what.c_str()); ++failures; } }
    std::string read(const fs::path& f) { std::ifstream in(f, std::ios::binary); std::ostringstream out; out << in.rdbuf(); return out.str(); }
    void device(const fs::path& home) { fs::create_directories(home); ::setenv("OSCAIRN_DATA_HOME", home.c_str(), 1); }
    std::string refusal(const std::function<void()>& f) { try { f(); } catch(const std::exception& e) { return e.what(); } return {}; }
    size_t held(Session& s) { size_t n = 0; for(const auto& p : s.assets().samples().packs()) n += p.samples; return n; }
    uint64_t bytes(Session& s) { uint64_t n = 0; for(const auto& p : s.assets().samples().packs()) n += p.bytes; return n; }
    // An archive as a converter writes one: the types it uses, its samples and waveforms in the order given.
    void archive(const fs::path& file, const fs::path& types, const std::vector<fs::path>& files)
    {
        const auto stage = file.parent_path() / (file.stem().string() + ".stage");
        fs::create_directories(stage / "Types");
        fs::copy(types, stage / "Types" / "org.oscairn.sample-types", fs::copy_options::recursive);
        Package p; p.id = file.stem().string(); p.name = p.id; p.kind = "library";
        for(const auto& f : files)
        {
            const auto name = std::string(f.extension() == ".osp" ? "Items/org.oscairn.sample-types.sample/" : "Items/org.oscairn.sample-types.waveform/") + f.filename().string();
            fs::create_directories((stage / name).parent_path()); fs::copy_file(f, stage / name);
            p.contents.push_back(name);
        }
        test::writeLibrary4(file, p, stage);
    }
    // The instrument in a package of its own, whose required library "init" holds the types and these samples and waveforms.
    void pluginPackage(const fs::path& file, const fs::path& fixture, const fs::path& types, const std::vector<fs::path>& files)
    {
        using test::jsonText;
        const auto build = file.parent_path() / "plugin.build", init = file.parent_path() / "plugin.init";
        fs::create_directories(build); fs::copy(fixture, build / fixture.filename(), fs::copy_options::recursive);
        fs::create_directories(init / "Types"); fs::copy(types, init / "Types" / "org.oscairn.sample-types", fs::copy_options::recursive);
        for(const auto& f : files)
        {
            const auto folder = init / "Items" / (f.extension() == ".osp" ? "org.oscairn.sample-types.sample" : "org.oscairn.sample-types.waveform");
            fs::create_directories(folder); fs::copy_file(f, folder / f.filename());
        }
        const std::string plugin = R"({"format":"clap","id":"org.oscairn.test.sample-fixture","version":"1")";
        // The listings and installed sizes are placeholders: the writer fills them in from the folders.
        const auto placeholder = [](char n) { return R"("listing":{"sha256":")" + std::string(63, '0') + n + R"(","size":1},"installed":1)"; };
        writePackage4(file, R"({"format":"oscairn.package","version":4,"id":"org.oscairn.test.instrument","name":"Instrument","release":"1.0.0","license":"MIT","plugins":[)" +
                      plugin + R"(,"name":"Sample fixture"}],"parts":[{"kind":"build","role":"required","platform":)" + jsonText(platform()) + R"(,"license":"MIT",)" + placeholder('1') +
                      R"(,"builds":[)" + plugin + R"(,"path":)" + jsonText(fixture.filename().string()) + R"(,"sha256":)" + jsonText(bundleDigest(build / fixture.filename())) +
                      R"(,"signatures":[]}]},{"kind":"library","role":"required","id":"init","version":"1.0.0","name":"Init",)" + placeholder('2') + R"(,"items":[]}]})", {build, init});
    }
    // What the fixture says it decoded, by sample id: "<frames> <hash>".
    std::map<std::string, std::string> decoded(const fs::path& report)
    {
        std::map<std::string, std::string> out; std::istringstream in(read(report)); std::string id, rest;
        while(in >> id && std::getline(in, rest)) out[id] = rest.substr(1);
        return out;
    }
    std::string expected(const ss::Sample& s)
    {
        const auto block = ss::channel0(s, 1024); // samplepack pack writes blocks of 1,024 frames
        uint64_t h = 1469598103934665603ull;
        for(const auto v : block) for(int b = 0; b < 2; ++b) { h ^= uint8_t(uint16_t(v) >> (8 * b)); h *= 1099511628211ull; }
        char text[64]; std::snprintf(text, sizeof text, "%zu %016" PRIx64, block.size(), h);
        return text;
    }
}

int main(int argc, char** argv)
{
    if(argc != 4) { std::fprintf(stderr, "usage: %s FIXTURE SAMPLEPACK_CLI TYPES_FOLDER\n", argv[0]); return 2; }
    const std::string fixture = argv[1], cli = argv[2];
    const fs::path types = argv[3];
    try
    {
        state_files::TemporaryDirectory temp;
        fs::permissions(temp.path, fs::perms::all); // a root engine's plugins are other users (#648)
        const auto in = temp.path / "in", report = temp.path / "report.txt";
        ::setenv("OSCAIRN_SAMPLE_FIXTURE_REPORT", report.c_str(), 1);
        std::vector<ss::Sample> s;
        for(uint32_t i = 0; i < 7; ++i) s.push_back(ss::pack(cli, in, i + 1, 2500 + 900 * i, i == 0 ? 2 : 1));
        std::string wave;
        const auto waveFile = ss::waveform(in, {s[2].id, s[3].id}, &wave);

        // The types package: a library declaring the two types, no items.
        const auto typesArchive = temp.path / "types.olib";
        {
            const auto stage = temp.path / "types.stage";
            fs::create_directories(stage / "Types"); fs::copy(types, stage / "Types" / "org.oscairn.sample-types", fs::copy_options::recursive);
            Package p; p.id = "org.oscairn.sample-types"; p.name = "Sample pack types"; p.kind = "library";
            test::writeLibrary4(typesArchive, p, stage);
        }
        const auto content = temp.path / "content.olib", more = temp.path / "more.olib";
        archive(content, types, {s[1].pack, s[0].pack, waveFile, s[2].pack, s[3].pack});
        archive(more, types, {s[2].pack, s[4].pack});
        const auto export_ = temp.path / "export.olib";

        // A sample package that needs the types package and does not carry the types: refused, naming
        // it, on a device without it; installed once the types package is.
        {
            device(temp.path / "z");
            Session z(48000, 64);
            const auto stage = temp.path / "bare.stage", bare = temp.path / "bare.olib";
            const auto name = "Items/org.oscairn.sample-types.sample/" + s[0].pack.filename().string();
            fs::create_directories(stage / "Items/org.oscairn.sample-types.sample"); fs::copy_file(s[0].pack, stage / name);
            Package p; p.id = "bare"; p.name = "bare"; p.kind = "library";
            p.packageDependencies = {{"org.oscairn.sample-types", "1.0.0"}};
            test::writeLibrary4(bare, p, stage);
            const auto why = refusal([&] { z.installArchive(bare.string(), true); });
            check(why.find("no item type this device knows") != std::string::npos && why.find("org.oscairn.sample-types 1.0.0") != std::string::npos,
                  "without the types package, a sample package is refused naming it: " + why);
            z.installArchive(typesArchive.string(), true);
            const auto done = z.installArchive(bare.string(), true);
            check(z.assets().samples().find(s[0].id) && done.notes.empty(), "with it, the sample package installs: " + (done.notes.empty() ? std::string() : done.notes[0]));
            // A package with parts (RFC 0050) is removed as a package.
            const auto kept = refusal([&] { z.uninstallPackage("org.oscairn.sample-types", {}, {}, false, false); });
            check(kept.find("used by bare") != std::string::npos, "and the types package stays while it is needed: " + kept);
            z.uninstallPackage("bare", {}, {}, false, false); z.uninstallPackage("org.oscairn.sample-types", {}, {}, false, false);
        }
        std::string sound;
        {
            device(temp.path / "a");
            Session a(48000, 64);
            a.installArchive(typesArchive.string(), true);
            check(itemType("org.oscairn.sample-types.sample") && handlerType("waveform"), "the types package installs both types");
            const std::string head = R"({"format":"oscairn.type","version":1,"id":"com.example.other","name":"Other","plural":"Others","folder":"Items/com.example.other","fields":[],)";
            check(refusal([&] { readItemType(head + R"("recognize":{"extensions":[".osp"]},"storage":"content","identity":"content","handler":"midi"})"); }).find("not one Oscairn has") != std::string::npos, "a handler Oscairn lacks is refused");
            check(refusal([&] { readItemType(head + R"("recognize":{"extensions":[".wav"]},"storage":"content","identity":"content","handler":"sample"})"); }).find("stored and identified by content") != std::string::npos, "a handler's type has its files' extension");
            check(refusal([&] { addItemType(readItemType(head + R"("recognize":{"extensions":[".osp"]},"storage":"content","identity":"content","handler":"sample"})")); }).find("kept by its handler") != std::string::npos, "two types never name one handler");
            a.installArchive(content.string(), false);
            check(held(a) == 4, "four samples installed");
            // The archive's order is its listing's, by path (RFC 0050): the samples' files are named by their IDs.
            std::vector<const ss::Sample*> listed{&s[1], &s[0], &s[2], &s[3]};
            std::sort(listed.begin(), listed.end(), [](const auto* x, const auto* y) { return x->pack.filename() < y->pack.filename(); });
            uint64_t last = 0; bool ordered = true;
            for(const auto* x : listed) { const auto at = a.assets().samples().find(x->id); ordered = ordered && at && at->offset > last; last = at ? at->offset : last; }
            check(ordered, "in the archive's order");
            check(fs::exists(a.assets().waveforms().path(wave)), "the waveform installed");
            const auto size = bytes(a);
            a.installArchive(content.string(), false);
            check(held(a) == 4 && bytes(a) == size, "installing again adds nothing");
            a.installArchive(more.string(), false);
            check(held(a) == 5 && a.assets().samples().find(s[4].id), "a second archive adds only its new sample");

            // Refused, naming what, and nothing kept.
            {
                auto damaged = temp.path / "damaged" / s[5].pack.filename();
                fs::create_directories(damaged.parent_path()); fs::copy_file(s[5].pack, damaged);
                { std::fstream f(damaged, std::ios::in | std::ios::out | std::ios::binary); f.seekp(2 * 4096 + 100); f.put('\x33'); f.put('\x44'); }
                const auto bad = temp.path / "bad.olib";
                archive(bad, types, {s[6].pack, damaged});
                const auto before = bytes(a);
                const auto why = refusal([&] { a.installArchive(bad.string(), false); });
                check(why.find(s[5].id) != std::string::npos && why.find("refused") != std::string::npos, "a damaged sample is refused by name: " + why);
                check(bytes(a) == before && !a.assets().samples().find(s[6].id), "nothing of it kept");
                auto misnamed = temp.path / "misnamed" / (std::string(64, 'c') + ".owf");
                fs::create_directories(misnamed.parent_path()); fs::copy_file(waveFile, misnamed);
                const auto wrongName = temp.path / "wrong-name.olib";
                archive(wrongName, types, {s[6].pack, misnamed});
                check(refusal([&] { a.installArchive(wrongName.string(), false); }).find("is not its name") != std::string::npos && !a.assets().samples().find(s[6].id), "a waveform whose id is not its name is refused, nothing kept");
                auto broken = temp.path / "broken" / waveFile.filename();
                fs::create_directories(broken.parent_path()); fs::copy_file(waveFile, broken);
                { std::fstream f(broken, std::ios::in | std::ios::out | std::ios::binary); f.seekp(24); f.put('\x01'); }
                const auto brokenArchive = temp.path / "broken.olib";
                archive(brokenArchive, types, {broken});
                check(refusal([&] { a.installArchive(brokenArchive.string(), false); }).find("not a valid waveform") != std::string::npos, "a waveform that fails its check is refused");
            }

            // A Sound of the instrument, which loads it as a sampler would: two samples and the waveform's two.
            ::setenv("OSCAIRN_SAMPLE_FIXTURE_REFS", ("sample:" + s[0].id + ",sample:" + s[1].id + ",waveform:" + wave).c_str(), 1);
            const auto node = a.add("sampler", fixture, "org.oscairn.test.sample-fixture");
            ::unsetenv("OSCAIRN_SAMPLE_FIXTURE_REFS");
            const auto part = a.addPart("Keys"); a.insertIntoPart(part, 0, node); a.commit();
            sound = a.savePartAsSound(part, "Uses samples").id;
            check(!sound.empty(), "the Sound is saved");
            fs::remove(report);
            const auto other = a.addPart("More keys"); a.commit();
            a.loadSound(other, sound);
            auto got = decoded(report);
            check(got.size() == 5, "the instrument decoded four samples: " + read(report));
            check((got["pid"] != std::to_string(::getpid())) == (std::getenv("OSCAIRN_PLUGIN_WORKER") != nullptr), "it ran in a worker when the test says so, else in the engine's process");
            for(const auto* x : {&s[0], &s[1], &s[2], &s[3]}) check(got[x->id] == expected(*x), "sample " + x->id.substr(0, 8) + " decodes to its audio: " + got[x->id] + " for " + expected(*x));
            a.exportLibraryItem(sound, export_.string());
            const auto p = readPackage(export_, {});
            const std::vector<std::string> carried{"Items/org.oscairn.sample-types.sample/" + s[0].id + ".osp", "Items/org.oscairn.sample-types.sample/" + s[1].id + ".osp", "Items/org.oscairn.sample-types.waveform/" + wave + ".owf", "Items/org.oscairn.sample-types.sample/" + s[2].id + ".osp", "Items/org.oscairn.sample-types.sample/" + s[3].id + ".osp"};
            // A package with parts lists its files in path order (RFC 0050): every sample before the waveforms that name them.
            check(std::is_permutation(p.contents.begin(), p.contents.end(), carried.begin(), carried.end()) && p.contents.back().starts_with("Items/org.oscairn.sample-types.waveform/"),
                  "the export carries exactly the samples and waveform the Sound uses, samples first");
        }
        // A device with an empty store: the export installs, the types with it, and the Sound plays its samples.
        {
            device(temp.path / "b");
            Session b(48000, 64);
            b.installArchive(export_.string(), false, {}, true); // the fixture is unsigned
            check(held(b) == 4 && fs::exists(b.assets().waveforms().path(wave)), "the export installs its four samples and the waveform");
            Control::LibraryQuery q; q.kind = "sound";
            const auto sounds = b.libraryQuery(q).items;
            check(sounds.size() == 1, "its Sound is in the library");
            fs::remove(report);
            if(!sounds.empty())
            {
                const auto part = b.addPart("Keys"); b.commit();
                b.loadSound(part, sounds[0].id);
                auto got = decoded(report);
                for(const auto* x : {&s[0], &s[1], &s[2], &s[3]}) check(got[x->id] == expected(*x), "on the other device, sample " + x->id.substr(0, 8) + " decodes to its audio");
            }
        }
        // A plugin's package whose required library holds samples and a waveform: installed, they are in the device's stores and
        // no longer loose files. A Performance playing the plugin carries that library whole all the same (#803).
        {
            const auto package = temp.path / "instrument.olib", song = temp.path / "song.olib";
            pluginPackage(package, fixture, types, {s[1].pack, s[2].pack, s[3].pack, waveFile});
            device(temp.path / "c");
            Session c(48000, 64);
            c.installArchive(package.string(), true, {}, true); // the fixture is unsigned
            check(held(c) == 3 && fs::exists(c.assets().waveforms().path(wave)), "the package's samples and waveform are in the stores");
            check(!fs::exists(temp.path / "c/Libraries/init/Items"), "and no longer in its library's folder");
            const auto store = temp.path / "c/Plugins/clap" / pluginFolderName("org.oscairn.test.sample-fixture", "1") / platform() / fs::path(fixture).filename();
            const auto node = c.add("keys", store.string(), "org.oscairn.test.sample-fixture");
            const auto part = c.addPart("Keys"); c.insertIntoPart(part, 0, node); c.commit();
            const auto notes = c.exportLibraryItem(c.savePerformanceToLibrary("Song"), song.string());
            check(notes.empty(), "nothing is left out of the export: " + (notes.empty() ? std::string() : notes[0]));
            device(temp.path / "d");
            Session d(48000, 64);
            d.installArchive(song.string(), false, {}, true);
            check(held(d) == 3 && fs::exists(d.assets().waveforms().path(wave)), "and a device without the package gets them from it");
            check(fs::exists(temp.path / "d/Libraries/init/library.json"), "with the library that holds them");
        }
    }
    catch(const std::exception& e) { std::fprintf(stderr, "FAIL: %s\n", e.what()); return 1; }
    if(failures) return 1;
    std::puts("sample packs: ok");
    return 0;
}
