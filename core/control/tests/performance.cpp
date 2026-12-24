// SPDX-License-Identifier: AGPL-3.0-or-later
#include "oscairn/session.h"
#include "oscairn/library.h"
#include "oscairn/package.h"
#include "../../../plugins/step-sequencer/Parameters.h"
#include "../../plugin-host/src/StateFiles.h"
#include "AllocationGuard.h"
#include <algorithm>
#include <atomic>
#include <cmath>
#include <cstring>
#include <iostream>
#include <thread>
using namespace oscairn;
namespace fs=std::filesystem;
static void check(bool ok,const char* why){if(!ok)throw std::runtime_error(why);}
struct Audio {
    std::array<float,127> l{},r{};float* out[2]{l.data(),r.data()};
    void run(Session& s){forbidAllocation=true;const bool ok=s.process(out,127);forbidAllocation=false;check(ok,"render");}
};
static void configure(Session& s,const char* synth,const char* delay,const char* seq) {
    auto n=s.add("synth",synth),d=s.add("delay",delay),e=s.addEffectContext("long-echo",d),q=s.add("sequencer",seq);
    s.connectNotes(graphInput,n);s.connectNotes(q,n);
    s.connectAudio({{n,1,0},{d,0,0},2});s.connectAudio({{n,2,0},{e,0,0},2});
    s.connectAudio(d,graphOutput);s.connectAudio(e,graphOutput);
    s.mapParameter(q,0,n,3);s.commit();
    const auto a=s.prepareSound(n,"Detuned saws",{{4,1},{5,7},{8,1}});
    const auto b=s.prepareSound(n,"Square vibrato",{{4,2},{6,18},{7,70},{8,2}});
    check(s.selectSound(n,a,0) && s.selectSound(n,b,1),"select patches");
    check(s.setParameter(d,1,.125) && s.setParameter(d,2,.2) && s.setParameter(e,1,.75) && s.setParameter(e,2,.7),"effect parameters");
    check(s.setParameter(q,200,48) && s.setParameter(q,101,0),"sequence edits");s.setTempo(137);
    for(uint32_t pattern=0;pattern<2;++pattern)for(uint32_t track=0;track<2;++track){
        check(s.setParameter(q,sequencer::length(pattern,track),16-pattern*3-track*4),"track length");
        for(uint32_t step=0;step<16;++step){
            check(s.setParameter(q,sequencer::step(pattern,track,sequencer::Note,step),40+pattern*12+track*7+step),"pattern note");
            check(s.setParameter(q,sequencer::step(pattern,track,sequencer::On,step),(step+track)%3!=1),"pattern gate");
            check(s.setParameter(q,sequencer::step(pattern,track,sequencer::Lock,step),double(step)/16),"pattern lock");
        }
    }
    s.setParameter(q,sequencer::lockScope(0),1);s.setParameter(q,sequencer::mute(1),0);s.setParameter(q,sequencer::requestedPattern,1);
    Audio audio;audio.run(s);s.service();
}
static void compare(Session& a,Session& b) {
    Audio x,y;double energy=0;a.setPlaying(true);b.setPlaying(true);
    for(int block=0;block<1100;++block) {
        if(block==3 || block==35){a.note(true,60,.7,block==3?0:1);b.note(true,60,.7,block==3?0:1);}
        if(block==200 || block==240){a.note(false,60,0,block==200?0:1);b.note(false,60,0,block==200?0:1);}
        x.run(a);y.run(b);if(x.l!=y.l || x.r!=y.r){std::cerr<<"different at block "<<block<<"\n";throw std::runtime_error("restored output differs from fresh reference");}
        for(auto v:x.l)energy+=v*v;
    }
    check(energy>1,"audible restored output");a.setPlaying(false);b.setPlaying(false);
}
static void replaceText(const fs::path& file,const std::string& from,const std::string& to) {
    auto bytes=state_files::read(file,4*1024*1024);std::string value(bytes.begin(),bytes.end());const auto at=value.find(from);
    check(at!=std::string::npos,"mutation fixture");value.replace(at,from.size(),to);state_files::write(file,value.data(),value.size());
}
static void rewindClock() {
    Transport t(48000);t.setPlaying(true);t.advance(48000);t.rewind();
    check(t.position()==0 && t.current().song_pos_beats==0,"rewind play position");
    t.setClockSource(Transport::ClockSource::MidiClock);t.midiClock(0xfa,48000);t.midiClock(0xf8,48000);t.advance(1000);
    check(t.current().song_pos_beats>CLAP_BEATTIME_FACTOR/25,"rewind preserves absolute MIDI timestamp domain");
}
static void native(const char* synth,const char* delay,const char* seq,const fs::path& root) {
    Session original(48000,127);configure(original,synth,delay,seq);const auto file=root/"original";original.savePerformance(file.string());
    try{original.savePerformance(file.string());throw std::logic_error("overwrote existing save");}catch(const std::runtime_error&){}
    Session a(48000,127),b(48000,127);configure(a,synth,delay,seq);configure(b,synth,delay,seq);const auto old=a.nodeId("synth");
    Audio reset;
    // Prepared ahead while the old one plays (RFC 0021): the cue only publishes it. A plugin added
    // meanwhile takes an ID after the prepared ones and goes with the old Performance.
    a.note(true,100,1);reset.run(a);check(a.preparePerformance(file.string()),"prepared ahead");reset.run(a);
    {const auto loads=pluginInstancesLoaded();check(a.preparePerformance(file.string()) && pluginInstancesLoaded()==loads,"preparing the one prepared keeps it, loading nothing");}
    const auto between=a.add("between",synth);a.commit();reset.run(a);a.service();a.loadPerformance(file.string());
    check(a.nodeId("synth")!=old && !a.hasNode(old) && !a.hasNode(between) && a.nodeId("synth")<between,"old node IDs must become invalid");
    reset.run(a);reset.run(b); // adopt and flush parameter-only sequencer state
    // Seamless (RFC 0021): the note held through the change rings out on the old Performance's
    // plugins; released, they go once silent, leaving the restored one alone.
    bool sounded=false; // through its delay, whose first echo comes after an eighth of a second
    for(int i=0;i<200;++i){reset.run(a);sounded=sounded || std::any_of(reset.l.begin(),reset.l.end(),[](float x){return x!=0;});reset.run(b);}
    check(sounded,"the held note plays on through the change");
    a.note(false,100,0);
    check(a.transportState().beat==0 && !a.transportState().playing,"load stopped at beat zero");
    const auto sounds=a.sounds(a.nodeId("synth"));
    check(sounds.contexts.size()==3 && sounds.contexts[1].selectedChannels==1 && sounds.contexts[2].selectedChannels==2,"all contexts and channel assignments");
    for(uint32_t i=0;i<sequencer::parameterCount;++i){const auto id=sequencer::parameterId(i);
        check(a.parameter(a.nodeId("sequencer"),id)==b.parameter(b.nodeId("sequencer"),id),"all track/pattern parameters restored");
    }
    // Its Delay contexts went into the engine already playing (RFC 0021), beside the old ones ringing out;
    // saved meanwhile, the engine is named by the new ones.
    check(a.effectResources(a.nodeId("delay"))->prepared==4 && a.parameter(a.nodeId("long-echo"),2)==.7,"shared effect engine reused and independent state");
    a.savePerformance((root/"ringing").string());
    {Session ringing(48000,127);ringing.loadPerformance((root/"ringing").string());check(ringing.effectResources(ringing.nodeId("long-echo"))->prepared==2,"saved while ringing out, still sharing");}
    // The live-configured reference must finish its parameter glides before comparison.
    for(int i=0;i<1000+48000*31/127;++i){reset.run(a);reset.run(b);} // and the old Performance's plugins ring out (30 s at most)
    a.service();reset.run(a);reset.run(b);a.service();check(!a.leaving() && a.effectResources(a.nodeId("delay"))->prepared==2,"the old contexts gone, the engine kept");
    compare(a,b);
    // A save made with voices/tails running restores patches, not that transient audio.
    original.note(true,55,1);reset.run(original);original.savePerformance((root/"held").string());
    Session held(48000,127);held.loadPerformance((root/"held").string());reset.run(held);
    check(std::all_of(reset.l.begin(),reset.l.end(),[](float x){return x==0;}),"held notes/tails are not resurrected");
    auto rejects=[&](const fs::path& path){const auto revision=a.graphState().revision;bool failed=false;try{a.loadPerformance(path.string());}catch(const std::exception&){failed=true;}
        check(failed && a.graphState().revision==revision,"invalid restore changed current graph");};
    // A plugin not here is no longer a reason to refuse it (RFC 0006): it opens with a stand-in.
    {const auto gone=root/"gone";fs::copy(file,gone,fs::copy_options::recursive);replaceText(gone/"performance.json",synth,"/missing/plugin.clap");
        Session s(48000,127);s.loadPerformance(gone.string());
        check(s.sessionStatus().failures.size()==1 && s.sessionStatus().failures[0].reason.find("not here")!=std::string::npos,"a missing plugin opens as a stand-in, reported");}
    // Plugins bundled with the app, saved where the app's plugin folder was (another device, the app
    // moved), open from where it is now, by format and ID: no stand-ins, the shared Delay engine too.
    {const auto bundled=root/"bundled";fs::create_directories(bundled);
        for(const char* p:{synth,delay,seq})fs::copy(p,bundled/fs::path(p).filename(),fs::copy_options::recursive);
        auto text=[](const fs::path& f){const auto b=state_files::read(f,4*1024*1024);return std::string(b.begin(),b.end());};
        auto moved=[&](const fs::path& to,const std::string& lockedSynth){fs::copy(file,to,fs::copy_options::recursive);
            auto value=text(to/"performance.json");
            for(const char* p:{synth,delay,seq})for(size_t at;(at=value.find(p))!=std::string::npos;)value.replace(at,std::strlen(p),"/old/app/"+fs::path(p).filename().string());
            const auto digest=bundleDigest(synth);const auto at=value.find(digest);check(at!=std::string::npos,"the synth's lock entry");value.replace(at,digest.size(),lockedSynth);
            state_files::write(to/"performance.json",value.data(),value.size());};
        auto opens=[&](const fs::path& from,const char* why){
            Session s(48000,127);s.setBundledPlugins(bundled);s.loadPerformance(from.string());
            for(const auto& f:s.sessionStatus().failures)std::cerr<<f.name<<": "<<f.reason<<'\n';
            check(s.sessionStatus().failures.empty() && s.effectResources(s.nodeId("long-echo"))->prepared==2,why);
            const auto saved=fs::path(from.string()+"-saved");s.savePerformance(saved.string());return text(saved/"performance.json");};
        moved(root/"moved",bundleDigest(synth));
        const auto same=opens(root/"moved","bundled plugins open from the app's folder as it is now");
        check(same.find("/bundled/"+fs::path(synth).filename().string())!=std::string::npos,"saved again, where they are now");
        // Locked to another build of the same version: as for the saved path and the store, the build
        // here loads (the lock names digests, loading compares versions), and the next save locks it.
        const std::string other(64,'0');moved(root/"other-build",other);
        const auto relocked=opens(root/"other-build","another build of the locked version loads, as from the store");
        check(relocked.find(other)==std::string::npos && relocked.find(bundleDigest(bundled/fs::path(synth).filename()))!=std::string::npos,"the lock then names the build that played");}
    for(int which=0;which<5;++which){if(which==1)continue;const auto bad=root/("bad"+std::to_string(which));fs::copy(file,bad,fs::copy_options::recursive);
        if(which==0)replaceText(bad/"performance.json","\"version\":14","\"version\":999");
        if(which==2)fs::remove(bad/"nodes/node-1/state/state.clap");
        if(which==3)replaceText(bad/"performance.json","\"engine\":\"node-1\"","\"engine\":\"node-4\"");
        if(which==4)fs::create_symlink(file/"performance.json",bad/"link");
        if(which==2)
        {
            // A missing saved state file opens like a plugin that refuses its state (oscairn#331): the
            // Performance is not refused, that part is failed and named, and the rest plays.
            Session s(48000,127);s.loadPerformance(bad.string());
            std::string reasons;for(const auto& f:s.sessionStatus().failures)reasons+=f.name+": "+f.reason+"; ";
            check(s.sessionStatus().failures.size()==1 && s.sessionStatus().failures[0].name=="synth"
                  && s.sessionStatus().failures[0].reason.find("No such file")!=std::string::npos,
                  ("a missing state file opens the Performance with that part failed as a stand-in: " + reasons).c_str());
        }
        else rejects(bad);
    }
    // Byte-identical continuing playback proves rejection didn't reset the live graph.
    compare(a,b);
    // An engine without room for the whole group spills: the group gets an instance of its own.
    {Session full(48000,127);const auto e=full.add("engine",delay);for(int i=0;i<14;++i)full.addEffectContext("context "+std::to_string(i),e);full.commit();
        full.loadPerformance(file.string());check(full.effectResources(full.nodeId("delay"))->prepared==2,"a full engine spills to a new instance");}
    // Saved over after it was prepared: the cue reads it again.
    const auto resaved=root/"resaved";fs::copy(file,resaved,fs::copy_options::recursive);check(a.preparePerformance(resaved.string()),"prepared again");
    std::this_thread::sleep_for(std::chrono::milliseconds(10));replaceText(resaved/"performance.json","\"tempo\":137","\"tempo\":90");
    a.loadPerformance(resaved.string());reset.run(a);check(a.transportState().tempo==90,"a Performance saved over since it was prepared is read again");
    // A prepared Performance carries its physical controls' overrides, as a direct load does.
    a.assign("knob:1",{Assignment::Kind::Parameter,a.nodeId("synth"),1});a.savePerformance((root/"assigned").string());check(a.preparePerformance((root/"assigned").string()),"prepared with overrides");
    a.loadPerformance((root/"assigned").string());check(a.assignments().size()==1 && a.assignments()[0].control=="knob:1" && a.assignments()[0].target.node==a.nodeId("synth"),"overrides carried by the prepared one");
    check(!a.preparePerformance(""),"letting go of a prepared one");
    // A Performance's `input.controls` off round-trips through save and load, and comes back on
    // (on is the default, left out of the document) when the saved one does not carry it.
    a.setControls(false);a.savePerformance((root/"controls-off").string());
    Session cut(48000,127);cut.loadPerformance((root/"controls-off").string());check(!cut.controls(),"input.controls off round-trips through save and load");
    cut.setControls(true);cut.savePerformance((root/"controls-on").string());
    Session whole(48000,127);whole.loadPerformance((root/"controls-on").string());check(whole.controls(),"controls back on are the default (left out of the document)");
    // Select+edit+save before the next callback must capture the accepted selection.
    const auto n=original.nodeId("synth");const auto c=original.prepareSound(n,"Pending",{{1,.1},{4,2}});
    check(original.selectSound(n,c) && original.setParameter(n,1,.37),"pending edit");original.savePerformance((root/"pending").string());
    Session pending(48000,127);pending.loadPerformance((root/"pending").string());reset.run(pending);
    check(pending.parameter(pending.nodeId("synth"),1)==.37 && pending.sounds(pending.nodeId("synth")).contexts.back().selectedChannels==65535,"queued selection and edit persisted");
    // Saving after the original effect interface was removed still preserves sharing.
    original.disconnectAudio(original.nodeId("delay"),graphOutput);original.remove(original.nodeId("delay"));original.commit();reset.run(original);original.service();
    original.savePerformance((root/"orphan").string());Session orphan(48000,127);orphan.loadPerformance((root/"orphan").string());reset.run(orphan);
    check(orphan.effectResources(orphan.nodeId("long-echo"))->prepared==1,"surviving effect can become saved engine root");
    // Concurrent preparation/publication and saves never allocate in Session::process.
    std::atomic<bool> stop{false};std::atomic<unsigned> rendered{0};std::thread audio([&]{Audio out;while(!stop.load()){forbidAllocation=true;const bool ok=a.process(out.out,127);forbidAllocation=false;if(ok)++rendered;}});
    try {for(int i=0;i<12;++i){a.loadPerformance(file.string());a.service();a.savePerformance((root/("live"+std::to_string(i))).string());}}
    catch(...){stop=true;audio.join();throw;}stop=true;audio.join();check(rendered>0,"concurrent render");reset.run(a);a.service();
}
// A part, scene or control ID of 4294967295 would leave the next ID at zero: refused when read (a
// large one below it loads, and the next one is its successor).
static void topIds(const fs::path& root) {
    Session s(48000,127);s.addPart("A");s.addScene("S");s.addMacro("M");s.commit();
    const auto file=root/"ids";s.savePerformance(file.string());
    const std::vector<std::pair<std::string,std::vector<std::pair<std::string,std::string>>>> kinds{
        {"part",{{"\"id\":1,\"name\":\"A\"","\"id\":@,\"name\":\"A\""},{"\"part\":1,","\"part\":@,"}}},
        {"scene",{{"\"id\":1,\"name\":\"S\"","\"id\":@,\"name\":\"S\""},{"\"scene\":1,","\"scene\":@,"}}},
        {"control",{{"\"id\":1,\"part\":0,\"name\":\"M\"","\"id\":@,\"part\":0,\"name\":\"M\""}}}};
    for(const auto& [kind,edits]:kinds)for(const char* id:{"4294967295","4000000000"}){
        const auto copy=root/("ids-"+kind+"-"+id);fs::copy(file,copy,fs::copy_options::recursive);
        for(auto [from,to]:edits){to.replace(to.find('@'),1,id);replaceText(copy/"performance.json",from,to);}
        Session t(48000,127);std::string why;try{t.loadPerformance(copy.string());}catch(const std::exception& e){why=e.what();}
        if(std::string(id)=="4294967295")check(why.find("no ID after it")!=std::string::npos,("a "+kind+" ID of 4294967295 is refused, saying why: "+why).c_str());
        else{
            check(why.empty(),("a large "+kind+" ID loads: "+why).c_str());
            if(kind=="part")check(t.addPart("B")==4000000001u,"the next part takes the ID after the largest");
            if(kind=="scene")check(t.addScene("T")==4000000001u,"the next scene takes the ID after the largest");
            if(kind=="control")check(t.addMacro("N")==4000000001u,"the next control takes the ID after the largest");
        }
    }
}
static void dependencies(const fs::path& root) {
    Session empty(48000,127);
    const auto file=root/"dependencies-empty";
    empty.savePerformance(file.string());
    const auto bytes=state_files::read(file/"performance.json",4*1024*1024);
    const std::string manifest(bytes.begin(),bytes.end());
    check(manifest.find("\"version\":14")!=std::string::npos,"a save writes Performance version 14");
    check(manifest.find("\"dependencies\":{\"items\":[]}")!=std::string::npos,"a save writes an empty dependencies.items list");
    Session contents(48000,127);contents.performanceContents(file.string());
    auto copy=[&](const fs::path& from,const char* name){const auto to=root/name;fs::copy(from,to,fs::copy_options::recursive);return to;};
    auto refused=[&](const fs::path& folder){Session s(48000,127);bool rejected=false;try{s.performanceContents(folder.string());}catch(const std::exception&){rejected=true;}check(rejected,"a dependencies.items mismatch is refused");};
    auto refusedLoad=[&](const fs::path& folder){Session s(48000,127);bool rejected=false;try{s.loadPerformance(folder.string());}catch(const std::exception&){rejected=true;}check(rejected,"Performance load refuses a dependencies.items mismatch");};
    auto refusedImport=[&](const fs::path& folder){Session s(48000,127);bool rejected=false;try{s.importPerformance(folder.string());}catch(const std::exception&){rejected=true;}check(rejected,"Performance import refuses a dependencies.items mismatch");};
    auto refusedCap=[&](const fs::path& folder){Session s(48000,127);bool rejected=false;try{s.performanceContents(folder.string());}catch(const std::exception& e){rejected=std::string(e.what()).find("too many entries")!=std::string::npos;}check(rejected,"the saved dependencies.items array has its own 4096 cap");};
    const auto missing=copy(file,"dependencies-missing");
    replaceText(missing/"performance.json",",\"dependencies\":{\"items\":[]}","");
    refused(missing);
    const auto noNodes=copy(file,"dependencies-no-nodes");
    replaceText(noNodes/"performance.json",",\"nodes\":[]",",\"nodes2\":[]");
    refused(noNodes);
    const auto mismatch=copy(file,"dependencies-mismatch");
    replaceText(mismatch/"performance.json","\"dependencies\":{\"items\":[]}","\"dependencies\":{\"items\":[{\"type\":\"org.example.model\",\"id\":\"one\",\"sha256\":\"0000000000000000000000000000000000000000000000000000000000000000\"}]}");
    refused(mismatch);
    refusedLoad(missing); refusedImport(missing);
    refusedLoad(noNodes); refusedImport(noNodes);
    refusedLoad(mismatch); refusedImport(mismatch);
    // The saved array has its own 4096 cap, independently of the normalized node references (RFC 0052).
    const auto cap=copy(file,"dependencies-cap");
    std::string many="\"dependencies\":{\"items\":[";
    for(int i=0;i<4097;++i){if(i)many+=',';many+="{\"type\":\"org.example.model\",\"id\":\""+std::to_string(i)+"\",\"sha256\":\""+std::string(64,'0')+"\"}";}
    many+="]}";
    replaceText(cap/"performance.json","\"dependencies\":{\"items\":[]}",many);
    const auto items=copy(file,"dependencies-items");
    refusedCap(cap); refusedLoad(cap); refusedImport(cap);
    replaceText(items/"performance.json","\"nodes\":[]",R"json("nodes":[{"assets":[{"library":"","path":"org.z.model:z","sha256":"0000000000000000000000000000000000000000000000000000000000000000","optional":true},{"library":"","path":"org.a.model:b","sha256":"1111111111111111111111111111111111111111111111111111111111111111","optional":true},{"library":"","path":"org.a.model:a","sha256":"2222222222222222222222222222222222222222222222222222222222222222","optional":true},{"library":"","path":"org.a.model:a","sha256":"2222222222222222222222222222222222222222222222222222222222222222","optional":true},{"library":"samples","path":"sample:3333333333333333333333333333333333333333333333333333333333333333","sha256":"3333333333333333333333333333333333333333333333333333333333333333"}]}])json");
    const std::string sorted=R"json("dependencies":{"items":[{"type":"org.a.model","id":"a","sha256":"2222222222222222222222222222222222222222222222222222222222222222"},{"type":"org.a.model","id":"b","sha256":"1111111111111111111111111111111111111111111111111111111111111111"},{"type":"org.z.model","id":"z","sha256":"0000000000000000000000000000000000000000000000000000000000000000"}]})json";
    replaceText(items/"performance.json","\"dependencies\":{\"items\":[]}",sorted);
    Session valid(48000,127);valid.performanceContents(items.string());
    const auto duplicate=copy(items,"dependencies-duplicate");
    replaceText(duplicate/"performance.json",sorted,R"json("dependencies":{"items":[{"type":"org.a.model","id":"a","sha256":"2222222222222222222222222222222222222222222222222222222222222222"},{"type":"org.a.model","id":"a","sha256":"2222222222222222222222222222222222222222222222222222222222222222"}]})json");
    const std::string reference=R"json({"library":"","path":"org.a.model:a","sha256":"2222222222222222222222222222222222222222222222222222222222222222","optional":true})json";
    const auto duplicateNodes=copy(file,"dependencies-duplicate-nodes");
    replaceText(duplicateNodes/"performance.json","\"nodes\":[]","\"nodes\":[],\"nodes\":[{\"assets\":["+reference+"]}]");
    refused(duplicateNodes);
    const auto duplicateAssets=copy(file,"dependencies-duplicate-assets");
    replaceText(duplicateAssets/"performance.json","\"nodes\":[]","\"nodes\":[{\"assets\":[],\"assets\":["+reference+"]}]");
    refused(duplicateAssets);
    const auto duplicateDependencies=copy(items,"dependencies-duplicate-dependencies");
    replaceText(duplicateDependencies/"performance.json",sorted,sorted+",\"dependencies\":{\"items\":[]}");
    refused(duplicateDependencies);
    auto libraryRefused=[&](const fs::path& folder){
        auto bytes=state_files::read(folder/"performance.json",4*1024*1024);
        const std::string text(bytes.begin(),bytes.end());bool rejected=false;
        try{(void)readInfo(std::string_view(text),"oscairn.performance");}catch(const std::exception&){rejected=true;}
        check(rejected,"library read accepts duplicate dependency keys");
    };
    libraryRefused(duplicateNodes);libraryRefused(duplicateAssets);libraryRefused(duplicateDependencies);
    // Both the saved list and the node references carry the same malformed hash: only syntax validation can refuse it.
    size_t badHash=0;
    for(const auto& hash:{std::string("x"),std::string(64,'A'),std::string(63,'0'),std::string(65,'0')}){
        const auto folder=copy(items,("dependencies-hash-"+std::to_string(badHash++)).c_str());
        for(int i=0;i<3;++i)replaceText(folder/"performance.json",std::string(64,'2'),hash);
        refused(folder);
    }
}
static void hosted(const char* path,const fs::path& root) {
    Session s(48000,127);const auto n=s.add("synth",path,"org.kick.test.midi");s.connectNotes(graphInput,n);s.connectAudio(n,graphOutput);s.commit();
    const auto a=s.prepareSound(n,"Quiet",{{7,.25}}),b=s.prepareSound(n,"Loud",{{7,.75}});s.selectSound(n,a,0);s.selectSound(n,b,1);
    s.savePerformance((root/"hosted").string());Session restored(48000,127);restored.loadPerformance((root/"hosted").string());
    Audio out;out.run(restored);check(restored.sounds(restored.nodeId("synth")).contexts.size()==3,"all hosted instances restored");
    restored.note(true,60,1,0);restored.note(true,64,1,1);out.run(restored);check(out.l.back()==1,"hosted channels retain independent patches");
    Session failing(48000,127);failing.add("good",path,"org.kick.test.midi");const auto broken=failing.add("broken",path,"org.kick.test.save-failure");failing.commit();failing.setParameter(broken,7,.8);
    bool rejected=false;try{failing.savePerformance((root/"incomplete").string());}catch(const std::exception&){rejected=true;}
    check(rejected && !fs::exists(root/"incomplete"),"mid-save plugin failure must not publish a partial Performance");
    for(const auto& entry:fs::directory_iterator(root))check(!entry.path().filename().string().starts_with(".oscairn-state-"),"failed save staging cleaned up");
}
int main(int argc,char** argv){try{check(argc==5,"synth/delay/sequencer/fixture arguments");::setenv("OSCAIRN_LOAD_GUARD","off",1); /* restored and fresh output compared sample for sample: on a machine too slow for real time (a sanitizer build) the guard gives notes up unevenly */state_files::TemporaryDirectory temp;fs::permissions(temp.path,fs::perms::all); /* a root engine's plugins are other users (#648) */rewindClock();native(argv[1],argv[2],argv[3],temp.path);dependencies(temp.path);hosted(argv[4],temp.path);topIds(temp.path);std::cout<<"ok: complete Performance roundtrip, failed-load isolation, native/pool state and concurrent publication\n";}catch(const std::exception& e){std::cerr<<e.what()<<'\n';return 1;}}
