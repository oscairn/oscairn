// SPDX-License-Identifier: AGPL-3.0-or-later
#include "oscairn/session.h"
#include "oscairn/controller_input.h"
#include "../../plugin-host/src/StateFiles.h"
#include "sheredom/json.h"
#include "JsonInput.h"
#include "dependencies.h"
#include "build_paths.h"
#include "CurveJson.h"
#include "oscairn/discovery.h"
#include "oscairn/item_types.h"
#include "oscairn/setlist.h"
#include "oscairn/package.h"
#include "oscairn/unavailable_plugin.h"
#include "oscairn/sound_context.h"
#include <algorithm>
#include <charconv>
#include <cmath>
#include <cstdlib>
#include <ctime>
#include <chrono>
#include <cstring>
#include <fstream>
#include <functional>
#include <locale>
#include <mutex>
#include <optional>
#include <random>
#include <set>
#include <sstream>
#include <thread>
#include <tuple>

namespace oscairn {
namespace {
using V=const json_value_s*;
namespace fs=std::filesystem;
[[noreturn]] void bad(const std::string& why){throw std::runtime_error("Performance: "+why);}
std::string text(V v){if(!v || v->type!=json_type_string)bad("expected string");const auto* s=static_cast<const json_string_s*>(v->payload);std::string out(s->string,s->string_size);if(out.size()>4096 || out.find('\0')!=std::string::npos)bad("invalid string");return out;}
V member(V v,std::string_view key){return detail::member(v,key);}
V field(V v,std::string_view key){if(!v || v->type!=json_type_object)bad("expected object");if(V value=detail::member(v,key))return value;bad("missing field "+std::string(key));}
void fields(V v,std::initializer_list<std::string_view> allowed){if(!v || v->type!=json_type_object)bad("expected object");std::set<std::string_view> seen;for(auto* e=static_cast<const json_object_s*>(v->payload)->start;e;e=e->next){std::string_view key(e->name->string,e->name->string_size);if(!seen.insert(key).second || std::find(allowed.begin(),allowed.end(),key)==allowed.end())bad("unknown or duplicate field");}}
std::vector<V> array(V v,size_t limit){if(!v || v->type!=json_type_array)bad("expected array");const auto* a=static_cast<const json_array_s*>(v->payload);if(a->length>limit)bad("too many entries");std::vector<V> out;for(auto* e=a->start;e;e=e->next)out.push_back(e->value);return out;}
double number(V v){if(!v || v->type!=json_type_number)bad("expected number");const auto* n=static_cast<const json_number_s*>(v->payload);std::istringstream in(std::string(n->number,n->number_size));in.imbue(std::locale::classic());double value;if(!(in>>value) || !in.eof() || !std::isfinite(value))bad("invalid number");return value;}
bool boolean(V v){if(!v || (v->type!=json_type_true && v->type!=json_type_false))bad("expected boolean");return v->type==json_type_true;}
uint32_t integer(V v,uint32_t max=UINT32_MAX){const auto n=number(v);if(n<0 || n>max || n!=std::floor(n))bad("invalid integer");return static_cast<uint32_t>(n);}
uint32_t newId(V v){const auto n=integer(v);if(n==UINT32_MAX)bad("an ID with no ID after it");return n;} // a part, scene or control ID: the next one is the largest plus one
std::string quote(std::string_view s){if(s.size()>4096 || s.find('\0')!=std::string_view::npos)bad("invalid string");return detail::quote(s);}
std::string numeric(double value){if(!std::isfinite(value))bad("nonfinite value");char buffer[64];const auto result=std::to_chars(buffer,buffer+sizeof(buffer),value);if(result.ec!=std::errc{})bad("number encoding failed");return {buffer,result.ptr};}
std::string join(const std::vector<std::string>& values){std::string out="[";for(const auto& v:values){if(out.size()>1)out+=',';out+=v;}return out+']';}
// A part input's pedals by device (PartInput::pedals); absent: every device's.
uint8_t pedalsIn(V input){const V v=member(input,"receive");if(!v)return 0;if(v->type!=json_type_object)bad("a part's receive is an object");std::vector<std::pair<std::string,std::string>> classes;for(auto* e=static_cast<const json_object_s*>(v->payload)->start;e;e=e->next)classes.emplace_back(std::string(e->name->string,e->name->string_size),text(e->value));try{return pedalsFrom(classes);}catch(const std::invalid_argument& e){bad(e.what());}}
uint16_t functionsIn(V input){const V v=member(input,"receive");if(!v)return 0;if(v->type!=json_type_object)bad("a part's receive is an object");std::vector<std::pair<std::string,std::string>> classes;for(auto* e=static_cast<const json_object_s*>(v->payload)->start;e;e=e->next)classes.emplace_back(std::string(e->name->string,e->name->string_size),text(e->value));try{return functionsFrom(classes);}catch(const std::invalid_argument& e){bad(e.what());}}
// A lane's port: a ports split's lanes, and only they, each name a different audio output port of its plugin.
uint32_t lanePort(V l,Split::Kind kind){const V p=member(l,"port");if(!p!=(kind!=Split::Kind::Ports))bad("a ports split's lanes, and only they, name a port");return p?integer(p):0;}
void checkPorts(const Split& split,const std::vector<kick::clap::Port>& outputs){
    if(split.kind!=Split::Kind::Ports)return;
    std::set<uint32_t> used;
    for(const auto& l:split.lanes)if(!used.insert(l.port).second || std::none_of(outputs.begin(),outputs.end(),[&](const kick::clap::Port& o){return o.id==l.port;}))bad("a ports split's lane on an unknown or repeated port");
}
// RFC 0011 note zones, as the control protocol writes them.
std::string zonesText(const std::vector<NoteZone>& zones){
    std::vector<std::string> out;
    for(const auto& z:zones)out.push_back("{\"keys\":["+std::to_string(z.lowKey)+","+std::to_string(z.highKey)+"],\"velocities\":["+numeric(z.lowVelocity)+","+numeric(z.highVelocity)+"],\"channels\":"+std::to_string(z.channels)+",\"transpose\":"+std::to_string(z.transpose)+",\"curve\":"+numeric(z.curve)+",\"fixedVelocity\":"+numeric(z.fixedVelocity)+'}');
    return join(out);
}
// A scene's scope: the names of the kinds it applies (sceneKinds).
uint32_t sceneScope(V v){
    uint32_t scope=0;
    for(auto k:array(v,sceneKinds.size())){const auto name=text(k);const auto at=std::find(sceneKinds.begin(),sceneKinds.end(),name);if(at==sceneKinds.end())bad("unknown scene kind "+name);scope|=1u<<(at-sceneKinds.begin());}
    return scope;
}
// How a scene moves there: its glide (at most a minute), curve and launch.
void sceneTransition(V s,Scene& scene){
    scene.glide=integer(field(s,"glide"));if(scene.glide>60000)bad("a scene's glide is at most a minute");
    auto pick=[&](const char* key,const auto& names){const auto name=text(field(s,key));const auto at=std::find(names.begin(),names.end(),name);if(at==names.end())bad("invalid scene "+std::string(key));return int(at-names.begin());};
    scene.curve=Scene::Curve(pick("curve",sceneCurves));scene.launch=Scene::Launch(pick("launch",sceneLaunches));
}
// The tempo a scene sets, if any (issue #471): tempo, and for a ramp its tempoLength (seconds, or
// negative for beats) and tempoCurve.
void sceneTempo(V s,Scene& scene){
    if(member(s,"tempo")){scene.tempo=number(field(s,"tempo"));if(*scene.tempo<1 || *scene.tempo>1000)bad("invalid scene tempo");
        if(member(s,"tempoLength"))scene.tempoLength=number(field(s,"tempoLength"));
        if(scene.tempoLength!=0){const auto name=text(field(s,"tempoCurve"));const auto at=std::find(tempoCurves.begin(),tempoCurves.end(),name);if(at==tempoCurves.end())bad("invalid scene tempo curve");scene.tempoCurve=Transport::TempoCurve(at-tempoCurves.begin());}}
    else if(member(s,"tempoLength") || member(s,"tempoCurve"))bad("a scene tempo change needs a tempo");
}
// A wire as a scene names it, its ends through `node` (a key to a node).
template<class Node> WireRef wireRef(V r,Node&& node){
    const auto kind=text(field(r,"kind"));if(kind!="audio" && kind!="notes")bad("invalid scene wire kind");
    return {kind=="audio"?WireKind::Audio:WireKind::Notes,integer(field(r,"part")),node(field(r,"from")),node(field(r,"to")),integer(field(r,"fromPort")),integer(field(r,"toPort")),
            integer(field(r,"send")),integer(field(r,"split")),integer(field(r,"lane")),boolean(field(r,"fader"))};
}
std::vector<NoteZone> zonesFrom(V v){
    std::vector<NoteZone> zones;
    for(auto z:array(v,NoteZones::capacity)){
        fields(z,{"keys","velocities","channels","transpose","curve","fixedVelocity"});NoteZone zone;
        const auto keys=array(field(z,"keys"),2),velocities=array(field(z,"velocities"),2);if(keys.size()!=2 || velocities.size()!=2)bad("invalid zone range");
        zone.lowKey=uint8_t(integer(keys[0],127));zone.highKey=uint8_t(integer(keys[1],127));zone.lowVelocity=number(velocities[0]);zone.highVelocity=number(velocities[1]);
        zone.channels=uint16_t(integer(field(z,"channels"),0xFFFF));const auto t=number(field(z,"transpose"));if(t<-127 || t>127 || t!=std::floor(t))bad("invalid zone transpose");zone.transpose=int8_t(t);
        zone.curve=number(field(z,"curve"));zone.fixedVelocity=number(field(z,"fixedVelocity"));if(!zone.valid())bad("invalid zone");zones.push_back(zone);
    }
    return zones;
}
// RFC 0012 device selectors on a part's input.
std::string devicesText(const std::vector<DeviceRule>& rules){
    std::vector<std::string> out;
    for(const auto& r:rules)out.push_back(std::string("{\"kind\":\"")+deviceRuleKinds[size_t(r.kind)]+"\",\"port\":"+std::to_string(r.port)+",\"pattern\":"+quote(r.pattern)+",\"match\":\""+deviceMatches[size_t(r.match)]+"\"}");
    return join(out);
}
template<class Names> size_t named(const Names& names,const std::string& name,const char* error){
    const auto at=std::find_if(names.begin(),names.end(),[&](const char* n){return name==n;});
    if(at==names.end())bad(error);
    return size_t(at-names.begin());
}
std::vector<DeviceRule> devicesFrom(V v){
    std::vector<DeviceRule> rules;
    for(auto r:array(v,16)){
        fields(r,{"kind","port","pattern","match"});DeviceRule rule;
        rule.kind=DeviceRule::Kind(named(deviceRuleKinds,text(field(r,"kind")),"invalid device rule kind"));rule.port=integer(field(r,"port"));
        rule.pattern=text(field(r,"pattern"));rule.match=DeviceRule::Match(named(deviceMatches,text(field(r,"match")),"invalid device rule match"));
        if(!rule.valid())bad("invalid device rule");rules.push_back(std::move(rule));
    }
    return rules;
}
// RFC 0012 step 1: a part's MIDI out, its output selector and channel.
std::string midiOutText(const PartMidiOut& m){return "{\"devices\":"+devicesText(m.devices)+",\"channel\":"+std::to_string(m.channel)+'}';}
PartMidiOut midiOutFrom(V v){fields(v,{"devices","channel"});return {devicesFrom(field(v,"devices")),uint8_t(integer(field(v,"channel"),16))};}
// RFC 0033: a key, its root and its scale's pitch classes above the root, ascending from 0.
// The Performance's level and pan on its main output, top-level and in each scene.
std::string masterText(double level,double pan){return "{\"level\":"+numeric(level)+",\"pan\":"+numeric(pan)+'}';}
std::pair<double,double> masterFrom(V v){
    fields(v,{"level","pan"});const double level=number(field(v,"level")),pan=number(field(v,"pan"));
    if(level<0 || level>2 || pan<-1 || pan>1)bad("invalid master level or pan");return {level,pan};}
// RFC 0016: a node's role, or empty when it has none.
std::string roleFrom(V node){const V r=member(node,"role");if(!r)return {};const auto role=text(r);if(!validNodeRole(role))bad("invalid node role");return role;}
std::string keyText(const MusicalKey& k){
    std::vector<std::string> steps;for(int i=0;i<12;++i)if(k.scale>>i&1)steps.push_back(std::to_string(i));
    return "{\"root\":"+std::to_string(k.root)+",\"scale\":"+join(steps)+'}';
}
MusicalKey keyFrom(V v){
    fields(v,{"root","scale"});MusicalKey k{uint8_t(integer(field(v,"root"),11)),0};
    int last=-1;for(auto s:array(field(v,"scale"),12)){const int i=int(integer(s,11));if(i<=last)bad("a scale's pitch classes ascend");last=i;k.scale|=uint16_t(1u<<i);}
    if(!k.valid())bad("a scale starts at its root, 0");
    return k;
}
// The pad map (pads.h): the selected bank and every bank's 16 pads.
const char* pressureName(PadAssignment::Pressure p){return p==PadAssignment::Pressure::Poly?"poly":p==PadAssignment::Pressure::Channel?"channel":"none";}
std::string padsText(const PadMap& map){
    std::vector<std::string> banks;
    for(const auto& bank:map.assignments){std::vector<std::string> pads;for(const auto& a:bank)pads.push_back("{\"note\":"+std::to_string(a.note)+",\"channel\":"+std::to_string(a.channel)+",\"velocity\":"+numeric(a.velocity)+",\"pressure\":\""+pressureName(a.pressure)+"\"}");banks.push_back(join(pads));}
    return "{\"bank\":"+std::to_string(map.bank)+",\"banks\":"+join(banks)+'}';
}
PadMap padsFrom(V v){
    fields(v,{"bank","banks"});PadMap map;map.bank=uint8_t(integer(field(v,"bank"),PadMap::banks-1));
    const auto banks=array(field(v,"banks"),PadMap::banks);if(banks.size()!=PadMap::banks)bad("the pad map has eight banks");
    for(size_t b=0;b<PadMap::banks;++b){
        const auto pads=array(banks[b],PadMap::pads);if(pads.size()!=PadMap::pads)bad("a pad bank has 16 pads");
        for(size_t i=0;i<PadMap::pads;++i){
            fields(pads[i],{"note","channel","velocity","pressure"});auto& a=map.assignments[b][i];
            a.note=uint8_t(integer(field(pads[i],"note"),127));const auto c=number(field(pads[i],"channel"));if(c<-1 || c>15 || c!=std::floor(c))bad("invalid pad channel");a.channel=int8_t(c);
            a.velocity=number(field(pads[i],"velocity"));const auto p=text(field(pads[i],"pressure"));
            a.pressure=p=="poly"?PadAssignment::Pressure::Poly:p=="channel"?PadAssignment::Pressure::Channel:p=="none"?PadAssignment::Pressure::None:(bad("invalid pad pressure"),PadAssignment::Pressure::None);
        }
    }
    if(!map.valid())bad("invalid pad map");
    return map;
}
// A build's own name (its format shows in it), never where it was: what a stand-in keeps and an export carries.
std::string bundleName(const std::string& path){auto p=fs::path(path).lexically_normal();if(p.filename().empty())p=p.parent_path();return p.filename().string();}
bool lv2Path(const std::string& path){auto p=fs::path(path).lexically_normal();if(p.filename().empty())p=p.parent_path();return p.extension()==".lv2";}
// Each node's parameters the document names (mappings, controls, scenes, assignments), by node key: what a
// stand-in for a plugin that is not here must answer to.
std::map<std::string,std::set<uint32_t>> parameterRefs(V d){
    std::map<std::string,std::set<uint32_t>> refs;
    auto each=[&](V list,const char* node,const char* param){if(list && list->type==json_type_array)for(auto e=static_cast<const json_array_s*>(list->payload)->start;e;e=e->next)
        if(const V n=member(e->value,node),p=member(e->value,param);n && p && n->type==json_type_string && p->type==json_type_number)refs[text(n)].insert(uint32_t(std::strtoul(static_cast<const json_number_s*>(p->payload)->number,nullptr,10)));};
    each(member(d,"mappings"),"to","param");
    each(member(d,"sceneUntouched"),"node","param");
    if(const V scenes=member(d,"scenes");scenes && scenes->type==json_type_array)for(auto s=static_cast<const json_array_s*>(scenes->payload)->start;s;s=s->next)each(member(s->value,"values"),"node","param");
    if(const V controls=member(d,"controls");controls && controls->type==json_type_array)for(auto c=static_cast<const json_array_s*>(controls->payload)->start;c;c=c->next)each(member(c->value,"targets"),"node","param");
    each(member(d,"assignments"),"node","param");
    return refs;
}
// A document's lock (RFC 0006): each plugin build it was saved with, per platform.
std::vector<Session::LockEntry> readLock(V d){
    std::vector<Session::LockEntry> out;
    const V lock=field(d,"lock");fields(lock,{"plugins"});
    for(auto e:array(field(lock,"plugins"),4096)){fields(e,{"format","id","version","platform","sha256"});
        Session::LockEntry l{text(field(e,"format")),text(field(e,"id")),text(field(e,"version")),text(field(e,"platform")),text(field(e,"sha256"))};
        if((l.format!="clap" && l.format!="lv2") || l.id.empty() || l.platform.empty() || l.sha256.size()!=64)bad("invalid lock entry");
        out.push_back(std::move(l));}
    return out;
}
// The plugin store (RFC 0006): installed plugin builds by format, ID and version, apart from
// any one Performance; empty when that build is not there.
std::string storeName(const std::string& id,const std::string& version){return pluginFolderName(id,version);}
fs::path storeFolder(const std::string& format,const std::string& id,const std::string& version){return dataHome()/"Plugins"/format/storeName(id,version);}
// A plugin's builds in the store by platform: <folder>/<platform>/<bundle>, beside plugin.json.
std::map<std::string,fs::path> storedBuilds(const std::string& format,const std::string& id,const std::string& version){
    std::map<std::string,fs::path> out;std::error_code e;
    const auto folder=storeFolder(format,id,version);
    if(fs::is_directory(folder,e))for(const auto& p:fs::directory_iterator(folder,e)){
        if(!p.is_directory() || !knownPlatform(p.path().filename().string()))continue; // a platform's build, not Licenses/
        for(const auto& b:fs::directory_iterator(p.path(),e))if(b.path().extension()==(format=="lv2"?".lv2":".clap")){out[p.path().filename().string()]=b.path();break;}
    }
    return out;
}
// Whether `key` signed a build of this version that is in the store: its <bundle>.sig there, which an install fills only
// with signatures it verified over that build (RFC 0043: a claim counts only under a key that signed what is installed).
bool storedSignedBy(const std::string& format,const std::string& id,const std::string& version,const std::string& key){
    if(key.empty())return false;
    for(const auto& [forPlatform,build]:storedBuilds(format,id,version))
        try{for(const auto& s:signing::readSignatures(build.string()+".sig"))if(s.key==key)return true;}catch(const std::exception&){}
    return false;
}
fs::path storedPlugin(const std::string& format,const std::string& id,const std::string& version){
    const auto builds=storedBuilds(format,id,version);const auto here=builds.find(platform());
    return here==builds.end()?fs::path():here->second;
}
// A plugin bundled with the app (RFC 0006: a built-in this device supplies), in its plugin folder
// wherever the app now is, by format and ID; empty when none is. The folder holds the app's own
// builds, which load in this process, so they are read here too.
fs::path bundledPlugin(const fs::path& folder,const std::string& format,const std::string& id){
    if(folder.empty())return {};
    for(const auto& b:kick::clap::findBinaries({folder},format=="lv2"?".lv2":".clap"))
        for(const auto& d:inspectPlugin(b).plugins)if(d.id==id)return b;
    return {};
}
// The builds add() and replace() were given in this process (Session::addedBuild), by canonical path.
std::mutex addedMutex;std::set<fs::path> addedBuilds;
using detail::inside;using detail::realFolder;using detail::written; // build_paths.h
// Strictly inside root (never root itself), as root is written or where it really is.
bool within(const fs::path& at,const fs::path& root){
    if(root.empty())return false;
    std::error_code e;const auto r=fs::weakly_canonical(root,e);
    return (!e && inside(at,r)) || inside(at,root.lexically_normal());
}
// Where an installed build may be: the store, the bundled folder, the plugin folders this machine scans; never elsewhere in the data folder.
bool buildPlace(const fs::path& at,const fs::path& bundled){
    const auto data=dataHome();
    if(within(at,data/"Plugins"))return true; // the store: what an install accepted
    if(within(at,data))return false; // libraries, items and recordings are never code
    if(within(at,bundled))return true;
    for(const auto& root:pluginSearchPaths())if(within(at,root))return true;
    return false;
}
// A store entry's plugin.json: the plugin's format, ID, version and name, as the folder's name
// cannot say them exactly, its plugin package's license, and its publisher's claim (RFC 0043:
// opensStateFrom, soundChanges and the key that signed them, claimKey), kept from a verified
// archive. Empty ID when it cannot be read.
Control::InstalledPlugin storedIdentity(const fs::path& folder){
    Control::InstalledPlugin p;
    try{
        const auto bytes=state_files::read(folder/"plugin.json",64*1024);
        const std::unique_ptr<json_value_s,decltype(&std::free)> doc{json_parse(bytes.data(),bytes.size()),&std::free};
        if(!doc)return p;
        p.format=text(field(doc.get(),"format"));p.id=text(field(doc.get(),"id"));p.version=text(field(doc.get(),"version"));p.name=text(field(doc.get(),"name"));p.license=text(field(doc.get(),"license"));
        if(const V from=member(doc.get(),"opensStateFrom");from && from->type==json_type_string){
            p.opensStateFrom=text(from);p.claimKey=text(field(doc.get(),"claimKey"));
            if(const V changes=member(doc.get(),"soundChanges");changes && changes->type==json_type_string)p.soundChanges=text(changes);}
        if(const V kept=member(doc.get(),"kept");kept && kept->type==json_type_true)p.kept=true;
    }catch(const std::exception&){p.id.clear();}
    return p;
}
std::string storedName(const std::string& format,const std::string& id,const std::string& version){
    const auto p=storedIdentity(storeFolder(format,id,version));
    return p.id==id && !p.name.empty()?p.name:id;
}
// plugin.json, as storedIdentity reads it.
void writeIdentity(const fs::path& folder,const Control::InstalledPlugin& p){
    const auto claim=p.opensStateFrom.empty()?std::string():",\"opensStateFrom\":"+quote(p.opensStateFrom)+(p.soundChanges.empty()?"":",\"soundChanges\":"+quote(p.soundChanges))+",\"claimKey\":"+quote(p.claimKey);
    const auto identity="{\"format\":"+quote(p.format)+",\"id\":"+quote(p.id)+",\"version\":"+quote(p.version)+",\"name\":"+quote(p.name)+",\"license\":"+quote(p.license)+claim+(p.kept?",\"kept\":true":"")+"}\n";
    state_files::write(folder/"plugin.json",identity.data(),identity.size());
}
// A file or folder moved by a rename where it can be, else copied: an install's unpacked folder is
// in the data folder, so its items and builds normally move without a second copy.
void moveInto(const fs::path& from,const fs::path& to){
    std::error_code e;fs::rename(from,to,e);
    if(e)fs::copy(from,to,fs::copy_options::recursive);
}
// The app store (RFC 0022, "Packaging"): each version in Apps/<id>@<version>/ in the data folder, this device's build in
// <platform>/ under it, and installed.json beside it, written last: {"listing","name","installed","key","status",
// "permissions"}, what packages.json is told of the version when an update is rolled back, the one key the install was
// judged by (its publisher's; empty when installed unsigned), how that signer was judged ("trusted", "unknown" or
// "unsigned"; absent in records written before it was kept) and the permissions granted. The version folder is read-only
// once in place; one without installed.json is an install cut short. The app's own data is AppData/<id>/, kept across
// versions, and bound to its publisher's key by AppOwners/<id in lower case> ("<id>\n<key>\n").
fs::path appFolder(const std::string& id,const std::string& version){return dataHome()/"Apps"/(id+"@"+version);}
std::string lowered(std::string x){for(auto& c:x)c=char(std::tolower(static_cast<unsigned char>(c)));return x;}
// Two versions neither older than the other (2.0 and 2.0.0): one version.
bool sameVersion(const std::string& a,const std::string& b){return !assets::older(a,b) && !assets::older(b,a);}
// The versions of the app here, oldest first, equal values by name (the host's order too); `all`: with those cut short.
std::vector<std::string> appVersions(const std::string& id,bool all=false){
    std::vector<std::string> out;std::error_code e;
    for(const auto& entry:fs::directory_iterator(dataHome()/"Apps",e)){
        const auto name=entry.path().filename().string();
        if(name.size()>id.size()+1 && name.compare(0,id.size()+1,id+"@")==0 && entry.is_directory(e) && (all || fs::exists(entry.path()/"installed.json",e)))out.push_back(name.substr(id.size()+1));
    }
    std::sort(out.begin(),out.end(),[](const auto& a,const auto& b){return assets::older(a,b) || (sameVersion(a,b) && a<b);});
    return out;
}
// Another app here, installed or with data kept, whose ID differs from this one's in case alone: on a volume that
// ignores case both would have one data folder.
std::string appCaseTwin(const std::string& id){
    std::error_code e;
    for(const auto* folder:{"Apps","AppData"})
        for(const auto& entry:fs::directory_iterator(dataHome()/folder,e)){
            const auto name=entry.path().filename().string();const auto other=name.substr(0,name.rfind('@'));
            if(other!=id && lowered(other)==lowered(id))return other;
        }
    return {};
}
// Windows' device names (CON, NUL, COM1 ...), which name no folder there whatever follows the first dot.
bool deviceName(const std::string& id){
    static const std::set<std::string> names{"con","prn","aux","nul","com1","com2","com3","com4","com5","com6","com7","com8","com9",
                                             "lpt1","lpt2","lpt3","lpt4","lpt5","lpt6","lpt7","lpt8","lpt9"};
    return names.count(lowered(id.substr(0,id.find('.'))))>0;
}
// The permissions an app may be granted: json_rpc.cpp's permissionNames.
const std::set<std::string> appPermissions{"play","edit","library","system","controls","midi","audio","background","network","files"};
struct AppRecord { bool read=false; std::string listing,name,key,status; uint64_t installed=0,confirmed=0; std::vector<std::string> permissions; };
AppRecord appRecord(const std::string& id,const std::string& version){
    AppRecord out;
    try{
        const auto bytes=state_files::read(appFolder(id,version)/"installed.json",64*1024);
        const std::unique_ptr<json_value_s,decltype(&std::free)> doc{json_parse(bytes.data(),bytes.size()),&std::free};
        out.listing=text(field(doc.get(),"listing"));out.name=text(field(doc.get(),"name"));out.installed=uint64_t(number(field(doc.get(),"installed")));
        out.key=text(field(doc.get(),"key"));
        if(const auto s=member(doc.get(),"status")){out.status=text(s);if(out.status!="trusted" && out.status!="unknown" && out.status!="unsigned")out.status.clear();}
        for(auto k:array(field(doc.get(),"permissions"),64))out.permissions.push_back(text(k));
        if(const auto c=field(doc.get(),"confirmed"))out.confirmed=uint64_t(number(c));
        out.read=true;
    }catch(const std::exception&){} // unreadable: read stays false, and the caller refuses (an update is held to nothing it cannot read)
    return out;
}
fs::path ownerFile(const std::string& id){return dataHome()/"AppOwners"/lowered(id);}
// Who the app's data belongs to: its ID and its publisher's key; nullopt when none is recorded, `read` false when unreadable.
std::optional<std::pair<std::string,std::string>> dataOwner(const std::string& id,bool& read){
    read=true;std::error_code e;
    if(!fs::exists(ownerFile(id),e))return std::nullopt;
    std::ifstream in(ownerFile(id));std::string who,key;
    if(!std::getline(in,who) || !std::getline(in,key)){read=false;return std::nullopt;}
    return std::make_pair(who,key);
}
// Every folder and file under `root` made writable again (to remove it) or read-only (installed). A link at `root` is
// never followed: nothing it points at is changed.
void appWritable(const fs::path& root,bool writable){
    std::error_code e;
    if(fs::is_symlink(fs::symlink_status(root,e)))return;
    const auto write=writable?fs::perms::owner_write:fs::perms::owner_write|fs::perms::group_write|fs::perms::others_write;
    const auto change=[&](const fs::path& at){fs::permissions(at,write,writable?fs::perm_options::add:fs::perm_options::remove,e);};
    if(writable)change(root); // a folder's own first, to reach into it
    for(auto i=fs::recursive_directory_iterator(root,e);i!=fs::recursive_directory_iterator();i.increment(e))if(!i->is_symlink(e))change(i->path());
    if(!writable)change(root);
}
// One version gone: out of the store's sight first (a removal cut short leaves no half version), then deleted.
void removeApp(const fs::path& folder){
    std::error_code e;
    if(!fs::exists(fs::symlink_status(folder,e)))return;
    const auto gone=folder.parent_path()/("."+folder.filename().string()+".removing");
    if(fs::exists(fs::symlink_status(gone,e))){appWritable(gone,true);fs::remove_all(gone,e);}
    fs::rename(folder,gone,e);
    appWritable(e?folder:gone,true);
    fs::remove_all(e?folder:gone,e);
}
// An app's data folder and the record of whose it is: a link there goes, never what it points at.
void deleteAppData(const std::string& id){
    std::error_code e;
    const auto data=dataHome()/"AppData"/id;
    appWritable(data,true); // a link is left as it is
    fs::remove_all(data,e);
    fs::remove(ownerFile(id),e);
}
// Puts one platform's build into the store, whole or not at all, replacing that platform's, with
// its publishers' signatures beside it as <bundle>.sig (RFC 0006); moved when `move`, else copied.
// An empty license keeps the one recorded. Its package's declared estimate (RFC 0025), if any,
// beside it as estimate.json, for a device that has not measured it yet.
void storeBuild(const std::string& format,const std::string& id,const std::string& version,const std::string& name,const std::string& forPlatform,const fs::path& build,const std::vector<signing::Signature>& signatures={},bool move=false,std::string license={},double cpu=0,uint64_t memory=0){
    const auto folder=storeFolder(format,id,version);
    fs::create_directories(folder);
    auto identity=storedIdentity(folder); // its license and claim, recorded before, stay
    if(identity.id!=id || identity.version!=version || identity.format!=format)identity=Control::InstalledPlugin{};
    identity.format=format;identity.id=id;identity.version=version;identity.name=name;
    if(!license.empty())identity.license=license;
    writeIdentity(folder,identity);
    const auto partial=folder/("."+forPlatform+".partial");
    std::error_code e;fs::remove_all(partial,e);fs::create_directories(partial);
    if(move)moveInto(build,partial/build.filename());else fs::copy(build,partial/build.filename(),fs::copy_options::recursive);
    const auto layouts=build.parent_path()/"Layouts";
    if(fs::symlink_status(layouts,e).type()==fs::file_type::directory){
        if(move)moveInto(layouts,partial/"Layouts");else fs::copy(layouts,partial/"Layouts",fs::copy_options::recursive);
    }
    if(!signatures.empty())signing::writeSignatures(partial/(build.filename().string()+".sig"),signatures);
    if(cpu>0 || memory>0){char text[96];const int n=std::snprintf(text,sizeof(text),"{\"cpu\":%.6g,\"memory\":%llu}\n",cpu,static_cast<unsigned long long>(memory));state_files::write(partial/"estimate.json",text,size_t(n));}
    fs::remove_all(folder/forPlatform,e);fs::rename(partial,folder/forPlatform);
}
// The signatures in <build>.sig, beside a build where its author or the store put it, that are
// over this build; others are dropped, said in notes when given.
std::vector<signing::Signature> buildSignatures(const fs::path& build,const std::string& format,const std::string& id,const std::string& version,const std::string& forPlatform,const std::string& digest,std::vector<std::string>* notes=nullptr){
    std::vector<signing::Signature> out;
    const auto message=signing::buildMessage(format,id,version,forPlatform,digest);
    try{for(const auto& s:signing::readSignatures(build.string()+".sig"))if(signing::verify(s,message))out.push_back(s);else if(notes)notes->push_back("a signature beside "+build.filename().string()+" is not over this build; it was left out");}
    catch(const std::runtime_error& x){if(notes)notes->push_back(x.what());}
    return out;
}
// A plugin that is not here stands in its place (RFC 0006), with the saved identity, ports and
// the parameters its snapshot and the document name, keeping its saved state.
// refused: the plugin is here but refused its saved state (the reason says so, not that it is not here).
std::shared_ptr<PluginHost> standIn(V node,const fs::path& bundled,const fs::path& snapshot,const std::set<uint32_t>& refs,const std::string& reason,bool refused=false){
    const V plugin=field(node,"plugin");
    UnavailablePlugin p;
    // Where the document said, if that is where an installed build may be; elsewhere only the build's name.
    const auto hint=text(field(plugin,"pathHint"));const auto plain=written(hint);
    const bool added=[&]{std::lock_guard lock(addedMutex);return addedBuilds.count(plain)>0;}();
    p.descriptor.path=plain.is_absolute() && (added || buildPlace(plain,bundled))?hint:bundleName(hint);p.descriptor.id=text(field(plugin,"id"));p.descriptor.version=text(field(plugin,"version"));
    p.descriptor.name=text(field(node,"name"));
    auto ports=[](V list){std::vector<kick::clap::Port> out;for(auto e:array(list,Graph::maxAudioChannels))out.push_back({uint32_t(integer(field(e,"id"))),{},uint32_t(integer(field(e,"channels"))),uint32_t(integer(field(e,"flags")))});return out;};
    p.inputs=ports(field(node,"inputs"));p.outputs=ports(field(node,"outputs"));
    p.noteInputs=uint32_t(integer(field(node,"noteInputs"),16));p.noteOutputs=uint32_t(integer(field(node,"noteOutputs"),16));
    std::set<uint32_t> ids=refs;
    try{const auto bytes=state_files::read(snapshot/"snapshot",2*1024*1024);std::istringstream in(std::string(bytes.begin(),bytes.end()));in.imbue(std::locale::classic());
        std::string kind;unsigned v;uint32_t id;double value;if(in>>kind>>v && kind=="parameters")while(in>>id>>value)ids.insert(id);}catch(const std::exception&){}
    for(const auto id:ids){kick::clap::Parameter q;q.id=id;q.name="Parameter "+std::to_string(id);q.minimum=-1e9;q.maximum=1e9;p.parameters.push_back(q);}
    p.reason=p.descriptor.id+" "+p.descriptor.version+(refused?" refused its saved state (":" is not here (")+reason+"); its place and saved state are kept";
    return unavailablePlugin(std::move(p));
}
// RFC 0021 slice 3: a saved node's place in a shared engine, its `sound`: its MIDI channel and
// output bus; none for a node with an instance of its own.
std::optional<std::pair<uint16_t,uint32_t>> soundOf(V node){
    const V s=field(node,"sound");if(s->type==json_type_null)return std::nullopt;
    fields(s,{"channel","bus"});return std::pair{uint16_t(integer(field(s,"channel"),15)),integer(field(s,"bus"),31)};}
void loadSaved(PluginHost& h,const fs::path& snapshot); // below: a state that does not load is a StateFault
// The sound a node sharing an engine plays, as saved: the engine's first node, on the instance
// loaded for it, given the engine's state (the folder's `engine`); or another, on `first`'s engine.
// The sound is the one its channel selects; its own snapshot is the values it shows.
std::shared_ptr<SoundContext> savedSound(V node,const fs::path& folder,const std::shared_ptr<PluginHost>& instance,const PluginHost* first){
    const auto [channel,bus]=*soundOf(node);
    std::shared_ptr<SoundContext::Engine> engine;
    if(first){const auto* c=dynamic_cast<const SoundContext*>(first);if(!c)throw std::runtime_error("its shared engine is not here");engine=c->engine();}
    else{
        const auto parameter=SoundContext::busParameter(*instance);
        if(parameter==CLAP_INVALID_ID)bad("the plugin cannot share its instance");
        loadSaved(*instance,folder/"engine");
        engine=std::make_shared<SoundContext::Engine>();engine->host=instance;engine->busParameter=parameter;}
    std::optional<uint32_t> sound;
    for(const auto& c:engine->host->soundContexts())if(c.selected_channels>>channel&1)sound=c.id;
    if(!sound)bad("no sound is selected on a shared engine's channel");
    auto context=std::make_shared<SoundContext>(engine,channel,bus,*sound);
    loadSaved(*context,folder);
    return context;}
// RFC 0021: the first free channel and bus of a shared engine.
std::pair<uint16_t,uint32_t> freePlace(const SoundContext::Engine& e){
    uint16_t channel=0;while(e.channels>>channel&1)++channel;
    uint32_t bus=0;while(e.buses>>bus&1)++bus;
    return {channel,bus};}
// RFC 0025: sounds `prepare` makes on a running instance may take what the memory budget leaves
// (room; 0: no budget); more is refused before the plugin prepares them.
template<class F> auto inRoom(PluginHost& h,uint64_t room,F prepare){
    if(room)h.setMemoryRoom(room);
    try{auto r=prepare();if(room)h.setMemoryRoom(0);return r;}catch(...){if(room)h.setMemoryRoom(0);throw;}}
// A node saved with an instance of its own playing a sound of shared engine `e` instead: its snapshot
// prepared beside the engine's sounds, on the engine's first free channel and bus, its sound selected
// there now or, with `later`, at the cue. None where the engine has no room (channels, buses, sounds,
// memory) or the snapshot plays more than one sound (one node has one channel); nothing is left prepared then.
std::shared_ptr<SoundContext> joinEngine(const std::shared_ptr<SoundContext::Engine>& e,const fs::path& folder,bool later,uint64_t room){
    if(!SoundContext::room(*e))return nullptr;
    auto& h=*e->host;std::set<uint32_t> before;for(const auto& c:h.soundContexts())before.insert(c.id);
    std::array<uint32_t,16> selected;
    try{selected=inRoom(h,room,[&]{return h.prepareSnapshot(folder.string());});}catch(const std::exception&){return nullptr;}
    const bool one=std::all_of(selected.begin(),selected.end(),[&](uint32_t id){return id==selected[0];});
    for(const auto& c:h.soundContexts())if(!before.count(c.id) && (!one || c.id!=selected[0]))h.discardSound(c.id); // never selected: they go at once
    if(!one)return nullptr;
    const auto [channel,bus]=freePlace(*e);
    try{return std::make_shared<SoundContext>(e,channel,bus,selected[0],later);}catch(...){h.discardSound(selected[0]);throw;}}
// A plugin refused before activating because it declared more memory than the budget left
// (kick::clap::Host's reason, which reaches here as text, also from a worker): not a stand-in.
bool memoryRefusal(const std::exception& e){return std::string(e.what()).find(" MiB of memory where ")!=std::string::npos;}
// A plugin that was given its saved state and refused it (both hosts, in process or in a worker, say so this way); a state
// file that is missing or damaged never reached the plugin: a notice says which.
bool stateRefusal(const std::exception& e){return std::string(e.what()).find("CLAP state restore failed")!=std::string::npos;}
// A saved state FILE the plugin never saw: a state file (or the node's state folder) is gone, so it could not even be read
// (the hosts' canonical and state_files::read throw a filesystem error for it). Same stand-in as a refusal (oscairn#331).
// By its error code where the exception is the filesystem's own: its words are the standard library's (MSVC's say "The system
// cannot find the file specified"); the words where it came across as text (a worker's).
bool stateFileMissing(const std::exception& e){
    if(const auto* f=dynamic_cast<const fs::filesystem_error*>(&e))return f->code()==std::errc::no_such_file_or_directory;
    const std::string what=e.what();return what.find("No such file")!=std::string::npos && what.find("filesystem error")!=std::string::npos;}
// A node's saved state that did not load, whatever is wrong with it (oscairn#331): told apart from a damaged document by where
// it was thrown, not by its words.
struct StateFault:std::runtime_error{bool missing;explicit StateFault(const std::exception& e):std::runtime_error(e.what()),missing(stateFileMissing(e)){}};
void loadSaved(PluginHost& h,const fs::path& snapshot){try{h.loadSnapshot(snapshot.string());}catch(const std::exception& e){throw StateFault(e);}}
// Two saved snapshots alike, file for file and byte for byte.
bool sameTree(const fs::path& a,const fs::path& b){
    std::error_code e;std::map<fs::path,uintmax_t> files;size_t count=0;
    for(const auto& f:fs::recursive_directory_iterator(a,e))if(f.is_regular_file())files[fs::relative(f.path(),a)]=f.file_size();
    if(e)return false;
    for(const auto& f:fs::recursive_directory_iterator(b,e)){if(!f.is_regular_file())continue;++count;
        const auto it=files.find(fs::relative(f.path(),b));if(it==files.end() || it->second!=f.file_size())return false;}
    if(e || count!=files.size())return false;
    for(const auto& [name,size]:files)if(state_files::read(a/name,size)!=state_files::read(b/name,size))return false;
    return true;
}
// RFC 0045's plugin groups: the group each node of a document is placed in, decided from its audio wires before any
// plugin loads (a part's instrument alone, its inserts together, each bus and the master their own); each load of a
// document its own groups. Every path that loads a document's plugins loads each under its PlacementScope.
std::map<std::string,PlacementGroup> documentPlacement(const std::vector<V>& nodes,const std::vector<V>& wires){
    static std::atomic<uint64_t> loads{0};
    std::vector<std::string> keys;std::vector<std::pair<std::string,std::string>> audio;
    for(auto node:nodes)keys.push_back(text(field(node,"key")));
    for(auto w:wires)if(text(field(w,"kind"))=="audio")audio.emplace_back(text(field(w,"from")),text(field(w,"to")));
    return placementGroups(keys,audio,"load-"+std::to_string(++loads)+"/");
}
// A saved node's plugin: the build at its saved path, else the store's, else the one bundled with
// the app (in folder bundled), of the saved version; else its stand-in. load adds a build, version
// reads it, unload removes a mismatched one.
// saved is the node's pathHint as Session::savedBuild allows it: empty where it names no installed build.
template<class Load,class Unload,class Version,class Adopt>
NodeId resolvePlugin(V node,const fs::path& saved,const fs::path& snapshot,const std::set<uint32_t>& refs,const fs::path& bundled,Load load,Unload unload,Version version,Adopt adopt){
    const V plugin=field(node,"plugin");
    const auto format=text(field(plugin,"format")),id=text(field(plugin,"id")),savedVersion=text(field(plugin,"version"));
    std::string reason="not installed";
    if(const auto hint=written(text(field(plugin,"pathHint")));saved.empty() && hint.is_absolute() && !buildPlace(hint,bundled))reason="not installed; its saved path is not an installed plugin build, and plugins load only from installed builds";
    for(int i=0;i<3;++i){
        const auto candidate=i==0?saved:i==1?storedPlugin(format,id,savedVersion):bundledPlugin(bundled,format,id); // the folder read only when needed
        std::error_code e;if(candidate.empty() || !fs::exists(candidate,e))continue;
        try{const auto n=load(candidate.string(),id);const auto have=version(n);if(have==savedVersion)return n;unload(n);reason="version "+have+" installed";}
        catch(const std::runtime_error& x){if(memoryRefusal(x))throw std::invalid_argument(x.what());reason=x.what();} // a load that failed; a refusal (the budget's) is not one
    }
    return adopt(standIn(node,bundled,snapshot,refs,reason));
}
std::string ports(const std::vector<kick::clap::Port>& list){std::vector<std::string> out;for(const auto& p:list)out.push_back("{\"id\":"+std::to_string(p.id)+",\"channels\":"+std::to_string(p.channels)+",\"flags\":"+std::to_string(p.flags)+'}');return join(out);}
void checkPorts(V list,const std::vector<kick::clap::Port>& expected){const auto entries=array(list,Graph::maxAudioChannels);if(entries.size()!=expected.size())bad("audio port layout changed");for(size_t i=0;i<entries.size();++i){fields(entries[i],{"id","channels","flags"});if(integer(field(entries[i],"id"))!=expected[i].id || integer(field(entries[i],"channels"))!=expected[i].channels || integer(field(entries[i],"flags"))!=expected[i].flags)bad("audio port layout changed");}}
void validateTree(const fs::path& root){size_t files=0;uint64_t bytes=0;for(const auto& e:fs::recursive_directory_iterator(root)){if(++files>65536 || e.is_symlink() || (!e.is_directory() && !e.is_regular_file()))bad("invalid or oversized asset tree");if(e.is_regular_file()){const auto n=e.file_size();if(n>16ull*1024*1024*1024-bytes)bad("assets exceed 16 GiB");bytes+=n;}}}
// The next free name in a name's pattern: "Verse" gives "Verse 2", "Scene 3" gives "Scene 4".
std::string nextFree(const std::string& name,const std::function<bool(const std::string&)>& taken){
    if(!taken(name))return name;
    std::string base=name;int n=1;
    const auto space=name.find_last_of(' ');
    if(space!=std::string::npos && space+1<name.size() && std::all_of(name.begin()+std::ptrdiff_t(space)+1,name.end(),[](char c){return c>='0' && c<='9';}) && name.size()-space<=9)
        {base=name.substr(0,space);n=std::stoi(name.substr(space+1));}
    std::string next;
    do next=base+" "+std::to_string(++n);while(taken(next));
    return next;
}
// An item type the library indexes (RFC 0023), by its kind; its document's name and format.
// A document's plugins: none in a type whose documents hold none.
std::vector<V> nodeList(V doc){const V nodes=member(doc,"nodes");return nodes?array(nodes,256):std::vector<V>{};}
// A document's text with each node's pathHint as its build's name alone, as an export carries it.
std::string withBuildNames(std::string body){
    const std::unique_ptr<json_value_s,decltype(&std::free)> doc{json_parse(body.data(),body.size()),&std::free};
    for(auto node:nodeList(doc.get())){
        const V saved=member(member(node,"plugin"),"pathHint");if(!saved || saved->type!=json_type_string)continue;
        const auto hint=text(saved),from="\"pathHint\":"+quote(hint),to="\"pathHint\":"+quote(bundleName(hint));
        for(size_t at=0;from!=to && (at=body.find(from,at))!=std::string::npos;at+=to.size())body.replace(at,from.size(),to);
    }
    return body;
}
ItemType typeOf(const std::string& kind){auto t=itemType(kind);if(!t || !t->indexed())bad("no item type "+kind+" in the library");return *t;}
std::string documentOf(const std::string& kind){return typeOf(kind).document;}
std::string formatOf(const std::string& kind){return typeOf(kind).format;}
std::unique_ptr<json_value_s,decltype(&std::free)> document(const fs::path& root){const auto bytes=state_files::read(root/"performance.json",4*1024*1024);const auto error=detail::jsonPreflight({reinterpret_cast<const char*>(bytes.data()),bytes.size()},32);if(!error.empty())bad(std::string(error));auto* doc=json_parse(bytes.data(),bytes.size());if(!doc)bad("invalid JSON");return {doc,&std::free};}
struct ItemDependency {
    std::string type,id,sha256;
};
// RFC 0052 item references use the schema's 64 lowercase hex digits (docs/performance.schema.json:153-156).
bool validItemHash(const std::string& hash){return hash.size()==64 && std::all_of(hash.begin(),hash.end(),[](char c){return (c>='0' && c<='9') || (c>='a' && c<='f');});}
// The same reverse-DNS, at-most-128-byte type ID rule as item_types.cpp's readItemType (RFC 0023).
bool validItemType(const std::string& type){
    if(type.size()>128 || type.find('.')==std::string::npos)return false;
    for(size_t at=0;;){
        const auto end=type.find('.',at);
        const auto word=type.substr(at,end==std::string::npos?std::string::npos:end-at);
        if(word.empty() || !std::all_of(word.begin(),word.end(),[](char c){return (c>='a' && c<='z') || (c>='0' && c<='9') || c=='-';}))return false;
        if(end==std::string::npos)return true;
        at=end+1;
    }
}
bool validItemReference(const std::string& type,const std::string& id){return validItemType(type) && !id.empty() && id.size()<=64;}
// An item reference is an asset dependency with no library and `<type ID>:<id>` as its path
// (RFC 0052). Draft 4's sample: and waveform: paths have no dotted type and stay ordinary assets.
std::optional<ItemDependency> itemDependency(const std::string& library,const std::string& path,const std::string& sha256,bool optional){
    if(!optional || !library.empty())return std::nullopt;
    const auto colon=path.find(':');if(colon==std::string::npos)return std::nullopt;
    const auto type=path.substr(0,colon),id=path.substr(colon+1);
    if(type=="sample" || type=="waveform")return std::nullopt;
    if(!validItemReference(type,id))bad("invalid model item reference");
    if(!validItemHash(sha256))bad("invalid item sha256");
    return ItemDependency{type,id,sha256};
}
std::vector<ItemDependency> normalizedItemDependencies(std::vector<ItemDependency> items){
    const auto less=[](const ItemDependency& a,const ItemDependency& b){return std::tie(a.type,a.id,a.sha256)<std::tie(b.type,b.id,b.sha256);};
    std::sort(items.begin(),items.end(),less);
    items.erase(std::unique(items.begin(),items.end(),[](const ItemDependency& a,const ItemDependency& b){
        return a.type==b.type && a.id==b.id && a.sha256==b.sha256;
    }),items.end());
    if(items.size()>4096)bad("too many model item dependencies");
    return items;
}
std::string itemDependenciesJson(std::vector<ItemDependency> items){
    std::vector<std::string> out;for(const auto& i:normalizedItemDependencies(std::move(items)))
        out.push_back("{\"type\":"+quote(i.type)+",\"id\":"+quote(i.id)+",\"sha256\":"+quote(i.sha256)+'}');
    return "{\"items\":"+join(out)+"}";
}
bool duplicatedDependencyKey(V v,std::string_view key);
// RFC 0052's itemChoices: a node's last choice per picker and filter value, at most 64, each a dependencies.items entry.
bool lowerWord(const std::string& s){return !s.empty() && s.size()<=32 && std::all_of(s.begin(),s.end(),[](char c){return (c>='a' && c<='z') || (c>='0' && c<='9') || c=='-';});}
std::vector<Session::StoredChoice> itemChoicesOf(V node){
    std::vector<Session::StoredChoice> out;
    if(!member(node,"itemChoices"))return out;
    if(duplicatedDependencyKey(node,"itemChoices"))bad("unknown or duplicate field");
    for(auto c:array(field(node,"itemChoices"),64)){
        fields(c,{"picker","value","type","id","sha256"});
        const auto value=number(field(c,"value"));
        if(std::abs(value)>9007199254740992.0 || value!=std::floor(value))bad("invalid item choice");
        Session::StoredChoice x{text(field(c,"picker")),int64_t(value),text(field(c,"type")),text(field(c,"id")),text(field(c,"sha256"))};
        if(!lowerWord(x.picker) || !validItemReference(x.type,x.id) || !validItemHash(x.sha256))bad("invalid item choice");
        if(std::any_of(out.begin(),out.end(),[&](const auto& o){return o.picker==x.picker && o.value==x.value;}))bad("an item choice given twice");
        out.push_back(std::move(x));
    }
    return out;
}
std::string itemChoicesJson(const std::vector<Session::StoredChoice>& list){
    std::vector<std::string> out;
    for(const auto& c:list)out.push_back("{\"picker\":"+quote(c.picker)+",\"value\":"+std::to_string(c.value)+",\"type\":"+quote(c.type)+",\"id\":"+quote(c.id)+",\"sha256\":"+quote(c.sha256)+'}');
    return join(out);
}
std::vector<ItemDependency> itemDependenciesOf(V document){
    std::vector<ItemDependency> out;
    for(auto node:array(field(document,"nodes"),256)){
        if(member(node,"assets")){
            const auto assets=array(field(node,"assets"),65536);
            if(duplicatedDependencyKey(node,"assets"))bad("unknown or duplicate field");
            for(auto a:assets){
                fields(a,{"library","path","sha256","optional"});
                const bool optional=member(a,"optional") && boolean(field(a,"optional"));
                if(const auto item=itemDependency(text(field(a,"library")),text(field(a,"path")),text(field(a,"sha256")),optional))out.push_back(*item);
            }
        }
        for(const auto& c:itemChoicesOf(node))out.push_back({c.type,c.id,c.sha256});
    }
    return normalizedItemDependencies(std::move(out));
}
bool duplicatedDependencyKey(V v,std::string_view key){
    if(!v || v->type!=json_type_object)return false;
    size_t count=0;
    for(auto* e=static_cast<const json_object_s*>(v->payload)->start;e;e=e->next)
        if(std::string_view(e->name->string,e->name->string_size)==key && ++count>1)return true;
    return false;
}
void checkItemDependencies(V document){
    const auto dependencies=field(document,"dependencies");fields(dependencies,{"items"});
    const auto saved=array(field(dependencies,"items"),4096);
    const auto expected=itemDependenciesOf(document);
    if(duplicatedDependencyKey(document,"nodes") || duplicatedDependencyKey(document,"dependencies"))bad("unknown or duplicate field");
    if(saved.size()!=expected.size())bad("dependencies.items does not match the nodes' item references");
    auto actual=saved.begin();
    for(const auto& want:expected){
        fields(*actual,{"type","id","sha256"});
        const auto kind=text(field(*actual,"type")),id=text(field(*actual,"id"));
        if(!validItemReference(kind,id))bad("invalid model item reference");
        if(kind!=want.type || id!=want.id || text(field(*actual,"sha256"))!=want.sha256)
            bad("dependencies.items does not match the nodes' item references");
        ++actual;
    }
}

// A document's saved dependencies.items (RFC 0052) as its reader checks them; none before Performance 14 and Sound 9.
std::vector<Control::ItemRef> savedItemDependencies(V document){
    std::vector<Control::ItemRef> out;
    if(!member(document,"dependencies"))return out;
    for(auto i:array(field(field(document,"dependencies"),"items"),4096)){
        fields(i,{"type","id","sha256"});
        Control::ItemRef d{text(field(i,"type")),text(field(i,"id")),text(field(i,"sha256"))};
        if(!validItemReference(d.type,d.id) || !validItemHash(d.sha256))bad("invalid model item reference");
        out.push_back(std::move(d));
    }
    return out;
}
// The load rule's pick (RFC 0052, "Which item a state gets") among the installed items of its type in assets.items'
// order: the step that found it, 1 to 3, with the item (its path its folder); 0 when none does (step 4).
int pickItem(const Control::ItemRef& d,const std::vector<Control::LibraryItem>& all,Control::LibraryItem& pick){
    std::vector<Control::LibraryItem> listed;
    try{listed=assetItemsOf(d.type,0,all).items;}catch(const std::invalid_argument&){return 0;} // a type not known here
    for(int step=1;step<=3;++step)for(const auto& i:listed)
        if(step==1?i.id==d.id && i.hash==d.sha256:step==2?i.hash==d.sha256:i.id==d.id){pick=i;pick.path=fs::path(i.path).parent_path().string();return step;}
    return 0;
}

// RFC 0052's host-side report at a load or import. The plugin chooses from its list;
// here the saved dependencies get the same four steps, without treating a model as a sound file.
// keep: only the nodes with these keys (a partial import's); null: all.
std::vector<std::string> itemLoadNotices(V document,const std::vector<Control::LibraryItem>& all,const std::set<std::string>* keep=nullptr){
    std::vector<std::string> out;
    for(auto node:array(field(document,"nodes"),256)){
        if(!member(node,"assets") || (keep && !keep->count(text(field(node,"key")))))continue;
        const auto part=text(field(node,"name")),plugin=text(field(field(node,"plugin"),"id"));
        for(auto a:array(field(node,"assets"),65536)){
            fields(a,{"library","path","sha256","optional"});
            const bool optional=member(a,"optional") && boolean(field(a,"optional"));
            const auto ref=itemDependency(text(field(a,"library")),text(field(a,"path")),text(field(a,"sha256")),optional);
            if(!ref)continue;
            Control::LibraryItem pick;const Control::ItemRef saved{ref->type,ref->id,ref->sha256};const auto step=pickItem(saved,all,pick);
            const auto type=itemType(ref->type);const auto typeName=type && !type->name.empty()?type->name:ref->type;
            if(step==3)out.push_back(part+": "+plugin+"'s "+typeName+" '"+pick.name+"' has changed since this was saved; the installed one plays");
            else if(step==0)out.push_back(part+": "+plugin+"'s "+typeName+" '"+ref->id+"' is not installed; Oscairn plays");
        }
    }
    return out;
}
// RFC 0052's missingItems: what `wanted` names that no installed item satisfies at step 1 or 2, sorted, each once, at most 4096.
std::vector<Control::ItemRef> missingItemsOf(std::vector<Control::ItemRef> wanted,const std::vector<Control::LibraryItem>& all){
    const auto key=[](const Control::ItemRef& r){return std::tie(r.type,r.id,r.sha256);};
    std::sort(wanted.begin(),wanted.end(),[&](const auto& a,const auto& b){return key(a)<key(b);});
    wanted.erase(std::unique(wanted.begin(),wanted.end(),[&](const auto& a,const auto& b){return key(a)==key(b);}),wanted.end());
    std::vector<Control::ItemRef> out;Control::LibraryItem pick;
    for(const auto& d:wanted)if(const auto step=pickItem(d,all,pick);(step==0 || step==3) && out.size()<4096)out.push_back(d);
    return out;
}

// RFC 0052 slice 8: saved Performances and Sounds whose dependencies are satisfied by an item being
// removed at load-rule steps 1 or 2. A different remaining copy is the pick and is not warned about.
std::vector<Control::RemovalWarning> removalWarnings(Library& l,assets::Store& assets,const std::vector<Control::LibraryItem>& removed){
    std::vector<Control::LibraryItem> saved;
    for(const auto& item:l.allItems())if(item.kind=="performance" || item.kind=="sound")saved.push_back(item);
    std::error_code e;
    for(const auto& [folder,refs]:assets.roots())for(const auto* kind:{"performance","sound"}){
        const auto document=folder/documentOf(kind);if(!fs::exists(document,e))continue;
        try{
            const auto bytes=state_files::read(document,4*1024*1024);
            const std::unique_ptr<json_value_s,decltype(&std::free)> doc{json_parse(bytes.data(),bytes.size()),&std::free};
            if(!doc)continue;
            Control::LibraryItem item;item.kind=kind;item.path=folder.string();
            item.id=text(field(field(doc.get(),"info"),"id"));item.name=text(field(field(doc.get(),"info"),"name"));
            saved.push_back(std::move(item));
        }catch(const std::exception&){}
    }
    std::sort(saved.begin(),saved.end(),[](const auto& a,const auto& b){return std::tie(a.kind,a.id,a.path,a.name)<std::tie(b.kind,b.id,b.path,b.name);});
    std::vector<Control::RemovalWarning> out;
    std::set<std::tuple<std::string,std::string,std::string>> seen;
    for(const auto& item:saved)try{
        const auto bytes=state_files::read(fs::path(item.path)/documentOf(item.kind),4*1024*1024);
        const std::unique_ptr<json_value_s,decltype(&std::free)> doc{json_parse(bytes.data(),bytes.size()),&std::free};
        if(!doc)continue;
        for(const auto& d:savedItemDependencies(doc.get())){
            Control::LibraryItem pick;const auto step=pickItem(d,l.allItems(),pick);
            if(step!=1 && step!=2)continue;
            const auto gone=std::find_if(removed.begin(),removed.end(),[&](const auto& r){return fs::path(r.path)==fs::path(pick.path);});
            if(gone==removed.end())continue;
            if(seen.insert({item.kind,item.id,item.path}).second)out.push_back({item.kind,item.id,item.name.empty()?"Untitled":item.name});
        }
    }catch(const std::exception&){} // an unreadable saved document cannot be named as a dependent
    std::sort(out.begin(),out.end(),[](const auto& a,const auto& b){return std::tie(a.kind,a.id,a.name)<std::tie(b.kind,b.id,b.name);});
    return out;
}
}

void detail::checkDocumentDependencies(const json_value_s* document){ checkItemDependencies(document); }
std::string detail::documentDependenciesJson(const json_value_s* document){ return itemDependenciesJson(itemDependenciesOf(document)); }

void Session::savePerformance(const std::string& directory) {
    info_=writeDocument(directory,info_,nullptr,nullptr);
    markSaved();
    // A root for garbage collection (RFC 0009 step 4): what it uses stays installed.
    assets_.addRoot(directory,assetsOf(fs::path(directory)/"performance.json"));
    remember(directory);
    openRoot_=directory; // the open Performance's saved files are now here
}

// The samples a saved Performance's or Sound's plugins use, as its document lists them.
std::vector<assets::Ref> Session::assetsOf(const fs::path& manifest) {
    const auto bytes=state_files::read(manifest,4*1024*1024);
    const std::unique_ptr<json_value_s,decltype(&std::free)> doc{json_parse(bytes.data(),bytes.size()),&std::free};
    if(!doc)bad("invalid JSON in "+manifest.string());
    std::vector<assets::Ref> out;
    for(auto node:nodeList(doc.get()))if(member(node,"assets"))
        for(auto a:array(field(node,"assets"),65536))out.push_back({text(field(a,"library")),text(field(a,"path")),text(field(a,"sha256")),member(a,"optional") && boolean(field(a,"optional"))});
    return out;
}

std::vector<std::string> Session::exportPerformance(const std::string& file,bool editedSounds,const ExportSigning& sign) {
    return exportArchive(file,"performance",[&](const fs::path& stage,Package& package){
        const auto name=info_.name.empty()?fs::path(file).stem().string():info_.name;
        const auto folder=fs::path("Performances")/(library().newFolder(name,"performance").filename());
        fs::create_directories(stage/"Performances");
        const auto saved=writeDocument((stage/folder).string(),info_,nullptr,nullptr); // this Performance's info is not changed by exporting
        package.id=saved.id;package.name=saved.name;
        package.items.push_back({"performance",saved.id,saved.name,folder.generic_string()});
        std::vector<PartSource> from;for(const auto& p:parts_)from.push_back(p.from);
        return from;
    },editedSounds,sign);
}

// A saved item's plugins, as resolvePlugin reads them: a node's plugin by its saved identity, and
// whether a build of that exact version for this platform is installed (the store's, or bundled with
// the app); where one is not, the item opens with a stand-in, and library.query lists it `missing`.
bool Session::missingPlugins(const std::string& directory) const
{
    try
    {
        const auto file = fs::path(directory) / (fs::exists(fs::path(directory) / "sound.json") ? "sound.json" : "performance.json");
        const auto bytes = state_files::read(file, 4 * 1024 * 1024);
        const std::unique_ptr<json_value_s, decltype(&std::free)> doc{json_parse(bytes.data(), bytes.size()), &std::free};
        if(!doc) return false;
        for(auto node : nodeList(doc.get()))
        {
            const V plugin = member(node, "plugin");
            if(!plugin) continue;
            const auto format = text(member(plugin, "format")), id = text(member(plugin, "id")), version = text(member(plugin, "version"));
            if(id.empty()) continue;
            if(storedPlugin(format, id, version).empty() && bundledPlugin(bundledPlugins_, format, id).empty()) return true;
        }
    }
    catch(const std::exception&) {} // unreadable: opening it says why
    return false;
}

std::vector<std::string> Session::exportLibraryItem(const std::string& id,const std::string& file,bool editedSounds,const ExportSigning& sign) {
    const auto* found=library().find(id);
    if(!found)bad("no such library item");
    const auto item=*found;
    std::vector<std::string> staged;
    auto notes=exportArchive(file,item.kind,[&](const fs::path& stage,Package& package){
        package.id=item.id;package.name=item.name;
        std::vector<PartSource> from;
        stageItem(item,stage,package,from,staged);
        return from;
    },editedSounds,sign);
    notes.insert(notes.begin(),staged.begin(),staged.end());
    return notes;
}

// A library item into an export's stage as the library keeps it, once, in its type's folder
// under a name no other item there has. A Performance adds where its parts came from to `from`;
// a setlist brings each Performance its slots name, and a slot whose Performance is not in the
// library goes as a placeholder, said in notes (docs/setlist-format.md).
void Session::stageItem(const LibraryItem& item,const fs::path& stage,Package& package,std::vector<PartSource>& from,std::vector<std::string>& notes) {
    if(std::any_of(package.items.begin(),package.items.end(),[&](const auto& i){return i.id==item.id;}))return;
    if(item.inPlace)bad("an item indexed in place is a file of your own, not packed: "+item.name);
    const auto type=typeOf(item.kind);
    // A package's type goes with its items, so the destination knows them (RFC 0023 step 3).
    if(!type.owner.empty() && !fs::exists(stage/"Types"/type.owner/(type.id+".json"))){
        fs::create_directories(stage/"Types"/type.owner);
        fs::copy_file(dataHome()/"Types"/type.owner/(type.id+".json"),stage/"Types"/type.owner/(type.id+".json"));
    }
    const auto name=fs::path(item.path).filename();
    auto folder=fs::path(type.folder)/name;
    for(int n=2;fs::exists(stage/folder);++n)folder=fs::path(type.folder)/(name.stem().string()+" "+std::to_string(n)+name.extension().string()); // a user's item and a library's of one name
    fs::create_directories((stage/folder).parent_path());fs::copy(item.path,stage/folder,fs::copy_options::recursive);
    package.items.push_back({item.kind,item.id,item.name,folder.generic_string()});
    if(item.kind=="performance"){
        // Its parts, as saved: where each came from.
        const auto bytes=state_files::read(stage/folder/type.document,4*1024*1024);
        const std::unique_ptr<json_value_s,decltype(&std::free)> doc{json_parse(bytes.data(),bytes.size()),&std::free};
        if(!doc)bad("invalid JSON in "+item.path);
        for(auto part:array(field(doc.get(),"parts"),1024))
            if(const auto* f=member(part,"from");f && f->type==json_type_object)from.push_back({text(field(f,"sound")),text(field(f,"revision")),text(field(f,"name")),boolean(field(f,"modified"))});
    }
    if(item.kind=="setlist"){
        const auto bytes=state_files::read(stage/folder/type.document,1024*1024);
        auto setlist=readSetlist({reinterpret_cast<const char*>(bytes.data()),bytes.size()});
        bool placeholders=false;
        for(auto& page:setlist.pages)for(auto& slot:page.slots){
            if(slot.empty || slot.id.empty())continue;
            const auto* performance=library().find(slot.id);
            if(performance && performance->kind=="performance"){const auto p=*performance;stageItem(p,stage,package,from,notes);continue;}
            notes.push_back((slot.name.empty()?std::string("A Performance"):slot.name)+" in "+(item.name.empty()?std::string("the setlist"):item.name)+" is not in the library: it goes as a placeholder");
            slot.id.clear();if(slot.name.empty())slot.name="Untitled";placeholders=true;
        }
        if(placeholders)writeSetlist(stage/folder,setlist);
    }
}

std::vector<std::string> Session::exportLibrary(const std::string& file,const std::string& name,const std::vector<std::string>& setlists,const ExportSigning& sign) {
    auto& l=library();
    l.rescan();
    for(const auto& id:setlists){const auto* s=l.find(id);if(!s || s->kind!="setlist")bad("no such setlist in the library: "+id);}
    // Its ID: its name made plain (a library's folder when installed, docs/library-archive.md), so exporting it again makes the next version of it.
    const auto title=name.empty()?fs::path(file).stem().string():name;
    std::string id;
    for(const char c:title)if(id.size()<64)id+=(std::isalnum(static_cast<unsigned char>(c)) || c=='.' || c=='_')?c:'-';
    while(!id.empty() && !std::isalnum(static_cast<unsigned char>(id.front())))id.erase(id.begin());
    while(!id.empty() && id.back()=='.')id.pop_back();
    if(id.empty())id="library";
    std::vector<std::string> staged;
    auto notes=exportArchive(file,"library",[&](const fs::path& stage,Package& package){
        package.id=id;package.name=title;
        std::vector<PartSource> from;
        // The user's own items of every type but setlists, then the setlists chosen, with what they
        // name; exportArchive adds the Sounds and samples they use, from any library.
        const auto items=l.items();
        for(const auto& item:items)if(item.library.empty() && !item.inPlace && item.kind!="setlist")stageItem(item,stage,package,from,staged);
        for(const auto& s:setlists)if(const auto* item=l.find(s)){const auto copy=*item;stageItem(copy,stage,package,from,staged);}
        return from;
    },false,sign);
    notes.insert(notes.begin(),staged.begin(),staged.end());
    return notes;
}


// An archive of what write puts in the stage, with the Sounds of the parts it reports (each only
// while the part is still that Sound, that revision the library's; an edited part's when asked)
// and every sample they all use.
std::vector<std::string> Session::exportArchive(const std::string& file,const std::string& kind,const std::function<std::vector<PartSource>(const fs::path&,Package&)>& write,bool editedSounds,const ExportSigning& sign) {
    std::vector<std::string> notes;
    const fs::path archive(file);
    if(archive.filename().empty() || fs::exists(archive))bad("the export file has no name or exists already");
    std::optional<signing::Key> key;
    if(sign.items || sign.archive)key=signingKey(sign.key);
    const auto stage=stagingFolder("export"); // like installs: in the data folder, not the OS temp folder, which may be RAM (tmpfs)
    try{
        Package package;package.kind=kind;
        const auto from=write(stage,package);
        std::vector<fs::path> manifests;
        for(const auto& i:package.items)manifests.push_back(stage/i.path/documentOf(i.kind));
        std::set<std::string> sounds;
        for(const auto& i:package.items)sounds.insert(i.id); // in it already
        for(const auto& f:from){
            if(f.sound.empty() || (f.modified && !editedSounds) || sounds.count(f.sound))continue;
            const auto* item=library().find(f.sound);
            if(!item || item->kind!="sound" || item->revision!=f.revision)continue;
            sounds.insert(item->id);
            const auto to=fs::path("Sounds")/fs::path(item->path).filename();
            fs::create_directories(stage/to);fs::copy(item->path,stage/to,fs::copy_options::recursive);
            package.items.push_back({"sound",item->id,item->name,to.generic_string()});
            manifests.push_back(stage/to/"sound.json");
        }
        // Every sample they use, each once, by its hash, whatever library it came from (RFC 0009),
        // and the license texts of each library whose files go in go with them.
        std::set<std::string> copied;std::set<std::string> licensed;
        // A sample or waveform by its id, into its type's folder as <id><extension> (a sample as a
        // one-record pack, a waveform with every sample it names), its type with it as for an
        // item of a package's type; in the order the sounds use them, so they install together.
        std::function<void(const std::string&,const std::string&)> stageContent=[&](const std::string& handler,const std::string& id){
            const auto type=handlerType(handler);
            if(!type)bad("no type here keeps "+handler+"s, so "+handler+" "+id+" cannot go");
            const auto name=type->folder+"/"+id+type->extensions.at(0);
            if(!copied.insert(name).second)return;
            if(!type->owner.empty() && !fs::exists(stage/"Types"/type->owner/(type->id+".json"))){
                fs::create_directories(stage/"Types"/type->owner);
                fs::copy_file(dataHome()/"Types"/type->owner/(type->id+".json"),stage/"Types"/type->owner/(type->id+".json"));
            }
            fs::create_directories(stage/type->folder);
            if(handler=="sample")assets_.samples().exportSample(id,stage/name);
            else fs::copy_file(assets_.waveforms().path(id),stage/name);
            package.contents.push_back(name);
            if(handler=="waveform")for(const auto& sample:assets_.waveforms().samples(id))stageContent("sample",sample);
        };
        for(const auto& m:manifests)for(auto ref:assetsOf(m)){
            if(std::string handler,id;assets::contentRef(ref.path,handler,id)){stageContent(handler,id);continue;}
            if(ref.library.empty() && ref.path.substr(0,ref.path.find(':')).find('.')!=std::string::npos && ref.path.find(':')!=std::string::npos)continue; // a model item reference (RFC 0052): the items it names go below
            const auto source=assets_.resolve(ref);
            std::string holder,relative;
            if(assets_.libraryVersion(ref.library).empty() && assets_.locate(source.parent_path(),holder,relative) && !assets_.libraryVersion(holder).empty())ref.library=holder; // found in another library by its bytes
            if(!assets_.libraryVersion(ref.library).empty())licensed.insert(ref.library);
            if(!copied.insert(ref.sha256).second)continue;
            const auto to=stage/"Assets"/ref.sha256.substr(0,16)/source.filename();
            fs::create_directories(to.parent_path());fs::copy_file(source,to);
        }
        for(const auto& library:licensed)if(const auto from=assets_.libraryTerms(library).licenses;!from.empty())
            {fs::create_directories(stage/"Licenses");fs::copy(from,stage/"Licenses"/library,fs::copy_options::recursive);}
        // The model items they name (RFC 0052, "Exports and imports"): each the one the load rule's steps 1 to 3 pick, whole,
        // with its type (stageItem) and the license texts its library was installed with. A step 3 pick goes and is said
        // changed; a step 4 entry is said missing and the export goes on.
        // shortcut: an installed library keeps no license expression or source, so its texts go without a source; add once installs keep them.
        {
            const auto all=library().allItems();
            std::set<std::tuple<std::string,std::string,std::string>> named;
            const auto documents=manifests;
            for(const auto& m:documents){
                const auto bytes=state_files::read(m,4*1024*1024);
                const std::unique_ptr<json_value_s,decltype(&std::free)> doc{json_parse(bytes.data(),bytes.size()),&std::free};
                if(!doc)bad("invalid JSON in "+m.string());
                for(const auto& d:savedItemDependencies(doc.get())){
                    if(!named.insert({d.type,d.id,d.sha256}).second)continue;
                    LibraryItem pick;const auto step=pickItem(d,all,pick);
                    const auto t=itemType(d.type);const auto typeName=t && !t->name.empty()?t->name:d.type;
                    if(!step){notes.push_back(typeName+" '"+d.id+"' is not here: it was left out");continue;}
                    if(step==3)notes.push_back(typeName+" '"+pick.name+"' has changed since it was saved; this device's goes");
                    std::vector<PartSource> none;stageItem(pick,stage,package,none,notes);
                    const auto texts=library().libraries()/pick.library/"Licenses";
                    if(std::error_code e;!pick.library.empty() && fs::is_directory(fs::symlink_status(texts,e)) && !fs::exists(stage/"Licenses"/pick.library,e))
                        {fs::create_directories(stage/"Licenses");fs::copy(texts,stage/"Licenses"/pick.library,fs::copy_options::recursive);}
                }
            }
        }
        // A package with parts (RFC 0050, "Exports"): its own library part (the tree staged above), each build part of the
        // plugins its items use, every platform's the store has (this device's from its saved path while it holds the locked
        // build), the required libraries of the packages those plugins came from (their init libraries), and a licenses part.
        // Never an optional part, never a whole asset library: the asset files the items use go loose, as above.
        const auto parts=stagingFolder("export");
        struct Build { std::string format,id,version,name; std::vector<signing::Signature> signatures; };
        struct StagedBuild { fs::path dir; std::string leaf; std::vector<Build> plugins; };
        std::map<std::pair<std::string,std::string>,StagedBuild> builds; // by platform and digest: the bundle and the plugins it holds
        std::vector<std::tuple<std::string,std::string,std::string,std::string>> plugins; // format, id, version, name
        std::set<std::string> bundled,said;
        for(const auto& m:manifests){
            const auto bytes=state_files::read(m,4*1024*1024);
            const std::unique_ptr<json_value_s,decltype(&std::free)> doc{json_parse(bytes.data(),bytes.size()),&std::free};
            for(auto node:nodeList(doc.get())){
                const V plugin=field(node,"plugin");
                const auto format=text(field(plugin,"format")),id=text(field(plugin,"id")),version=text(field(plugin,"version"));
                const auto name=version.empty()?id:id+" "+version; // LV2 plugins have no version yet
                if(!bundled.insert(format+" "+name).second)continue;
                if(format!="clap"){if(said.insert(name).second)notes.push_back(name+" was left out: LV2 plugins are installed on each device, not carried in archives");continue;}
                // The saved path only while it still holds the build the document locked, else the store's.
                std::string locked;
                for(const auto& l:readLock(doc.get()))if(l.format==format && l.id==id && l.version==version && l.platform==platform())locked=l.sha256;
                auto here=storedBuilds(format,id,version);
                std::error_code e;const fs::path build=savedBuild(text(field(plugin,"pathHint")));
                if(!locked.empty() && fs::exists(build,e) && bundleDigest(build)==locked)here[platform()]=build;
                std::string pluginName=storedName(format,id,version);
                for(const auto& n:nodes_)if(const auto& d=graph_.host(n.first).descriptor();d.id==id && d.version==version && !d.name.empty())pluginName=d.name;
                if(here.empty()){if(said.insert(name).second)notes.push_back(name+" was left out: it is not here");continue;}
                plugins.push_back({format,id,version,pluginName});
                for(const auto& [forPlatform,from]:here){
                    const auto digest=bundleDigest(from);
                    // Two parts never share a listing (RFC 0050): a build the same, file for file, as another platform's goes once.
                    // The binding by an init-capture: Xcode 15.2's clang refuses one captured by a generic lambda's [&].
                    if(const auto same=std::find_if(builds.begin(),builds.end(),[&,&target=forPlatform](const auto& b){return b.first.second==digest && b.first.first!=target;});same!=builds.end()){
                        notes.push_back(pluginName+" "+version+" ("+forPlatform+") was left out: it is the same as its "+same->first.first+" build, and a package holds one copy");continue;}
                    auto& b=builds[{forPlatform,digest}];
                    if(b.dir.empty()){
                        b.dir=parts/("build-"+std::to_string(builds.size()));b.leaf=from.filename().string();
                        fs::create_directories(b.dir);fs::copy(from,b.dir/b.leaf,fs::copy_options::recursive);
                        const auto layouts=from.parent_path()/"Layouts";
                        if(std::error_code le;fs::symlink_status(layouts,le).type()==fs::file_type::directory)fs::copy(layouts,b.dir/"Layouts",fs::copy_options::recursive);
                    }
                    b.plugins.push_back({format,id,version,pluginName,buildSignatures(from,format,id,version,forPlatform,digest,&notes)});
                }
            }
        }
        // Each node's pathHint as its build's name alone: an export never says where things are on this machine.
        for(const auto& m:manifests){
            const auto bytes=state_files::read(m,4*1024*1024);
            const std::string body(bytes.begin(),bytes.end()),named=withBuildNames(body);
            if(named!=body)writeAtomically(m,named);
        }
        // The exporter's signatures, when chosen: each item's over its content hash, and the whole package's.
        if(sign.items)for(auto& i:package.items)
            i.signatures.push_back({key->publicKey,signing::sign(*key,signing::itemMessage(contentHash(stage/i.path/documentOf(i.kind))))});
        auto signatures=[](const std::vector<signing::Signature>& list){std::string out;for(const auto& s:list)out+=(out.empty()?"":",")+signing::json(s);return "["+out+"]";};
        auto items=[&](const std::vector<Package::Item>& list){std::string out;for(const auto& i:list)out+=std::string(out.empty()?"":",")+"{\"kind\":"+quote(i.kind)+",\"id\":"+quote(i.id)+",\"name\":"+quote(i.name)+
                                                                                                    ",\"path\":"+quote(i.path)+",\"signatures\":"+signatures(i.signatures)+'}';return out;};
        // Each part's listing is the writer's to fill in; until then a placeholder of its own (two parts never share one).
        std::vector<std::string> partJson;std::vector<fs::path> folders;
        auto placeholder=[&]{auto n=std::to_string(partJson.size()+1);return "\"listing\":{\"sha256\":"+quote(std::string(64-n.size(),'0')+n)+",\"size\":1},\"installed\":1";};
        // The export's release: its time, as a version (an export is never updated in place).
        char release[32];{const auto t=std::time(nullptr);std::tm tm{};
#ifdef _WIN32
        gmtime_s(&tm,&t);
#else
        gmtime_r(&t,&tm);
#endif
        std::strftime(release,sizeof(release),"%Y.%m.%d.%H%M%S",&tm);
        std::snprintf(release+std::strlen(release),sizeof(release)-std::strlen(release),"%03d",int(std::chrono::duration_cast<std::chrono::milliseconds>(std::chrono::system_clock::now().time_since_epoch()).count()%1000));}
        // The licenses part holds what goes under Licenses/: each asset library's texts in a folder named by its ID.
        if(fs::exists(stage/"Licenses")){fs::create_directories(parts);fs::rename(stage/"Licenses",parts/"licenses");}
        partJson.push_back("{\"kind\":\"library\",\"role\":\"required\",\"id\":"+quote(package.id)+",\"version\":"+quote(release)+",\"name\":"+quote(package.name)+","+placeholder()+",\"items\":["+items(package.items)+"]}");
        folders.push_back(stage);
        // A plugin's source as its package named it (source.json): {url, revision}; empty when it has none.
        const auto sourceOf=[](const fs::path& folder){std::pair<std::string,std::string> out;std::error_code e;
            if(fs::exists(folder/"source.json",e)){const auto bytes=state_files::read(folder/"source.json",8192);const std::unique_ptr<json_value_s,decltype(&std::free)> doc{json_parse(bytes.data(),bytes.size()),&std::free};
                if(doc)try{out={text(field(doc.get(),"url")),text(field(doc.get(),"revision"))};}catch(const std::exception&){}}
            return out;};
        // A set of license expressions as one: joined by AND, each in parentheses when it has a space.
        const auto andOf=[](const std::set<std::string>& terms){std::string out;for(const auto& l:terms)out+=(out.empty()?"":" AND ")+(l.find(' ')!=std::string::npos?"("+l+")":l);return out;};
        for(const auto& [key2,b]:builds){
            // A build part's terms are its plugins' (their packages'): the licenses, and the sources they name. Copyleft needs its one source (their §6); a build under no copyleft, or with no license, exports without one.
            std::set<std::string> terms;std::set<std::pair<std::string,std::string>> sources;
            for(const auto& x:b.plugins){const auto folder=storeFolder(x.format,x.id,x.version);const auto license=storedIdentity(folder).license;terms.insert(license.empty()?"NOASSERTION":license);if(const auto s=sourceOf(folder);!s.first.empty())sources.insert(s);
                // Its notices go with it (the licenses part, under its ID), as a copyleft build's must (their §6).
                std::error_code ec;if(fs::is_directory(folder/"Licenses",ec)){fs::create_directories(parts/"licenses"/x.id);fs::copy(folder/"Licenses",parts/"licenses"/x.id,fs::copy_options::recursive|fs::copy_options::overwrite_existing);}}
            const auto license=andOf(terms);
            if(copyleft(license) && sources.size()!=1)
                throw std::runtime_error(b.plugins.front().name+(sources.size()>1?" has builds from two sources in one part":" is under "+license+" and has no source")+"; an export carries each copyleft build with its source");
            const auto [url,revision]=sources.empty()?std::pair<std::string,std::string>{}:*sources.begin();
            std::string list;
            for(const auto& x:b.plugins)list+=std::string(list.empty()?"":",")+"{\"format\":"+quote(x.format)+",\"id\":"+quote(x.id)+",\"version\":"+quote(x.version)+",\"path\":"+quote(b.leaf)+
                                              ",\"sha256\":"+quote(key2.second)+",\"signatures\":"+signatures(x.signatures)+'}';
            partJson.push_back("{\"kind\":\"build\",\"role\":\"required\",\"platform\":"+quote(key2.first)+",\"license\":"+quote(license)+(url.empty()?std::string():",\"source\":{\"url\":"+quote(url)+",\"revision\":"+quote(revision)+"}")+","+placeholder()+",\"builds\":["+list+"]}");
            folders.push_back(b.dir);
        }
        // The packages its plugins came from, recorded (dependencies.packages), with the required libraries they installed.
        std::string dependencies;std::set<std::string> sources,carried;
        for(const auto& [format,id,version,name]:plugins)for(const auto& [source,listings]:packagesHolding(format,id,version)){
            if(!sources.insert(source.id).second)continue;
            dependencies+=std::string(dependencies.empty()?"":",")+"{\"id\":"+quote(source.id)+",\"version\":"+quote(source.version)+(source.repository.rfind("https://",0)==0?",\"repository\":"+quote(source.repository):"")+'}';
            for(size_t n=0;n<source.parts.size();++n){
                const auto& q=source.parts[n];
                if(q.kind!="library" || q.role!="required" || !carried.insert(q.id).second)continue;
                // Carried as published (RFC 0050, "Exports"): every file its kept listing names, found here by its hash, so its
                // listing is the source package's and a device that has it leaves it as it is. One that cannot be made so stays out.
                const auto listing=n<listings.size()?listings[n]:std::string();
                const auto to=parts/("library-"+std::to_string(carried.size()));
                std::string missing=listing.empty()?"its listing is not kept here":"";
                std::vector<Package::Item> held;
                try{
                    if(missing.empty()){
                        const auto bytes=state_files::read(dataHome()/"Parts"/(listing+".json"),64u<<20);
                        const std::unique_ptr<json_value_s,decltype(&std::free)> doc{json_parse(bytes.data(),bytes.size()),&std::free};
                        for(auto f:array(field(doc.get(),"files"),1u<<20)){
                            const auto path=text(field(f,"path")),sha=text(field(f,"sha256"));
                            const auto out=to/path;
                            fs::create_directories(out.parent_path());
                            std::error_code e;
                            std::vector<fs::path> here{library().libraries()/q.id/path,dataHome()/path};
                            // An installed item type's file is named by its type's ID, whatever name the package gave it (RFC 0023).
                            if(path.starts_with("Types/"))for(const auto& type:fs::directory_iterator((dataHome()/path).parent_path(),e))here.push_back(type.path());
                            for(const auto& from:here)
                                if(!fs::exists(out,e) && fs::is_regular_file(from,e) && assets::sha256File(from)==sha)fs::copy_file(from,out);
                            for(const char* handler:{"sample","waveform"})
                                if(const auto t=handlerType(handler);!fs::exists(out,e) && t && path.starts_with(t->folder+"/") && path.ends_with(t->extensions.at(0))){
                                    const auto at=t->folder.size()+1;
                                    const auto content=path.substr(at,path.size()-at-t->extensions.at(0).size());
                                    try{if(std::string(handler)=="sample")assets_.samples().exportSample(content,out);else fs::copy_file(assets_.waveforms().path(content),out);}catch(const std::exception&){}
                                    if(fs::exists(out,e) && assets::sha256File(out)!=sha)fs::remove(out,e);
                                }
                            if(!fs::exists(out,e)){missing=path+" is not here as published";break;}
                        }
                        const auto installed=state_files::read(library().libraries()/q.id/"library.json",maxManifestBytes);
                        const std::unique_ptr<json_value_s,decltype(&std::free)> lib{json_parse(installed.data(),installed.size()),&std::free};
                        for(auto i:array(field(lib.get(),"items"),1u<<20)){Package::Item item{text(field(i,"kind")),text(field(i,"id")),text(field(i,"name")),text(field(i,"path"))};
                            for(auto s:array(field(i,"signatures"),64))item.signatures.push_back({text(field(s,"key")),text(field(s,"signature"))});held.push_back(item);}
                    }
                }catch(const std::exception& x){missing=x.what();}
                if(!missing.empty()){std::error_code e;fs::remove_all(to,e);notes.push_back(q.name+" ("+q.id+") was left out: "+missing+"; it comes with "+source.name+" from its repository");continue;}
                partJson.push_back("{\"kind\":\"library\",\"role\":\"required\",\"id\":"+quote(q.id)+",\"version\":"+quote(q.version)+",\"name\":"+quote(q.name)+","+placeholder()+",\"items\":["+items(held)+"]}");
                folders.push_back(to);
            }
        }
        std::string pluginJson;
        for(const auto& [format,id,version,name]:plugins){
            std::string needs;std::ifstream in(storeFolder(format,id,version)/"assets.tsv");std::string line;
            while(std::getline(in,line))if(const auto tab=line.find('\t');tab!=std::string::npos)needs+=std::string(needs.empty()?"":",")+"{\"id\":"+quote(line.substr(0,tab))+",\"version\":"+quote(line.substr(tab+1))+'}';
            pluginJson+=std::string(pluginJson.empty()?"":",")+"{\"format\":"+quote(format)+",\"id\":"+quote(id)+",\"version\":"+quote(version)+",\"name\":"+quote(name)+(needs.empty()?"":",\"assets\":["+needs+"]")+'}';
        }
        // The builds' terms: each plugin's license as its package recorded it (unknown: NOASSERTION), its license texts in
        // the licenses part, and where its source is when they all name one.
        std::set<std::string> licenses,sourcesSeen;
        for(const auto& [format,id,version,name]:plugins){
            const auto folder=storeFolder(format,id,version);
            const auto license=storedIdentity(folder).license;
            licenses.insert(license.empty()?"NOASSERTION":license);
            std::error_code e;
            if(fs::is_directory(folder/"Licenses",e)){fs::create_directories(parts/"licenses");fs::copy(folder/"Licenses",parts/"licenses"/id,fs::copy_options::recursive|fs::copy_options::skip_existing);}
            if(fs::exists(folder/"source.json",e)){const auto bytes=state_files::read(folder/"source.json",8192);sourcesSeen.insert(std::string(bytes.begin(),bytes.end()));}
        }
        if(fs::exists(parts/"licenses") && std::none_of(partJson.begin(),partJson.end(),[](const auto& j){return j.find("\"kind\":\"licenses\"")!=std::string::npos;}))
            {partJson.push_back("{\"kind\":\"licenses\",\"role\":\"required\","+placeholder()+'}');folders.push_back(parts/"licenses");}
        const auto license=andOf(licenses);
        std::string source;
        if(sourcesSeen.size()==1){const std::unique_ptr<json_value_s,decltype(&std::free)> doc{json_parse(sourcesSeen.begin()->data(),sourcesSeen.begin()->size()),&std::free};
            if(doc)try{source=",\"source\":{\"url\":"+quote(text(field(doc.get(),"url")))+",\"revision\":"+quote(text(field(doc.get(),"revision")))+'}';}catch(const std::exception&){}}
        std::string all;for(const auto& j:partJson)all+=(all.empty()?"":",")+j;
        const auto manifest="{\"format\":\"oscairn.package\",\"version\":4,\"id\":"+quote(package.id)+",\"name\":"+quote(package.name)+",\"release\":"+quote(release)+
                            (license.empty()?std::string():",\"license\":"+quote(license))+source+
                            (dependencies.empty()?std::string():",\"dependencies\":{\"packages\":["+dependencies+"]}")+",\"plugins\":["+pluginJson+"],\"parts\":["+all+"]}";
        try{writePackage4(archive,manifest,folders,sign.archive?&*key:nullptr);}catch(...){std::error_code e;fs::remove_all(parts,e);throw;}
        std::error_code e;fs::remove_all(parts,e);
    }catch(...){std::error_code ignored;fs::remove_all(stage,ignored);throw;}
    std::error_code ignored;fs::remove_all(stage,ignored);
    return notes;
}

// The nodes a part holds: its chains' and lanes' boxes, and its splits' Split and Join nodes.
std::set<NodeId> Session::nodesOf(const Part& p) const {
    std::set<NodeId> out;
    auto add=[&](const std::vector<NodeId>& c){for(const auto n:c)if(!isSplit(n))out.insert(n);};
    add(p.chain);
    for(const auto& sp:p.splits){add(std::vector<NodeId>{sp.splitter,sp.joiner});for(const auto& l:sp.lanes)add(l.chain);}
    out.erase(0);
    return out;
}

// performance.json, or with `sound` set, that part's sound.json (RFC 0021): its nodes, the wires
// with both ends among them, its chain and splits without its seat, and the controls it owns.
// Wires that cross the part's edge are not saved; their descriptions go to `left`.
Control::PerformanceInfo Session::writeDocument(const std::string& directory,PerformanceInfo info,const Part* sound,std::vector<std::string>* left) {
    if(staged_)bad("commit staged graph edits before saving");
    service();if(!pending_.empty())bad("parameter edits are still pending; retry after processing");
    const auto graph=graph_.describe();if(graph.nodes.size()>256 || graph.notes.size()>4096 || graph.mappings.size()>4096)bad("graph exceeds Performance limits");
    const auto inside=sound?nodesOf(*sound):std::set<NodeId>{};
    auto kept=[&](NodeId n){return !leaving_.count(n) && (!sound || inside.count(n));};
    state_files::Bundle bundle(directory);fs::create_directory(bundle.temporary.path/"nodes");
    std::map<NodeId,std::string> keys{{graphInput,"input"},{graphOutput,"output"}};
    {size_t i=0;for(const auto& n:graph.nodes)if(kept(n.id))keys[n.id]="node-"+std::to_string(++i);}
    std::vector<std::string> nodes,wires,parts,mappings;std::set<std::string> libraries;
    std::vector<ItemDependency> itemDependencies;
    std::vector<LockEntry> lock; // RFC 0006: each plugin build it uses, by its digest, per platform
    for(const auto& n:graph.nodes){if(!kept(n.id))continue;const auto& key=keys.at(n.id);auto& h=graph_.host(n.id);
        // RFC 0021 slice 3: a node sharing an engine saves its values, and the engine's first node the
        // engine's state too. In a Sound each saves its sound on its own instead, as an instance
        // holding it alone (sound-snapshots draft 4), which joins an engine again when it is loaded.
        const auto* shared=dynamic_cast<const SoundContext*>(&h);
        const bool alone=shared && sound;
        if(!alone && !keys.count(graph_.effectSource(n.id,leaving_)))bad(nodes_.at(n.id)+" shares its engine with a plugin outside the part");
        try{if(alone)h.saveSound(shared->own(),(bundle.temporary.path/"nodes"/key).string());
            else h.saveSnapshot((bundle.temporary.path/"nodes"/key).string());
            if(shared && !alone && graph_.effectSource(n.id,leaving_)==n.id)shared->engine()->host->saveSnapshot((bundle.temporary.path/"nodes"/key/"engine").string());}
        catch(const std::exception& e){bad("cannot save "+nodes_.at(n.id)+" ("+n.plugin.id+"): "+e.what());}
        // Sound assets are dependencies (RFC 0009): record references, never the files. Asked after
        // saving, as an LV2 plugin's are the files its saved state names.
        std::vector<std::string> assets;
        for(const auto& a:h.assetDependencies()){
            libraries.insert(a.library);assets.push_back("{\"library\":"+quote(a.library)+",\"path\":"+quote(a.path)+",\"sha256\":"+quote(a.sha256)+(a.optional?",\"optional\":true":"")+'}');
            if(const auto item=itemDependency(a.library,a.path,a.sha256,a.optional))itemDependencies.push_back(*item);
        }
        const auto choices=itemChoices_.find(n.id);
        if(choices!=itemChoices_.end())for(const auto& c:choices->second)itemDependencies.push_back({c.type,c.id,c.sha256});
        const bool lv2=lv2Path(n.plugin.path);
        lockPlugin(lock,lv2?"lv2":"clap",n.plugin.id,n.plugin.version,n.plugin.path,!h.failure().empty());
        nodes.push_back("{\"key\":"+quote(key)+",\"name\":"+quote(nodes_.at(n.id))+",\"plugin\":{\"format\":"+quote(lv2?"lv2":"clap")+",\"id\":"+quote(n.plugin.id)+",\"version\":"+quote(n.plugin.version)+",\"pathHint\":"+quote(n.plugin.path)+"},\"engine\":"+quote(alone?key:keys.at(graph_.effectSource(n.id,leaving_)))+",\"inputs\":"+ports(n.inputs)+",\"outputs\":"+ports(alone?shared->engine()->host->outputPorts():n.outputs)+",\"noteInputs\":"+std::to_string(n.noteInputs)+",\"noteOutputs\":"+std::to_string(n.noteOutputs)+",\"assets\":"+join(assets)+",\"enabled\":"+(disabled_.count(n.id)?"false":"true")+(offModes_.count(n.id)?",\"offMode\":"+quote(offModeNames[size_t(offModes_.at(n.id))]):std::string())+(roles_.count(n.id)?",\"role\":"+quote(roles_.at(n.id)):std::string())
            +(choices!=itemChoices_.end() && !choices->second.empty()?",\"itemChoices\":"+itemChoicesJson(choices->second):std::string())
            +",\"sound\":"+(shared && !alone?"{\"channel\":"+std::to_string(shared->channel())+",\"bus\":"+std::to_string(shared->bus())+'}':std::string("null"))+'}');
    }
    // RFC 0011: wires with their owners and Mix settings, and the parts; graph routes follow from them.
    if(wires_.size()>Graph::maxAudioConnections || parts_.size()>256)bad("wires or parts exceed Performance limits");
    for(const auto& w:wires_){
        if(sound){
            const bool from=inside.count(w.from),to=inside.count(w.to);
            if(!from && !to)continue;
            if(from!=to){if(w.owner==WireOwner::User && left)left->push_back((from?nodes_.at(w.from):"the "+std::string(w.from==graphInput?"input":"output"))+" to "+(to?nodes_.at(w.to):w.to==graphOutput?"the output":nodes_.count(w.to)?nodes_.at(w.to):"elsewhere"));continue;}
        }
        std::vector<std::string> pairs;for(const auto& [a,b]:w.channels)pairs.push_back("["+std::to_string(a)+","+std::to_string(b)+"]");
        wires.push_back(std::string("{\"kind\":")+(w.kind==WireKind::Audio?"\"audio\"":"\"notes\"")+",\"owner\":"+(w.owner==WireOwner::Part?"\"part\",\"part\":"+std::to_string(w.part):"\"user\"")
            +",\"from\":"+quote(keys.at(w.from))+",\"to\":"+quote(keys.at(w.to))+",\"fromPort\":"+std::to_string(w.fromPort)+",\"toPort\":"+std::to_string(w.toPort)
            +",\"channels\":"+join(pairs)+",\"level\":"+numeric(w.level)+",\"pan\":"+numeric(w.pan)+",\"mute\":"+(w.mute?"true":"false")+",\"solo\":"+(w.solo?"true":"false")+",\"zones\":"+zonesText(w.zones)+",\"send\":"+std::to_string(w.send)+",\"split\":"+std::to_string(w.split)+",\"lane\":"+std::to_string(w.lane)+",\"fader\":"+(w.fader?"true":"false")+",\"enabled\":"+(w.enabled?"true":"false")+'}');
    }
    // A chain's entries: node keys, and {"split":id} for a split.
    auto chainText=[&](const std::vector<NodeId>& entries){std::vector<std::string> out;for(const auto n:entries)out.push_back(isSplit(n)?"{\"split\":"+std::to_string(n&~splitMark)+'}':quote(keys.at(n)));return join(out);};
    auto splitsText=[&](const Part& p){
        std::vector<std::string> splits;
        for(const auto& sp:p.splits){
            std::vector<std::string> lanes;
            for(const auto& l:sp.lanes)lanes.push_back("{\"chain\":"+chainText(l.chain)+",\"zones\":"+zonesText(l.zones)+",\"level\":"+numeric(l.level)+",\"pan\":"+numeric(l.pan)+",\"mute\":"+(l.mute?"true":"false")+",\"solo\":"+(l.solo?"true":"false")+
                (sp.kind==Split::Kind::Ports?",\"port\":"+std::to_string(l.port):std::string())+'}');
            auto key=[&](NodeId n){return n?quote(keys.at(n)):std::string("null");};
            splits.push_back("{\"id\":"+std::to_string(sp.id)+",\"kind\":\""+splitKinds[size_t(sp.kind)]+"\",\"splitter\":"+key(sp.splitter)+",\"joiner\":"+key(sp.joiner)+",\"lanes\":"+join(lanes)+'}');
        }
        return join(splits);
    };
    if(!sound)for(const auto& p:parts_){
        const char* kind=p.input.kind==PartInput::Kind::Notes?"notes":p.input.kind==PartInput::Kind::Audio?"audio":p.input.kind==PartInput::Kind::Bus?"bus":"none";
        std::vector<std::string> sends;for(const auto& s:p.sends)sends.push_back("{\"bus\":"+std::to_string(s.bus)+",\"level\":"+numeric(s.level)+'}');
        parts.push_back("{\"id\":"+std::to_string(p.id)+",\"name\":"+quote(p.name)+",\"input\":{\"kind\":\""+kind+"\",\"port\":"+std::to_string(p.input.port)+",\"zones\":"+zonesText(p.input.zones)+",\"devices\":"+devicesText(p.input.devices)+",\"maxNotes\":"+std::to_string(p.input.maxNotes)+",\"reserve\":"+std::to_string(p.input.reserve)+",\"priority\":"+std::to_string(p.input.priority)+",\"receive\":"+pedalsJson(p.input.pedals,p.input.functions)+"},\"chain\":"+chainText(p.chain)+",\"splits\":"+splitsText(p)+",\"output\":"+std::to_string(p.output)+",\"level\":"+numeric(p.level)+",\"pan\":"+numeric(p.pan)+",\"mute\":"+(p.mute?"true":"false")+",\"solo\":"+(p.solo?"true":"false")+",\"bus\":"+std::to_string(p.bus)+",\"sends\":"+join(sends)+",\"midiOut\":"+midiOutText(p.midiOut)+",\"key\":"+(p.key?keyText(*p.key):std::string("null"))
            +",\"from\":"+(p.from.sound.empty()?std::string("null"):"{\"sound\":"+quote(p.from.sound)+",\"revision\":"+quote(p.from.revision)+",\"name\":"+quote(p.from.name)+",\"modified\":"+(p.from.modified?"true":"false")+'}')+'}');
    }
    for(const auto& m:graph.mappings)if(kept(m.source) && kept(m.target))mappings.push_back("{\"from\":"+quote(keys.at(m.source))+",\"lane\":"+std::to_string(m.lane)+",\"to\":"+quote(keys.at(m.target))+",\"param\":"+std::to_string(m.param)+'}');
    // The control tree: each control's value and targets, parameters by node key. A Sound has no scenes to be off in.
    std::vector<std::string> controls;
    auto offIn=[&](const MacroTarget& t){std::vector<std::string> ids;if(!sound)for(const auto id:t.offIn)ids.push_back(std::to_string(id));return join(ids);};
    for(const auto& m:macros_){
        if(sound && m.part!=sound->id)continue;
        std::vector<std::string> targets;
        for(const auto& t:m.targets){
            if(t.kind==MacroTarget::Kind::Parameter && !keys.count(t.node))continue; // a plugin moved out of the part since
            if(sound && t.kind==MacroTarget::Kind::SendLevel)continue; // a Sound has no sends
            const char* kind=t.kind==MacroTarget::Kind::Parameter?"parameter":t.kind==MacroTarget::Kind::PartLevel?"partLevel":t.kind==MacroTarget::Kind::PartMute?"partMute":t.kind==MacroTarget::Kind::Morph?"morph":t.kind==MacroTarget::Kind::SendLevel?"sendLevel":"control";
            const auto curve=detail::curveJson(t,numeric);
            std::string at=t.kind==MacroTarget::Kind::Parameter?",\"node\":"+quote(keys.at(t.node))+",\"param\":"+std::to_string(t.param):t.kind==MacroTarget::Kind::Macro?",\"control\":"+std::to_string(t.macro):
                t.kind==MacroTarget::Kind::Morph?",\"from\":"+std::to_string(t.sceneFrom)+",\"to\":"+std::to_string(t.sceneTo):",\"part\":"+std::to_string(t.part)+
                (t.kind==MacroTarget::Kind::SendLevel?",\"bus\":"+std::to_string(t.bus):std::string());
            targets.push_back(std::string("{\"kind\":\"")+kind+"\""+at+",\"start\":"+numeric(t.start)+",\"end\":"+numeric(t.end)+",\"curve\":"+curve+",\"relative\":"+(t.relative?"true":"false")+",\"base\":"+numeric(t.base)+",\"offIn\":"+offIn(t)+'}');
        }
        const std::string source=m.sourceNode && keys.count(m.sourceNode)?",\"source\":{\"node\":"+quote(keys.at(m.sourceNode))+",\"lane\":"+std::to_string(m.sourceLane)+'}':""; // a plugin's lane drives it
        controls.push_back("{\"id\":"+std::to_string(m.id)+",\"part\":"+std::to_string(m.part)+",\"name\":"+quote(m.name)+",\"value\":"+numeric(m.value)+",\"targets\":"+join(targets)+source+'}');
    }
    std::vector<std::string> named;
    for(const auto& l:assets_.libraries())if(libraries.count(l.id))named.push_back("{\"id\":"+quote(l.id)+",\"name\":"+quote(l.name)+",\"fingerprint\":"+quote(l.fingerprint)+'}');
    // RFC 0021: the library's info; the ID is made at the first save and kept by every later one.
    auto fresh=[]{std::random_device random;constexpr char hex[]="0123456789abcdef";std::string id;for(int i=0;i<16;++i)id+=hex[random()&15];return id;};
    if(info.id.empty())info.id=fresh();
    // A new revision at every save, its parent the one it was saved over.
    info.parent=info.revision;info.revision=fresh();
    if(info.name.empty())info.name=fs::path(directory).stem().string();
    std::vector<std::string> tags;for(const auto& t:info.tags)tags.push_back(quote(t));
    auto infoText=[&]{return infoJson(info);};
    // The document around its info block; the content hash covers it and the plugins' state.
    std::string head,tail;
    std::vector<std::string> locked;
    for(const auto& l:lock)locked.push_back("{\"format\":"+quote(l.format)+",\"id\":"+quote(l.id)+",\"version\":"+quote(l.version)+",\"platform\":"+quote(l.platform)+",\"sha256\":"+quote(l.sha256)+'}');
    const auto lockText="{\"plugins\":"+join(locked)+'}';
    // A Sound's own physical-control assignments (RFC 0011): its plugins' parameters and its controls.
    std::vector<std::string> own;
    if(sound)for(const auto& o:assignments_)if(o.part==sound->id){const auto& t=o.target;
        if(t.kind==Assignment::Kind::Parameter && keys.count(t.node))own.push_back("{\"control\":"+quote(o.control)+",\"kind\":\"parameter\",\"node\":"+quote(keys.at(t.node))+",\"param\":"+std::to_string(t.param)+(o.passes?",\"passes\":true":"")+'}');
        else if(t.kind==Assignment::Kind::Control && std::any_of(macros_.begin(),macros_.end(),[&](const Macro& m){return m.id==t.id && m.part==sound->id;}))own.push_back("{\"control\":"+quote(o.control)+",\"kind\":\"control\",\"id\":"+std::to_string(t.id)+(o.passes?",\"passes\":true":"")+'}');}
    if(sound){head="{\"format\":\"oscairn.sound\",\"version\":9,\"info\":";tail=",\"libraries\":"+join(named)+",\"dependencies\":"+itemDependenciesJson(itemDependencies)+",\"nodes\":"+join(nodes)+",\"wires\":"+join(wires)+",\"part\":{\"chain\":"+chainText(sound->chain)+",\"splits\":"+splitsText(*sound)+"},\"mappings\":"+join(mappings)+",\"controls\":"+join(controls)+",\"assignments\":"+join(own)+",\"lock\":"+lockText+"}\n";}
    else{
        // Scenes: all each holds (parts.h), its scope; the parameters scenes leave alone; and the scene last selected.
        auto ref=[&](const WireRef& r){return "\"kind\":"+std::string(r.kind==WireKind::Audio?"\"audio\"":"\"notes\"")+",\"part\":"+std::to_string(r.part)+",\"from\":"+quote(keys.at(r.from))+",\"to\":"+quote(keys.at(r.to))
            +",\"fromPort\":"+std::to_string(r.fromPort)+",\"toPort\":"+std::to_string(r.toPort)+",\"send\":"+std::to_string(r.send)+",\"split\":"+std::to_string(r.split)+",\"lane\":"+std::to_string(r.lane)+",\"fader\":"+(r.fader?"true":"false");};
        auto here=[&](const WireRef& r){return keys.count(r.from) && keys.count(r.to);}; // a plugin removed since leaves its entries behind
        std::vector<std::string> scenes,parameters;
        for(const auto& s:scenes_){
            std::vector<std::string> scope,off,offWires,sp,mixes,values,sc;
            for(size_t k=0;k<sceneKinds.size();++k)if(s.scope&(1u<<k))scope.push_back(quote(sceneKinds[k]));
            for(const auto n:s.off)if(keys.count(n))off.push_back(quote(keys.at(n)));
            for(const auto& r:s.offWires)if(here(r))offWires.push_back("{"+ref(r)+'}');
            for(const auto& p:s.parts){
                std::vector<std::string> sends,lanes;
                for(const auto& x:p.sends)sends.push_back("{\"bus\":"+std::to_string(x.bus)+",\"level\":"+numeric(x.level)+'}');
                for(const auto& l:p.lanes)lanes.push_back("{\"split\":"+std::to_string(l.split)+",\"lane\":"+std::to_string(l.lane)+",\"level\":"+numeric(l.level)+",\"pan\":"+numeric(l.pan)+",\"mute\":"+(l.mute?"true":"false")+",\"solo\":"+(l.solo?"true":"false")+'}');
                sp.push_back("{\"part\":"+std::to_string(p.part)+",\"level\":"+numeric(p.level)+",\"pan\":"+numeric(p.pan)+",\"mute\":"+(p.mute?"true":"false")+",\"solo\":"+(p.solo?"true":"false")+",\"sends\":"+join(sends)+",\"lanes\":"+join(lanes)+(p.zones?",\"zones\":"+zonesText(*p.zones):std::string())+'}');}
            for(const auto& m:s.wires)if(here(m.wire))mixes.push_back("{"+ref(m.wire)+",\"level\":"+numeric(m.level)+",\"pan\":"+numeric(m.pan)+",\"mute\":"+(m.mute?"true":"false")+",\"solo\":"+(m.solo?"true":"false")+'}');
            for(const auto& v:s.values)if(keys.count(v.at.node))values.push_back("{\"node\":"+quote(keys.at(v.at.node))+",\"param\":"+std::to_string(v.at.param)+",\"value\":"+numeric(v.value)+'}');
            for(const auto& [m,v]:s.macros)sc.push_back("{\"control\":"+std::to_string(m)+",\"value\":"+numeric(v)+'}');
            scenes.push_back("{\"id\":"+std::to_string(s.id)+",\"name\":"+quote(s.name)+",\"scope\":"+join(scope)+",\"glide\":"+std::to_string(s.glide)+",\"curve\":"+quote(sceneCurves[size_t(s.curve)])+",\"launch\":"+quote(sceneLaunches[size_t(s.launch)])+",\"off\":"+join(off)+",\"offWires\":"+join(offWires)+",\"parts\":"+join(sp)+",\"wires\":"+join(mixes)+",\"values\":"+join(values)+",\"controls\":"+join(sc)+",\"master\":"+masterText(s.masterLevel,s.masterPan)
                +(s.tempo?",\"tempo\":"+numeric(*s.tempo)+(s.tempoLength?",\"tempoLength\":"+numeric(s.tempoLength)+",\"tempoCurve\":"+quote(tempoCurves[size_t(s.tempoCurve)]):std::string()):std::string())+'}');
        }
        // Physical controls' overrides, while what they name is here.
        std::vector<std::string> assigned;
        for(const auto& o:assignments_){const auto& t=o.target;
            if(o.part && std::none_of(parts_.begin(),parts_.end(),[&](const Part& p){return p.id==o.part;}))continue;
            const auto part=",\"part\":"+std::to_string(o.part);
            if(t.kind==Assignment::Kind::Parameter){if(keys.count(t.node))assigned.push_back("{\"control\":"+quote(o.control)+",\"kind\":\"parameter\",\"node\":"+quote(keys.at(t.node))+",\"param\":"+std::to_string(t.param)+part+(o.passes?",\"passes\":true":"")+'}');continue;}
            const bool here=t.kind==Assignment::Kind::Control?std::any_of(macros_.begin(),macros_.end(),[&](const Macro& m){return m.id==t.id;})
                           :t.kind==Assignment::Kind::Scene?(!t.id || std::any_of(scenes_.begin(),scenes_.end(),[&](const Scene& x){return x.id==t.id;}))
                           :t.kind==Assignment::Kind::Panic?true
                           :std::any_of(parts_.begin(),parts_.end(),[&](const Part& p){return p.id==t.id;});
            if(here)assigned.push_back("{\"control\":"+quote(o.control)+",\"kind\":"+quote(assignmentKinds[size_t(t.kind)])+",\"id\":"+std::to_string(t.id)+part+(o.passes?",\"passes\":true":"")+'}');}
        for(const auto& at:untouched_)if(keys.count(at.node))parameters.push_back("{\"node\":"+quote(keys.at(at.node))+",\"param\":"+std::to_string(at.param)+'}');
        head="{\"format\":\"oscairn.performance\",\"version\":14,\"info\":";tail=",\"libraries\":"+join(named)+",\"dependencies\":"+itemDependenciesJson(itemDependencies)+",\"transport\":{\"tempo\":"+numeric(tempo_.load())+",\"clockSource\":"+quote(clockSource_.load()==Transport::ClockSource::Internal?"internal":"midi")+"},\"audioInputs\":"+ports(graph.audioLayout.inputs)+",\"audioOutputs\":"+ports(graph.audioLayout.outputs)+",\"nodes\":"+join(nodes)+",\"wires\":"+join(wires)+",\"parts\":"+join(parts)+",\"mappings\":"+join(mappings)+",\"pads\":"+padsText(padMap_)+",\"key\":"+keyText(key_)+",\"master\":"+masterText(masterLevel_,masterPan_)+",\"scenes\":"+join(scenes)+",\"sceneUntouched\":"+join(parameters)+",\"scene\":"+std::to_string(scene_)+",\"controls\":"+join(controls)+",\"assignments\":"+join(assigned)+(unlinked_.empty()?std::string():",\"unlinked\":"+join([&]{std::vector<std::string> u;for(const auto& c:unlinked_)u.push_back(quote(c));return u;}()))
            +(momentary_.empty()?std::string():",\"physicalControls\":{"+[&]{std::string o;for(const auto& c:momentary_)o+=(o.empty()?"":",")+quote(c)+":{\"latch\":false}";return o;}()+'}')
            +[&]{std::string fields;if(!polyAftertouch_.load())fields+="\"aftertouch\":\"channel\"";if(!controls_.load()){if(!fields.empty())fields+=',';fields+="\"controls\":false";}return fields.empty()?std::string():",\"input\":{"+fields+"}";}()+",\"lock\":"+lockText+"}\n";
    }
    info.hash=contentHash(head+tail,bundle.temporary.path/"nodes");
    const auto out=head+infoText()+tail;
    if(out.size()>4*1024*1024)bad("manifest exceeds size limit");
    const auto encoding=detail::jsonPreflight(out,32);if(!encoding.empty())bad(std::string(encoding));
    state_files::write(bundle.temporary.path/(sound?"sound.json":"performance.json"),out.data(),out.size());validateTree(bundle.temporary.path);bundle.publish();
    return info;
}

namespace {
    fs::path performanceRoot(const std::string& directory) {
        if(directory.empty() || directory.find('\0')!=std::string::npos)bad("invalid directory");
        return fs::canonical(directory);
    }
    // What a prepared Performance was read from; saving over it changes this.
    fs::file_time_type stamp(const fs::path& root) { return fs::last_write_time(root/"performance.json"); }
    // Adds the milliseconds of its scope to `ms` (engine.timing's open).
    struct Clock {
        double& ms;std::chrono::steady_clock::time_point at=std::chrono::steady_clock::now();
        ~Clock(){ms+=std::chrono::duration<double,std::milli>(std::chrono::steady_clock::now()-at).count();}
    };
}

void Session::tailNotice(const std::string& notice) { notices_.push_back(notice); std::fprintf(stderr,"oscairn: %s\n",notice.c_str()); }

void Session::loadPerformance(const std::string& directory,bool fresh) {
    struct Fresh{bool& on;~Fresh(){on=false;}} freshly{fresh_=fresh};
    try{openPerformance(directory);}
    catch(const std::exception& e){++refusedLoads_;refusal_=e.what();throw;}
}

void Session::reloadPerformance() {
    if(openRoot_.empty())throw std::runtime_error("the open Performance has never been saved, so there is nothing to reload");
    loadPerformance(openRoot_.string(),true);
}

void Session::openPerformance(const std::string& directory) {
    const auto began=std::chrono::steady_clock::now();
    // engine.timing (issue 340): the callback's longest block in each phase of this load, from zero. shortcut: a block the audio thread
    // records as this begins may land in the last load's "after"; a diagnostic, not worth a lock.
    openPhase_.store(1,std::memory_order_release);for(auto& m:phaseMaxNs_)m.store(0,std::memory_order_relaxed);
    struct Phase{std::atomic<uint32_t>& p;~Phase(){uint32_t was=1;p.compare_exchange_strong(was,0);}} phase{openPhase_}; // a load that fails stops at read
    audition_.reset(); // opening a Performance keeps what an audition tried; auditionStart sets its own after
    const auto root=performanceRoot(directory);
    // Over the budget it is refused, saying what does not fit (RFC 0025), keeping what is prepared.
    bool seamless=true,fades=false;uint64_t incoming=0;std::string uncertain,cut;Sharing shares;shares.share=sharesParts();
    std::set<NodeId> released,faded; // issue 330: let go for it, and of those the ones sounding (faded out first)
    if(!staged_)record(); // an edit not yet a step (a control moved) is one before holding asks whether any was made
    if(budget_.cpu>0){shares=sharing(root.string(),!keepInstances_);makeRoomFromApps(root.string(),shares);const auto& e=shares.estimate;const auto& steps=shares.steps;if(!e.fits)bad("this Performance "+tooMuch(e));
        // The owner's rule (2026-11-27): the new Performance loads; the last one's held notes ring on only as far as they let it.
        // So when the two together do not fit, the last is given up in steps (Steps): the instances it keeps as they are cost
        // nothing more, then the silent ones go, then the least missed of those sounding, faded; all of it only when none fits.
        seamless=e.seamless || e.fades || steps.fits;released=steps.released;
        // One change fading already: this one's tail rings out whole beside it (the load guard sheds voices if it must), as a
        // second fade on the one gain would step the newer tail down to where the older has faded.
        fades=!e.seamless && !steps.fits && e.fades && !fading_;
        if(e.uncertain)uncertain="opened though it may not fit: it "+tooMuch(e)+", by figures from too few blocks to be sure, not yet measured, or above what its plugins cost at rest; notes give way under load";
        if(!seamless)std::fprintf(stderr,"oscairn: opened at once: with the last Performance ringing out it would not fit\n");
        std::set<NodeId> outgoing(leaving_);for(const auto& [n,name]:nodes_)outgoing.insert(n);
        const auto heard=[&](NodeId n){return graph_.contains(n) && !graph_.silent(n,uint64_t(sampleRate_/10));};
        if(!seamless)for(const auto n:outgoing)if(!steps.kept.count(n))released.insert(n); // a cut: all of it, but what is kept as it is
        for(const auto n:released)if(heard(n))faded.insert(n);
        // A cut, a tail faded out fast, or a part of it let go is never silent to the player (the owner's rule: held notes ring
        // out): said when it ended a note held, pedaled or heard in the last tenth of a second.
        const std::string device=e.fades?"the device's CPU":"this device's memory"; // not seamless and fits: short of memory, or (fades) of CPU alone
        if(!seamless && !faded.empty())cut="the last Performance's notes could not ring out: the two Performances together would not fit "+device+", so they faded out in "+std::to_string(int(fadeSeconds*1000))+" ms and this one opened";
        else if(seamless && !faded.empty()){std::string names;size_t named=0;
            for(const auto n:faded)if(const auto x=nodes_.find(n);x!=nodes_.end() && !x->second.empty()){names+=(named++?", ":"")+x->second;}
            cut="some of the last Performance's notes could not ring out: "+(named?names:std::string("its earlier sound"))+" faded out in "+std::to_string(int(fadeSeconds*1000))+" ms, so that this one fits "+device+" beside the rest, which rings on";}
        else if(fades){bool any=false;for(const auto n:outgoing)any=any || heard(n);
            if(any)cut="the last Performance's notes could not ring out: with them ringing beside this Performance the device's CPU would not keep up, so they faded out in "+std::to_string(int(fadeSeconds*1000))+" ms";}
        // Its new instances: its estimate less what it may take over instead of loading (issue 9: those were counted twice, as held
        // and again as its, which let the instances kept warm go before a switch where nothing needed their memory): instances kept
        // warm and the last one's free ones, of its plugins, at most what it needs of each.
        std::set<std::string> wanted;for(const auto& c:e.plugins)wanted.insert(c.plugin);
        const auto fresh=[&]{std::map<std::string,uint64_t> need,have;for(const auto& c:e.plugins)need[c.plugin]+=c.memory;
            for(const auto& w:warm_)have[w.host->descriptor().id]+=w.host->residentBytes();
            // freeInstances' without its question to effect engines (a worker's request; their contexts load nothing new either)
            const auto busy=seamless?busyNodes(released):std::set<NodeId>{};std::set<NodeId> outgoing(leaving_);for(const auto& [n,name]:nodes_)outgoing.insert(n);
            for(const auto n:outgoing)if(const auto& h=graph_.host(n);!busy.count(n) && loaded_.count(n) && h.failure().empty())have[h.descriptor().id]+=h.residentBytes();
            uint64_t taken=0;for(const auto& [plugin,bytes]:need)taken+=std::min(bytes,have[plugin]);return e.memory-std::min(e.memory,taken);}();
        // RFC 0045: room for its new instances before they load. Instances kept warm whose plugin it does not
        // use go, the largest first, as far as that needs; those it may take stay (evictOpportunistic after the change).
        if(memoryClasses()){
            const auto used=reservedMemory(false)+budget_.margin+committedMemory()+fresh;
            const auto room=used<budget_.device?budget_.device-used:0;
            if(const auto bytes=warmMemory();bytes>room)if(const auto freed=letGoResidents(bytes-room,wanted))
                std::fprintf(stderr,"oscairn: let go of %llu MiB of instances kept warm for the next Performance: %llu MiB kept warm, room for %llu MiB beside its %llu MiB new\n",
                             static_cast<unsigned long long>(freed>>20),static_cast<unsigned long long>(bytes>>20),static_cast<unsigned long long>(room>>20),static_cast<unsigned long long>(fresh>>20));}
        // And by the memory the system really has (the budget's `available`): its new instances above the floor.
        if(budget_.available)if(const auto have=systemAvailable()){
            const auto need=budget_.available+fresh;
            if(have<need)if(const auto freed=letGoResidents(need-have,wanted))
                std::fprintf(stderr,"oscairn: let go of %llu MiB of instances kept warm for the next Performance: %llu MiB available, %llu MiB needed (its %llu MiB new)\n",
                             static_cast<unsigned long long>(freed>>20),static_cast<unsigned long long>(have>>20),static_cast<unsigned long long>(need>>20),static_cast<unsigned long long>(fresh>>20));}}
    // Prepared ahead (RFC 0021), the cue only publishes it; another one prepared is let go first.
    auto prepared=std::move(prepared_);preparedOpportunistic_=false;
    if(prepared && (fresh_ || prepared->root!=root || prepared->stamp!=stamp(root)))prepared.reset(); // a fresh load reads its own
    // Issue 475: the further entries are the list the UI gave, nearest first; the open takes the
    // first that matches it, so a switch back is no slower than the next slot. The rest were prepared
    // for the open that was: they go, and the UI names the new neighbors.
    if(!prepared)for(auto it=preparedMore_.begin();it!=preparedMore_.end();++it)
        if(!fresh_ && (*it)->root==root && (*it)->stamp==stamp(root)){prepared=std::move(*it);preparedMore_.erase(it);break;}
    preparedMore_.clear();
    // One that keeps a playing instance as it is (issue 330) no longer may once something changed that instance since.
    if(prepared && std::any_of(prepared->held.begin(),prepared->held.end(),[&](const auto& h){return unsaved() || edited_.count(h.first) || !nodes_.count(h.first);}))prepared.reset();
    // Issue 330 (C): what it lets go while it sounds fades out first (the memory case too, which was a cut of about 1 ms on the
    // FANTOM), so its instances can be taken over as a cut's are, with no more memory than a cut needs; a load that fails gives
    // them their ways back.
    if(!faded.empty())fadeOut(released);
    struct Unfade{Session& s;bool on;~Unfade(){if(on)try{s.unfade();}catch(...){}}} unfading{*this,!faded.empty()};
    // Read at the cue, it may take over the playing Performance's free instances where keeping them warm would not fit (RFC 0021); a cut, any of them;
    // those let go for it, whether they sounded or not.
    if(!prepared)prepared=readTaking(root,!keepInstances_ && !fresh_,!seamless,incoming,shares,released,shares.steps.memory);
    auto stats=prepared->stats;
    size_t keptSounding=0; // instances kept as they are while they sound, budget or not
    for(const auto& [was,now]:prepared->held)keptSounding+=graph_.contains(was) && !graph_.silent(was,uint64_t(sampleRate_/10));
    {Clock publish{stats.publish};openPhase_.store(2,std::memory_order_release);open(*prepared,seamless,fades,released);openPhase_.store(3,std::memory_order_release);}
    unfading.on=false; // those it faded are gone with the plan they played in (fadeOut sets the gain again before it names it)
    if(!uncertain.empty()){notices_.push_back(uncertain);std::fprintf(stderr,"oscairn: %s\n",uncertain.c_str());}
    if(!cut.empty()){if(fades)++ringOut_.faded;else if(!seamless)++ringOut_.cut;tailNotice(cut);}
    for(const auto& n:appNotices_)tailNotice(n);appNotices_.clear();
    if(seamless){ringOut_.releasedSilent+=released.size()-faded.size();ringOut_.releasedFaded+=faded.size();}
    ringOut_.kept+=keptSounding;
    // engine.timing: the change's first blocks count as startup, the callback's and each worker's.
    callbackTiming_.warmUp();latenessTiming_.warmUp();
    for(const auto& [n,name]:nodes_)for(auto* w:graph_.host(n).workers())w->workerTiming()->warmUp();
    // It cut, or let go, for want of memory (RFC 0025): instances kept warm go as far as the memory needs, the largest first (issue 9:
    // all of them went, a VA a Performance after takes among them). Without memory classes nothing measures that: none kept warm.
    if(!seamless || (shares.steps.memory && !released.empty())){
        if(!memoryClasses())letGo([](const Free&){return true;});
        else{const auto used=reservedMemory(false)+budget_.margin+committedMemory();const auto room=used<budget_.device?budget_.device-used:0;
            if(const auto bytes=warmMemory();bytes>room)letGoResidents(bytes-room);}}
    evictOpportunistic();
    if(!keepInstances_){remember(root);openRoot_=root;} // an audition is remembered only once kept, and leaves the open one's folder
    lastOpen_=stats;lastOpen_.total=std::chrono::duration<double,std::milli>(std::chrono::steady_clock::now()-began).count();
}

std::unique_ptr<Session::Prepared> Session::readTaking(const fs::path& root,bool playing,bool all,uint64_t incoming,const Sharing& sharing,const std::set<NodeId>& released,bool forMemory) {
    // A worker that died a moment ago, not yet seen by its supervisor, reads as failed now: no instance of it is taken over
    // (it is loaded afresh, as for one known to have failed), and its supervisor restarts it.
    checkWorkers();
    // A worker that stopped is told by its failure, which its supervisor clears when it restarts it, within the open (issue 350:
    // a stopped worker failed during the read, restarted at once, and no notice said so): so a restart since counts too.
    std::vector<NodeId> stopped;std::map<NodeId,uint64_t> restarts;for(const auto& [n,name]:nodes_)restarts[n]=graph_.host(n).statistics().restarts;
    auto stoppedNow=[&]{for(const auto& [n,name]:nodes_)if((!graph_.host(n).failure().empty() || graph_.host(n).statistics().restarts>restarts[n]) && std::find(stopped.begin(),stopped.end(),n)==stopped.end())stopped.push_back(n);};
    stoppedNow();
    auto free=fresh_?std::vector<Free>{}:warm_; // a fresh load takes none kept warm either
    if(playing){auto more=freeInstances(all,released);
        // The middle rule (RFC 0021): unless it cuts, a playing instance is kept warm instead of taken
        // over while keeping it fits the warm limit and, with memory classes, what admission leaves
        // opportunistic data once this one plays (at its estimate) beside what still rings out. Older
        // instances kept warm are let go first, as least recently used. Those let go for want of memory are kept by none.
        if(!all && !(forMemory && !released.empty())){
            uint64_t room=UINT64_MAX;
            if(memoryClasses()){
                std::set<NodeId> outgoing(leaving_),offered;for(const auto& [n,name]:nodes_)outgoing.insert(n);for(const auto& f:more)offered.insert(f.node);
                uint64_t used=reservedMemory(false)+budget_.margin+recorder_.committedBytes()+incoming;
                for(const auto n:outgoing)if(!offered.count(n) && graph_.contains(n))used+=nodeCost(graph_,n).memory; // rings out, or no instance to keep
                room=used<budget_.device?budget_.device-used:0;}
            size_t count=0;uint64_t bytes=0;
            for(auto& f:more){const auto b=f.host->residentBytes(); // as warmMemory counts it
                if(!released.count(f.node) && (memoryClasses() || count<warmLimit) && b<=room-bytes){f.keep=true;++count;bytes+=b;}}}
        free.insert(free.end(),more.begin(),more.end());}
    // A worker still dying when the check ran (not yet exited), or dying or hanging during the read, fails the request into
    // an instance of it ("connection lost", or no reply in its timeout). The check then fails it as its supervisor would,
    // and the read starts again: its instances are skipped as any failed one's, its nodes loaded afresh with the
    // document's state. A pass is tried again only when a worker failed during it, at most once for each instance offered.
    // One stopped or still dying fails within half a second of making no progress, not the reply timeout's 30 s each.
    const ReplyBound bound(std::chrono::milliseconds(500));
    std::unique_ptr<Prepared> p;
    for(size_t pass=0;;++pass){const auto failures=workerFailures();
        try{p=read(root,free,sharing);break;}
        catch(...){
            // Instances kept warm it gave a state to before it failed hold that state now, not the one remembered.
            for(auto& w:warm_)w.loaded.source.clear();for(auto& f:free)f.loaded.source.clear();
            checkWorkers();stoppedNow();
            if(workerFailures()==failures || pass>=free.size()+nodes_.size())throw;}}
    stoppedNow(); // a worker that failed inside the read, which took its instances afresh without the read failing
    if(!stopped.empty()){std::string names;for(const auto n:stopped)names+=(names.empty()?"":", ")+nodes_.at(n);
        p->notices.push_back("Plugins of the last Performance whose worker had stopped, loaded afresh where this one uses them: "+names);std::fprintf(stderr,"oscairn: %s\n",p->notices.back().c_str());}
    std::erase_if(warm_,[&](const Free& w){return std::find(p->warm.begin(),p->warm.end(),w.host.get())!=p->warm.end();});
    return p;
}

Session::Beside::~Beside() {
    // Prepared and never selected: nothing pins them, so they go at once.
    for(const auto id:fresh)try{host->discardSound(id);}catch(const std::exception&){}
}

// The outgoing sounds of instances taken over with sounds beside: each goes once the plugin lets it
// (idle: not selected, queued, sounding or ringing); one it no longer lists is forgotten.
// Then their ring-out routes go, once no unselected sound sounds (the Default may hold a tail too);
// for a change's sounds a later change choked, its own routes once they and the Default are silent.
void Session::retireSounds() {
    if(staged_)return; // committing would publish edits not committed yet
    bool dropped=false;
    std::erase_if(retiringSounds_,[&](Retiring& r){
        const auto host=r.host.lock();if(!host)return true;
        try{
            std::erase_if(r.ids,[&](uint32_t id){return host->discardSound(id);});
            const auto listed=host->soundContexts();
            if(!r.ids.empty()){std::set<uint32_t> ids;for(const auto& c:listed)ids.insert(c.id);std::erase_if(r.ids,[&](uint32_t id){return !ids.count(id);});}
            if(!r.ids.empty() || std::any_of(listed.begin(),listed.end(),[&](const auto& c){return !c.selected_channels && !c.idle && (!r.older || !c.id);}))return false;
        }catch(const std::exception&){}
        if(graph_.contains(r.node) && graph_.node(r.node).host==host && graph_.ringOutRoutes(r.node)){graph_.dropRingOut(r.node,r.older);dropped=true;}
        return true;});
    if(dropped)graph_.commit();
}
size_t Session::ringOutRoutes() const { size_t n=0;for(const auto& node:graph_.describe().nodes)n+=graph_.ringOutRoutes(node.id);return n; }

// A node of the last Performance rung out: kept loaded, out of the graph, for a later change to
// take over (RFC 0021), when it could be; else removed. Not while an audition holds what it set aside.
void Session::keepWarm(NodeId n) {
    const auto loaded=loaded_.find(n);
    // A worker that died meanwhile answers nothing (effectResources would throw out of service()): such a node is removed.
    const auto unkept=[&]{if(!graph_.host(n).failure().empty())return true;try{return graph_.host(n).effectResources().has_value();}catch(const std::exception&){return true;}};
    if(audition_ || loaded==loaded_.end() || unkept()){graph_.remove(n);return;}
    warm_.push_back({0,graph_.release(n),loaded->second,false,std::chrono::steady_clock::now()});
    if(!memoryClasses() && warm_.size()>warmLimit){bool first=true;letGo([&](const Free&){return std::exchange(first,false);});}
}

void Session::letGo(const std::function<bool(const Free&)>& which) {
    std::vector<std::shared_ptr<PluginHost>> later;
    std::erase_if(warm_,[&](Free& w){if(!which(w))return false;if(w.host->inWorker())later.push_back(std::move(w.host));return true;});
    if(later.empty())return;
    {std::lock_guard lock(releaseMutex_);
        for(auto& h:later)releasing_.push_back(std::move(h));
        if(!releaser_.joinable())releaser_=ServiceThread([this]{
            std::unique_lock lock(releaseMutex_);
            for(;;){
                releaseWake_.wait(lock,[&]{return releaseStop_ || !releasing_.empty();});
                if(releasing_.empty())return; // stopping, nothing left
                auto batch=std::move(releasing_);releasing_.clear();
                lock.unlock();batch.clear();lock.lock();}});}
    releaseWake_.notify_one();
}

uint64_t Session::letGoResidents(uint64_t bytes,const std::set<std::string>& keep) {
    const auto now=std::chrono::steady_clock::now();
    // The largest first, the longest idle among equals (issue 9: as few let go as the memory needs, as issue 330's silent nodes).
    std::vector<std::tuple<uint64_t,double,const PluginHost*>> order;
    for(const auto& w:warm_)if(!keep.count(w.host->descriptor().id))
        order.push_back({w.host->residentBytes(),std::chrono::duration<double>(now-w.idle).count(),w.host.get()});
    std::sort(order.begin(),order.end(),[](const auto& a,const auto& b){return std::tie(std::get<0>(a),std::get<1>(a))>std::tie(std::get<0>(b),std::get<1>(b));});
    std::set<const PluginHost*> chosen;uint64_t freed=0;
    for(const auto& [size,idle,host]:order){if(freed>=bytes)break;chosen.insert(host);freed+=size;}
    letGo([&](const Free& w){return chosen.count(w.host.get())!=0;});
    return freed;
}

void Session::tendResidents() {
    const auto now=std::chrono::steady_clock::now();
    if(warm_.empty() || now<residentsTended_+std::chrono::seconds(1))return;
    residentsTended_=now;
    for(const auto& w:warm_)w.host->service();
    letGo([&](const Free& w){return !w.loaded.build.empty() && buildDigest(w.host->descriptor().path)!=w.loaded.build;});
    if(!budget_.available || warm_.empty())return;
    const auto have=systemAvailable();
    if(!have || have>=budget_.available)return;
    if(const auto freed=letGoResidents(budget_.available-have)){
        std::fprintf(stderr,"oscairn: memory short (%llu MiB available): let go of %llu MiB of instances kept warm\n",static_cast<unsigned long long>(have>>20),static_cast<unsigned long long>(freed>>20));
        residentsTended_=now+std::chrono::seconds(2);} // their workers' memory comes back as they end: not let go of twice
}

// Linux's MemAvailable. Elsewhere (macOS, whose kernel compresses and pages memory itself, so that no
// one figure means what MemAvailable does) it is 0, not known: the budget's `available` floor is then
// not watched, nothing is let go for it, and memory.state's systemAvailable is 0. OSCAIRN_MEMINFO, a file
// in /proc/meminfo's form, is read on any platform (tests).
uint64_t Session::systemAvailable() {
    const char* file=std::getenv("OSCAIRN_MEMINFO");
#ifdef __linux__
    if(!file || !*file)file="/proc/meminfo";
#endif
    if(!file || !*file)return 0;
    std::ifstream in(file);std::string key;uint64_t kb=0;
    while(in>>key>>kb){if(key=="MemAvailable:")return kb<<10;in.ignore(256,'\n');}
    return 0;
}

Control::Released Session::releaseResidents() {
    Released r;for(const auto& w:warm_){++r.instances;r.bytes+=w.host->residentBytes();}
    letGo([](const Free&){return true;});
    return r;
}

uint64_t Session::warmMemory() const {
    // shortcut: a plugin in the engine's process reports no memory of its own, so only workers' count; measure in-process plugins by key if they matter.
    uint64_t n=0;for(const auto& w:warm_)n+=w.host->residentBytes();return n;
}

// Free: nothing sounding through it, and asleep or three seconds silent (ringOut's rule without its limit); and nothing
// busy sending to it, so a held note's chain stays whole.
std::set<NodeId> Session::busyNodes(const std::set<NodeId>& except) const {
    std::set<NodeId> outgoing(leaving_);for(const auto& [n,name]:nodes_)outgoing.insert(n);
    std::set<NodeId> busy;
    const auto quiet=uint64_t(sampleRate_*3);
    for(const auto n:outgoing)if(!except.count(n) && !graph_.silent(n,quiet))busy.insert(n);
    const auto t=graph_.describe();
    for(bool more=true;more;){more=false;
        for(const auto& r:t.audioRoutes)if(busy.count(r.from.node) && r.to.node!=graphOutput && busy.insert(r.to.node).second)more=true;
        for(const auto& e:t.notes)if(busy.count(e.first) && e.second!=graphOutput && busy.insert(e.second).second)more=true;}
    return busy;
}

std::vector<Session::Free> Session::freeInstances(bool all,const std::set<NodeId>& except) const {
    std::set<NodeId> outgoing(leaving_);for(const auto& [n,name]:nodes_)outgoing.insert(n);
    const auto busy=all?std::set<NodeId>{}:busyNodes(except);
    std::vector<Free> out;
    for(const auto n:outgoing){
        const auto loaded=loaded_.find(n);if(busy.count(n) || loaded==loaded_.end())continue;
        auto host=graph_.node(n).host;
        // Engines offering effect contexts go by slice 1; a failed plugin or a stand-in never.
        if(!host->failure().empty() || host->effectResources())continue;
        out.push_back({n,std::move(host),loaded->second});
    }
    return out;
}

// Issue 330 (A), for an instance that sounds. Nothing is saved from it to compare (a whole-state save while it sounds resets it in a
// worker: learning 2026-11-21): it opened from that state (its source, or a state of the same bytes) and nothing changed it since,
// no edit of this Performance (a control moved counts) and none in its plugin's own editor (a gesture, edited_).
NodeId Session::holding(const fs::path& root,const std::string& key,const std::string& id,const std::string& version,const std::set<NodeId>& skip) const {
    if(keepInstances_ || fresh_ || unsaved())return 0; // an audition takes nothing set aside over; a fresh load keeps nothing
    const auto folder=root/"nodes"/key;
    std::error_code e;const auto when=fs::last_write_time(root/"performance.json",e);if(e)return 0;
    const auto source=folder.string()+"@"+std::to_string(static_cast<long long>(when.time_since_epoch().count())); // as read() names it
    std::optional<std::string> digest;
    for(const auto& [n,name]:nodes_){
        const auto loaded=loaded_.find(n);if(skip.count(n) || edited_.count(n) || loaded==loaded_.end())continue;
        const auto& h=graph_.host(n);
        if(h.descriptor().id!=id || h.descriptor().version!=version || !h.failure().empty() || dynamic_cast<const SoundContext*>(&h))continue;
        // An earlier change's tail still ringing out of it: its ring-out routes are this node's, which a kept instance leaves behind.
        // Its sounds prepared beside an earlier change's (it came by claim) once those are silent, their discarding still to come, keep it.
        if(std::any_of(retiringSounds_.begin(),retiringSounds_.end(),[&](const Retiring& r){return r.host.lock().get()==&h;})){
            bool ringing=false;
            try{for(const auto& c:h.soundContexts())ringing=ringing || (c.id && !c.selected_channels && !c.idle);}catch(const std::exception&){ringing=true;}
            if(ringing)continue;}
        bool same=loaded->second.source==source;
        if(const auto s=stateOf_.find(n);!same && s!=stateOf_.end() && !s->second.empty()){if(!digest)digest=stateDigest(folder);same=*digest==s->second;}
        if(!same)continue;
        // Silent three seconds: take compares it with the file and resets it, or gives it the state again where they differ (a
        // Sampler loaded fresh saves another state than its file until it is given it again: FANTOM k8). Unseen only what sounds.
        // An engine offering effect contexts (issue 340) is never taken over (slice 1), so it is kept as it is, its tail going on, silent
        // or not (silent ones loaded afresh at every reload: TSO's 11 effects behind its silent parts and buses, FANTOM x1), only alone in
        // its group (no other node a context of it) and opened from this very file (its source, not a state of the same bytes: a file
        // saved again may wire it otherwise); else it goes by slice 1, as before.
        bool effect=false;try{effect=h.effectResources().has_value();}catch(const std::exception&){continue;}
        if(!effect && graph_.silent(n,uint64_t(sampleRate_*3)))continue;
        if(effect && (graph_.effectSource(n,{n})!=n || loaded->second.source!=source))continue;
        return n;}
    return 0;
}

std::set<NodeId> Session::unfed(std::set<NodeId> kept) const {
    const auto quiet=uint64_t(sampleRate_*3);const auto t=graph_.describe();
    for(bool more=true;more;){more=false;
        for(const auto& r:t.audioRoutes)if(kept.count(r.to.node) && !kept.count(r.from.node) && r.from.node!=graphInput && !graph_.silent(r.from.node,quiet)){kept.erase(r.to.node);more=true;}}
    return kept;
}

void Session::fadeOut(const std::set<NodeId>& nodes) {
    graph_.fadeFrom(nodes,releaseSlot);graph_.setLiveGain(releaseSlot,1,false);graph_.commit();
    const uint64_t fadeFrames=uint64_t(fadeSeconds*sampleRate_);
    // Ramp releaseSlot 1 -> 0 on the audio thread over fadeFrames so neither a slowed audio thread nor a preempted
    // control thread shortens or cuts the fade (issue 350). Wait until those frames plus two safety blocks have
    // rendered. If audio never moves for fadeSeconds, publish the final one-block ramp and wait for it if audio resumes
    // before the total cap: a preempted callback is not stopped audio, and taking the instance now would cut it. A crawling
    // callback gets the same one-block ending at 10 x fadeSeconds.
    graph_.rampLiveGain(releaseSlot,1.f,0.f,uint32_t(std::min<uint64_t>(fadeFrames,Graph::liveRampJump-1)));
    const uint64_t start=framesProcessed_.load(std::memory_order_relaxed);
    uint64_t heard=start+fadeFrames+2*uint64_t(maxFrames_);
    const auto began=std::chrono::steady_clock::now();
    bool shortened=false;
    uint64_t last=start;
    auto lastMoved=began;
    // After the one-block ending, keep the existing 10 x to 13 x fadeSeconds crawling grace. If no new frame arrives
    // in that further window, the callback is still stopped: do not hold the switch until the 13 x cap.
    const double stoppedWait=3*fadeSeconds;
    for(uint64_t now;(now=framesProcessed_.load(std::memory_order_relaxed))<heard;std::this_thread::sleep_for(std::chrono::milliseconds(1))){
        const auto tick=std::chrono::steady_clock::now();
        const double waited=std::chrono::duration<double>(tick-began).count();
        if(waited>=13*fadeSeconds)break;
        if(now!=last){last=now;lastMoved=tick;}
        if(!shortened && ((now==start && waited>=fadeSeconds) || waited>=10*fadeSeconds)){
            graph_.setLiveGain(releaseSlot,0);
            last=framesProcessed_.load(std::memory_order_relaxed);heard=last+2*uint64_t(maxFrames_);shortened=true;lastMoved=tick;
        }
        if(shortened && now==last && std::chrono::duration<double>(tick-lastMoved).count()>=stoppedWait)break;
    }
    graph_.setLiveGain(releaseSlot,0); // a no-op after the whole fade; else a one-block ramp, never a jump
}

void Session::unfade() { graph_.setLiveGain(releaseSlot,1);graph_.unfade(releaseSlot);graph_.commit(); }

// Plays a Performance prepared ahead at the next loadPerformance of the same folder. One that
// would not fit beside what plays now is not prepared (false): it loads at the cue, as a cut.
// A single prepare is the whole list (issue 475): the further entries prepared ahead go with it.
bool Session::preparePerformance(const std::string& directory) {
    preparedMore_.clear();
    return prepareNext(directory);
}

bool Session::prepareNext(const std::string& directory) {
    // The one prepared already, unchanged since, is kept: preparing it again would only read it again.
    if(prepared_ && !directory.empty() && prepared_->root==performanceRoot(directory) && prepared_->stamp==stamp(prepared_->root))return !preparedOpportunistic_;
    prepared_.reset();preparedOpportunistic_=false;
    if(directory.empty())return false;
    const auto root=performanceRoot(directory);
    bool opportunistic=false;Sharing shares;shares.share=sharesParts();
    if(budget_.cpu>0){shares=sharing(root.string());const auto& e=shares.estimate;if(!e.fits)bad("this Performance "+tooMuch(e));
        if(!e.seamless && !e.fades){
            // RFC 0025: with memory classes it is prepared anyway, as opportunistic data, when what
            // neither running apps' reservations nor committed memory hold allows, so the cut is fast.
            const auto used=memoryClasses()?reservedMemory(false)+budget_.margin+committedMemory():0;
            if(!memoryClasses() || used+e.memory>budget_.device){std::fprintf(stderr,"oscairn: not prepared: beside the open Performance it would not fit; it opens at the cue\n");return false;}
            opportunistic=true;}}
    prepared_=readTaking(root,false,false,0,shares);preparedOpportunistic_=opportunistic;
    graph_.reserveIds(*prepared_->next); // so plugins added meanwhile cannot take its IDs
    return !opportunistic;
}

// Several Performances prepared ahead at once (issue 475), the list the UI gives, nearest first: the
// first is the committed next entry (prepareNext), the rest are held as opportunistic data. The list
// is the neighbor set, so an entry it does not name is no longer a neighbor and is let go; one it
// names and that is already held is kept, not read again. An entry that would not fit beside what is
// committed and the entries held so far is not prepared, nor any after it (the list stays a prefix of
// the neighbors, nearest first). Returns, for each, whether it is held prepared.
std::vector<bool> Session::preparePerformances(const std::vector<std::string>& directories) {
    std::vector<bool> held(directories.size(),false);
    size_t first=directories.size();
    for(size_t i=0;i<directories.size();++i)if(!directories[i].empty()){first=i;break;}
    if(first==directories.size()){preparePerformance({});return held;} // nothing named: nothing is held
    // Entries the list no longer names go before anything is read, so the old and the new are never held together.
    std::set<fs::path> named;
    for(size_t i=first+1;i<directories.size();++i){std::error_code e;if(auto r=fs::canonical(directories[i],e);!e)named.insert(r);}
    std::erase_if(preparedMore_,[&](const auto& p){return !named.count(p->root);});
    const auto firstRoot=performanceRoot(directories[first]);
    // The first is the committed next entry: kept when it is already held unchanged, else read again.
    if(!prepared_ || prepared_->root!=firstRoot || prepared_->stamp!=stamp(firstRoot))prepareNext(directories[first]);
    held[first]=prepared_ && prepared_->root==firstRoot;
    // The rest, in the list's order; one already held is kept where it is, not read again.
    std::vector<std::unique_ptr<Prepared>> keep;
    uint64_t kept=0; // the memory of those kept so far
    bool fits=true; // once one does not fit, the ones after it are not prepared either
    for(size_t i=first+1;i<directories.size();++i){
        if(directories[i].empty())continue;
        try{
            const auto root=performanceRoot(directories[i]);
            if(held[first] && root==firstRoot){held[i]=true;continue;} // the same Performance as the next entry: held there
            if(std::any_of(keep.begin(),keep.end(),[&](const auto& p){return p->root==root;})){held[i]=true;continue;} // named twice
            auto it=std::find_if(preparedMore_.begin(),preparedMore_.end(),[&](const auto& p){return p->root==root && p->stamp==stamp(root);});
            if(it!=preparedMore_.end()){kept+=preparedMemory(**it);keep.push_back(std::move(*it));preparedMore_.erase(it);held[i]=true;continue;}
            if(!fits)continue;
            std::erase_if(preparedMore_,[&](const auto& p){return p->root==root;}); // read from a folder saved over since
            auto p=prepareMore(directories[i],kept);
            held[i]=p!=nullptr;
            if(!p)fits=false;
            else{kept+=preparedMemory(*p);keep.push_back(std::move(p));}
        }catch(const std::exception& e){std::fprintf(stderr,"oscairn: not prepared ahead: %s\n",e.what());} // a neighbor that cannot be read loads (and says why) at the cue
    }
    preparedMore_=std::move(keep);
    evictOpportunistic(); // instances kept warm go first, as far as the entries need
    for(size_t i=first;i<directories.size();++i)if(held[i])held[i]=performanceWarmth({directories[i]}).front(); // as eviction left them
    return held;
}

// Reads one Performance into a prepared entry of its own (opportunistic), if the memory budget leaves
// room beside what is committed, the next entry prepared to cut and `held` (the list's entries kept so
// far). Without memory classes nothing bounds them: with a budget none is held, without one (tests) all.
std::unique_ptr<Session::Prepared> Session::prepareMore(const std::string& directory,uint64_t held) {
    const auto root=performanceRoot(directory);
    Sharing shares;shares.share=sharesParts();
    if(budget_.cpu>0){if(!memoryClasses())return nullptr;
        shares=sharing(root.string());const auto& e=shares.estimate;
        const auto used=reservedMemory(false)+budget_.margin+committedMemory()+(prepared_ && preparedOpportunistic_?preparedMemory():0)+held;
        if(!e.fits || used+e.memory>budget_.device){std::fprintf(stderr,"oscairn: not prepared ahead: beside the open Performance and the entries held it would not fit; it opens at the cue\n");return nullptr;}}
    auto p=readTaking(root,false,false,0,shares);
    graph_.reserveIds(*p->next); // so plugins added meanwhile cannot take its IDs
    return p;
}

// Whether each Performance is warm (issue 475): held prepared (prepared_ or preparedMore_), or the
// open one, whose instances are resident while it plays. Only what an open would really reuse: an
// entry whose folder was saved over since it was read is not warm (an open reads it again), and
// neither is one named by no list. Read live, so it follows prepares and give-ups.
std::vector<bool> Session::performanceWarmth(const std::vector<std::string>& directories) const {
    std::vector<bool> warm;
    for(const auto& d:directories){
        if(d.empty()){warm.push_back(false);continue;}
        std::error_code e;const auto root=fs::canonical(d,e);
        if(e){warm.push_back(false);continue;}
        bool held=opened_ && openRoot_==root;
        std::error_code when;const auto now=fs::last_write_time(root/"performance.json",when);
        if(!held && !when && prepared_ && prepared_->root==root && prepared_->stamp==now)held=true;
        if(!held && !when)for(const auto& p:preparedMore_)if(p->root==root && p->stamp==now){held=true;break;}
        warm.push_back(held);
    }
    return warm;
}

// Reads a Performance and loads its plugins with their state into a replacement graph, without
// touching what plays. Throws, leaving nothing behind, on anything it cannot restore.
std::unique_ptr<Session::Prepared> Session::read(const fs::path& root,std::vector<Free> free,const Sharing& sharing) {
    Timing::Open stats;const auto loads=pluginInstancesLoaded();const auto began=std::chrono::steady_clock::now();
    validateTree(root);const auto doc=document(root);V d=doc.get();
    fields(d,{"format","version","info","libraries","dependencies","transport","audioInputs","audioOutputs","nodes","wires","parts","mappings","pads","key","master","scenes","sceneUntouched","scene","controls","assignments","unlinked","physicalControls","input","lock"});
    const auto pads=padsFrom(field(d,"pads"));const auto key=keyFrom(field(d,"key"));const auto master=masterFrom(field(d,"master"));
    if(text(field(d,"format"))!="oscairn.performance" || integer(field(d,"version"))!=14)bad("unsupported format version");
    checkItemDependencies(d);
    fields(field(d,"info"),{"id","name","description","tags","color","revision","parent","hash","origin"});const auto info=readInfo(root/"performance.json","oscairn.performance");
    auto lock=readLock(d);
    const auto transport=field(d,"transport");fields(transport,{"tempo","clockSource"});const double tempo=number(field(transport,"tempo"));
    const auto clock=text(field(transport,"clockSource"));if(tempo<1 || tempo>1000 || (clock!="internal" && clock!="midi"))bad("invalid transport");
    const auto layout=graph_.describe().audioLayout;checkPorts(field(d,"audioInputs"),layout.inputs);checkPorts(field(d,"audioOutputs"),layout.outputs);
    // Every required sound asset must resolve before any plugin loads; report all that do not. An
    // optional one missing is a notice: the plugin loads, its resolve failing.
    std::vector<std::string> notices;
    if(!savedItemDependencies(d).empty())for(auto& notice:itemLoadNotices(d,library().allItems()))notices.push_back(std::move(notice));
    if(!sharing.notice.empty()){notices.push_back("Opened with "+sharing.notice);std::fprintf(stderr,"oscairn: %s\n",notices.back().c_str());}
    {
        std::map<std::string,std::string> names;
        if(member(d,"libraries"))for(auto l:array(field(d,"libraries"),4096)){fields(l,{"id","name","fingerprint"});names[text(field(l,"id"))]=text(field(l,"name"));}
        std::vector<std::string> missing;
        for(auto node:array(field(d,"nodes"),256)){
            if(!member(node,"assets"))continue;
            std::map<std::string,std::pair<size_t,std::string>> unavailable;size_t total=0;
            for(auto a:array(field(node,"assets"),65536)){fields(a,{"library","path","sha256","optional"});++total;
                assets::Ref ref{text(field(a,"library")),text(field(a,"path")),text(field(a,"sha256"))};const auto library=ref.library;const bool optional=member(a,"optional") && boolean(field(a,"optional"));
                if(itemDependency(ref.library,ref.path,ref.sha256,optional)){--total;continue;} // the load rule reports model items, not sound-file resolution
                try{assets_.resolve(ref);}catch(const std::exception& e){
                    if(optional){notices.push_back(text(field(node,"name"))+": optional "+ref.path+" unavailable, so it plays without it: "+e.what());continue;}
                    auto& u=unavailable[library];if(!u.first++)u.second=e.what();}}
            for(const auto& [library,u]:unavailable)
                missing.push_back(text(field(node,"name"))+": "+std::to_string(u.first)+" of "+std::to_string(total)+" files from library '"+(names.count(library)?names[library]:library)+"' unavailable, e.g. "+u.second);
        }
        if(!missing.empty()){std::string all;for(const auto& m:missing)all+=(all.empty()?"":"; ")+m;bad("missing sound assets: "+all);}
    }
    std::set<NodeId> disabled; // off plugins: they never sounded here, so they have rung out
    std::map<NodeId,OffMode> offModes; // each node's stored mode when off (issue 477)
    std::map<NodeId,std::string> roles; // RFC 0016
    std::map<NodeId,std::vector<StoredChoice>> itemChoices; // RFC 0052
    auto next=graph_.prepareReplacement();std::map<std::string,NodeId> ids{{"input",graphInput},{"output",graphOutput}};std::map<NodeId,std::string> names;std::set<std::string> usedNames;
    std::map<std::string,V> definitions;const auto nodes=array(field(d,"nodes"),256);
    for(auto node:nodes){fields(node,{"key","name","plugin","engine","inputs","outputs","noteInputs","noteOutputs","assets","enabled","offMode","role","sound","itemChoices"});const auto key=text(field(node,"key"));
        if(key.size()<6 || key.size()>12 || key.substr(0,5)!="node-" || !std::all_of(key.begin()+5,key.end(),[](char c){return c>='0' && c<='9';}) || !definitions.emplace(key,node).second)bad("invalid or duplicate node key");
        const auto name=text(field(node,"name"));if(!name.empty() && !usedNames.insert(name).second)bad("duplicate node name");}
    // RFC 0021: the nodes sharing one engine become contexts of an engine of that plugin playing
    // now, when it has room for all of them, instead of loading another instance.
    std::map<std::string,uint32_t> group;for(auto node:nodes)++group[text(field(node,"engine"))];
    std::map<NodeId,uint32_t> claimed; // contexts taken per playing engine
    // Issue 330 (A): by node key, the open nodes whose instance holds its saved state as it is (holding), found once every node
    // is known (below), in document order as the estimate finds them; neither claimed nor taken over by another node.
    std::map<std::string,NodeId> holds;std::set<NodeId> holders;std::vector<std::pair<NodeId,NodeId>> held;
    auto playing=[&](const std::string& id,const std::string& path,const std::string& version,uint32_t count)->std::optional<NodeId>{
        if(fresh_)return std::nullopt; // a fresh load: an engine of its own
        for(const auto& [n,name]:nodes_){const auto& h=graph_.host(n);const auto& p=h.descriptor();if(holders.count(n) || p.id!=id || p.path!=path || p.version!=version || !h.failure().empty())continue; // one kept as it is stays alone (issue 340)
            // One of its groups to a playing engine: two in one would share an instance they would not share opened fresh (RFC 0045).
            const auto r=h.effectResources();auto& taken=claimed[graph_.effectSource(n)];
            if(r && !taken && r->capacity>=r->prepared+count){taken=count;return n;}}
        return std::nullopt;};
    auto refs=parameterRefs(d);
    // RFC 0021: a node alone on its engine takes over a free instance of the same plugin, build and
    // placement instead of loading one.
    std::vector<NodeId> taken;std::vector<const PluginHost*> warm;std::map<NodeId,Loaded> origins;uint64_t reused=0,kept=0;
    struct Later{NodeId runtime;std::string key;size_t free;};std::vector<Later> later; // playing instances: their state last
    const auto stamped="@"+std::to_string(static_cast<long long>(stamp(root).time_since_epoch().count()));
    auto source=[&](const std::string& key){return (root/"nodes"/key).string()+stamped;};
    // The plugin, build and placement a node would load, which an instance it takes over must be.
    struct Want{std::string id,version,build;fs::path path;bool worker=false;};
    auto want=[&](V plugin)->std::optional<Want>{
        const auto format=text(field(plugin,"format")),id=text(field(plugin,"id")),saved=text(field(plugin,"version"));
        fs::path wanted;std::error_code e;
        for(const auto& candidate:{savedBuild(text(field(plugin,"pathHint"))),storedPlugin(format,id,saved)})if(!candidate.empty() && fs::exists(candidate,e)){wanted=candidate;break;}
        if(wanted.empty())wanted=bundledPlugin(bundledPlugins_,format,id);
        if(wanted.empty())return std::nullopt;
        const auto build=buildDigest(wanted.string());if(build.empty())return std::nullopt;
        const auto& policy=placementPolicy();const auto placed=policy.plugins.find(id);
        const bool worker=format=="clap" && !policy.worker.empty() && (placed==policy.plugins.end()?policy.standard:placed->second)==Placement::Worker;
        return Want{id,saved,build,wanted,worker};};
    auto same=[&](const Want& w,const PluginHost& h,const Loaded& l){const auto& p=h.descriptor();std::error_code e;
        return p.id==w.id && p.version==w.version && l.build==w.build && h.inWorker()==w.worker && (p.path==w.path.string() || fs::equivalent(p.path,w.path,e));};
    // leading (RFC 0045): the node may start a group, so no playing instance that could lead one (its state is given last, after the read).
    auto take=[&](V plugin,const std::string& key,bool leading)->std::optional<size_t>{
        if(free.empty())return std::nullopt;
        const auto w=want(plugin);if(!w)return std::nullopt;
        auto fits=[&](size_t i){return free[i].host && !holders.count(free[i].node) && (!leading || !free[i].node || SoundContext::busParameter(*free[i].host)==CLAP_INVALID_ID) && free[i].host->failure().empty() && same(*w,*free[i].host,free[i].loaded);}; // one kept warm may have failed since
        // One that holds this node's state already first (switching back), then kept warm, least recently
        // used first, then a playing one keeping it warm would not fit (the middle rule), and last, before
        // a new process is started, a playing one it would keep (RFC 0045's resident instances).
        for(size_t i=0;i<free.size();++i)if(free[i].loaded.source==source(key) && fits(i))return i;
        for(size_t i=0;i<free.size();++i)if(!free[i].keep && fits(i))return i;
        for(size_t i=0;i<free.size();++i)if(fits(i))return i;
        return std::nullopt;};
    // RFC 0021: a native instrument of the open Performance with the same plugin, build, placement and
    // ports has the node's sounds prepared beside its own; the node takes it over at the cue. Not in an
    // audition, which takes over nothing set aside.
    std::vector<std::unique_ptr<Beside>> beside;
    // A free instance (nothing sounds through it) holding one of this Performance's node states is left to that node's
    // take, which keeps it with a reset: its sounds prepared beside would load all their samples again (issue 9).
    std::set<std::string> sources;for(auto node:nodes)sources.insert(source(text(field(node,"key"))));
    auto keeps=[&](const std::shared_ptr<PluginHost>& h){return std::any_of(free.begin(),free.end(),[&](const Free& f){return f.host==h && sources.count(f.loaded.source);});};
    // leading: as take's.
    auto claim=[&](V node,V plugin,const std::string& key,uint64_t room,bool leading)->std::optional<NodeId>{
        if(keepInstances_ || fresh_)return std::nullopt;
        std::optional<Want> w;
        for(const auto& [n,name]:nodes_){
            const auto loaded=loaded_.find(n);if(loaded==loaded_.end() || holders.count(n) || std::find(taken.begin(),taken.end(),n)!=taken.end() || keeps(graph_.node(n).host))continue;
            const auto host=graph_.node(n).host;const auto& h=*host;
            if(!h.preparesSnapshots() || !h.failure().empty() || h.effectResources() || (leading && SoundContext::busParameter(h)!=CLAP_INVALID_ID))continue;
            if(!w && !(w=want(plugin)))return std::nullopt;
            if(!same(*w,h,loaded->second) || integer(field(node,"noteInputs"),16)!=h.noteInputPorts() || integer(field(node,"noteOutputs"),16)!=h.noteOutputPorts())continue;
            try{checkPorts(field(node,"inputs"),h.inputPorts());checkPorts(field(node,"outputs"),h.outputPorts());}catch(const std::exception&){continue;}
            auto b=std::make_unique<Beside>();b->was=n;b->host=host;
            for(const auto& c:h.soundContexts())if(c.id)b->old.push_back(c.id);
            try{Clock c{stats.beside};b->selected=inRoom(*b->host,room,[&]{return b->host->prepareSnapshot((root/"nodes"/key).string());});}
            catch(const std::exception& e){std::fprintf(stderr,"oscairn: %s: its sounds not prepared beside %s's: %s\n",text(field(node,"name")).c_str(),name.c_str(),e.what());continue;}
            for(const auto& c:h.soundContexts())if(c.id && std::find(b->old.begin(),b->old.end(),c.id)==b->old.end())b->fresh.push_back(c.id);
            // Its state then need not be the snapshot byte for byte (its sounds in other slots): a later take compares it
            // before it skips a load, so it is given the state once more and kept after that.
            b->now=next->add(host);origins[b->now]={loaded->second.build,source(key)};
            for(auto& f:free)if(f.host==host)f.host.reset(); // neither kept warm nor taken over twice
            taken.push_back(n);beside.push_back(std::move(b));
            return beside.back()->now;}
        return std::nullopt;};
    // RFC 0021 slice 3, formed on their own: a node alone on its engine whose plugin can share its
    // instance (and whose wires leave its main output only) plays a sound of a shared engine with room:
    // this Performance's, in document order, the first with room. Failing that, one of several such
    // nodes of a plugin starts a group of its own that the next may join. A saved engine goes whole
    // into a playing engine with room, else into its own.
    // RFC 0045: which nodes share an instance is the Performance's alone, the same on every load. A
    // playing engine (its sounds prepared beside and selected at the cue) only stands in for a whole
    // group: every remaining node of its kind fits it, as they would fit one instance opened fresh,
    // and no other group of this Performance has it; the first node of a group takes no playing
    // instance that can share (one kept warm, else a fresh one).
    std::vector<std::shared_ptr<SoundContext::Engine>> engines; // this Performance's, as they form
    std::set<const SoundContext::Engine*> engaged; // playing engines a group of this Performance has
    std::map<std::string,const SoundContext::Engine*> adopted; // the playing engine standing in for a kind's group
    Claimed onPlaying;
    std::map<std::string,std::pair<std::shared_ptr<SoundContext::Engine>,std::array<uint32_t,16>>> claimedEngines; // a saved engine's: the playing engine, the sound each saved channel selects
    std::set<std::string> offMain; // nodes with an audio wire from another of their outputs than the main one
    for(auto w:array(field(d,"wires"),Graph::maxAudioConnections)){
        if(text(field(w,"kind"))!="audio")continue;const auto from=text(field(w,"from"));const auto port=integer(field(w,"fromPort"));
        if(!definitions.contains(from))continue;
        for(auto p:array(field(definitions.at(from),"outputs"),Graph::maxAudioChannels))if(integer(field(p,"id"))==port && !(integer(field(p,"flags"))&CLAP_AUDIO_PORT_IS_MAIN))offMain.insert(from);}
    auto placed=documentPlacement(nodes,array(field(d,"wires"),Graph::maxAudioConnections)); // the groups the plugins load in (compute.workers)
    // The worker processes its loads may start, started together now instead of each at its load; as many fewer as there
    // are instances to take over. Those no load takes are ended with the read.
    struct Spares{~Spares(){dropSpareWorkers();}} spares;
    {const auto& policy=placementPolicy();size_t starts=0;std::set<std::string> chains;
        for(auto node:nodes){const auto plugin=field(node,"plugin");const auto id=text(field(plugin,"id"));const auto p=policy.plugins.find(id);
            if(text(field(plugin,"format"))!="clap" || (p==policy.plugins.end()?policy.standard:p->second)!=Placement::Worker)continue;
            const auto& g=placed[text(field(node,"key"))].key;if(!policy.chain || g.empty() || chains.insert(g).second)++starts;}
        prestartWorkers(sampleRate_,maxFrames_,starts>free.size()?starts-free.size():0);}
    auto kind=[&](V plugin){return text(field(plugin,"id"))+'\n'+text(field(plugin,"version"))+'\n'+text(field(plugin,"pathHint"));};
    auto formable=[&](V node,const std::string& key){return sharing.share && text(field(node,"engine"))==key && group[key]==1 && !soundOf(node) && !offMain.count(key);};
    std::map<std::string,size_t> kinds;for(auto node:nodes)if(formable(node,text(field(node,"key"))))++kinds[kind(field(node,"plugin"))];
    auto left=kinds; // those not read yet
    // A node alone on its engine and forming no group (as claim and take serve), where read and the estimate agree.
    for(auto node:nodes){const auto key=text(field(node,"key"));const auto plugin=field(node,"plugin");
        if(text(field(node,"engine"))!=key || group[key]!=1 || soundOf(node))continue;
        if(const auto n=holding(root,key,text(field(plugin,"id")),text(field(plugin,"version")),holders)){
            if(formable(node,key) && kinds[kind(plugin)]>1 && SoundContext::busParameter(graph_.host(n))!=CLAP_INVALID_ID)continue; // it forms a group of its kind
            holds[key]=n;holders.insert(n);}}
    {const auto fed=unfed(holders);std::erase_if(holds,[&](const auto& h){return !fed.count(h.second);});holders=fed;}
    // Its instance as it is, its notes going on (open's takeNotes); one whose build, placement or ports differ is left to the rest.
    auto keep=[&](V node,V plugin,const std::string& key)->std::optional<NodeId>{
        const auto h=holds.find(key);if(h==holds.end())return std::nullopt;
        const auto n=h->second;const auto host=graph_.node(n).host;const auto w=want(plugin);
        bool fits=w && same(*w,*host,loaded_.at(n)) && integer(field(node,"noteInputs"),16)==host->noteInputPorts() && integer(field(node,"noteOutputs"),16)==host->noteOutputPorts();
        if(fits)try{checkPorts(field(node,"inputs"),host->inputPorts());checkPorts(field(node,"outputs"),host->outputPorts());}catch(const std::exception&){fits=false;}
        if(!fits){holders.erase(n);return std::nullopt;}
        const auto runtime=next->add(host);origins[runtime]={loaded_.at(n).build,source(key)};
        for(auto& f:free)if(f.host==host)f.host.reset();
        taken.push_back(n);held.emplace_back(n,runtime);
        return runtime;};
    // The playing Performance's engines of the plugin, build and placement a node would load; none in an audition.
    auto playingEngines=[&](V plugin){
        std::vector<std::shared_ptr<SoundContext::Engine>> out;if(keepInstances_ || fresh_)return out;
        std::optional<Want> w;
        for(const auto& [n,name]:nodes_)if(const auto* c=dynamic_cast<const SoundContext*>(&graph_.host(n))){
            const auto& e=c->engine();if(std::find(out.begin(),out.end(),e)!=out.end() || !e->host->failure().empty())continue; // a failed worker's engine takes nothing
            if(!w && !(w=want(plugin)))return out;
            if(same(*w,*e->host,Loaded{e->build,{}}))out.push_back(e);}
        return out;};
    // A node of a saved engine claimed into a playing one: its saved channel's sound, on a free channel and bus.
    auto claimedSound=[&](V node,const std::string& engine){
        const auto& [e,selected]=claimedEngines.at(engine);const auto [channel,bus]=freePlace(*e);
        auto context=std::make_shared<SoundContext>(e,channel,bus,selected[soundOf(node)->first],true);
        onPlaying.contexts.push_back(context);return context;};
    // A saved engine's sounds (its state, the first node's `engine`) prepared beside a playing engine
    // with room for all its nodes, the sounds no node plays discarded once every node is read.
    auto claimEngine=[&](V plugin,const std::string& key,uint64_t room){
        for(const auto& e:playingEngines(plugin)){
            if(engaged.count(e.get()) || SoundContext::room(*e)<group[key])continue;
            std::set<uint32_t> before;for(const auto& c:e->host->soundContexts())before.insert(c.id);
            std::array<uint32_t,16> selected;
            try{Clock c{stats.beside};selected=inRoom(*e->host,room,[&]{return e->host->prepareSnapshot((root/"nodes"/key/"engine").string());});}catch(const std::exception&){continue;}
            for(const auto& c:e->host->soundContexts())if(!before.count(c.id))onPlaying.sounds.push_back({e->host,c.id});
            claimedEngines[key]={e,selected};engaged.insert(e.get());return true;}
        return false;};
    auto restore=[&](NodeId runtime,V node,uint64_t room){
        auto& h=next->host(runtime);const auto key=text(field(node,"key"));
        if(room)h.setMemoryRoom(room);
        {Clock c{stats.restore};loadSaved(h,root/"nodes"/key);}
        if(room)h.setMemoryRoom(0);
        checkPorts(field(node,"inputs"),h.inputPorts());checkPorts(field(node,"outputs"),h.outputPorts());
        if(integer(field(node,"noteInputs"),16)!=h.noteInputPorts() || integer(field(node,"noteOutputs"),16)!=h.noteOutputPorts())bad("note port layout changed");};
    // A plugin that refuses its saved state, or whose saved state is missing or damaged, does not refuse the Performance: it
    // stands in its place silent, as one that is not here does, the state kept as saved and written back by a save; a notice
    // names it (#331). Not for a damaged document (ports that differ), nor when a worker died meanwhile (readTaking reads
    // again for that) - but one loaded for this node alone (fresh) that dies or hangs on its state, twice, does so for the
    // state, and would at every read.
    enum class Instance{Taken,TakenInPlace,Fresh};
    auto restoreOrStandIn=[&](NodeId& runtime,V node,uint64_t room,const std::function<void()>& restoring,Instance instance){
        const auto failed=workerFailures();
        const auto key=text(field(node,"key"));
        std::optional<StateFault> fault;
        try{restoring();return;}
        catch(const StateFault& e){if(memoryRefusal(e) || (workerFailures()!=failed && instance!=Instance::Fresh))throw;fault=e;}
        if(workerFailures()!=failed){
            const auto path=next->host(runtime).descriptor().path;
            {Clock c{stats.load};next->reload(runtime,path,text(field(field(node,"plugin"),"id")),room);}
            try{restoring();return;}catch(const StateFault& e){if(memoryRefusal(e))throw;fault=e;}}
        {
            const StateFault& e=*fault;
            const auto host=standIn(node,bundledPlugins_,root/"nodes"/key,refs[key],e.what(),true);
            // A node already in the plan (a playing instance taken over at the cue) keeps its ID, which its wires,
            // parts and name hold; one just added is replaced by a new node, as before.
            if(instance==Instance::TakenInPlace)next->setHost(runtime,host);else{next->remove(runtime);runtime=next->add(host);}
            origins.erase(runtime);
            const auto name=text(field(node,"name")),id=text(field(field(node,"plugin"),"id"));
            if(e.missing) notices.push_back(name+" ("+id+") is silent as a stand-in: its saved state is missing (a state file is gone), the rest plays as saved: "+e.what());
            else if(stateRefusal(e)) notices.push_back(name+" ("+id+") refused its saved state, so it is silent and its state is kept as saved: "+e.what());
            else notices.push_back(name+" ("+id+") is silent: its saved state is damaged or could not be read, and is left as saved; the rest plays: "+e.what());
            restore(runtime,node,room);}};
    // A playing instance's own state, saved before it is given another: put back if the load fails,
    // or if it is let go for a fresh one, so it plays on as before (RFC 0021).
    struct Saved{NodeId node;std::shared_ptr<PluginHost> host;std::unique_ptr<state_files::TemporaryDirectory> folder;};std::vector<Saved> saved;
    auto putBack=[&](const Saved& s){try{s.host->loadSnapshot((s.folder->path/"was").string());}
        catch(const std::exception& e){std::fprintf(stderr,"oscairn: %s not given its own state back: %s\n",s.host->descriptor().id.c_str(),e.what());}};
    // A taken-over instance whose state does not load, or whose ports then differ, or (playing) whose
    // own state cannot be saved, is let go for a fresh one.
    auto restoreTaken=[&](NodeId runtime,V node,uint64_t room,size_t f){
        auto& h=next->host(runtime);const auto key=text(field(node,"key"));
        // Its state already this node's, byte for byte: reset instead of loading it again.
        if(free[f].loaded.source==source(key))try{ // one that fails here (its worker died since) is let go below, as one whose state does not load
            state_files::TemporaryDirectory now;{Clock c{stats.save};h.saveSnapshot((now.path/"now").string());}
            if(sameTree(now.path/"now",root/"nodes"/key) && [&]{Clock c{stats.reset};return h.reset();}()){
                checkPorts(field(node,"inputs"),h.inputPorts());checkPorts(field(node,"outputs"),h.outputPorts());++kept;return;}}
            catch(const std::exception& e){if(memoryRefusal(e))throw;}
        bool savable=true;
        if(free[f].node)try{saved.push_back({free[f].node,graph_.node(free[f].node).host,std::make_unique<state_files::TemporaryDirectory>()});Clock c{stats.save};h.saveSnapshot((saved.back().folder->path/"was").string());}
            catch(const std::exception&){saved.pop_back();savable=false;}
        // Cleared first, as a fresh instance starts (CLAP reset: buffers, voices, envelopes, modulation),
        // which a state load alone need not do.
        if(savable)try{{Clock c{stats.reset};h.reset();}restore(runtime,node,room);return;}
        catch(const std::exception& e){if(memoryRefusal(e))throw;}
        const auto path=next->host(runtime).descriptor().path;
        {Clock c{stats.load};next->reload(runtime,path,text(field(field(node,"plugin"),"id")),room);}origins[runtime]={buildDigest(path),source(key)};--reused;
        if(free[f].node)std::erase(taken,free[f].node);
        restore(runtime,node,room);};
    // RFC 0045, parts apart (sharing.share false): a saved engine is split as it opens. Its first node's instance loads the
    // engine's state, each other node an instance of its own given its channel's sound saved on its own from it
    // (sound-snapshots draft 4, as a part saved as a Sound), and last the first node's instance its own sound alone.
    std::map<std::string,std::shared_ptr<PluginHost>> splitting; // by the engine's key: the instance holding the engine's state
    auto soundOn=[](const PluginHost& h,uint16_t channel){
        for(const auto& c:h.soundContexts())if(c.selected_channels>>channel&1)return c.id;
        bad("no sound is selected on a shared engine's channel");return uint32_t(0);};
    auto alone=[&](PluginHost& from,uint16_t channel,PluginHost& to,uint64_t room){
        state_files::TemporaryDirectory folder;from.saveSound(soundOn(from,channel),(folder.path/"sound").string());
        if(room)to.setMemoryRoom(room);
        try{to.loadSnapshot((folder.path/"sound").string());}catch(...){if(room)to.setMemoryRoom(0);throw;}
        if(room)to.setMemoryRoom(0);};
    // Roots first; siblings can refer forward to a root, never to an arbitrary chain.
    for(bool siblings:{false,true})for(auto node:nodes){const auto key=text(field(node,"key")),engine=text(field(node,"engine"));if((key!=engine)!=siblings)continue;
        const auto plugin=field(node,"plugin");fields(plugin,{"format","id","version","pathHint"});const auto format=text(field(plugin,"format")),id=text(field(plugin,"id")),path=text(field(plugin,"pathHint"));
        if((format!="clap" && format!="lv2") || id.empty() || path.empty() || (lv2Path(path)!=(format=="lv2")))bad("invalid plugin identity or format");
        const auto name=text(field(node,"name"));
        const PlacementScope placement(placed[key]);
        try {
            NodeId runtime;bool restored=false,fresh=false,apart=false; // a taken-over instance gets its state its own way; a fresh one is this load's alone; apart: split from a saved engine
            // RFC 0025: each plugin may declare what the memory budget leaves beside those loaded
            // before it (the Performance alone, as its estimate was checked); more is refused before it activates.
            std::vector<NodeId> loaded;for(const auto& [n,x]:names)loaded.push_back(n);
            const auto room=memoryRoom(*next,loaded);
            auto context=[&](PluginHost& source,const std::function<NodeId()>& make){
                if(room)source.setMemoryRoom(room);
                try{const auto n=make();if(room)source.setMemoryRoom(0);return n;}catch(...){if(room)source.setMemoryRoom(0);throw;}};
            const auto shared=soundOf(node); // RFC 0021 slice 3
            std::shared_ptr<SoundContext> joined;bool first=false; // formed on their own
            if(!siblings && !shared && formable(node,key)){
                const auto rest=left[kind(plugin)]--; // this node and those of its kind after it
                // By the build the node would load, as a playing engine is: its path hint may name another place (RFC 0045).
                if(const auto w=want(plugin))for(const auto& e:engines)if(same(*w,*e->host,Loaded{e->build,{}}) && (joined=joinEngine(e,root/"nodes"/key,false,room)))break;
                if(!joined){const auto playingNow=playingEngines(plugin);const auto mine=adopted.find(kind(plugin));
                    for(const auto& e:playingNow)
                        if((mine!=adopted.end()?mine->second==e.get():!engaged.count(e.get()) && SoundContext::room(*e)>=rest) && (joined=[&]{Clock c{stats.beside};return joinEngine(e,root/"nodes"/key,true,room);}())){
                            adopted[kind(plugin)]=e.get();engaged.insert(e.get());onPlaying.contexts.push_back(joined);onPlaying.sounds.push_back({e->host,joined->own()});++reused;break;}}
                first=!joined && kinds[kind(plugin)]>1;}
            if(siblings){if(!definitions.contains(engine) || text(field(definitions.at(engine),"engine"))!=engine || !ids.contains(engine))bad("missing shared engine root");
                const auto& source=next->host(ids.at(engine)).descriptor();if(source.id!=id || text(field(field(definitions.at(engine),"plugin"),"pathHint"))!=path)bad("incompatible shared engine identity"); // as saved: the root may have loaded from elsewhere
                try{
                    if(shared && splitting.count(engine)){
                        runtime=resolvePlugin(node,savedBuild(path),root/"nodes"/key,refs[key],bundledPlugins_,[&](const std::string& p,const std::string& i){Clock c{stats.load};LoadWindow window;return next->add(p,i,room);},[&](NodeId n){next->remove(n);},
                                              [&](NodeId n){return next->host(n).descriptor().version;},[&](std::shared_ptr<PluginHost> h){return next->add(std::move(h));});
                        if(SoundContext::busParameter(next->host(runtime))!=CLAP_INVALID_ID){ // else a stand-in, restored as saved
                            try{Clock c{stats.restore};alone(*splitting.at(engine),shared->first,next->host(runtime),room);}catch(...){next->remove(runtime);throw;}
                            restored=true;apart=true;}}
                    else if(shared){runtime=next->add(claimedEngines.contains(engine)?claimedSound(node,engine):savedSound(node,root/"nodes"/key,nullptr,&next->host(ids.at(engine))));restored=true;if(claimedEngines.contains(engine))++reused;}
                    else runtime=context(next->host(ids.at(engine)),[&]{return next->addEffectContext(ids.at(engine));});}
                catch(const std::exception& e){
                    if(memoryRefusal(e))throw;
                    runtime=next->add(standIn(node,bundledPlugins_,root/"nodes"/key,refs[key],std::string("its shared engine is not here: ")+e.what()));restored=false;}}
            // Not where nodes of its kind form groups on their own: opened fresh, they could join it.
            else if(shared && sharing.share && !kinds.count(kind(plugin)) && claimEngine(plugin,key,room)){runtime=next->add(claimedSound(node,key));restored=true;++reused;}
            else if(shared){
                runtime=resolvePlugin(node,savedBuild(path),root/"nodes"/key,refs[key],bundledPlugins_,[&](const std::string& p,const std::string& i){Clock c{stats.load};LoadWindow window;return next->add(p,i,room);},[&](NodeId n){next->remove(n);},
                                      [&](NodeId n){return next->host(n).descriptor().version;},[&](std::shared_ptr<PluginHost> h){return next->add(std::move(h));});
                const auto host=next->node(runtime).host;
                if(!sharing.share && SoundContext::busParameter(*host)!=CLAP_INVALID_ID){ // split: the engine's state here until its other nodes have theirs
                    restoreOrStandIn(runtime,node,room,[&]{
                        const auto host=next->node(runtime).host;
                        if(room)host->setMemoryRoom(room);
                        try{Clock c{stats.restore};loadSaved(*host,root/"nodes"/key/"engine");}catch(...){if(room)host->setMemoryRoom(0);throw;}
                        if(room)host->setMemoryRoom(0);
                        splitting[key]=host;},Instance::Fresh); // stood in: its other nodes find no engine, and stand in too
                    restored=true;apart=true;}
                else if(SoundContext::busParameter(*host)!=CLAP_INVALID_ID){ // else a stand-in, restored as saved
                    restoreOrStandIn(runtime,node,room,[&]{
                        const auto host=next->node(runtime).host;
                        if(room)host->setMemoryRoom(room);
                        std::shared_ptr<SoundContext> context;
                        try{context=savedSound(node,root/"nodes"/key,host,nullptr);next->share(runtime,context);}catch(...){if(room)host->setMemoryRoom(0);throw;}
                        if(room)host->setMemoryRoom(0);
                        context->engine()->build=buildDigest(host->descriptor().path);engines.push_back(context->engine());},Instance::Fresh);
                    restored=true;}}
            else if(joined){runtime=next->add(joined);restored=true;}
            else if(const auto k=keep(node,plugin,key)){runtime=*k;++reused;++kept;restored=true;}
            // The first node of a group takes no playing instance that could lead it: its sounds there until the cue, it would lead none (RFC 0045).
            else if(const auto b=group[key]==1?claim(node,plugin,key,room,first):std::nullopt){runtime=*b;++reused;restored=true;first=false;} // one instance, its sounds selected at the cue
            else if(const auto engine=playing(id,path,text(field(plugin,"version")),group[key])){runtime=context(graph_.host(*engine),[&]{return next->addEffectContext(graph_,*engine);});++reused;}
            else if(const auto f=group[key]==1?take(plugin,key,first):std::nullopt){
                runtime=next->add(free[*f].host);origins[runtime]={free[*f].loaded.build,source(key)};++reused;restored=true;
                if(free[*f].node){taken.push_back(free[*f].node);later.push_back({runtime,key,*f});first=false;}else{warm.push_back(free[*f].host.get());restoreOrStandIn(runtime,node,room,[&]{restoreTaken(runtime,node,room,*f);},Instance::Taken);}
                free[*f].host.reset();}
            else{runtime=resolvePlugin(node,savedBuild(path),root/"nodes"/key,refs[key],bundledPlugins_,[&](const std::string& p,const std::string& i){Clock c{stats.load};LoadWindow window;return next->add(p,i,room);},[&](NodeId n){next->remove(n);},
                                       [&](NodeId n){return next->host(n).descriptor().version;},[&](std::shared_ptr<PluginHost> h){return next->add(std::move(h));});fresh=true;
                // What another Performance may take over later: a plugin of its own, loaded (not a stand-in).
                if(group[key]==1 && next->host(runtime).failure().empty())origins[runtime]={buildDigest(next->host(runtime).descriptor().path),source(key)};}
            if(!restored && fresh){LoadWindow window;restoreOrStandIn(runtime,node,room,[&]{restore(runtime,node,room);},Instance::Fresh);}
            else if(!restored)restoreOrStandIn(runtime,node,room,[&]{restore(runtime,node,room);},Instance::Taken);
            else if((shared && !apart) || joined){auto& h=joined?*joined->engine()->host:next->host(runtime); // a node saved alone, as its plugin's ports
                checkPorts(field(node,"inputs"),h.inputPorts());checkPorts(field(node,"outputs"),h.outputPorts());
                if(integer(field(node,"noteInputs"),16)!=h.noteInputPorts() || integer(field(node,"noteOutputs"),16)!=h.noteOutputPorts())bad("note port layout changed");}
            if(first)if(const auto e=SoundContext::lead(next->node(runtime).host)){ // loaded with its state, now or kept warm; a stand-in stays as saved
                e->build=buildDigest(next->host(runtime).descriptor().path);next->share(runtime,std::make_shared<SoundContext>(e,0,0,std::nullopt));engines.push_back(e);origins.erase(runtime);
                // The sounds its state holds and it does not play go now, not after the read (below), so the room the
                // group's next nodes find is the same however many it was saved with (RFC 0045).
                for(const auto& c:e->host->soundContexts())if(c.id && !c.selected_channels)e->host->discardSound(c.id);}
            ids.emplace(key,runtime);names.emplace(runtime,name);
            if(!boolean(field(node,"enabled")))disabled.insert(runtime);
            if(const auto mode=member(node,"offMode")){const auto m=text(mode);if(!validOffMode(m))bad("invalid off mode");offModes[runtime]=offModeNamed(m);}
            if(const auto role=roleFrom(node);!role.empty())roles[runtime]=role;
            if(auto c=itemChoicesOf(node);!c.empty())itemChoices[runtime]=std::move(c);
        }catch(const std::exception& e){bad("cannot restore "+name+" ("+id+"): "+e.what());}
    }
    // A split engine's first node keeps its own sound alone.
    for(const auto& [key,host]:splitting)try{Clock c{stats.restore};alone(*host,soundOf(definitions.at(key))->first,*host,0);}
        catch(const std::exception& e){bad("cannot restore "+text(field(definitions.at(key),"name"))+" ("+host->descriptor().id+"): "+e.what());}
    // This Performance's own engines keep the sounds its nodes play: one a channel no node has selects
    // stays, and the rest go (prepared and not selected when saved, as the next Setlist entry's were).
    for(const auto& e:engines){
        std::set<uint32_t> played;
        for(const auto& [k,n]:ids)if(n!=graphInput && n!=graphOutput)if(const auto* c=dynamic_cast<const SoundContext*>(&next->host(n));c && c->engine()==e)played.insert(c->own());
        for(const auto& c:e->host->soundContexts())if(c.id && !c.selected_channels && !played.count(c.id))e->host->discardSound(c.id);}
    // The sounds of saved engines claimed into playing ones that no node plays (never selected: at once).
    std::erase_if(onPlaying.sounds,[&](const auto& s){
        if(std::any_of(onPlaying.contexts.begin(),onPlaying.contexts.end(),[&](const auto& c){return c->engine()->host==s.first && c->own()==s.second;}))return false;
        try{s.first->discardSound(s.second);}catch(const std::exception&){}
        return true;});
    auto node=[&](V v){const auto key=text(v);const auto it=ids.find(key);if(it==ids.end())bad("unknown node reference "+key);return it->second;};
    std::vector<Wire> wires;std::vector<Part> parts;uint32_t nextPart=1;
    {
        std::set<uint32_t> partIds;
        std::set<NodeId> partNodes; // a node belongs to one part
        for(auto p:array(field(d,"parts"),256)){
            fields(p,{"id","name","input","chain","splits","output","bus","sends","level","pan","mute","solo","midiOut","key","from"});Part part;part.id=newId(field(p,"id"));part.name=text(field(p,"name"));
            if(const auto from=field(p,"from");from->type!=json_type_null){
                fields(from,{"sound","revision","name","modified"});
                part.from={text(field(from,"sound")),text(field(from,"revision")),text(field(from,"name")),boolean(field(from,"modified"))};
                if(part.from.sound.empty())bad("a part's source names no Sound");}
            if(!part.id || !partIds.insert(part.id).second)bad("invalid or duplicate part");
            const auto input=field(p,"input");fields(input,{"kind","port","zones","devices","maxNotes","reserve","priority","receive"});const auto kind=text(field(input,"kind"));
            part.input.kind=kind=="notes"?PartInput::Kind::Notes:kind=="audio"?PartInput::Kind::Audio:kind=="none"?PartInput::Kind::None:kind=="bus"?PartInput::Kind::Bus:(bad("invalid part input"),PartInput::Kind::None);
            part.input.port=integer(field(input,"port"));part.input.zones=zonesFrom(field(input,"zones"));part.input.devices=devicesFrom(field(input,"devices"));part.input.maxNotes=uint16_t(integer(field(input,"maxNotes"),128));part.input.reserve=uint16_t(integer(field(input,"reserve"),128));part.input.priority=uint8_t(integer(field(input,"priority"),10));part.input.pedals=pedalsIn(input);part.input.functions=functionsIn(input);part.output=integer(field(p,"output"));part.midiOut=midiOutFrom(field(p,"midiOut"));if(const V k=field(p,"key");k->type!=json_type_null)part.key=keyFrom(k);
            // Chains hold node keys and split entries; every node and split appears once in the part, and each split is reached from the part's own chain.
            std::set<NodeId> seen;
            auto chain=[&](V list){std::vector<NodeId> out;for(auto n:array(list,256)){
                NodeId id;
                if(n->type==json_type_object){fields(n,{"split"});const auto s=integer(field(n,"split"));if(!s || s>=splitMark)bad("invalid split entry");id=splitMark|s;}
                else{id=node(n);if(id==graphInput || id==graphOutput)bad("invalid part chain");if(!partNodes.insert(id).second)bad("a node appears in two parts");}
                if(!seen.insert(id).second)bad("a node or split appears twice in a part");out.push_back(id);}return out;};
            part.chain=chain(field(p,"chain"));
            for(auto sp:array(field(p,"splits"),256)){
                fields(sp,{"id","kind","splitter","joiner","lanes"});Split split;split.id=integer(field(sp,"id"));if(!split.id || split.id>=splitMark)bad("invalid split");
                split.kind=Split::Kind(named(splitKinds,text(field(sp,"kind")),"invalid split kind"));
                // Its own Split and Join nodes, by key, for the kinds that have them.
                auto own=[&](const char* name,const char* plugin,bool needed){
                    const auto v=field(sp,name);if(v->type==json_type_null){if(needed)bad("a split is missing its nodes");return NodeId(0);}
                    // A ports split's: any plugin with several audio outputs.
                    const auto id=node(v);if(!needed || id==graphInput || id==graphOutput || !seen.insert(id).second || !partNodes.insert(id).second ||
                        (plugin ? next->describe().nodes.end()==std::find_if(next->describe().nodes.begin(),next->describe().nodes.end(),[&](const auto& n){return n.id==id && n.plugin.id==plugin;}) : next->host(id).outputPorts().size()<2))bad("invalid split node");
                    return id;};
                const bool joins=split.kind==Split::Kind::LeftRight || split.kind==Split::Kind::MidSide;
                split.splitter=own("splitter",split.kind==Split::Kind::Ports?nullptr:splitPlugin,split.kind!=Split::Kind::Copy);split.joiner=own("joiner",joinPlugin,joins);
                for(auto l:array(field(sp,"lanes"),16)){
                    fields(l,{"chain","zones","level","pan","mute","solo","port"});Lane lane;lane.chain=chain(field(l,"chain"));lane.zones=zonesFrom(field(l,"zones"));lane.port=lanePort(l,split.kind);
                    lane.level=number(field(l,"level"));lane.pan=number(field(l,"pan"));lane.mute=boolean(field(l,"mute"));lane.solo=boolean(field(l,"solo"));
                    if(lane.level<0 || lane.pan<-1 || lane.pan>1)bad("invalid lane level or pan");split.lanes.push_back(std::move(lane));}
                if(split.lanes.empty() || std::any_of(part.splits.begin(),part.splits.end(),[&](const Split& x){return x.id==split.id;}))bad("invalid or duplicate split");
                if((joins && split.lanes.size()!=2) || (split.kind==Split::Kind::Bands && (split.lanes.size()<2 || split.lanes.size()>4)))bad("wrong number of lanes for the split's kind");
                if(split.kind==Split::Kind::Ports)checkPorts(split,next->host(split.splitter).outputPorts());
                part.splits.push_back(std::move(split));
            }
            std::set<uint32_t> reached;
            std::function<void(const std::vector<NodeId>&)> reach=[&](const std::vector<NodeId>& c){for(const auto e:c)if(isSplit(e)){
                const auto it=std::find_if(part.splits.begin(),part.splits.end(),[&](const Split& x){return x.id==(e&~splitMark);});
                if(it==part.splits.end() || !reached.insert(it->id).second)bad("unknown or repeated split entry");for(const auto& l:it->lanes)reach(l.chain);}};
            reach(part.chain);
            if(reached.size()!=part.splits.size())bad("a split is not in the part's chain");
            part.bus=integer(field(p,"bus"));part.level=number(field(p,"level"));part.mute=boolean(field(p,"mute"));part.solo=boolean(field(p,"solo"));part.pan=number(field(p,"pan"));if(part.level<0 || part.pan<-1 || part.pan>1)bad("invalid part level or pan");
            for(auto s:array(field(p,"sends"),256)){fields(s,{"bus","level"});Send send{integer(field(s,"bus")),number(field(s,"level"))};if(send.level<0)bad("invalid send level");part.sends.push_back(send);}
            nextPart=std::max(nextPart,part.id+1);parts.push_back(std::move(part));
        }
        // Buses named by outputs and sends must be buses of this Performance, without loops.
        auto busOf=[&](uint32_t id)->const Part&{for(const auto& p:parts)if(p.id==id && p.input.kind==PartInput::Kind::Bus)return p;bad("unknown bus");};
        for(const auto& p:parts){if(p.bus)busOf(p.bus);for(const auto& s:p.sends)busOf(s.bus);}
        // One depth-first walk over the buses each part feeds, each part and send once: many paths through the same
        // buses take no longer than their sends (a walk of every path is exponential).
        {
            std::map<uint32_t,std::vector<uint32_t>> into;
            for(const auto& p:parts){auto& b=into[p.id];if(p.bus)b.push_back(p.bus);for(const auto& s:p.sends)b.push_back(s.bus);}
            std::map<uint32_t,char> state; // 1 on the walk's path, 2 done
            std::vector<std::pair<uint32_t,size_t>> path;
            for(const auto& [root,ignored]:into){
                if(state[root])continue;
                state[root]=1;path.push_back({root,0});
                while(!path.empty()){
                    const auto& below=into[path.back().first];
                    if(path.back().second<below.size()){
                        const auto j=below[path.back().second++];
                        if(state[j]==1)bad("a bus loops into itself");
                        if(!state[j]){state[j]=1;path.push_back({j,0});}
                        continue;}
                    state[path.back().first]=2;path.pop_back();}}
            if(busWays(parts)>busVisits)bad("a bus reaches other buses by more than 256 ways");
            if(splitPaths(parts,disabled,offModes)>splitVisits)bad("a part's splits make more than 4096 paths");
        }
        for(auto c:array(field(d,"wires"),Graph::maxAudioConnections)){
            Wire w;const auto kind=text(field(c,"kind")),owner=text(field(c,"owner"));
            if((kind!="audio" && kind!="notes") || (owner!="part" && owner!="user"))bad("invalid wire");
            if(owner=="part")fields(c,{"kind","owner","part","from","to","fromPort","toPort","channels","level","pan","mute","solo","zones","send","split","lane","fader","enabled"});
            else fields(c,{"kind","owner","from","to","fromPort","toPort","channels","level","pan","mute","solo","zones","send","split","lane","fader","enabled"});
            w.kind=kind=="audio"?WireKind::Audio:WireKind::Notes;w.owner=owner=="part"?WireOwner::Part:WireOwner::User;
            if(owner=="part"){w.part=integer(field(c,"part"));if(!partIds.count(w.part))bad("wire of an unknown part");}
            w.from=node(field(c,"from"));w.to=node(field(c,"to"));w.fromPort=integer(field(c,"fromPort"));w.toPort=integer(field(c,"toPort"));
            for(auto pair:array(field(c,"channels"),Graph::maxAudioChannels)){const auto ends=array(pair,2);if(ends.size()!=2)bad("invalid channel pair");w.channels.push_back({integer(ends[0],Graph::maxAudioChannels-1),integer(ends[1],Graph::maxAudioChannels-1)});}
            w.level=number(field(c,"level"));w.pan=number(field(c,"pan"));w.mute=boolean(field(c,"mute"));w.solo=boolean(field(c,"solo"));
            if(w.level<0 || w.pan<-1 || w.pan>1)bad("invalid wire level or pan");
            w.zones=zonesFrom(field(c,"zones"));if(w.kind==WireKind::Audio && !w.zones.empty())bad("audio wires have no zones");
            w.enabled=boolean(field(c,"enabled"));w.send=integer(field(c,"send"));w.split=integer(field(c,"split"));w.lane=integer(field(c,"lane"));if(w.split && w.owner!=WireOwner::Part)bad("only a part's wire joins a lane");w.fader=boolean(field(c,"fader"));if(w.fader && w.owner!=WireOwner::Part)bad("only a part's wire carries its fader");if(w.send && (w.owner!=WireOwner::Part || !std::any_of(parts.begin(),parts.end(),[&](const Part& p){return p.id==w.send;})))bad("a send wire of an unknown bus");
            wires.push_back(std::move(w));
        }
    }
    uint32_t nextWire=1;for(auto& w:wires)w.id=nextWire++;
    std::vector<Scene> scenes;std::vector<SceneParameter> untouched;uint32_t nextScene=1;std::set<uint32_t> sceneIds;
    {
        auto parameterAt=[&](V v){SceneParameter at{node(field(v,"node")),integer(field(v,"param"))};
            if(at.node==graphInput || at.node==graphOutput)bad("invalid scene parameter");
            const auto& all=next->host(at.node).parameters();if(std::none_of(all.begin(),all.end(),[&](const auto& p){return p.id==at.param;}))bad("unknown scene parameter");return at;};
        for(auto at:array(field(d,"sceneUntouched"),65536)){fields(at,{"node","param"});const auto p=parameterAt(at);if(std::find(untouched.begin(),untouched.end(),p)!=untouched.end())bad("duplicate untouched parameter");untouched.push_back(p);}
        for(auto s:array(field(d,"scenes"),256)){
            fields(s,{"id","name","scope","glide","curve","launch","off","offWires","parts","wires","values","controls","master","tempo","tempoLength","tempoCurve"});Scene scene;scene.id=newId(field(s,"id"));scene.name=text(field(s,"name"));
            sceneTransition(s,scene);
            if(!scene.id || !sceneIds.insert(scene.id).second)bad("invalid or duplicate scene");
            scene.scope=sceneScope(field(s,"scope"));
            for(auto n:array(field(s,"off"),256))scene.off.push_back(node(n));
            for(auto r:array(field(s,"offWires"),Graph::maxAudioConnections)){fields(r,{"kind","part","from","to","fromPort","toPort","send","split","lane","fader"});scene.offWires.push_back(wireRef(r,node));}
            for(auto p:array(field(s,"parts"),256)){
                fields(p,{"part","level","pan","mute","solo","sends","lanes","zones"});
                Scene::PartState st{integer(field(p,"part")),number(field(p,"level")),number(field(p,"pan")),boolean(field(p,"mute")),boolean(field(p,"solo")),{},{}};
                if(st.level<0 || st.pan<-1 || st.pan>1 || std::none_of(parts.begin(),parts.end(),[&](const Part& x){return x.id==st.part;}))bad("invalid scene part");
                for(auto x:array(field(p,"sends"),256)){fields(x,{"bus","level"});st.sends.push_back({integer(field(x,"bus")),number(field(x,"level"))});if(st.sends.back().level<0)bad("invalid scene send");}
                for(auto l:array(field(p,"lanes"),4096)){fields(l,{"split","lane","level","pan","mute","solo"});
                    Scene::LaneState lane{integer(field(l,"split")),integer(field(l,"lane")),number(field(l,"level")),number(field(l,"pan")),boolean(field(l,"mute")),boolean(field(l,"solo"))};
                    if(lane.level<0 || lane.pan<-1 || lane.pan>1)bad("invalid scene lane");st.lanes.push_back(lane);}
                if(member(p,"zones"))st.zones=zonesFrom(field(p,"zones"));
                scene.parts.push_back(std::move(st));}
            for(auto w:array(field(s,"wires"),Graph::maxAudioConnections)){
                fields(w,{"kind","part","from","to","fromPort","toPort","send","split","lane","fader","level","pan","mute","solo"});
                Scene::WireMix m{wireRef(w,node),number(field(w,"level")),number(field(w,"pan")),boolean(field(w,"mute")),boolean(field(w,"solo"))};
                if(m.level<0 || m.pan<-1 || m.pan>1)bad("invalid scene wire");scene.wires.push_back(m);}
            for(auto v:array(field(s,"values"),65536)){fields(v,{"node","param","value"});scene.values.push_back({parameterAt(v),number(field(v,"value"))});}
            for(auto c:array(field(s,"controls"),4096)){fields(c,{"control","value"});const auto v=number(field(c,"value"));if(v<0 || v>1)bad("invalid scene control value");scene.macros.push_back({integer(field(c,"control")),v});}
            std::tie(scene.masterLevel,scene.masterPan)=masterFrom(field(s,"master"));
            sceneTempo(s,scene);
            nextScene=std::max(nextScene,scene.id+1);scenes.push_back(std::move(scene));
        }
        const auto selected=integer(field(d,"scene"));if(selected && !sceneIds.count(selected))bad("unknown selected scene");
    }
    const auto selectedScene=integer(field(d,"scene"));
    uint32_t mappingScene=0; // the mappings off in the selected scene are off, when it sets them
    for(const auto& s:scenes)if(s.id==selectedScene && (s.scope&Scene::Mappings))mappingScene=s.id;
    std::vector<Macro> macros;uint32_t nextMacro=1;
    {
        std::set<uint32_t> macroIds;
        const auto list=array(field(d,"controls"),4096);
        for(auto m:list){const auto id=newId(field(m,"id"));if(!id || !macroIds.insert(id).second)bad("invalid or duplicate control");}
        for(auto m:list){
            fields(m,{"id","part","name","value","targets","source"});Macro macro;macro.id=integer(field(m,"id"));macro.part=integer(field(m,"part"));macro.name=text(field(m,"name"));macro.value=number(field(m,"value"));
            if(const V source=member(m,"source")){fields(source,{"node","lane"});macro.sourceNode=node(field(source,"node"));macro.sourceLane=integer(field(source,"lane"));if(macro.sourceNode==graphInput || macro.sourceNode==graphOutput)bad("invalid control source");}
            if(macro.part && std::none_of(parts.begin(),parts.end(),[&](const Part& p){return p.id==macro.part;}))bad("a control of an unknown part");
            if(macro.value<0 || macro.value>1)bad("invalid control value");
            for(auto t:array(field(m,"targets"),256)){
                MacroTarget target;const auto kind=text(field(t,"kind"));
                if(kind=="parameter"){fields(t,{"kind","node","param","start","end","curve","relative","base","offIn"});target.kind=MacroTarget::Kind::Parameter;target.node=node(field(t,"node"));target.param=integer(field(t,"param"));
                    if(target.node==graphInput || target.node==graphOutput)bad("invalid control target");const auto& all=next->host(target.node).parameters();
                    if(std::none_of(all.begin(),all.end(),[&](const auto& p){return p.id==target.param;}))bad("unknown control target parameter");}
                else if(kind=="partLevel" || kind=="partMute"){fields(t,{"kind","part","start","end","curve","relative","base","offIn"});target.kind=kind=="partLevel"?MacroTarget::Kind::PartLevel:MacroTarget::Kind::PartMute;target.part=integer(field(t,"part"));
                    if(std::none_of(parts.begin(),parts.end(),[&](const Part& p){return p.id==target.part;}))bad("control target of an unknown part");}
                else if(kind=="sendLevel"){fields(t,{"kind","part","bus","start","end","curve","relative","base","offIn"});target.kind=MacroTarget::Kind::SendLevel;target.part=integer(field(t,"part"));target.bus=integer(field(t,"bus"));
                    const auto p=std::find_if(parts.begin(),parts.end(),[&](const Part& x){return x.id==target.part;});
                    if(p==parts.end() || std::none_of(p->sends.begin(),p->sends.end(),[&](const Send& s){return s.bus==target.bus;}))bad("control target of an unknown send");
                    if(macro.part && macro.part!=target.part)bad("a part's control targets only its own sends");}
                else if(kind=="control"){fields(t,{"kind","control","start","end","curve","relative","base","offIn"});target.kind=MacroTarget::Kind::Macro;target.macro=integer(field(t,"control"));
                    if(!macroIds.count(target.macro))bad("control target of an unknown control");}
                else if(kind=="morph"){fields(t,{"kind","from","to","start","end","curve","relative","base","offIn"});target.kind=MacroTarget::Kind::Morph;target.sceneFrom=integer(field(t,"from"));target.sceneTo=integer(field(t,"to"));
                    if(macro.part || !sceneIds.count(target.sceneFrom) || !sceneIds.count(target.sceneTo) || target.sceneFrom==target.sceneTo)bad("a morph between unknown scenes");}
                else bad("invalid control target kind");
                if(!detail::curveFrom(field(t,"curve"),target))bad("invalid curve");
                target.start=number(field(t,"start"));target.end=number(field(t,"end"));target.relative=boolean(field(t,"relative"));target.base=number(field(t,"base"));
                for(auto id:array(field(t,"offIn"),256)){target.offIn.push_back(integer(id));if(!sceneIds.count(target.offIn.back()))bad("a mapping off in an unknown scene");}
                if(!(target.start>=-2 && target.start<=3 && target.end>=-2 && target.end<=3))bad("invalid control target range");
                macro.targets.push_back(target);
            }
            nextMacro=std::max(nextMacro,macro.id+1);macros.push_back(std::move(macro));
        }
        // The controls must not loop: one depth-first walk over the controls each targets, each control and target
        // once, so a hostile document's many paths through the same controls take no longer than its targets (a walk
        // of every path is exponential).
        {
            std::map<uint32_t,size_t> at;for(size_t i=0;i<macros.size();++i)at[macros[i].id]=i;
            std::vector<std::vector<size_t>> below(macros.size());
            for(size_t i=0;i<macros.size();++i)for(const auto& t:macros[i].targets)if(t.kind==MacroTarget::Kind::Macro)below[i].push_back(at.at(t.macro));
            std::vector<char> state(macros.size(),0); // 0 not reached, 1 on the walk's path, 2 done
            std::vector<std::pair<size_t,size_t>> path;
            for(size_t r=0;r<macros.size();++r){
                if(state[r])continue;
                state[r]=1;path.push_back({r,0});
                while(!path.empty()){
                    const size_t i=path.back().first;
                    if(path.back().second<below[i].size()){
                        const size_t j=below[i][path.back().second++];
                        if(state[j]==1)bad("controls loop");
                        if(!state[j]){state[j]=1;path.push_back({j,0});}
                        continue;}
                    state[i]=2; // every control below is done: no loop
                    path.pop_back();}}
            if(controlPaths(macros)>controlVisits)bad("a control reaches other controls by more than 4096 paths");
        }
        for(const auto& s:scenes)for(const auto& [m,v]:s.macros)if(!macroIds.count(m))bad("a scene value for an unknown control");
    }
    // Physical controls' overrides (RFC 0011), by the control's logical identity.
    std::vector<AssignmentOverride> assignments;
    for(auto a:array(field(d,"assignments"),4096)){
        AssignmentOverride o;o.control=text(field(a,"control"));const auto kind=text(field(a,"kind"));o.part=integer(field(a,"part"));if(const V f=member(a,"passes"))o.passes=boolean(f);
        if(!validPhysicalControl(o.control))bad("invalid physical control");
        if(o.part && (std::none_of(parts.begin(),parts.end(),[&](const Part& p){return p.id==o.part;}) || (kind!="parameter" && kind!="control")))bad("a part's assignment plays its own plugins and controls");
        if(kind=="parameter"){fields(a,{"control","kind","node","param","part","passes"});o.target.kind=Assignment::Kind::Parameter;o.target.node=node(field(a,"node"));o.target.param=integer(field(a,"param"));
            if(o.target.node==graphInput || o.target.node==graphOutput)bad("invalid assignment");const auto& all=next->host(o.target.node).parameters();
            if(std::none_of(all.begin(),all.end(),[&](const auto& p){return p.id==o.target.param;}))bad("unknown assigned parameter");}
        else{fields(a,{"control","kind","id","part","passes"});o.target.id=integer(field(a,"id"));
            if(kind=="control"){o.target.kind=Assignment::Kind::Control;if(std::none_of(macros.begin(),macros.end(),[&](const Macro& m){return m.id==o.target.id;}))bad("an assignment to an unknown control");}
            else if(kind=="partLevel" || kind=="partMute"){o.target.kind=kind=="partLevel"?Assignment::Kind::PartLevel:Assignment::Kind::PartMute;if(std::none_of(parts.begin(),parts.end(),[&](const Part& p){return p.id==o.target.id;}))bad("an assignment to an unknown part");}
            else if(kind=="scene"){o.target.kind=Assignment::Kind::Scene;if(o.target.id && !sceneIds.count(o.target.id))bad("an assignment to an unknown scene");}
            else if(kind=="panic"){o.target.kind=Assignment::Kind::Panic;if(o.target.id || !pressControl(o.control))bad("panic is a button's or footswitch's, with id 0");}
            else bad("invalid assignment kind");}
        // One assignment per control for a part's Sound; the Performance's may stack, each target once.
        if(std::any_of(assignments.begin(),assignments.end(),[&](const AssignmentOverride& x){return x.control==o.control && x.part==o.part && (o.part || x.target==o.target);}))bad("duplicate physical control");
        assignments.push_back(std::move(o));
    }
    std::vector<std::string> unlinked; // extra inputs the Performance unlinks: kept whether or not this device has them
    if(member(d,"unlinked"))for(auto u:array(field(d,"unlinked"),256)){
        auto name=text(u);
        if(!validPhysicalControl(name) || std::find(unlinked.begin(),unlinked.end(),name)!=unlinked.end())bad("invalid or duplicate unlinked control");
        unlinked.push_back(std::move(name));}
    std::sort(unlinked.begin(),unlinked.end());
    // The switches set not to latch (momentary), and the Performance's input settings: each stored only when not the default.
    std::vector<std::string> momentary;
    if(const V pc=member(d,"physicalControls")){
        if(pc->type!=json_type_object)bad("physicalControls is an object of controls");
        std::set<std::string> seen;
        for(auto* e=static_cast<const json_object_s*>(pc->payload)->start;e;e=e->next){
            std::string name(e->name->string,e->name->string_size);
            if(!validPhysicalControl(name) || !pressControl(name) || !seen.insert(name).second)bad("only a button:N or footswitch:N latches or not, once");
            fields(e->value,{"latch"});if(const V l=member(e->value,"latch");l && !boolean(l))momentary.push_back(std::move(name));}
        std::sort(momentary.begin(),momentary.end());}
    bool polyAftertouch=true; // poly, and controls on, unless the Performance says channel / off
    bool controls=true;
    if(const V in=member(d,"input")){fields(in,{"aftertouch","controls"});if(const V a=member(in,"aftertouch")){const auto mode=text(a);if(mode!="channel" && mode!="poly")bad("input.aftertouch is channel or poly");polyAftertouch=mode=="poly";}if(const V c=member(in,"controls"))controls=boolean(c);}
    std::set<std::pair<NodeId,uint32_t>> mappings;
    for(auto m:array(field(d,"mappings"),4096)){fields(m,{"from","lane","to","param"});const auto from=node(field(m,"from")),lane=integer(field(m,"lane"));if(!mappings.emplace(from,lane).second)bad("duplicate parameter mapping");next->mapParamTarget(from,lane,node(field(m,"to")),integer(field(m,"param")));}
    // Last, once the whole document has been read: the playing instances taken over get their state. A plugin that refuses
    // it, or whose state file is gone, stands in its place silent as one loaded fresh does (#331): the change opens, that
    // part failed and named, the rest plays.
    try{
        for(const auto& l:later){
            const V n=definitions.at(l.key);
            std::vector<NodeId> loaded;for(const auto& [id,x]:names)if(id!=l.runtime)loaded.push_back(id);
            const auto room=memoryRoom(*next,loaded);
            NodeId runtime=l.runtime;
            try{restoreOrStandIn(runtime,n,room,[&]{restoreTaken(runtime,n,room,l.free);},Instance::TakenInPlace);}
            catch(const std::exception& e){bad("cannot restore "+text(field(n,"name"))+" ("+text(field(field(n,"plugin"),"id"))+"): "+e.what());}
        }
    }catch(...){for(const auto& s:saved)putBack(s);throw;}
    for(const auto& s:saved)if(std::find(taken.begin(),taken.end(),s.node)==taken.end())putBack(s); // let go for a fresh one: it plays on
    auto prepared=std::make_unique<Prepared>(Prepared{root,stamp(root),std::move(next),pads,info,std::move(lock),tempo,clock=="internal"?Transport::ClockSource::Internal:Transport::ClockSource::MidiClock,
        std::move(disabled),std::move(offModes),std::move(names),std::move(wires),std::move(parts),nextPart,nextWire,std::move(scenes),std::move(untouched),nextScene,selectedScene,mappingScene,std::move(macros),nextMacro,std::move(assignments),key,master.first,master.second,std::move(roles),std::move(notices),std::move(taken),std::move(warm),std::move(origins),reused,kept,{}});
    prepared->itemChoices=std::move(itemChoices);
    prepared->unlinked=std::move(unlinked);prepared->momentary=std::move(momentary);prepared->polyAftertouch=polyAftertouch;prepared->controls=controls;
    prepared->beside=std::move(beside);prepared->claimed.contexts.swap(onPlaying.contexts);prepared->claimed.sounds.swap(onPlaying.sounds);prepared->held=std::move(held);
    // RFC 0025: the saved state each node opened with, which measure() ties to the key its figures are kept under (estimate).
    if(budget_.cpu>0)for(const auto& [k,n]:ids)if(n!=graphInput && n!=graphOutput)prepared->states[n]=stateDigest(root/"nodes"/k);
    stats.name=info.name;stats.reused=reused;stats.kept=kept;stats.loaded=pluginInstancesLoaded()-loads;
    stats.read=std::chrono::duration<double,std::milli>(std::chrono::steady_clock::now()-began).count();
    prepared->stats=stats;
    return prepared;
}

Session::Claimed::~Claimed() {
    // Prepared and never selected: nothing pins them, so they go at once.
    for(const auto& [host,id]:sounds)try{host->discardSound(id);}catch(const std::exception&){}
}

void Session::retireShared(const SoundContext& node) {
    const auto& host=node.engine()->host;
    if(!node.own())return; // the Default, or retired already
    // The Default on its channel and on any other selecting its sound (no other node's: each selects its
    // own; a first node that played alone selected its sound on every channel), so nothing pins it.
    try{uint32_t channels=0;
        for(const auto& c:host->soundContexts())if(c.id==node.own())channels|=c.selected_channels;
        for(int16_t ch=0;ch<16;++ch)if((channels>>ch&1) && !(node.engine()->channels>>ch&1 && ch!=node.channel()))host->selectSound(0,ch);}
    catch(const std::exception&){}
    retiringSounds_.push_back({host,{node.own()},0});
}

// Publishes a read Performance in place of the open one.
void Session::open(Prepared& p,bool seamless,bool fades,const std::set<NodeId>& released) {
    auto& next=p.next;auto& wires=p.wires;auto& disabled=p.disabled;
    // The instances it reused: session.status counts their late and silent blocks from here, as a fresh one's.
    std::vector<const PluginHost*> reused(p.warm.begin(),p.warm.end());for(const auto n:p.taken)reused.push_back(graph_.node(n).host.get());
    // A part's input wires hear the devices its selector chooses here (RFC 0012); files keep selectors, not sources.
    for(auto& w:wires)if(w.owner==WireOwner::Part && w.kind==WireKind::Notes && w.from==graphInput)
        for(const auto& own:p.parts)if(own.id==w.part){const auto part=[&]{auto q=own;q.input=inputFor(own,p.assignments);return q;}();if(!part.input.devices.empty() || part.input.maxNotes || part.input.reserve || part.input.priority || part.input.pedals || part.input.functions){
            // The file's zones (a lane's included) with this machine's sources and the part's note limit, one count across its lanes, reserve and priority.
            if(w.zones.empty())w.zones.emplace_back();
            const auto mask=resolveDevices(part.input.devices,hostStatus_.midiInputs);for(auto& z:w.zones){z.sources=mask;z.maxNotes=part.input.maxNotes;z.part=part.id;z.reserve=part.input.reserve;z.priority=part.input.priority;z.pedals=part.input.pedals;z.functions=part.input.functions;}}}
    // Seamless (RFC 0021): this Performance's plugins, and any still ringing out from the one
    // before, come along retiring: held notes play on until released and tails ring out, while
    // new notes go to the new Performance.
    // Unless the two together would not fit the budget (RFC 0025): then the change is a cut.
    std::set<NodeId> leaving;
    if(seamless){leaving=leaving_;for(const auto& [id,name]:nodes_)leaving.insert(id);for(const auto n:p.taken)leaving.erase(n);for(const auto n:released)leaving.erase(n);} // taken over: nothing rings on them; let go for it (faded first if they sounded)
    auto loaded=loaded_;for(const auto& [n,l]:p.loaded)loaded[n]=l;
    next->carryOver(graph_,leaving);
    compileWires(*next,wires,disabled,disabled,leaving,p.masterLevel,p.masterPan,p.offModes);next->setMidiTaps(midiTaps(*next,p.parts,wires));next->setHarmonies(harmonies(p.parts,p.key));auto rungOut=disabled;
    // An instance kept as it is (issue 330): the notes it holds go on through its node here, keeping their releases and pedal, cut or not.
    for(const auto& [was,now]:p.held)next->takeNotes(graph_,was,now);
    // An instance whose next sounds were prepared beside (RFC 0021): the notes it holds go on through
    // the incoming node, keeping their sound; a cut releases them.
    // Its outgoing sounds ring out through the outgoing chain, by the plugin's ring-out buffer.
    // Only one change's tail carries over: one still ringing out of it is cut at the cue (chokes).
    if(seamless)for(const auto& b:p.beside){next->takeNotes(graph_,b->was,b->now);
        // A way out of the outgoing chain into a plugin this Performance took over is left out: the others ring, said.
        // Said only when it sounds: an instrument silent three seconds (no note in it, asleep or quiet) gives up nothing to hear (issue 330).
        if(const auto lost=next->ringOut(graph_,b->was,b->now);lost && !graph_.silent(b->was,uint64_t(sampleRate_*3))){const auto n=nodes_.find(b->was);++ringOut_.partial;
            p.notices.push_back("the last Performance's notes ring out without part of their chain: "+(n==nodes_.end()?std::string("a plugin"):n->second)+" also played into a plugin this Performance took over");
            std::fprintf(stderr,"oscairn: %s\n",p.notices.back().c_str());}
        // Only one change's tail rings out: one a change before left ringing in this instance fades out in the plugin's choke time, said.
        if((b->chokes=graph_.ringOutRoutes(b->was)!=0)){++ringOut_.chokedOlder;const auto n=nodes_.find(b->was);
            p.notices.push_back("the notes still ringing from two Performances ago faded out at this change: "+(n==nodes_.end()?std::string("a plugin"):n->second)+" rings out one change's notes at a time");
            std::fprintf(stderr,"oscairn: %s\n",p.notices.back().c_str());}}
    // The outgoing nodes of shared engines it claimed select the Default at the cue, so new notes never
    // reach their sounds, which go once idle: their held notes keep their voices, and a cut drops them (RFC 0021).
    // Over the CPU budget with the memory there (Estimate::fades): what rings out reaches the outputs through the fade's live
    // gain, at 1 from the first block, which fade() takes to 0.
    // A change while one fades (never a fade itself, openPerformance): those keep fading (carryOver froze their routes again).
    if(fades){std::set<NodeId> ringing;for(const auto& b:p.beside)ringing.insert(b->now);
        graph_.setLiveGain(retiringSlot,1,false);fadingNodes_=leaving;next->fadeRoutes(fadingNodes_,ringing,retiringSlot);fadeChokes_=true;}
    else if(fading_){fadeChokes_=false;std::erase_if(fadingNodes_,[&](NodeId n){return !leaving.count(n);});next->fadeRoutes(fadingNodes_,{},retiringSlot);}
    std::vector<std::shared_ptr<PluginHost>> outgoingShared;
    {std::set<NodeId> outgoing(leaving_);for(const auto& [id,name]:nodes_)outgoing.insert(id);
        for(const auto n:outgoing)if(const auto c=std::dynamic_pointer_cast<SoundContext>(graph_.node(n).host))
            if(std::any_of(p.claimed.contexts.begin(),p.claimed.contexts.end(),[&](const auto& x){return x->engine()==c->engine();}))outgoingShared.push_back(c);}
    std::map<Address,double> observed;for(const auto& [id,name]:p.names)for(const auto& q:next->host(id).parameters())observed[{id,q.id}]=next->host(id).parameterValue(q.id);
    // Compilation and all allocating preparation precede publication. The audio thread
    // adopts at one boundary; old plans and their hosts are reclaimed by service().
    auto history=history_;
    // A resync for the values, and the graph itself changed: a graph.changed subscriber hears the load too.
    while(history.size()+2>historyCapacity)history.pop_front();
    history.push_back({sequence_+1,ChangeKind::Resync,0,0,0,false});history.push_back({sequence_+2,ChangeKind::Graph,0,0,0,false});
    next->setControlTargets(deliver(*next,p.macros,p.mappingScene)); // the lanes' controls (RFC 0011)
    graph_.publishReplacement(*next,[&]() noexcept {
        // Their channels select the incoming sounds, queued for the plugin's next block: the plan's first,
        // or the last before it if one runs between here and the hand-over.
        for(auto& b:p.beside){
            const auto& sel=b->selected;
            if(b->chokes)try{b->host->chokeRetiring();}catch(const std::exception&){} // before the selections: the sounds retiring now fade out
            try{if(std::all_of(sel.begin(),sel.end(),[&](uint32_t id){return id==sel[0];}))b->host->selectSound(sel[0],-1);
                else for(int16_t ch=0;ch<16;++ch)b->host->selectSound(sel[size_t(ch)],ch);}
            catch(const std::exception& e){std::fprintf(stderr,"oscairn: incoming sounds not selected: %s\n",e.what());}
            b->fresh.clear();}
        // Its nodes on the playing shared engines select their sounds on their own channels (RFC 0021).
        for(auto& c:p.claimed.contexts)try{if(!c->select())std::fprintf(stderr,"oscairn: an incoming shared sound not selected: the plugin's queue is full\n");}
            catch(const std::exception& e){std::fprintf(stderr,"oscairn: an incoming shared sound not selected: %s\n",e.what());}
        p.claimed.sounds.clear();
        nodes_.swap(p.names);stateOf_.swap(p.states);observed_.swap(observed);parts_.swap(p.parts);wires_.swap(wires);disabled_.swap(disabled);offModes_.swap(p.offModes);rungOut_.swap(rungOut);leaving_.swap(leaving);nextPart_=p.nextPart;nextWire_=p.nextWire;padMap_=p.pads;key_=p.key;masterLevel_=p.masterLevel;masterPan_=p.masterPan;roles_.swap(p.roles);itemChoices_.swap(p.itemChoices);pickers_.clear();choiceStates_.clear();modes_.clear();notices_.swap(p.notices);heldPads_={};scenes_.swap(p.scenes);untouched_.swap(p.untouched);scene_=p.selectedScene;mappingScene_=p.mappingScene;transition_.reset();pendingScene_.reset();nextScene_=p.nextScene;macros_.swap(p.macros);assignments_.swap(p.assignments);unlinked_=p.unlinked;syncUnlinked();momentary_=p.momentary;polyAftertouch_.store(p.polyAftertouch);controls_.store(p.controls);nextMacro_=p.nextMacro;edited_.clear();pending_.clear();commandCount_=0;outputDrops_.clear();parameterRevisions_.clear();valueRevisions_.clear();staged_=false;
        // The Performance's tempo is the default; with keep-tempo (issue #471) a switch keeps the tempo now.
        tempo_.store(keepTempo_ ? tempo_.load() : p.tempo);clockSource_.store(p.clock);playing_.store(false);loaded_.swap(loaded);reused_+=p.reused;keptStates_+=p.kept;
        ++revision_;sequence_+=2;history_.swap(history);
    });
    std::erase_if(loaded_,[&](const auto& l){return !graph_.contains(l.first);});
    std::erase_if(reusedBase_,[&](const auto& b){return std::none_of(nodes_.begin(),nodes_.end(),[&](const auto& n){return &graph_.host(n.first)==b.first;});});
    for(const auto* h:reused)reusedBase_[h]=h->statistics();
    // The outgoing sounds ring out, then go (retireSounds).
    // Those an earlier change left keep their routes, now the incoming node's from channels 2 and 3.
    for(auto& b:p.beside)if(b->chokes)for(auto& r:retiringSounds_)if(r.node==b->was){if(r.older)r.node=0;else{r.node=b->now;r.older=true;}}
    for(auto& b:p.beside)if(!b->old.empty() || graph_.ringOutRoutes(b->now))retiringSounds_.push_back({b->host,std::move(b->old),b->now});
    beside_+=p.beside.size();
    if(fades)fading_=framesProcessed_.load(std::memory_order_relaxed);
    for(const auto& c:outgoingShared)retireShared(dynamic_cast<const SoundContext&>(*c));
    // Its levels start at its own, as in a new Session, not ramp from the last Performance's (whose
    // routes ringing out have theirs frozen): every slot given afresh, the master's too.
    faderSlots_.clear();panSlots_.clear();sendSlots_.clear();freshSlots_.insert(std::begin(masterSlots),std::end(masterSlots));
    // Its parts' faders as live gains (RFC 0011's instant controls): the wires are built again
    // aside to work out which faders scale each, the wires read from the file keep everything
    // else, and they are compiled again with the slots.
    try{
        auto read=wires_;const auto next=nextWire_;buildParts();
        for(auto& w:read)for(const auto& b:wires_)
            if(w.owner==WireOwner::Part && b.owner==WireOwner::Part && w.part==b.part && w.kind==b.kind && w.from==b.from && w.to==b.to && w.fromPort==b.fromPort && w.toPort==b.toPort &&
               w.send==b.send && w.split==b.split && w.lane==b.lane && w.fader==b.fader){w.faders=b.faders;w.fixed=b.fixed;w.unsent=b.unsent;w.fixedMute=b.fixedMute;w.live=b.live;break;}
        wires_.swap(read);nextWire_=next;syncWires();graph_.commit();staged_=false;
    }catch(const std::exception&){}
    info_=p.info;
    lock_=std::move(p.lock);
    clearHistory(); // undo does not reach back into another Performance
    controllers_->opened();
    noteBases();
    settleLanes(std::vector<Macro>(macros_));
}

// Saving never captures modulation (RFC 0011): a lane's absolute targets, saved wherever the lane
// had them, load where the controls' own values put them, and the lane drives them again; the
// controls' relative targets modulate again from their saved values.
void Session::settleLanes(const std::vector<Macro>& arriving) {
    deliver(graph_,macros_,mappingScene_);
    for(const auto& m:arriving)if(m.sourceNode){try{Quiet quiet(*this);settle(m.id);}catch(const std::exception&){}}
    syncModulation();
}

// A plugin into a lock being written: this platform's build by its digest (once per build) where
// it loaded, else what the documents loaded said; other platforms' builds as they said.
void Session::lockPlugin(std::vector<LockEntry>& lock,const std::string& format,const std::string& id,const std::string& version,const std::string& path,bool standIn) {
    if(std::any_of(lock.begin(),lock.end(),[&](const LockEntry& l){return l.format==format && l.id==id && l.version==version;}))return;
    const auto here=platform();
    const auto digest=standIn?std::string():buildDigest(path,true);
    for(const auto& l:lock_)if(l.format==format && l.id==id && l.version==version && (l.platform!=here || digest.empty()))lock.push_back(l);
    if(!digest.empty())lock.push_back({format,id,version,here,digest});
}

void Session::addedBuild(const std::string& path){
    std::error_code e;const auto at=fs::weakly_canonical(path,e);if(e)return;
    std::lock_guard lock(addedMutex);addedBuilds.insert(at);addedBuilds.insert(written(path));
}
// Native code is never loaded from a path a document names (RFC 0006): a content-only library or a drive could carry it.
// Placed by its written form first: a path anywhere else (a network share, a stale mount) is never touched, nor asked whether it exists.
fs::path Session::savedBuild(const std::string& hint) const {
    const auto plain=written(hint);
    if(!plain.is_absolute())return {};
    auto added=[](const fs::path& at){std::lock_guard lock(addedMutex);return addedBuilds.count(at)>0;}; // the caller's own choice
    if(!added(plain) && !buildPlace(plain,bundledPlugins_))return {};
    std::error_code e;const auto at=fs::weakly_canonical(plain,e);if(e || !fs::exists(at,e))return {};
    return added(at) || buildPlace(at,bundledPlugins_)?at:fs::path(); // where it really is (a link inside may lead out)
}
std::string Session::buildDigest(const std::string& path,bool fresh) const {
    auto& known=digests_[path];
    const auto now=std::chrono::steady_clock::now();
    if(!fresh && !known.digest.empty() && now-known.checked<std::chrono::seconds(1))return known.digest;
    known.checked=now;
    std::error_code e;
    if(!fs::exists(path,e))return known.digest={};
    // Again once it is rebuilt: the newest write to it, or to anything in its bundle.
    auto newest=fs::last_write_time(path,e);
    if(fs::is_directory(path,e))for(const auto& f:fs::recursive_directory_iterator(path,e))newest=std::max(newest,f.last_write_time(e));
    if(known.digest.empty() || known.newest!=newest){known.newest=newest;known.digest.clear();try{known.digest=bundleDigest(path);}catch(const std::exception&){}}
    return known.digest;
}

void Session::mergeLock(const std::vector<LockEntry>& more) {
    for(const auto& l:more)
        if(std::none_of(lock_.begin(),lock_.end(),[&](const LockEntry& x){return x.format==l.format && x.id==l.id && x.version==l.version && x.platform==l.platform;}))lock_.push_back(l);
}

NodeId Session::adopt(const std::string& name,std::shared_ptr<PluginHost> host) {
    const auto id=graph_.add(std::move(host));
    nodes_.emplace(id,name);
    for(const auto& p:graph_.host(id).parameters())observed_[{id,p.id}]=graph_.host(id).parameterValue(p.id);
    staged_=true;
    return id;
}

// Adds a document's plugins (all, or those keyed in `keep` and the engines they share), with
// their saved state, roots before the effect contexts sharing their engines; names that are
// taken get the next number. Every asset must resolve first. On failure nothing stays added.
std::map<std::string,NodeId> Session::addNodes(const json_value_s* document,const fs::path& root,std::vector<NodeId>& added,const std::set<std::string>* only) {
    const auto nodes=array(field(document,"nodes"),256);
    notices_.clear(); // a Sound's or an import's notices take the place of the last ones
    auto refs=parameterRefs(document);
    std::set<std::string> keep;
    if(only){keep=*only;for(auto node:nodes){const auto key=text(field(node,"key"));if(keep.count(key))keep.insert(text(field(node,"engine")));}}
    if(!savedItemDependencies(document).empty())for(auto& notice:itemLoadNotices(document,library().allItems(),only?&keep:nullptr))notices_.push_back(std::move(notice));
    auto wanted=[&](V node){return !only || keep.count(text(field(node,"key")))!=0;};
    for(auto node:nodes)if(wanted(node) && member(node,"assets"))for(auto a:array(field(node,"assets"),65536)){
        fields(a,{"library","path","sha256","optional"});
        assets::Ref ref{text(field(a,"library")),text(field(a,"path")),text(field(a,"sha256"))};
        const bool optional=member(a,"optional") && boolean(field(a,"optional"));
        if(itemDependency(ref.library,ref.path,ref.sha256,optional))continue; // the load rule reports model items
        try{assets_.resolve(ref);}catch(const std::exception& e){
            if(optional){notices_.push_back(text(field(node,"name"))+": optional "+ref.path+" unavailable, so it plays without it: "+e.what());continue;}
            bad("missing sound asset: "+std::string(e.what()));}}
    std::map<std::string,NodeId> ids;
    const auto wireList=array(field(document,"wires"),Graph::maxAudioConnections);
    auto offMain=[&](V node,const std::string& key){ // an audio wire from another of its outputs than the main one
        const auto outs=array(field(node,"outputs"),Graph::maxAudioChannels);
        for(auto w:wireList)if(text(field(w,"kind"))=="audio" && text(field(w,"from"))==key &&
            std::none_of(outs.begin(),outs.end(),[&](V p){return integer(field(p,"id"))==integer(field(w,"fromPort")) && (integer(field(p,"flags"))&CLAP_AUDIO_PORT_IS_MAIN);}))return true;
        return false;};
    auto unique=[&](const std::string& name){return name.empty()?name:nextFree(name,[&](const std::string& n){return std::any_of(nodes_.begin(),nodes_.end(),[&](const auto& x){return x.second==n;});});};
    // RFC 0045's plugin groups: each plugin placed with those its audio would be rendered with, so a policy grouping
    // them (compute.workers) puts them in one process.
    auto placed=documentPlacement(nodes,wireList);
    try{
        for(bool siblings:{false,true})for(auto node:nodes){
            if(!wanted(node))continue;
            fields(node,{"key","name","plugin","engine","inputs","outputs","noteInputs","noteOutputs","assets","enabled","role","sound","itemChoices"});
            const auto key=text(field(node,"key")),engine=text(field(node,"engine"));if((key!=engine)!=siblings)continue;
            const PlacementScope placement(placed[key]);
            if(key.size()<6 || key.size()>12 || key.substr(0,5)!="node-" || ids.count(key))bad("invalid or duplicate node key");
            const auto plugin=field(node,"plugin");fields(plugin,{"format","id","version","pathHint"});
            const auto id=text(field(plugin,"id")),name=text(field(node,"name"));
            NodeId runtime;
            const auto snapshot=root/"nodes"/key;
            const auto shared=soundOf(node); // RFC 0021 slice 3
            // Formed on their own, with sharing asked for (RFC 0045): a node saved alone whose plugin plays here on an
            // instance that can share plays a sound of it (one playing alone becomes its engine's first node).
            std::shared_ptr<SoundContext> joined;
            if(sharesParts() && !siblings && !shared && std::none_of(nodes.begin(),nodes.end(),[&](V n){return text(field(n,"key"))!=key && text(field(n,"engine"))==key;}) && !offMain(node,key))
                for(const auto& [n,x]:nodes_){
                    const auto host=graph_.node(n).host;const auto* c=dynamic_cast<const SoundContext*>(host.get());
                    const auto& d=host->descriptor();if(d.id!=id || d.path!=text(field(plugin,"pathHint")) || d.version!=text(field(plugin,"version")))continue;
                    const auto e=c?c->engine():[&]{const auto t=SoundContext::lead(host);return t && SoundContext::room(*t)?lead(n):nullptr;}();
                    if(e && (joined=joinEngine(e,snapshot,false,memoryRoom())))break;}
            if(siblings){if(!ids.count(engine))bad("missing shared engine root");
                try{runtime=shared?adopt(unique(name),savedSound(node,snapshot,nullptr,&graph_.host(ids.at(engine)))):addEffectContext(unique(name),ids.at(engine));}
                catch(const std::exception& e){if(memoryRefusal(e))throw;runtime=adopt(unique(name),standIn(node,bundledPlugins_,snapshot,refs[key],std::string("its shared engine is not here: ")+e.what()));}}
            else if(joined)runtime=adopt(unique(name),joined);
            else runtime=resolvePlugin(node,savedBuild(text(field(plugin,"pathHint"))),snapshot,refs[key],bundledPlugins_,[&](const std::string& p,const std::string& i){return addInstance(unique(name),p,i);},[&](NodeId n){dropNode(n);},
                                       [&](NodeId n){return graph_.host(n).descriptor().version;},[&](std::shared_ptr<PluginHost> h){return adopt(unique(name),std::move(h));});
            added.push_back(runtime);
            if(graph_.host(runtime).descriptor().id!=id)bad("saved plugin does not match the loaded plugin: "+name);
            std::vector<NodeId> others;for(const auto& [n,x]:nodes_)if(n!=runtime)others.push_back(n);
            const auto room=memoryRoom(graph_,others); // RFC 0025: its saved state may declare what the budget leaves
            const auto host=graph_.node(runtime).host;
            if(room)host->setMemoryRoom(room);
            try{
                if(joined){}
                else if(!shared || (!dynamic_cast<const SoundContext*>(host.get()) && SoundContext::busParameter(*host)==CLAP_INVALID_ID))host->loadSnapshot((root/"nodes"/key).string()); // a stand-in, as saved
                else if(!siblings)graph_.share(runtime,savedSound(node,snapshot,host,nullptr));
            }catch(...){if(room)host->setMemoryRoom(0);throw;}
            if(room)host->setMemoryRoom(0);
            auto& h=joined?*joined->engine()->host:graph_.host(runtime); // a node saved alone: its plugin's ports
            checkPorts(field(node,"inputs"),h.inputPorts());checkPorts(field(node,"outputs"),h.outputPorts());
            if(integer(field(node,"noteInputs"),16)!=h.noteInputPorts() || integer(field(node,"noteOutputs"),16)!=h.noteOutputPorts())bad("note port layout changed: "+name);
            for(const auto& p:graph_.host(runtime).parameters())observed_[{runtime,p.id}]=graph_.host(runtime).parameterValue(p.id);
            if(!boolean(field(node,"enabled"))){disabled_.insert(runtime);rungOut_.insert(runtime);} // off, and never sounded here
            if(const auto mode=member(node,"offMode")){const auto m=text(mode);if(!validOffMode(m))bad("invalid off mode");offModes_[runtime]=offModeNamed(m);}
            if(const auto role=roleFrom(node);!role.empty())roles_[runtime]=role;
            if(auto c=itemChoicesOf(node);!c.empty())itemChoices_[runtime]=std::move(c);
            ids.emplace(key,runtime);
        }
    }catch(...){for(const auto n:added)dropNode(n);added.clear();graph_.commit();staged_=false;throw;}
    return ids;
}

// A Sound into a part (RFC 0021): its nodes are added with their saved state, the part's old
// nodes go with every wire, mapping, scene value and control target on them, and the part keeps
// its seat (input, output, sends, fader). The part's own controls are replaced by the Sound's; a
// Performance control that targeted one moves to the Sound's control of the same name. One undoable step; notes
// playing in the part are cut. Returns what could not be kept.
std::vector<std::string> Session::loadSoundInto(uint32_t partId,const fs::path& folder) {
    if(staged_)bad("commit staged graph edits before loading a Sound");
    record(); // an edit waiting for its step comes first
    findPart(partId);
    const auto root=fs::canonical(folder);validateTree(root);
    const auto bytes=state_files::read(root/"sound.json",4*1024*1024);
    if(const auto error=detail::jsonPreflight({reinterpret_cast<const char*>(bytes.data()),bytes.size()},32);!error.empty())bad(std::string(error));
    const std::unique_ptr<json_value_s,decltype(&std::free)> doc{json_parse(bytes.data(),bytes.size()),&std::free};
    V d=doc.get();if(!d)bad("invalid JSON");
    fields(d,{"format","version","info","libraries","dependencies","nodes","wires","part","mappings","controls","assignments","lock"});
    mergeLock(readLock(d)); // its plugins' builds, for saving the Performance it joins
    if(text(field(d,"format"))!="oscairn.sound" || integer(field(d,"version"))!=9)bad("not a version 9 Sound");
    checkItemDependencies(d);
    fields(field(d,"info"),{"id","name","description","tags","color","revision","parent","hash","origin"});
    const auto info=readInfo(root/"sound.json","oscairn.sound");
    std::vector<NodeId> added;
    auto ids=addNodes(d,root,added,nullptr);
    std::vector<std::string> flagged;
    try{
        auto node=[&](V v){const auto key=text(v);const auto it=ids.find(key);if(it==ids.end())bad("unknown node reference "+key);return it->second;};
        // The chain and its splits, by the Sound's keys.
        const auto sp=field(d,"part");fields(sp,{"chain","splits"});
        std::function<std::vector<NodeId>(V)> chain=[&](V list){std::vector<NodeId> out;for(auto n:array(list,256)){
            if(n->type==json_type_object){fields(n,{"split"});const auto x=integer(field(n,"split"));if(!x || x>=splitMark)bad("invalid split entry");out.push_back(splitMark|x);}
            else out.push_back(node(n));}return out;};
        Part sound;sound.chain=chain(field(sp,"chain"));
        for(auto x:array(field(sp,"splits"),256)){
            fields(x,{"id","kind","splitter","joiner","lanes"});Split split;split.id=integer(field(x,"id"));
            split.kind=Split::Kind(named(splitKinds,text(field(x,"kind")),"invalid split kind"));
            for(auto [name,at]:{std::pair{"splitter",&split.splitter},std::pair{"joiner",&split.joiner}}){const auto v=field(x,name);*at=v->type==json_type_null?0:node(v);}
            for(auto l:array(field(x,"lanes"),16)){
                fields(l,{"chain","zones","level","pan","mute","solo","port"});Lane lane;lane.chain=chain(field(l,"chain"));lane.zones=zonesFrom(field(l,"zones"));lane.port=lanePort(l,split.kind);
                lane.level=number(field(l,"level"));lane.pan=number(field(l,"pan"));lane.mute=boolean(field(l,"mute"));lane.solo=boolean(field(l,"solo"));
                if(lane.level<0 || lane.pan<-1 || lane.pan>1)bad("invalid lane level or pan");split.lanes.push_back(std::move(lane));}
            if(split.kind==Split::Kind::Ports){if(!split.splitter)bad("a split is missing its nodes");checkPorts(split,graph_.host(split.splitter).outputPorts());}
            sound.splits.push_back(std::move(split));
        }
        if(nodesOf(sound).size()!=added.size())bad("every node of a Sound is in its part, once");
        if(splitPaths({sound},disabled_,offModes_)>splitVisits)bad("a part's splits make more than 4096 paths");
        // Its wires: user wires as they were; its part wires' Mix, for the rebuilt ones to take.
        std::vector<Wire> users,mixes;
        for(auto c:array(field(d,"wires"),Graph::maxAudioConnections)){
            const auto owner=text(field(c,"owner"));Wire w;
            w.kind=text(field(c,"kind"))=="audio"?WireKind::Audio:WireKind::Notes;w.owner=owner=="part"?WireOwner::Part:WireOwner::User;
            w.from=node(field(c,"from"));w.to=node(field(c,"to"));w.fromPort=integer(field(c,"fromPort"));w.toPort=integer(field(c,"toPort"));
            for(auto pair:array(field(c,"channels"),Graph::maxAudioChannels)){const auto ends=array(pair,2);if(ends.size()!=2)bad("invalid channel pair");w.channels.push_back({integer(ends[0],Graph::maxAudioChannels-1),integer(ends[1],Graph::maxAudioChannels-1)});}
            w.level=number(field(c,"level"));w.pan=number(field(c,"pan"));w.mute=boolean(field(c,"mute"));w.solo=boolean(field(c,"solo"));
            if(w.level<0 || w.pan<-1 || w.pan>1)bad("invalid wire level or pan");
            w.zones=zonesFrom(field(c,"zones"));w.enabled=boolean(field(c,"enabled"));
            (w.owner==WireOwner::User?users:mixes).push_back(std::move(w));
        }
        // The Sound's controls, numbered after this Performance's; parsed before anything changes.
        std::map<uint32_t,uint32_t> controlIds;std::vector<Macro> arriving;
        const auto list=array(field(d,"controls"),4096);
        for(auto m:list)controlIds[integer(field(m,"id"))]=nextMacro_++;
        for(auto m:list){
            fields(m,{"id","part","name","value","targets","source"});Macro macro;macro.id=controlIds.at(integer(field(m,"id")));macro.part=partId;macro.name=text(field(m,"name"));macro.value=number(field(m,"value"));
            if(const V source=member(m,"source")){fields(source,{"node","lane"});macro.sourceNode=node(field(source,"node"));macro.sourceLane=integer(field(source,"lane"));}
            if(macro.value<0 || macro.value>1)bad("invalid control value");
            for(auto t:array(field(m,"targets"),256)){
                MacroTarget target;const auto kind=text(field(t,"kind"));
                if(kind=="parameter"){target.kind=MacroTarget::Kind::Parameter;target.node=node(field(t,"node"));target.param=integer(field(t,"param"));}
                else if(kind=="control"){target.kind=MacroTarget::Kind::Macro;const auto it=controlIds.find(integer(field(t,"control")));if(it==controlIds.end())bad("control target of an unknown control");target.macro=it->second;}
                else bad("a Sound's control targets only its own plugins and controls");
                if(!detail::curveFrom(field(t,"curve"),target))bad("invalid curve");
                target.start=number(field(t,"start"));target.end=number(field(t,"end"));target.relative=boolean(field(t,"relative"));target.base=number(field(t,"base"));
                macro.targets.push_back(target);
            }
            arriving.push_back(std::move(macro));
        }
        std::vector<AssignmentOverride> owned; // its own physical-control assignments, for this part
        for(auto a:array(field(d,"assignments"),4096)){
            AssignmentOverride o;o.part=partId;o.control=text(field(a,"control"));const auto kind=text(field(a,"kind"));if(const V f=member(a,"passes"))o.passes=boolean(f);
            if(!validPhysicalControl(o.control) || std::any_of(owned.begin(),owned.end(),[&](const AssignmentOverride& x){return x.control==o.control;}))bad("invalid or duplicate physical control");
            if(kind=="parameter"){fields(a,{"control","kind","node","param","passes"});o.target.kind=Assignment::Kind::Parameter;o.target.node=node(field(a,"node"));o.target.param=integer(field(a,"param"));
                const auto& all=graph_.host(o.target.node).parameters();if(std::none_of(all.begin(),all.end(),[&](const auto& q){return q.id==o.target.param;}))bad("unknown assigned parameter");}
            else if(kind=="control"){fields(a,{"control","kind","id","passes"});o.target.kind=Assignment::Kind::Control;const auto it=controlIds.find(integer(field(a,"id")));if(it==controlIds.end())bad("an assignment to an unknown control");o.target.id=it->second;}
            else bad("a Sound's assignment plays its own plugins and controls");
            owned.push_back(std::move(o));}
        std::vector<Graph::Mapping> mappings;
        for(auto m:array(field(d,"mappings"),4096)){
            fields(m,{"from","lane","to","param"});Graph::Mapping x;x.source=node(field(m,"from"));x.lane=integer(field(m,"lane"));x.target=node(field(m,"to"));x.param=integer(field(m,"param"));
            const auto& all=graph_.host(x.target).parameters();if(std::none_of(all.begin(),all.end(),[&](const auto& q){return q.id==x.param;}))bad("unknown mapped parameter");
            mappings.push_back(x);}
        for(const auto& m:arriving)for(const auto& t:m.targets)if(t.kind==MacroTarget::Kind::Parameter){
            const auto& all=graph_.host(t.node).parameters();if(std::none_of(all.begin(),all.end(),[&](const auto& q){return q.id==t.param;}))bad("unknown control target parameter");}
        auto& part=findPart(partId);
        const auto old=nodesOf(part);
        std::set<uint32_t> oldControls;for(const auto& m:macros_)if(m.part==partId)oldControls.insert(m.id);
        {
            // The controls as they will be (below: the part's old ones go, a target on one moves to the Sound's by its
            // name), checked as an edit is.
            std::vector<Macro> next;
            for(auto m:macros_){
                if(oldControls.count(m.id))continue;
                for(auto& t:m.targets)if(t.kind==MacroTarget::Kind::Macro && oldControls.count(t.macro)){
                    const auto name=findMacro(t.macro).name;
                    const auto same=std::find_if(arriving.begin(),arriving.end(),[&](const Macro& a){return a.name==name;});
                    t.macro=same==arriving.end()?0:same->id;}
                next.push_back(std::move(m));}
            next.insert(next.end(),arriving.begin(),arriving.end());
            if(controlPaths(next)>controlVisits)bad("a control reaches other controls by more than 4096 paths");
        }
        // As editWires: if the new wiring does not compile, the parts and wires return to how they were.
        auto partsBefore=parts_;auto wiresBefore=wires_;
        try{
            for(const auto& w:wires_)if(w.owner==WireOwner::User && (old.count(w.from)!=old.count(w.to)))
                flagged.push_back("the wire from "+(nodes_.count(w.from)?nodes_.at(w.from):std::string("the input"))+" to "+(nodes_.count(w.to)?nodes_.at(w.to):std::string("the output"))+" was removed");
            std::erase_if(wires_,[&](const Wire& w){return old.count(w.from) || old.count(w.to);});
            auto& p=findPart(partId);p.chain=sound.chain;p.splits=sound.splits;
            for(auto w:users){w.id=nextWire_++;wires_.push_back(std::move(w));}
            buildParts(); // a bus's senders now feed the new chain
            for(auto& w:wires_)if(w.owner==WireOwner::Part && w.part==partId)
                for(const auto& m:mixes)if(m.kind==w.kind && m.from==w.from && m.to==w.to && m.fromPort==w.fromPort && m.toPort==w.toPort){w.level=m.level;w.pan=m.pan;w.mute=m.mute;w.solo=m.solo;w.enabled=m.enabled;break;}
            syncWires();
        }catch(...){parts_.swap(partsBefore);wires_.swap(wiresBefore);syncWires();flagged.clear();throw;}
        for(const auto n:old)dropNode(n);
        for(const auto& m:mappings)graph_.mapParamTarget(m.source,m.lane,m.target,m.param);
        // What scenes hold of the old nodes goes.
        for(auto& scene:scenes_){
            auto gone=[&](const WireRef& r){return old.count(r.from) || old.count(r.to);};
            std::erase_if(scene.values,[&](const Scene::Value& v){return old.count(v.at.node)!=0;});
            std::erase_if(scene.off,[&](NodeId n){return old.count(n)!=0;});
            std::erase_if(scene.offWires,gone);std::erase_if(scene.wires,[&](const Scene::WireMix& m){return gone(m.wire);});}
        std::erase_if(untouched_,[&](const SceneParameter& at){return old.count(at.node)!=0;});
        std::map<uint32_t,std::string> leaving;for(const auto& m:macros_)if(oldControls.count(m.id))leaving[m.id]=m.name;
        std::erase_if(macros_,[&](const Macro& m){return oldControls.count(m.id)!=0;});
        for(auto& m:macros_){
            std::erase_if(m.targets,[&](MacroTarget& t){
                if(t.kind==MacroTarget::Kind::Parameter && old.count(t.node)){flagged.push_back(m.name+": a target on the old plugins was removed");return true;}
                if(t.kind!=MacroTarget::Kind::Macro || !leaving.count(t.macro))return false;
                const auto same=std::find_if(arriving.begin(),arriving.end(),[&](const Macro& a){return a.name==leaving.at(t.macro);});
                if(same==arriving.end()){flagged.push_back(m.name+": its target "+leaving.at(t.macro)+" is not in the Sound and was removed");return true;}
                t.macro=same->id;return false;});
        }
        for(auto& scene:scenes_)for(auto& [id,value]:scene.macros)if(leaving.count(id)){
            const auto same=std::find_if(arriving.begin(),arriving.end(),[&](const Macro& a){return a.name==leaving.at(id);});
            id=same==arriving.end()?0:same->id;}
        for(auto& scene:scenes_)std::erase_if(scene.macros,[](const auto& v){return v.first==0;});
        macros_.insert(macros_.end(),arriving.begin(),arriving.end());
        noteBases();
        settleLanes(arriving);
        std::erase_if(assignments_,[&](const AssignmentOverride& o){return o.part==partId;});
        assignments_.insert(assignments_.end(),owned.begin(),owned.end());
        auto& loaded=findPart(partId);loaded.name=info.name;
        loaded.from={info.id,info.revision,info.name,false};
    }catch(...){
        // Everything that can fail comes before the old part changes: take the additions back.
        for(const auto n:added)if(graph_.contains(n)){std::erase_if(wires_,[&](const Wire& w){return w.from==n || w.to==n;});dropNode(n);}
        throw;
    }
    loading_.insert(partId);
    try{commit();}catch(...){loading_.erase(partId);throw;} // one step to undo
    loading_.erase(partId);
    return flagged;
}

Control::SoundSaved Session::savePartAsSound(uint32_t partId,const std::string& name,bool asNew) {
    auto& l=library();
    const auto& part=findPart(partId);
    if(name.size()>256 || name.find('\0')!=std::string::npos)bad("invalid Sound name");
    // Save writes over the Sound the part came from, as its next revision; Save As New, or a
    // part from no Sound (or one no longer in the library), makes a new one.
    const auto* item=asNew || part.from.sound.empty()?nullptr:l.find(part.from.sound);
    if(item && (item->kind!="sound" || !item->library.empty()))item=nullptr; // nothing saves over a locked library's Sound: Save is Save As New
    PerformanceInfo info;
    if(item){info=readInfo(fs::path(item->path)/"sound.json","oscairn.sound");info.revision=part.from.revision;}
    if(!name.empty())info.name=name;
    if(info.name.empty())info.name=part.name;
    SoundSaved saved;
    PerformanceInfo written;
    if(!item){
        const auto folder=l.newFolder(info.name,"sound");
        fs::create_directories(folder.parent_path());
        written=writeDocument(folder.string(),info,&part,&saved.left);
    }else{
        const fs::path folder=item->path;
        const auto fresh=folder.parent_path()/("."+folder.filename().string()+".new"),old=folder.parent_path()/("."+folder.filename().string()+".old");
        fs::remove_all(fresh);fs::remove_all(old);
        written=writeDocument(fresh.string(),info,&part,&saved.left);
        fs::rename(folder,old);fs::rename(fresh,folder);fs::remove_all(old);
    }
    l.rescan();
    saved.id=written.id;saved.revision=written.revision;
    {
        Quiet quiet(*this); // where the part came from changes, but saving is not an edit
        findPart(partId).from={written.id,written.revision,written.name,false};
    }
    ++revision_;publish(ChangeKind::Graph); // clients see where the part comes from now
    return saved;
}

std::vector<std::string> Session::loadSound(uint32_t partId,const std::string& id) {
    auto& l=library();
    const auto* item=l.find(id);
    if(!item || item->kind!="sound")bad("no such Sound in the library");
    const auto path=item->path;
    auto flagged=loadSoundInto(partId,path);
    l.used(id);
    return flagged;
}

uint32_t Session::partFromSound(const std::string& id) {
    auto& l=library();
    const auto* item=l.find(id);
    if(!item || item->kind!="sound")bad("no such Sound in the library");
    const auto name=item->name;
    Together one(*this,"Add "+name);
    const auto part=addPart(name,{},std::nullopt);commit();
    try{loadSound(part,id);}catch(...){removePart(part);commit();throw;}
    return part;
}

Control::PerformanceContents Session::performanceContents(const std::string& directory) {
    if(directory.empty() || directory.find('\0')!=std::string::npos)bad("invalid directory");
    const auto doc=document(fs::canonical(directory));V d=doc.get();
    if(text(field(d,"format"))!="oscairn.performance" || integer(field(d,"version"))!=14)bad("unsupported format version");
    checkItemDependencies(d);
    PerformanceContents out;
    for(auto p:array(field(d,"parts"),256))out.parts.push_back({integer(field(p,"id")),text(field(p,"name")),text(field(field(p,"input"),"kind"))=="bus"});
    for(auto s:array(field(d,"scenes"),256))out.scenes.push_back({integer(field(s,"id")),text(field(s,"name"))});
    return out;
}

// Another Performance, or chosen parts and scenes of it, into this one (RFC 0021). A chosen part
// brings its plugins, the buses it plays through or sends to (and theirs), the wires and
// mappings among them, the controls it owns, and the Performance's controls whose every
// target comes too; plugins no chosen part uses stay behind. A partial import takes at least
// one part and, when there are any, one scene; a chosen scene comes under a free name, with
// what it holds for what comes. All of it brings every scene. This Performance's scenes keep the arriving parts as
// they arrive. Pads, tempo and its info stay behind. One
// step to undo; nothing playing is cut but what the graph's rebuild cuts.
Control::Imported Session::importPerformance(const std::string& directory,const std::vector<uint32_t>& chosen,const std::vector<uint32_t>& chosenScenes) {
    if(staged_)bad("commit staged graph edits before importing");
    record(); // an edit waiting for its step comes first: the import is a step of its own
    if(directory.empty() || directory.find('\0')!=std::string::npos)bad("invalid directory");
    const auto root=fs::canonical(directory);validateTree(root);const auto doc=document(root);V d=doc.get();
    fields(d,{"format","version","info","libraries","dependencies","transport","audioInputs","audioOutputs","nodes","wires","parts","mappings","pads","key","master","scenes","sceneUntouched","scene","controls","assignments","unlinked","physicalControls","input","lock"});
    mergeLock(readLock(d));
    if(text(field(d,"format"))!="oscairn.performance" || integer(field(d,"version"))!=14)bad("unsupported format version");
    checkItemDependencies(d);
    // shortcut: the whole document's model items, even for chosen parts; narrow to their nodes' if a partial import reports too much.
    auto wanted=savedItemDependencies(d);
    fields(field(d,"info"),{"id","name","description","tags","color","revision","parent","hash","origin"});
    // The parts that come: those chosen, and the buses they play through or send to, and theirs.
    const auto partList=array(field(d,"parts"),256);
    std::map<uint32_t,V> byId;
    for(auto p:partList){const auto id=integer(field(p,"id"));if(!id || !byId.emplace(id,p).second)bad("invalid or duplicate part");}
    const bool whole=chosen.empty() && chosenScenes.empty();
    // A partial import takes at least one part, and one scene when it has any: the scene says
    // how what comes is set (RFC 0021).
    if(!whole && chosen.empty())bad("choose at least one part to import");
    if(!whole && chosenScenes.empty() && !array(field(d,"scenes"),256).empty())bad("choose at least one scene to import");
    std::set<uint32_t> taking;
    std::function<void(uint32_t)> take=[&](uint32_t id){
        if(!byId.count(id))bad("no part "+std::to_string(id)+" in that Performance");
        if(!taking.insert(id).second)return;
        const auto p=byId.at(id);
        if(const auto bus=integer(field(p,"bus")))take(bus);
        for(auto s:array(field(p,"sends"),256))take(integer(field(s,"bus")));};
    if(whole)for(const auto& [id,p]:byId)taking.insert(id);else for(const auto id:chosen)take(id);
    std::set<std::string> keys;
    auto keysIn=[&](V list){for(auto n:array(list,256))if(n->type==json_type_string)keys.insert(text(n));};
    for(const auto id:taking){
        const auto p=byId.at(id);keysIn(field(p,"chain"));
        for(auto sp:array(field(p,"splits"),256)){
            for(const char* k:{"splitter","joiner"})if(const auto v=field(sp,k);v->type==json_type_string)keys.insert(text(v));
            for(auto l:array(field(sp,"lanes"),16))keysIn(field(l,"chain"));}}
    std::vector<NodeId> added;
    auto ids=addNodes(d,root,added,whole?nullptr:&keys);
    ids.emplace("input",graphInput);ids.emplace("output",graphOutput);
    Imported result;auto& notes=result.notes;
    std::vector<Part> parts;std::vector<Wire> users,mixes;std::vector<Graph::Mapping> mappings;std::vector<Macro> macros;
    std::vector<SceneParameter> untouched;std::vector<Scene> scenes;
    std::map<uint32_t,uint32_t> partIds,controlIds,sceneIds; // the file's IDs to this Performance's
    try{
        auto has=[&](V v){return ids.count(text(v))!=0;};
        auto node=[&](V v){const auto key=text(v);const auto it=ids.find(key);if(it==ids.end())bad("unknown node reference "+key);return it->second;};
        auto parameterOf=[&](NodeId n,uint32_t param){const auto& all=graph_.host(n).parameters();if(std::none_of(all.begin(),all.end(),[&](const auto& q){return q.id==param;}))bad("unknown parameter "+std::to_string(param));};
        const auto layout=graph_.describe().audioLayout;
        auto onPort=[](const auto& list,uint32_t id){return std::any_of(list.begin(),list.end(),[&](const auto& x){return x.id==id;});};
        uint32_t nextId=nextPart_;
        for(auto p:partList)if(taking.count(integer(field(p,"id"))))partIds[integer(field(p,"id"))]=nextId++;
        const auto sceneList=array(field(d,"scenes"),256);
        {
            std::set<uint32_t> inFile;for(auto s:sceneList)inFile.insert(integer(field(s,"id")));
            for(const auto id:chosenScenes)if(!inFile.count(id))bad("no scene "+std::to_string(id)+" in that Performance");
            uint32_t nextScene=nextScene_;
            for(auto s:sceneList){const auto id=integer(field(s,"id"));if(whole || std::find(chosenScenes.begin(),chosenScenes.end(),id)!=chosenScenes.end())sceneIds[id]=nextScene++;}
        }
        std::function<std::vector<NodeId>(V)> chain=[&](V list){std::vector<NodeId> out;for(auto n:array(list,256)){
            if(n->type==json_type_object){fields(n,{"split"});const auto x=integer(field(n,"split"));if(!x || x>=splitMark)bad("invalid split entry");out.push_back(splitMark|x);}
            else out.push_back(node(n));}return out;};
        for(auto p:partList){
            const auto fileId=integer(field(p,"id"));if(!taking.count(fileId))continue;
            fields(p,{"id","name","input","chain","splits","output","bus","sends","level","pan","mute","solo","midiOut","key","from"});
            Part part;part.id=partIds.at(fileId);part.name=text(field(p,"name"));
            const auto input=field(p,"input");fields(input,{"kind","port","zones","devices","maxNotes","reserve","priority","receive"});const auto kind=text(field(input,"kind"));
            part.input.kind=kind=="notes"?PartInput::Kind::Notes:kind=="audio"?PartInput::Kind::Audio:kind=="none"?PartInput::Kind::None:kind=="bus"?PartInput::Kind::Bus:(bad("invalid part input"),PartInput::Kind::None);
            part.input.port=integer(field(input,"port"));part.input.zones=zonesFrom(field(input,"zones"));part.input.devices=devicesFrom(field(input,"devices"));part.input.maxNotes=uint16_t(integer(field(input,"maxNotes"),128));part.input.reserve=uint16_t(integer(field(input,"reserve"),128));part.input.priority=uint8_t(integer(field(input,"priority"),10));part.input.pedals=pedalsIn(input);part.input.functions=functionsIn(input);part.midiOut=midiOutFrom(field(p,"midiOut"));if(const V k=field(p,"key");k->type!=json_type_null)part.key=keyFrom(k);
            if(part.input.kind==PartInput::Kind::Audio && !onPort(layout.inputs,part.input.port)){
                if(layout.inputs.empty())bad(part.name+" listens to an audio input this device does not have");
                part.input.port=layout.inputs.front().id;notes.push_back(part.name+" listens to the first audio input: this device has no input "+std::to_string(integer(field(input,"port"))));}
            part.output=integer(field(p,"output"));
            if(!onPort(layout.outputs,part.output)){notes.push_back(part.name+" plays to the first output: this device has no output "+std::to_string(part.output));part.output=layout.outputs.front().id;}
            part.chain=chain(field(p,"chain"));
            for(auto x:array(field(p,"splits"),256)){
                fields(x,{"id","kind","splitter","joiner","lanes"});Split split;split.id=integer(field(x,"id"));
                split.kind=Split::Kind(named(splitKinds,text(field(x,"kind")),"invalid split kind"));
                for(auto [name,at]:{std::pair{"splitter",&split.splitter},std::pair{"joiner",&split.joiner}}){const auto v=field(x,name);*at=v->type==json_type_null?0:node(v);}
                for(auto l:array(field(x,"lanes"),16)){
                    fields(l,{"chain","zones","level","pan","mute","solo","port"});Lane lane;lane.chain=chain(field(l,"chain"));lane.zones=zonesFrom(field(l,"zones"));lane.port=lanePort(l,split.kind);
                    lane.level=number(field(l,"level"));lane.pan=number(field(l,"pan"));lane.mute=boolean(field(l,"mute"));lane.solo=boolean(field(l,"solo"));
                    if(lane.level<0 || lane.pan<-1 || lane.pan>1)bad("invalid lane level or pan");split.lanes.push_back(std::move(lane));}
                if(split.kind==Split::Kind::Ports){if(!split.splitter)bad("a split is missing its nodes");checkPorts(split,graph_.host(split.splitter).outputPorts());}
                part.splits.push_back(std::move(split));
            }
            if(const auto bus=integer(field(p,"bus")))part.bus=partIds.at(bus);
            for(auto s:array(field(p,"sends"),256)){fields(s,{"bus","level"});Send send{partIds.at(integer(field(s,"bus"))),number(field(s,"level"))};if(send.level<0)bad("invalid send level");part.sends.push_back(send);}
            part.level=number(field(p,"level"));part.pan=number(field(p,"pan"));part.mute=boolean(field(p,"mute"));part.solo=boolean(field(p,"solo"));
            if(part.level<0 || part.pan<-1 || part.pan>1)bad("invalid part level or pan");
            if(const auto from=field(p,"from");from->type!=json_type_null){
                fields(from,{"sound","revision","name","modified"});
                part.from={text(field(from,"sound")),text(field(from,"revision")),text(field(from,"name")),boolean(field(from,"modified"))};}
            parts.push_back(std::move(part));
        }
        // Wires among what comes: user wires as they were, part wires for their Mix.
        for(auto c:array(field(d,"wires"),Graph::maxAudioConnections)){
            const auto owner=text(field(c,"owner"));
            if(owner=="part" && !taking.count(integer(field(c,"part"))))continue;
            if(!has(field(c,"from")) || !has(field(c,"to")))continue;
            Wire w;w.kind=text(field(c,"kind"))=="audio"?WireKind::Audio:WireKind::Notes;w.owner=owner=="part"?WireOwner::Part:WireOwner::User;
            w.from=node(field(c,"from"));w.to=node(field(c,"to"));w.fromPort=integer(field(c,"fromPort"));w.toPort=integer(field(c,"toPort"));
            if(w.owner==WireOwner::User && (w.from==graphInput || w.from==graphOutput) && (w.to==graphInput || w.to==graphOutput))continue;
            for(auto pair:array(field(c,"channels"),Graph::maxAudioChannels)){const auto ends=array(pair,2);if(ends.size()!=2)bad("invalid channel pair");w.channels.push_back({integer(ends[0],Graph::maxAudioChannels-1),integer(ends[1],Graph::maxAudioChannels-1)});}
            w.level=number(field(c,"level"));w.pan=number(field(c,"pan"));w.mute=boolean(field(c,"mute"));w.solo=boolean(field(c,"solo"));
            if(w.level<0 || w.pan<-1 || w.pan>1)bad("invalid wire level or pan");
            w.zones=zonesFrom(field(c,"zones"));w.enabled=boolean(field(c,"enabled"));
            (w.owner==WireOwner::User?users:mixes).push_back(std::move(w));
        }
        for(auto m:array(field(d,"mappings"),4096)){
            fields(m,{"from","lane","to","param"});if(!has(field(m,"from")) || !has(field(m,"to")))continue;
            Graph::Mapping x;x.source=node(field(m,"from"));x.lane=integer(field(m,"lane"));x.target=node(field(m,"to"));x.param=integer(field(m,"param"));parameterOf(x.target,x.param);mappings.push_back(x);}
        // Controls: a part's with its part; the Performance's when every target comes too.
        const auto controlList=array(field(d,"controls"),4096);
        std::set<uint32_t> coming;
        for(bool grew=true;grew;){
            grew=false;
            for(auto m:controlList){
                const auto id=integer(field(m,"id"));if(coming.count(id))continue;
                const auto owner=integer(field(m,"part"));
                bool comes=whole || (owner && taking.count(owner));
                if(!comes && !owner){
                    comes=true;
                    for(auto t:array(field(m,"targets"),256)){
                        const auto kind=text(field(t,"kind"));
                        if(kind=="parameter")comes=comes && has(field(t,"node"));
                        else if(kind=="partLevel" || kind=="partMute" || kind=="sendLevel")comes=comes && taking.count(integer(field(t,"part")));
                        else comes=comes && coming.count(integer(field(t,"control")));}
                }
                if(comes){coming.insert(id);grew=true;}
            }
        }
        uint32_t nextControl=nextMacro_;
        for(auto m:controlList)if(coming.count(integer(field(m,"id"))))controlIds[integer(field(m,"id"))]=nextControl++;
        auto takenName=[&](const std::string& n){return std::any_of(macros_.begin(),macros_.end(),[&](const Macro& x){return x.name==n;}) || std::any_of(macros.begin(),macros.end(),[&](const Macro& x){return x.name==n;});};
        for(auto m:controlList){
            fields(m,{"id","part","name","value","targets","source"});const auto fileId=integer(field(m,"id"));if(!coming.count(fileId))continue;
            Macro macro;macro.id=controlIds.at(fileId);macro.value=number(field(m,"value"));if(macro.value<0 || macro.value>1)bad("invalid control value");
            if(const auto owner=integer(field(m,"part")))macro.part=partIds.at(owner);
            if(const V source=member(m,"source");source && has(field(source,"node"))){fields(source,{"node","lane"});macro.sourceNode=node(field(source,"node"));macro.sourceLane=integer(field(source,"lane"));} // one whose plugin does not come is a knob
            const auto name=text(field(m,"name"));macro.name=nextFree(name,takenName);
            if(macro.name!=name)notes.push_back("the control "+name+" is "+macro.name+" here");
            for(auto t:array(field(m,"targets"),256)){
                MacroTarget target;const auto kind=text(field(t,"kind"));
                if(kind=="parameter"){target.kind=MacroTarget::Kind::Parameter;target.node=node(field(t,"node"));target.param=integer(field(t,"param"));parameterOf(target.node,target.param);}
                else if(kind=="partLevel" || kind=="partMute"){target.kind=kind=="partLevel"?MacroTarget::Kind::PartLevel:MacroTarget::Kind::PartMute;target.part=partIds.at(integer(field(t,"part")));}
                else if(kind=="sendLevel"){target.kind=MacroTarget::Kind::SendLevel;target.part=partIds.at(integer(field(t,"part")));target.bus=partIds.at(integer(field(t,"bus")));} // a part brings the buses it sends to
                else if(kind=="control"){target.kind=MacroTarget::Kind::Macro;target.macro=controlIds.at(integer(field(t,"control")));}
                else if(kind=="morph"){
                    // Between scenes that come too; one that does not loses the target.
                    const auto f=sceneIds.find(integer(field(t,"from"))),g=sceneIds.find(integer(field(t,"to")));
                    if(f==sceneIds.end() || g==sceneIds.end())continue;
                    target.kind=MacroTarget::Kind::Morph;target.sceneFrom=f->second;target.sceneTo=g->second;}
                else bad("invalid control target kind");
                if(!detail::curveFrom(field(t,"curve"),target))bad("invalid curve");
                target.start=number(field(t,"start"));target.end=number(field(t,"end"));target.relative=boolean(field(t,"relative"));target.base=number(field(t,"base"));
                for(auto id:array(field(t,"offIn"),256))if(const auto it=sceneIds.find(integer(id));it!=sceneIds.end())target.offIn.push_back(it->second);
                macro.targets.push_back(target);
            }
            macros.push_back(std::move(macro));
        }
        // What comes targets only what comes, so it is checked alone as a read is.
        if(controlPaths(macros)>controlVisits)bad("a control reaches other controls by more than 4096 paths");
        if(busWays(parts)>busVisits)bad("a bus reaches other buses by more than 256 ways");
        if(splitPaths(parts,disabled_,offModes_)>splitVisits)bad("a part's splits make more than 4096 paths");
        // Scenes: all with all of it, else those chosen, each under a name free here, holding
        // only what comes.
        {
            if(!sceneIds.empty())for(auto at:array(field(d,"sceneUntouched"),65536)){fields(at,{"node","param"});if(!has(field(at,"node")))continue;SceneParameter x{node(field(at,"node")),integer(field(at,"param"))};parameterOf(x.node,x.param);untouched.push_back(x);}
            auto takenScene=[&](const std::string& n){return std::any_of(scenes_.begin(),scenes_.end(),[&](const Scene& x){return x.name==n;}) || std::any_of(scenes.begin(),scenes.end(),[&](const Scene& x){return x.name==n;});};
            // A wire whose ends and part come; its part numbered here.
            auto ref=[&](V r)->std::optional<WireRef>{
                if(!has(field(r,"from")) || !has(field(r,"to")))return std::nullopt;
                auto x=wireRef(r,node);
                if(x.part){const auto it=partIds.find(x.part);if(it==partIds.end())return std::nullopt;x.part=it->second;}
                if(x.send){const auto it=partIds.find(x.send);if(it==partIds.end())return std::nullopt;x.send=it->second;}
                return x;};
            for(auto s:sceneList){
                const auto fileId=integer(field(s,"id"));if(!sceneIds.count(fileId))continue;
                fields(s,{"id","name","scope","glide","curve","launch","off","offWires","parts","wires","values","controls","master","tempo","tempoLength","tempoCurve"});Scene scene;scene.id=sceneIds.at(fileId);
                sceneTransition(s,scene);sceneTempo(s,scene);
                const auto name=text(field(s,"name"));scene.name=nextFree(name,takenScene);
                if(scene.name!=name)notes.push_back("the scene "+name+" is "+scene.name+" here");
                scene.scope=sceneScope(field(s,"scope"));
                for(auto n:array(field(s,"off"),256))if(has(n))scene.off.push_back(node(n));
                for(auto r:array(field(s,"offWires"),Graph::maxAudioConnections))if(const auto x=ref(r))scene.offWires.push_back(*x);
                for(auto p:array(field(s,"parts"),256)){
                    const auto it=partIds.find(integer(field(p,"part")));if(it==partIds.end())continue;
                    Scene::PartState st{it->second,number(field(p,"level")),number(field(p,"pan")),boolean(field(p,"mute")),boolean(field(p,"solo")),{},{}};
                    for(auto x:array(field(p,"sends"),256))if(const auto bus=partIds.find(integer(field(x,"bus")));bus!=partIds.end())st.sends.push_back({bus->second,number(field(x,"level"))});
                    for(auto l:array(field(p,"lanes"),4096))st.lanes.push_back({integer(field(l,"split")),integer(field(l,"lane")),number(field(l,"level")),number(field(l,"pan")),boolean(field(l,"mute")),boolean(field(l,"solo"))});
                    if(member(p,"zones"))st.zones=zonesFrom(field(p,"zones"));
                    scene.parts.push_back(std::move(st));}
                for(auto w:array(field(s,"wires"),Graph::maxAudioConnections))if(const auto x=ref(w))scene.wires.push_back({*x,number(field(w,"level")),number(field(w,"pan")),boolean(field(w,"mute")),boolean(field(w,"solo"))});
                for(auto v:array(field(s,"values"),65536)){fields(v,{"node","param","value"});if(has(field(v,"node")))scene.values.push_back({{node(field(v,"node")),integer(field(v,"param"))},number(field(v,"value"))});}
                for(auto c:array(field(s,"controls"),4096)){fields(c,{"control","value"});const auto it=controlIds.find(integer(field(c,"control")));if(it!=controlIds.end())scene.macros.push_back({it->second,number(field(c,"value"))});}
                std::tie(scene.masterLevel,scene.masterPan)=masterFrom(field(s,"master"));
                scenes.push_back(std::move(scene));
            }
        }
    }catch(const std::out_of_range&){
        for(const auto n:added)dropNode(n);graph_.commit();staged_=false;bad("a reference to something not in that Performance");
    }catch(...){for(const auto n:added)dropNode(n);graph_.commit();staged_=false;throw;}
    // Nothing has changed yet; now the parts and their wiring, rebuilt with every part.
    {
        auto partsBefore=parts_;auto wiresBefore=wires_;
        try{
            parts_.insert(parts_.end(),parts.begin(),parts.end());
            for(auto w:users){w.id=nextWire_++;wires_.push_back(std::move(w));}
            buildParts();
            for(auto& w:wires_)if(w.owner==WireOwner::Part && std::any_of(parts.begin(),parts.end(),[&](const Part& p){return p.id==w.part;}))
                for(const auto& m:mixes)if(m.kind==w.kind && m.from==w.from && m.to==w.to && m.fromPort==w.fromPort && m.toPort==w.toPort){w.level=m.level;w.pan=m.pan;w.mute=m.mute;w.solo=m.solo;w.enabled=m.enabled;break;}
            syncWires();
        }catch(...){
            parts_.swap(partsBefore);wires_.swap(wiresBefore);syncWires();
            for(const auto n:added){std::erase_if(wires_,[&](const Wire& w){return w.from==n || w.to==n;});dropNode(n);}
            throw;
        }
    }
    for(const auto& p:parts){nextPart_=std::max(nextPart_,p.id+1);result.parts.push_back(p.id);}
    for(const auto& m:mappings)graph_.mapParamTarget(m.source,m.lane,m.target,m.param);
    for(const auto& m:macros)nextMacro_=std::max(nextMacro_,m.id+1);
    macros_.insert(macros_.end(),macros.begin(),macros.end());
    noteBases();
    settleLanes(macros);
    untouched_.insert(untouched_.end(),untouched.begin(),untouched.end());
    // This Performance's scenes keep what arrives as it arrives; the arriving scenes keep what was
    // here as it is now.
    {
        Scene now;capture(now);
        const std::set<NodeId> arriving(added.begin(),added.end());
        std::set<uint32_t> newParts,newControls;for(const auto& p:parts)newParts.insert(p.id);for(const auto& m:macros)newControls.insert(m.id);
        auto comes=[&](const WireRef& r){return arriving.count(r.from) || arriving.count(r.to) || newParts.count(r.part);};
        auto fill=[&](Scene& scene,bool takeArriving){
            for(const auto n:now.off)if(arriving.count(n)==takeArriving)scene.off.push_back(n);
            for(const auto& r:now.offWires)if(comes(r)==takeArriving)scene.offWires.push_back(r);
            for(const auto& st:now.parts)if(newParts.count(st.part)==takeArriving && std::none_of(scene.parts.begin(),scene.parts.end(),[&](const auto& x){return x.part==st.part;}))scene.parts.push_back(st);
            for(const auto& m:now.wires)if(comes(m.wire)==takeArriving && std::none_of(scene.wires.begin(),scene.wires.end(),[&](const auto& x){return x.wire==m.wire;}))scene.wires.push_back(m);
            for(const auto& v:now.values)if(arriving.count(v.at.node)==takeArriving && std::none_of(scene.values.begin(),scene.values.end(),[&](const auto& x){return x.at==v.at;}))scene.values.push_back(v);
            for(const auto& v:now.macros)if(newControls.count(v.first)==takeArriving && std::none_of(scene.macros.begin(),scene.macros.end(),[&](const auto& x){return x.first==v.first;}))scene.macros.push_back(v);
        };
        for(auto& scene:scenes_)fill(scene,true);
        for(auto& scene:scenes){fill(scene,false);scene.masterLevel=now.masterLevel;scene.masterPan=now.masterPan;} // the master stays this Performance's
    }
    for(const auto& s:scenes)nextScene_=std::max(nextScene_,s.id+1);
    scenes_.insert(scenes_.end(),scenes.begin(),scenes.end());
    commit(); // one step to undo
    result.missingItems=missingItemsOf(std::move(wanted),library().allItems());
    return result;
}

namespace {
// A name, description, tags and color the library can hold.
void checkInfo(const Control::PerformanceInfo& info) {
    if(info.name.size()>256 || info.description.size()>4096 || info.tags.size()>32 ||
       std::any_of(info.tags.begin(),info.tags.end(),[](const std::string& t){return t.empty() || t.size()>64 || t.find('\0')!=std::string::npos;}) ||
       info.name.find('\0')!=std::string::npos || info.description.find('\0')!=std::string::npos || !validColor(info.color))bad("invalid info");
}
}

void Session::setPerformanceInfo(const PerformanceInfo& info) {
    checkInfo(info);
    if(info.name!=info_.name || info.description!=info_.description || info.tags!=info_.tags || info.color!=info_.color)saved_=~uint64_t(0); // no state is saved now, until a save writes it
    const auto id=info_.id,revision=info_.revision,parent=info_.parent;const auto origin=info_.origin;info_=info;info_.id=id;info_.revision=revision;info_.parent=parent;info_.origin=origin;
}

std::string Session::savePerformanceToLibrary(const std::string& name,bool asNew) {
    auto& l=library();
    // Save writes over the open library Performance; Save As New, or one not from the library or
    // from a locked library, makes a new one.
    if(const auto* open=info_.id.empty()?nullptr:l.find(info_.id);open && !open->library.empty())asNew=true;
    if(asNew){info_.id.clear();info_.revision.clear();info_.origin={};}
    if(!name.empty())info_.name=name;
    const auto* item=info_.id.empty()?nullptr:l.find(info_.id);
    const auto folder=item?fs::path(item->path):l.newFolder(info_.name.empty()?"Performance":info_.name,"performance");
    fs::create_directories(folder.parent_path());
    if(!item)info_=writeDocument(folder.string(),info_,nullptr,nullptr);
    else{
        // Saving refuses an existing folder, so save beside it and swap; the old one goes only once the new is in place.
        const auto fresh=folder.parent_path()/("."+folder.filename().string()+".new"),old=folder.parent_path()/("."+folder.filename().string()+".old");
        fs::remove_all(fresh);fs::remove_all(old);
        info_=writeDocument(fresh.string(),info_,nullptr,nullptr);
        fs::rename(folder,old);fs::rename(fresh,folder);fs::remove_all(old);
    }
    markSaved();
    l.rescan();l.used(info_.id);
    remember(folder);
    openRoot_=folder; // the open Performance's saved files are now here
    return info_.id;
}

// Libraries (RFC 0021). An archive is unpacked into a folder of its own and checked before
// anything is installed; it goes again afterwards.
namespace {
// Unpacked inside the data folder, not the OS temp folder: on devices that mount /tmp as tmpfs,
// a big archive would fill RAM on the way in, and copies across file systems cannot be renames.
fs::path unpackFolder(){return stagingFolder("install");}
std::string freshId(){std::random_device random;constexpr char hex[]="0123456789abcdef";std::string id;for(int i=0;i<16;++i)id+=hex[random()&15];return id;}
}

Control::Archive Session::archiveContents(const std::string& file) {
    // A package with parts (RFC 0050): its parts, which are here, and the code of the builds that are.
    if(const auto p4=openPackage4(file)){
        const auto& p=*p4;
        // An export's kind is its item's, as version 3 said (the item is first and its ID is the package's); any other package's "package".
        std::string kind="package";
        for(const auto& part:p.parts)if(part.kind=="library" && part.id==p.id && !part.items.empty() && part.items[0].id==p.id)kind=part.items[0].kind;
        Archive out{p.id,p.name,kind,{},{},judge("archive",p.signature.key.empty()?std::vector<signing::Signature>{}:std::vector<signing::Signature>{p.signature}),p.license,p.sourceUrl,p.sourceRevision,4,p.release,{}};
        if(p.modelsFor)out.modelsFor=describeModelsFor(p.modelsFor->id,p.modelsFor->version);
        for(const auto& part:p.parts){
            const bool here=part.root!="-";
            out.parts.push_back({part.kind,part.optional?"optional":"required",part.id,part.version,part.name,part.platform,uint32_t(part.items.size()),0,part.installed,here});
            if(here)for(const auto& i:part.items){LibraryItem item;item.kind=i.kind;item.id=i.id;item.name=i.name;out.items.push_back(item);}
            if(here && part.kind=="app" && part.platform==platform()) // this device's app, unless that version is here
                if(const auto versions=appVersions(part.id);!std::count(versions.begin(),versions.end(),part.version)){
                    auto s=judge("app",part.signatures);s.name=part.name;s.version=part.version;s.platform=part.platform;out.code.push_back(s);}
            if(here)for(const auto& b:part.builds)if(!storedBuilds(b.format,b.id,b.version).count(part.platform)){
                auto s=judge("plugin",b.signatures);s.version=b.version;s.platform=part.platform;
                for(const auto& q:p.plugins)if(q.format==b.format && q.id==b.id && q.version==b.version)s.name=q.name;
                out.code.push_back(s);
            }
        }
        return out;
    }
    const auto p=readPackage(file,{}); // the manifest only
    Archive out{p.id,p.name,p.kind,{},{},judge("archive",p.signature.key.empty()?std::vector<signing::Signature>{}:std::vector<signing::Signature>{p.signature}),p.license,p.sourceUrl,p.sourceRevision};
    for(const auto& i:p.items){LibraryItem item;item.kind=i.kind;item.id=i.id;item.name=i.name;out.items.push_back(item);}
    // The code it would add: each plugin build not already in the store. Apps join this when archives carry them (RFC 0022 step 2).
    for(const auto& plugin:p.plugins){
        const auto there=storedBuilds(plugin.format,plugin.id,plugin.version);
        for(const auto& b:plugin.builds)if(!there.count(b.platform)){auto s=judge("plugin",b.signatures);s.name=plugin.name;s.version=plugin.version;s.platform=b.platform;out.code.push_back(s);}
    }
    return out;
}

Control::Installed Session::installArchive(const std::string& file,bool asLibrary,const std::vector<std::string>& chosen,bool acceptUnsignedCode,const std::optional<std::vector<std::string>>& optional) {
    removeStaleStaging(dataHome()); // a killed install's unpacked files, before this one needs the room
    const auto into=unpackFolder();
    // A package with parts (RFC 0050): read whole by the Rust reader, every platform's builds it holds, and the optional
    // parts chosen, every one it holds when none are named (an archive from a file shows them all on).
    if(const auto opened=openPackage4(file)){
        std::vector<std::string> picked;
        if(optional)picked=*optional;else for(const auto& q:opened->parts)if(q.optional && q.root!="-")picked.push_back(q.id);
        auto p=readPackage4({file,{},{}},into,platform(),picked,dataHome()/"Parts");
        Installed out;
        try{
            if(const auto why=revokedFile(p);!why.empty())throw std::runtime_error(why);
            auto staged=stageParts(p,into,false);
            out=installParts(p,staged,asLibrary,chosen,picked,acceptUnsignedCode,false,false,std::string(),appConsent_);
        }catch(...){std::error_code e;fs::remove_all(into,e);throw;}
        std::error_code e;fs::remove_all(into,e);
        out.missingItems=missingItemsOf(std::move(out.missingItems),library().allItems());
        return out;
    }
    const auto p=readPackage(file,into);
    // Checked against the revocation lists last kept from the repositories that are on (RFC 0031), with no network.
    if(const auto why=revokedFile(p);!why.empty()){std::error_code e;fs::remove_all(into,e);throw std::runtime_error(why);}
    // Owned as format 4's are: an asset library, or a locked library under its ID, whatever its kind (installUnpacked locks
    // every kind but a plugin package); no version from a file but an asset library's.
    const auto kind=p.kind=="asset"?std::string("asset"):p.kind!="plugin" && asLibrary?std::string("library"):std::string();
    const auto signer=p.signature.key.empty()?std::string("unsigned"):signing::keyId(p.signature.key);
    if(const auto why=kind.empty()?std::string():ownerConflict(kind,p.id,p.kind=="asset"?p.assetVersion:std::string(),signer,false);!why.empty()){std::error_code e;fs::remove_all(into,e);throw std::runtime_error("refused: "+why);}
    auto out=installUnpacked(p,into,asLibrary,chosen,acceptUnsignedCode,false);
    out.missingItems=missingItemsOf(std::move(out.missingItems),library().allItems());
    if(!kind.empty())ownerKept(kind,p.id,p.kind=="asset"?p.assetVersion:std::string(),signer);
    // From a file, no repository and no version, but a plugin package's: its first plugin's, the package's unless that plugin names its own.
    // Its manifest's SHA-256, its identity, as a repository's index lists it (RFC 0031).
    recordPackage(p,asLibrary,p.plugins.empty()?std::string():p.plugins.front().version,{},p.manifestSha256,out.otherBuild);
    return out;
}

// What readPackage unpacked into `into`, moved into place by renames in the data folder (RFC
// 0031: an install needs room for what it installs, not twice that); `into` goes either way.
Control::Installed Session::installUnpacked(const Package& p,const fs::path& into,bool asLibrary,const std::vector<std::string>& chosen,bool acceptUnsignedCode,bool thisPlatformOnly,bool checkOnly,bool dependency,bool replace) {
    auto& l=library();
    Installed out;
    std::vector<fs::path> created; // item folders this call copies, undone if it fails
    std::vector<std::string> placed; // their names
    std::vector<std::pair<fs::path,fs::path>> aside; // a locked library's items replaced or gone, each where it was and where it waits
    bool freshRoot=false;
    try{
        std::vector<Package::Item> items;
        for(const auto& id:chosen)if(std::none_of(p.items.begin(),p.items.end(),[&](const auto& i){return i.id==id;}))bad("no item "+id+" in that archive");
        for(const auto& i:p.items)if(chosen.empty() || std::find(chosen.begin(),chosen.end(),i.id)!=chosen.end())items.push_back(i);
        const bool pluginPackage=p.kind=="plugin"; // its plugins and nothing else, whatever asLibrary says
        if(pluginPackage || p.kind=="asset")asLibrary=false;
        // An asset package: its library into the asset store by hash, and its tree (RFC 0009).
        if(p.kind=="asset" && !checkOnly){
            std::vector<assets::Store::LibraryFile> files;
            for(const auto& a:p.assets)files.push_back({a.path,a.sha256,into/"Assets"/a.path});
            std::error_code e; // a package job staged its tree (packages.cpp); anything else is staged here
            assets_.installLibrary(p.id,p.assetVersion,p.name,files,{p.license,dependency,into/"Licenses"},fs::is_directory(into/"Staged",e)?into/"Staged":fs::path());
            out.added=uint32_t(files.size());
        }
        // A plugin package's asset libraries: each one missing, or older than it needs, is said.
        for(const auto& d:p.assetDependencies)
            if(assets_.libraryRoot(d.id,d.version).empty())
                out.notes.push_back(p.name+" needs the asset library "+d.id+" "+d.version+" or later, which is not installed"+(assets_.libraryVersion(d.id).empty()?"":" (this device has "+assets_.libraryVersion(d.id)+")"));
        // The packages it needs (any kind): each missing, or older than it needs, is said; a repository install brings them first.
        for(const auto& d:p.packageDependencies)
            if(!packageInstalled(d.id,d.version))out.notes.push_back(p.name+" needs the package "+d.id+" "+d.version+" or later, which is not installed");
        // On a case-insensitive file system an ID differing only in case names another library's
        // folder: never two libraries in one, which rescan would list as neither.
        if(asLibrary){std::error_code e;for(const auto& entry:fs::directory_iterator(l.libraries(),e))
            if(entry.path().filename()!=p.id && fs::equivalent(entry.path(),l.libraries()/p.id,e))bad("another library is installed in that folder: "+entry.path().filename().string());}
        // The types it declares (RFC 0023 step 3) are known while its items are checked, and kept
        // only once it installs: a check, a refusal or a failure forgets them again.
        struct Declared{std::vector<std::string> ids;bool keep=false;~Declared(){if(!keep)for(const auto& id:ids)removeItemType(id);}} declared;
        for(const auto& t:p.types)if(!itemType(t.id)){addItemType(t);declared.ids.push_back(t.id);}
        auto typeFor=[&](const std::string& kind) -> std::optional<ItemType> {for(const auto& t:p.types)if(t.kind()==kind)return t;return itemType(kind);};
        auto manifest=[&](const Package::Item& i) -> fs::path {
            if(const auto t=typeFor(i.kind);t && t->indexed())return into/i.path/t->document;
            if(!asLibrary)bad("no item type "+i.kind+" in the library");
            if(const auto doc=dormantDocument(into/i.path,i.id))return *doc;
            bad("a dormant item has no valid document matching its ID: "+i.path);
        };
        // A setlist chosen brings the Performances its slots name (readPackage: all in the archive).
        for(size_t n=0;n<items.size();++n)if(items[n].kind=="setlist"){
            const auto bytes=state_files::read(manifest(items[n]),1024*1024);
            for(const auto& id:setlistPerformances(readSetlist({reinterpret_cast<const char*>(bytes.data()),bytes.size()})))
                if(std::none_of(items.begin(),items.end(),[&](const auto& i){return i.id==id;}))
                    if(const auto at=std::find_if(p.items.begin(),p.items.end(),[&](const auto& i){return i.id==id;});at!=p.items.end())items.push_back(*at);
        }
        // Each item is what it says it is.
        for(const auto& i:items){
            const auto t=typeFor(i.kind);
            const auto info=(t && t->indexed())?readInfo(manifest(i),t->format):readDormantInfo(manifest(i));
            if(info.id!=i.id)bad("the item "+i.name+" is not the one its archive lists");
        }
        // The plugins they use, and who signed each build that would go into the store (RFC 0006),
        // before anything is installed: code unsigned or by an unknown key only when the user said
        // yes, a revoked key's never. Apps join this when archives carry them (RFC 0022 step 2).
        std::set<std::tuple<std::string,std::string,std::string>> used;
        if(pluginPackage)for(const auto& plugin:p.plugins)used.insert({plugin.format,plugin.id,plugin.version});
        for(const auto& i:items){
            const auto bytes=state_files::read(manifest(i),4*1024*1024);
            const std::unique_ptr<json_value_s,decltype(&std::free)> doc{json_parse(bytes.data(),bytes.size()),&std::free};
            for(auto node:nodeList(doc.get())){const V plugin=field(node,"plugin");used.insert({text(field(plugin,"format")),text(field(plugin,"id")),text(field(plugin,"version"))});}
            // The model items it names, for installArchive's missingItems once everything is in (RFC 0052).
            if(i.kind=="performance" || i.kind=="sound")for(auto& d:savedItemDependencies(doc.get()))out.missingItems.push_back(std::move(d));
        }
        std::set<std::pair<std::string,std::string>> revoked; // builds not installed (a revoked key's, another signer's), by plugin ID and path (a bundle holding several plugins is listed for each)
        std::set<std::pair<std::string,std::string>> replaced; // builds here, by plugin ID and platform, that `replace` puts the archive's over
        std::string unknown;
        // A signer as the user sees it: its key's ID, and the name the trust store gives it.
        auto signer=[&](const std::vector<signing::Signature>& signatures){
            if(signatures.empty())return std::string("no one (unsigned)");
            const auto s=judge("plugin",signatures);return s.key+(s.keyName.empty()?"":" ("+s.keyName+")");};
        for(const auto& plugin:p.plugins){
            if(!used.count({plugin.format,plugin.id,plugin.version}))continue;
            const auto there=storedBuilds(plugin.format,plugin.id,plugin.version);
            // RFC 0031: a plugin version installed here is its signers'. A build added beside it, for any platform (exports
            // carry every platform's), must be signed by a key that signed what is installed; another key's is refused, the
            // rest of the archive installing. A version installed unsigned pins no one; `replace` (a repository's build over
            // this platform's, the user's choice) is not held to it.
            std::vector<signing::Signature> pinned;
            for(const auto& b:there)try{for(const auto& s:signing::readSignatures(b.second.string()+".sig"))pinned.push_back(s);}catch(const std::exception&){}
            for(const auto& build:plugin.builds){
                if(thisPlatformOnly && build.platform!=platform())continue;
                if(const auto at=there.find(build.platform);at!=there.end()){
                    if(!replace || bundleDigest(at->second)==build.sha256)continue;
                    // Never under the open Performance, as plugins.remove refuses; by real paths, as a host loads by its own.
                    const auto here=realFolder(storeFolder(plugin.format,plugin.id,plugin.version)/platform());
                    if(build.platform==platform())for(const auto& n:nodes_)if(inside(realFolder(graph_.host(n.first).descriptor().path),here) && graph_.host(n.first).failure().empty())
                        bad("the open Performance plays "+plugin.name+" "+plugin.version+"; remove it from the Performance or open another before replacing its build");
                    replaced.insert({plugin.id,build.platform});
                }
                const auto what=plugin.name+" "+plugin.version+" ("+build.platform+")";
                if(!pinned.empty() && !replaced.count({plugin.id,build.platform}) && std::none_of(build.signatures.begin(),build.signatures.end(),[&](const auto& b){return std::any_of(pinned.begin(),pinned.end(),[&](const auto& k){return k.key==b.key;});})){
                    revoked.insert({plugin.id,build.path});
                    out.notes.push_back(what+" is signed by "+signer(build.signatures)+", not by "+signer(pinned)+", who signed the "+plugin.name+" "+plugin.version+" installed here; it was not installed");
                    continue;}
                auto s=judge("plugin",build.signatures);s.name=plugin.name;s.version=plugin.version;s.platform=build.platform;
                if(s.status=="revoked"){revoked.insert({plugin.id,build.path});out.notes.push_back(what+" is signed by a revoked key ("+s.key+"); it was not installed");}
                else if(s.status!="trusted")unknown+=(unknown.empty()?"":", ")+what+(s.status=="unsigned"?" unsigned":" by an unknown key "+s.key);
                out.code.push_back(s);
            }
        }
        if(!unknown.empty() && !acceptUnsignedCode)
            throw CodeRefused("unknown-source","it runs code from an unknown source: "+unknown+"; install it accepting unsigned code to go ahead",out.code); // said to the user as it is: no "Performance: "
        if(checkOnly)return out; // `into` stays for the install
        // Its samples and waveforms (the types the sample and waveform handlers keep), before anything
        // else: every one verified by the library and named by its id, or none is kept; the samples
        // appended to the device's packs in the archive's order, one already here skipped.
        {
            auto filesOf=[&](const char* handler){std::vector<fs::path> files;if(const auto t=handlerType(handler))for(const auto& c:p.contents)if(c.starts_with(t->folder+"/"))files.push_back(into/c);return files;};
            const auto samples=filesOf("sample"),waveforms=filesOf("waveform");
            if(!waveforms.empty())assets_.waveforms().check(waveforms);
            if(!samples.empty())assets_.samples().install(samples);
            if(!waveforms.empty())assets_.waveforms().install(waveforms);
        }
        // The item types it declares (RFC 0023 step 3), before its items, which may be of them.
        for(const auto& type:p.types){
            std::error_code e;
            for(const auto& f:fs::directory_iterator(into/"Types"/type.owner,e)){
                const auto bytes=state_files::read(f.path(),64*1024);const std::string text(bytes.begin(),bytes.end());
                if(readDeclaredType(text,type.owner).id==type.id){l.installType(type,text);break;}
            }
        }
        declared.keep=true;
        // The samples they use, into the user's samples by their hash, so they stay when a library goes.
        for(const auto& i:items)for(const auto& ref:assetsOf(manifest(i))){
            const auto folder=into/"Assets"/ref.sha256.substr(0,16);
            bool found=false;std::error_code error;
            if(fs::is_directory(folder,error))for(const auto& f:fs::directory_iterator(folder,error))if(f.is_regular_file() && assets_.import(f.path()).sha256==ref.sha256)found=true;
            if(!found){auto copy=ref;try{assets_.resolve(copy);}catch(const std::exception&){out.notes.push_back(i.name+" uses a sample that is not in the archive or on this device: "+ref.path);}}
        }
        // The plugin builds they use, every platform's, into the store (RFC 0006), each whole or not
        // at all; a different build already there is kept, a revoked key's left out.
        for(const auto& plugin:p.plugins){
            if(!used.count({plugin.format,plugin.id,plugin.version}))continue;
            if(std::none_of(plugin.builds.begin(),plugin.builds.end(),[](const auto& b){return b.platform==platform();}))
                out.notes.push_back(plugin.name+" "+plugin.version+" has no build for this device in the archive");
            const auto there=storedBuilds(plugin.format,plugin.id,plugin.version);
            for(const auto& build:plugin.builds){
                if(thisPlatformOnly && build.platform!=platform())continue; // a repository install takes what this device runs (RFC 0031)
                if(there.count(build.platform) && !replaced.count({plugin.id,build.platform})){
                    if(bundleDigest(there.at(build.platform))!=build.sha256){out.notes.push_back("a different "+build.platform+" build of "+plugin.name+" "+plugin.version+" is already installed; it was kept");out.otherBuild=true;}
                    continue;
                }
                if(revoked.count({plugin.id,build.path}))continue;
                // A bundle that holds several plugins is copied for each but the last, which takes it.
                const bool later=std::any_of(p.plugins.begin(),p.plugins.end(),[&](const auto& q){return &q>&plugin && std::any_of(q.builds.begin(),q.builds.end(),[&](const auto& b){return b.path==build.path;});});
                storeBuild(plugin.format,plugin.id,plugin.version,plugin.name,build.platform,into/build.path,build.signatures,!later,pluginPackage?(build.license.empty()?p.license:build.license):std::string(),build.cpu,build.memory);
                // Where its source is (source.json, {url,revision}): the build part's own, else the package's. An export carrying the build names it (RFC 0050, "Exports").
                const bool own=!build.sourceUrl.empty();
                if(pluginPackage && !(own?build.sourceUrl:p.sourceUrl).empty()){
                    const auto json="{\"url\":"+quote(own?build.sourceUrl:p.sourceUrl)+",\"revision\":"+quote(own?build.sourceRevision:p.sourceRevision)+"}\n";
                    state_files::write(storeFolder(plugin.format,plugin.id,plugin.version)/"source.json",json.data(),json.size());
                }
            }
            // The publisher's claim (RFC 0043), kept only from an archive signed whole by a key that
            // also signed this plugin's builds in it and a build that is in the store now (one already
            // there from another signer is kept, so its claim may not be); it replaces one recorded
            // before only under the same key.
            std::error_code e;
            const bool claimed=!plugin.opensStateFrom.empty() && !p.signature.key.empty() &&
                std::any_of(plugin.builds.begin(),plugin.builds.end(),[&](const auto& b){return std::any_of(b.signatures.begin(),b.signatures.end(),[&](const auto& s){return s.key==p.signature.key;});}) &&
                storedSignedBy(plugin.format,plugin.id,plugin.version,p.signature.key);
            if(claimed && fs::is_directory(storeFolder(plugin.format,plugin.id,plugin.version),e)){
                auto identity=storedIdentity(storeFolder(plugin.format,plugin.id,plugin.version));
                if(!identity.claimKey.empty() && identity.claimKey!=p.signature.key)out.notes.push_back(plugin.name+" "+plugin.version+" has a claim recorded under another key; this archive's was not kept");
                else{identity.opensStateFrom=plugin.opensStateFrom;identity.soundChanges=plugin.soundChanges;identity.claimKey=p.signature.key;
                     writeIdentity(storeFolder(plugin.format,plugin.id,plugin.version),identity);}
            }
            // A plugin package's license texts and notices stay beside its plugins' builds, and the
            // asset libraries it needs in assets.tsv ("id<TAB>version"): a root they stay installed for.
            if(pluginPackage && fs::is_directory(storeFolder(plugin.format,plugin.id,plugin.version),e)){
                std::string needs;for(const auto& d:p.assetDependencies)needs+=d.id+'\t'+d.version+'\n';
                const auto list=storeFolder(plugin.format,plugin.id,plugin.version)/"assets.tsv";
                if(needs.empty())fs::remove(list,e);else state_files::write(list,needs.data(),needs.size());
            }
            if(pluginPackage && fs::is_directory(into/"Licenses",e) && fs::is_directory(storeFolder(plugin.format,plugin.id,plugin.version),e)){
                const auto to=storeFolder(plugin.format,plugin.id,plugin.version)/"Licenses";
                fs::remove_all(to,e);fs::copy(into/"Licenses",to,fs::copy_options::recursive);
            }
        }
        if(asLibrary){
            // Locked, in its own folder: what is missing comes back, an item as the archive has it
            // stays, and one that differs is replaced with the archive's revision (RFC 0031's
            // Updates); what its last install listed and this archive does not goes. Locked items
            // hold nothing of the user's: edits are Save As New copies, favorites are in the user file.
            const auto root=l.libraries()/p.id; // readPackage: the ID is a plain name
            freshRoot=!fs::exists(root);
            fs::create_directories(root);
            // An item folder as the manifest lists it: every file, its hash, nothing else but hidden files.
            auto asListed=[&](const Package::Item& i,const fs::path& folder){
                std::map<std::string,std::string> there,listed;
                const auto prefix=i.path+'/';
                for(const auto& [path,sha]:p.files)if(path.starts_with(prefix))listed[path]=sha;
                for(const auto& e:fs::recursive_directory_iterator(folder)){
                    const auto relative=(fs::path(i.path)/fs::relative(e.path(),folder)).generic_string();
                    if(relative.find("/.")!=std::string::npos)continue;
                    if(e.is_symlink())return false;
                    if(e.is_regular_file())there[relative]=assets::sha256File(e.path());
                }
                return there==listed;
            };
            for(const auto& i:items){
                const auto to=root/i.path;
                const auto status=fs::symlink_status(to);
                if(fs::is_symlink(status) || (fs::exists(status) && asListed(i,to))){++out.skipped;continue;} // a link there too: never followed, replaced or removed
                fs::create_directories(to.parent_path());
                if(!fs::exists(status)){
                    // Recorded before the move, so one that fails partway comes back out.
                    created.push_back(to);placed.push_back(i.name);moveInto(into/i.path,to);++out.added;continue;
                }
                // A new revision: built beside it, then swapped in; the old one is kept aside until
                // the install is done, and put back if it fails.
                const auto fresh=to.parent_path()/("."+to.filename().string()+".new"),old=to.parent_path()/("."+to.filename().string()+".old");
                fs::remove_all(fresh);fs::remove_all(old);
                // Its document's time made now: an archive's is the packer's, perhaps the old one's, and the library's index goes by path and time.
                try{moveInto(into/i.path,fresh);fs::last_write_time(fresh/manifest(i).filename(),fs::file_time_type::clock::now());}
                catch(...){std::error_code ignored;fs::remove_all(fresh,ignored);throw;}
                fs::rename(to,old);aside.push_back({to,old});
                fs::rename(fresh,to);created.push_back(to);placed.push_back(i.name);++out.added;
            }
            // What the library's last install listed and this archive does not: set aside the same way.
            std::vector<std::string> listed;
            try{
                const auto bytes=state_files::read(root/"library.json",maxManifestBytes);
                const std::unique_ptr<json_value_s,decltype(&std::free)> doc{json_parse(bytes.data(),bytes.size()),&std::free};
                for(auto item:array(field(doc.get(),"items"),1u<<20))listed.push_back(text(field(item,"path")));
            }catch(const std::exception&){} // none, or unreadable: nothing it listed is known, so nothing goes
            for(const auto& path:listed){
                if(std::any_of(p.items.begin(),p.items.end(),[&](const auto& i){return i.path==path;}))continue;
                // Only an item folder of this library's, as readPackage allowed it: <type folder>/<name> or Items/<type id>/<name> (RFC 0023, RFC 0052 dormant items, #775).
                const auto gone=root/path;const auto name=gone.filename().string();
                const auto top=gone.parent_path().filename().string();const auto grand=gone.parent_path().parent_path();
                const bool knownOrDormant=!top.empty() && top.front()!='.' &&
                    ((grand==root && top!="Types" && top!="Assets" && top!="Items") || grand==root/"Items");
                if(!knownOrDormant || name.empty() || name.front()=='.' || !fs::is_directory(fs::symlink_status(gone)))continue;
                const auto old=gone.parent_path()/("."+name+".old");
                fs::remove_all(old);fs::rename(gone,old);aside.push_back({gone,old});
            }
            // Listed only once its items are all there.
            writeAtomically(root/"library.json",manifestJson(p));
            // Two installed libraries may hold items with one ID (a newer conversion of a library
            // installed under the same Performance IDs as an older one): the newest wins on a
            // rescan, and this install says which it shadows, naming both libraries.
            std::unordered_map<std::string, std::string> libraryNames;
            for(const auto& k : l.installed()) libraryNames[k.id] = k.name;
            for(const auto& i : items)
                for(const auto& x : l.items())
                    if(x.id == i.id && !x.library.empty() && x.library != p.id)
                    {
                        const auto other = libraryNames.count(x.library) && !libraryNames[x.library].empty() && libraryNames[x.library] != x.library ? libraryNames[x.library] + " (" + x.library + ")" : x.library;
                        out.notes.push_back(i.name + " (ID " + i.id + ") is also in the library " + other + "; the newest, " + p.name + " (" + p.id + "), is the one used");
                        break;
                    }
        }else if(!pluginPackage){
            // The user's own, under new IDs: Sounds first, so the Performances that came with them point at their copies,
            // and setlists after the Performances, so their slots do.
            std::map<std::string,std::string> ids; // the archive's item ID -> the copy's
            const auto rank=[](const std::string& kind){return kind=="sound"?0:kind=="performance"?1:2;};
            std::stable_sort(items.begin(),items.end(),[&](const auto& a,const auto& b){return rank(a.kind)<rank(b.kind);});
            l.rescan();
            for(const auto& i:items){
                const auto copy=std::find_if(l.items().begin(),l.items().end(),[&](const LibraryItem& x){return x.library.empty() && x.origin.library==p.id && x.origin.item==i.id;});
                if(copy!=l.items().end() && copy->hash==copy->origin.hash){ids[i.id]=copy->id;++out.skipped;continue;} // still as imported
                auto doc=into/i.path/documentOf(i.kind);
                if(i.kind=="performance"){
                    // Parts point at the Sounds' copies. The span comes from the needle itself: an
                    // ID with a quote escapes longer than it reads, and a fixed length breaks the JSON.
                    // The search goes on after the replacement, which may hold the needle itself.
                    const auto bytes=state_files::read(doc,4*1024*1024);std::string text(bytes.begin(),bytes.end());
                    for(const auto& [from,id]:ids){const std::string needle="\"sound\":"+quote(from),with="\"sound\":"+quote(id);for(auto at=text.find(needle);at!=std::string::npos;at=text.find(needle,at+with.size()))text.replace(at,needle.size(),with);}
                    state_files::write(doc,text.data(),text.size());
                }
                if(i.kind=="setlist"){
                    // Slots point at the Performances' copies.
                    const auto bytes=state_files::read(doc,1024*1024);
                    auto setlist=readSetlist({reinterpret_cast<const char*>(bytes.data()),bytes.size()});
                    for(auto& page:setlist.pages)for(auto& slot:page.slots)if(const auto copy=ids.find(slot.id);!slot.empty && copy!=ids.end())slot.id=copy->second;
                    writeSetlist(doc.parent_path(),setlist); // as the library writes it, so its content hash matches a copy's
                }
                // The item already here, from any library or archive (a library export carries what
                // its items use, wherever it was installed from): by its ID, or as a copy imported
                // from it, with the same content once its references point here. Not added twice.
                const auto hash=contentHash(doc);
                const auto here=std::find_if(l.items().begin(),l.items().end(),[&](const LibraryItem& x){
                    if(x.inPlace || x.kind!=i.kind || (x.id!=i.id && x.origin.item!=i.id))return false;
                    // As written here, or as an export of it carries it (its plugins by their builds' names).
                    try{const auto there=fs::path(x.path)/documentOf(x.kind);const auto bytes=state_files::read(there,4*1024*1024);
                        return contentHash(there)==hash || contentHashOf(withBuildNames({bytes.begin(),bytes.end()}),there)==hash;}catch(const std::exception&){return false;}});
                if(here!=l.items().end()){ids[i.id]=here->id;++out.skipped;continue;}
                const auto to=l.newFolder(i.name,i.kind);
                fs::create_directories(to.parent_path());created.push_back(to);placed.push_back(i.name);moveInto(into/i.path,to);
                doc=to/documentOf(i.kind);
                auto info=readInfo(doc,formatOf(i.kind));
                info.id=freshId();info.parent.clear();info.revision=freshId();
                info.hash=contentHash(doc);info.origin={p.id,i.id,managedContentHash(doc)};
                writeInfo(doc,info);
                ids[i.id]=info.id;++out.added;
            }
        }
    }catch(...){
        // The unpacked folder, this call's item copies, and a library folder it made itself: nothing half stays.
        std::error_code ignored;
        for(const auto& made:created)fs::remove_all(made,ignored);
        for(const auto& [was,old]:aside)fs::rename(old,was,ignored);
        if(freshRoot)fs::remove_all(l.libraries()/p.id,ignored);
        fs::remove_all(into,ignored);l.rescan();throw;
    }
    std::error_code ignored;fs::remove_all(into,ignored);
    for(const auto& [was,old]:aside)fs::remove_all(old,ignored);
    l.rescan();
    // RFC 0025: what will not fit this device, from its plugins' estimates (its own measurements,
    // else the packages' declared ones), is said; installed all the same, as opening refuses it.
    if(budget_.cpu>0)for(size_t i=0;i<created.size();++i)try{
        if(const auto e=estimate(created[i].string());!e.fits)out.notes.push_back(placed[i]+" does not fit this device: it "+tooMuch(e));
    }catch(const std::exception&){}
    return out;
}

std::vector<Control::InstalledLibrary> Session::libraries() { return library().installed(); }

std::vector<std::string> Session::assetLibraryUsers(const std::string& id) {
    // A reference uses it by its ID, or by bytes it holds (references resolve by content first).
    const auto held=assets_.hashes(id);const std::set<std::string> hashes(held.begin(),held.end());
    auto uses=[&](const std::vector<assets::Ref>& refs){return std::any_of(refs.begin(),refs.end(),[&](const auto& r){return r.library==id || hashes.count(r.sha256);});};
    std::vector<std::string> out;
    auto& l=library();l.rescan();
    for(const auto& item:l.items()){
        if(item.inPlace)continue; // a file of the user's, not a document naming samples
        std::vector<assets::Ref> refs;
        try{refs=assetsOf(fs::path(item.path)/documentOf(item.kind));}
        catch(const std::exception&){out.push_back((item.name.empty()?"Untitled":item.name)+" (unreadable, so it may use it)");continue;} // unknown use is not proven unused
        if(uses(refs))out.push_back(item.name.empty()?"Untitled":item.name);
    }
    for(const auto& n:nodes_)if(uses(graph_.host(n.first).assetDependencies())){out.push_back("the open Performance");break;}
    // Performances saved outside the library: as they are now, or as saved while their folder is away.
    std::error_code e;
    for(const auto& [folder,saved]:assets_.roots()){
        const auto doc=folder/"performance.json";
        if(fs::exists(doc,e)){try{if(uses(assetsOf(doc)))out.push_back(folder.string());}catch(const std::exception&){if(uses(saved))out.push_back(folder.string());}}
        else if(!fs::exists(folder.parent_path(),e) && uses(saved))out.push_back(folder.string()+" (not reachable now)");
    }
    // Packages that name it in their dependencies or carry it as a part (RFC 0050), and plugin packages that need it.
    for(const auto& d:packageDependents(id))out.push_back(d);
    for(const auto* format:{"clap","lv2"})
        for(const auto& entry:fs::directory_iterator(dataHome()/"Plugins"/format,e)){
            std::ifstream in(entry.path()/"assets.tsv");std::string line;
            while(std::getline(in,line))if(line.substr(0,line.find('\t'))==id){const auto p=storedIdentity(entry.path());out.push_back((p.name.empty()?p.id:p.name)+" "+p.version);break;}
        }
    return out;
}

namespace {
// A package another installed package depends on is not removed: the dependents are named, as an
// asset library's users are. Who depends on it, at its version, is what packages.removal reckons, so
// the two never disagree (a library locking another version of a plugin package is no dependent).
void refuseDependents(Session& s,const std::string& id,const std::string& version,const std::string& kind){
    const auto all=s.installedPackages();
    const auto p=std::find_if(all.begin(),all.end(),[&](const auto& x){return x.id==id && x.kind==kind && (version.empty() || x.version==version);});
    if(p==all.end())return; // not installed as a package: nothing names it
    std::string list;size_t n=0;
    for(const auto& d:s.packageRemoval(id,p->version).dependents)
        if(d.kind=="library" || d.kind=="plugin" || d.kind=="asset" || d.kind=="package"){list+=(list.empty()?"":", ")+d.id+(d.version.empty()?"":" "+d.version);++n;}
    if(n)bad(id+" is needed by "+list+"; remove "+(n==1?"it":"them")+" first");
}
}

void Session::uninstallAssetLibrary(const std::string& id) { uninstallAssetLibrary(id,false); }
void Session::uninstallAssetLibrary(const std::string& id,bool evenIfUsed) {
    if(assets_.libraryVersion(id).empty())bad("no asset library "+id+" is installed from a package");
    const auto users=evenIfUsed?std::vector<std::string>():assetLibraryUsers(id);
    if(!users.empty()){std::string list;for(const auto& u:users)list+=(list.empty()?"":", ")+u;bad("the asset library "+id+" is used by "+list);}
    assets_.removeLibrary(id);
    assets_.sweep(true);
    forgetRemoved();
}

Control::AssetCollection Session::collectAssets(bool remove) {
    AssetCollection out;
    // Each library a plugin package brought that nothing uses now: its tree's bytes, and the stored files they link.
    for(const auto& id:assets_.installedLibraries()){
        if(!assets_.libraryTerms(id).dependency || !assetLibraryUsers(id).empty())continue;
        out.libraries.push_back(id);
        if(remove)assets_.removeLibrary(id);
        else{std::error_code e;for(const auto& f:fs::recursive_directory_iterator(fs::path(assets_.libraryRoot(id,{})),e))if(f.is_regular_file(e)){++out.files;out.bytes+=f.file_size(e);}}
    }
    const auto [files,bytes]=assets_.sweep(remove);
    out.files+=files;out.bytes+=bytes;
    if(remove)forgetRemoved();
    return out;
}

namespace {
// packages.json in the data folder: each package installed, by ID, version, kind and the address
// of the repository it came from (RFC 0031), with a plugin package's plugins, as nothing else says
// which it installed, and what it was installed from (InstalledPackage): {"format":"oscairn.packages",
// "version":1,"packages":[{"id","version","kind","repository","plugins":[{"format","id","version"}],
// "sha256","signers":[key ID],"otherBuild","needs":[{"id","version"}],"name"}]}; the last five absent in
// records written before them. needs: the packages it depends on (dependencies.packages; a plugin
// package's asset libraries are in its plugins' assets.tsv).
// Version 2 (RFC 0050) adds kind "package", a format 4 package, with "parts":[{"kind","role","id","version","platform","name","items","installed","listing"}]
// (each part's listing SHA-256, its identity) and "optional":[part ID], the optional parts chosen. A version 1 file reads as
// version 2: each of its records is a package of one part of its kind, its listing unknown.
struct Recorded { Control::InstalledPackage package; std::vector<std::tuple<std::string,std::string,std::string>> plugins; std::vector<std::pair<std::string,std::string>> needs = {}; // needs: its package dependencies, by ID and least version
                  std::vector<std::string> listings = {}; std::vector<std::string> optional = {}; // listings: each of package.parts' listing SHA-256
                  std::vector<std::vector<std::string>> grants = {}; // grants: each app part's permissions granted (RFC 0022), the host's only source of them
                  std::vector<std::vector<std::tuple<std::string,std::string,std::string>>> partBuilds = {}; }; // partBuilds: each build part's verified plugins (format, id, version)
std::mutex recordedMutex; // packages.json, read and written whole
fs::path recordedFile(){return dataHome()/"packages.json";}
std::vector<Recorded> readRecorded(bool* ok=nullptr){
    std::vector<Recorded> out;
    std::error_code e;
    if(!fs::exists(recordedFile(),e))return out;
    try{
        const auto bytes=state_files::read(recordedFile(),16*1024*1024);
        const std::unique_ptr<json_value_s,decltype(&std::free)> doc{json_parse(bytes.data(),bytes.size()),&std::free};
        for(auto r:array(field(doc.get(),"packages"),100000)){
            Recorded x{{text(field(r,"id")),text(field(r,"version")),text(field(r,"kind")),text(field(r,"repository"))},{}};
            for(auto p:array(field(r,"plugins"),4096))x.plugins.push_back({text(field(p,"format")),text(field(p,"id")),text(field(p,"version"))});
            if(member(r,"sha256"))x.package.sha256=text(member(r,"sha256"));
            if(member(r,"signers"))for(auto k:array(member(r,"signers"),64))x.package.signers.push_back(text(k));
            x.package.otherBuild=member(r,"otherBuild") && boolean(member(r,"otherBuild"));
            if(member(r,"needs"))for(auto n:array(member(r,"needs"),512))x.needs.push_back({text(field(n,"id")),text(field(n,"version"))});
            if(member(r,"name"))x.package.name=text(member(r,"name"));
            if(member(r,"parts"))for(auto q:array(member(r,"parts"),4096)){
                x.package.parts.push_back({text(field(q,"kind")),text(field(q,"role")),text(field(q,"id")),text(field(q,"version")),text(field(q,"name")),text(field(q,"platform")),
                                           member(q,"items")?integer(member(q,"items")):0,0,member(q,"installed")?uint64_t(number(member(q,"installed"))):0});
                x.listings.push_back(text(field(q,"listing")));
                std::vector<std::string> granted;
                if(member(q,"permissions"))for(auto g:array(member(q,"permissions"),64))granted.push_back(text(g));
                x.grants.push_back(std::move(granted));
                std::vector<std::tuple<std::string,std::string,std::string>> builds;
                if(member(q,"builds"))for(auto b:array(member(q,"builds"),64))builds.push_back({text(field(b,"format")),text(field(b,"id")),text(field(b,"version"))});
                x.partBuilds.push_back(std::move(builds));
            }
            if(member(r,"optional"))for(auto o:array(member(r,"optional"),4096))x.optional.push_back(text(o));
            out.push_back(std::move(x));
        }
    }catch(const std::exception& x){std::fprintf(stderr,"oscairn: %s unreadable (%s); what it recorded is derived where it can be\n",recordedFile().string().c_str(),x.what());out.clear();if(ok)*ok=false;}
    return out;
}
void writeRecorded(const std::vector<Recorded>& all){
    std::string out;
    for(const auto& r:all){
        std::string plugins,signers;
        for(const auto& [format,id,version]:r.plugins)plugins+=std::string(plugins.empty()?"":",")+"{\"format\":"+quote(format)+",\"id\":"+quote(id)+",\"version\":"+quote(version)+'}';
        for(const auto& k:r.package.signers)signers+=std::string(signers.empty()?"":",")+quote(k);
        std::string needs;
        for(const auto& [id,version]:r.needs)needs+=std::string(needs.empty()?"":",")+"{\"id\":"+quote(id)+",\"version\":"+quote(version)+'}';
        out+=std::string(out.empty()?"":",")+"{\"id\":"+quote(r.package.id)+",\"version\":"+quote(r.package.version)+",\"kind\":"+quote(r.package.kind)+
             ",\"repository\":"+quote(r.package.repository)+",\"plugins\":["+plugins+"],\"sha256\":"+quote(r.package.sha256)+",\"signers\":["+signers+"],\"otherBuild\":"+(r.package.otherBuild?"true":"false")+",\"needs\":["+needs+"],\"name\":"+quote(r.package.name);
        if(r.package.kind=="package"){
            std::string parts,optional;
            for(size_t i=0;i<r.package.parts.size();++i){const auto& q=r.package.parts[i];
                parts+=std::string(parts.empty()?"":",")+"{\"kind\":"+quote(q.kind)+",\"role\":"+quote(q.role)+",\"id\":"+quote(q.id)+",\"version\":"+quote(q.version)+",\"platform\":"+quote(q.platform)+
                       ",\"name\":"+quote(q.name)+",\"items\":"+std::to_string(q.items)+",\"installed\":"+std::to_string(q.installed)+",\"listing\":"+quote(i<r.listings.size()?r.listings[i]:std::string());
                if(q.kind=="app"){std::string g;if(i<r.grants.size())for(const auto& x:r.grants[i])g+=(g.empty()?"":",")+quote(x);parts+=",\"permissions\":["+g+"]";}
                if(q.kind=="build"){std::string bs;if(i<r.partBuilds.size())for(const auto& [format,id,version]:r.partBuilds[i])bs+=std::string(bs.empty()?"":",")+"{\"format\":"+quote(format)+",\"id\":"+quote(id)+",\"version\":"+quote(version)+'}';parts+=",\"builds\":["+bs+"]";}
                parts+='}';}
            for(const auto& o:r.optional)optional+=std::string(optional.empty()?"":",")+quote(o);
            out+=",\"parts\":["+parts+"],\"optional\":["+optional+"]";
        }
        out+='}';
    }
    writeAtomically(recordedFile(),"{\"format\":\"oscairn.packages\",\"version\":2,\"packages\":["+out+"]}\n");
}
// Whether what a record names is still installed here: a library by its ID, an asset library at
// its version, a plugin package by any of its plugins' builds for this device.
bool present(const Recorded& r,const std::vector<Control::InstalledLibrary>& libraries,const assets::Store& assets){
    // A format 4 package: while any library part, build or (with neither) asset library it installed is here.
    if(r.package.kind=="package"){
        bool content=!r.plugins.empty();
        for(const auto& q:r.package.parts)if(q.kind=="library"){content=true;if(std::any_of(libraries.begin(),libraries.end(),[&](const auto& l){return l.id==q.id;}))return true;}
        for(const auto& q:r.package.parts)if(q.kind=="app"){content=true;std::error_code e;if(fs::exists(appFolder(q.id,q.version)/"installed.json",e))return true;}
        if(std::any_of(r.plugins.begin(),r.plugins.end(),[](const auto& p){return !storedPlugin(std::get<0>(p),std::get<1>(p),std::get<2>(p)).empty();}))return true;
        return !content && std::any_of(r.package.parts.begin(),r.package.parts.end(),[&](const auto& q){return q.kind=="assets" && !assets.libraryVersion(q.id).empty();});
    }
    if(r.package.kind=="library")return std::any_of(libraries.begin(),libraries.end(),[&](const auto& l){return l.id==r.package.id;});
    if(r.package.kind=="asset")return assets.libraryVersion(r.package.id)==r.package.version;
    return std::any_of(r.plugins.begin(),r.plugins.end(),[](const auto& p){return !storedPlugin(std::get<0>(p),std::get<1>(p),std::get<2>(p)).empty();});
}
// Verified plugins belonging to a held build part matching `part`'s full identity, listing and builds: another plugin
// ID's identical build has the same listing, and is not this one (#585).
std::vector<std::tuple<std::string,std::string,std::string>> verifiedHeldBuilds(const std::vector<Recorded>& records,const Package4::Part& part){
    for(const auto& r:records){
        if(r.package.otherBuild)continue;
        for(size_t i=0;i<r.package.parts.size() && i<r.listings.size();++i){
            const auto& q=r.package.parts[i];
            if(q.kind!="build" || q.id!=part.id || q.version!=part.version || q.platform!=part.platform || r.listings[i]!=part.listing)continue;
            const auto& builds=(i<r.partBuilds.size() && !r.partBuilds[i].empty())?r.partBuilds[i]:r.plugins;
            if(!builds.empty() && holdsBuilds(part,builds) && std::all_of(builds.begin(),builds.end(),[](const auto& b){return !storedPlugin(std::get<0>(b),std::get<1>(b),std::get<2>(b)).empty();}))
                return builds;
        }
    }
    return {};
}
}

void Session::recordPackage(const Package& p,bool asLibrary,const std::string& version,const std::string& repository,const std::string& sha256,bool otherBuild) {
    const std::string kind=p.kind=="plugin" || p.kind=="asset"?p.kind:asLibrary?"library":"";
    if(kind.empty())return; // copies in the user's own storage: no package is installed
    // A build kept from before is not this archive's: neither its hash nor its signer says what is installed.
    Recorded r{{p.id,kind=="asset"?p.assetVersion:version,kind,repository,otherBuild?std::string():sha256,{},otherBuild},{}};
    if(!otherBuild && !p.signature.key.empty())r.package.signers.push_back(signing::keyId(p.signature.key));
    for(const auto& q:p.plugins)r.plugins.push_back({q.format,q.id,q.version});
    for(const auto& d:p.packageDependencies)r.needs.push_back({d.id,d.version});
    r.package.name=p.name;
    std::lock_guard lock(recordedMutex);
    auto all=readRecorded();
    // A library and an asset library are installed at one version at a time; a plugin package's versions side by side.
    std::erase_if(all,[&](const auto& x){return x.package.id==p.id && (kind!="plugin" || x.package.kind!="plugin" || x.package.version==r.package.version);});
    all.push_back(std::move(r));
    writeRecorded(all);
}

// Format 4 packages (RFC 0050): installed part by part, recorded with their parts.
namespace {
[[noreturn]] void refuse(const std::string& why){throw std::runtime_error("refused: "+why);}
// Where the key that installed a shared asset library first (RFC 0050, decision 5) is kept: its ID, or "unsigned".
fs::path signerFile(const assets::Store& assets,const std::string& id){return assets.root().parent_path()/"AssetLibraries"/id/".signer";}
// Who installed a library of this kind ("library" or "asset") and ID, and its version, as packages.json recorded it: for one
// installed before owners were kept. Its first signer, "unsigned" for none; nothing where no record says (a build kept from before signs nothing).
std::pair<std::string,std::string> recordedOwner(const std::vector<Recorded>& all,const std::string& kind,const std::string& id){
    for(const auto& r:all){
        if(r.package.otherBuild && r.package.signers.empty())continue;
        const auto signer=r.package.signers.empty()?std::string("unsigned"):r.package.signers.front();
        if(r.package.kind==kind && r.package.id==id)return {signer,r.package.version};
        for(const auto& q:r.package.parts)if(q.kind==(kind=="asset"?"assets":"library") && q.id==id)return {signer,q.version};
    }
    return {};
}
// The listing a record gives a part of this kind, ID and version, or empty when none is known.
std::string recordedListing(const std::vector<Recorded>& all,const std::string& kind,const std::string& id,const std::string& version){
    for(const auto& r:all)for(size_t i=0;i<r.package.parts.size() && i<r.listings.size();++i)
        if(r.package.parts[i].kind==kind && r.package.parts[i].id==id && r.package.parts[i].version==version && !r.listings[i].empty())return r.listings[i];
    return {};
}
}

// RFC 0050 decision 5 for every library installed under its own ID: the key that installed it first owns the ID here.
// One installed before owners were kept: the signer packages.json recorded for it. An asset library's version is the store's;
// a locked library's kept here. A library installed unsigned (an export's init library) goes to a key only by the user's choice.
// The owner kept beside a library here and its version; none for one not here. One installed before owners were kept gets
// the signer packages.json recorded, kept beside it from then on, so a later record (a copy under another key) never moves
// it; one here that nobody is known to own (copied in by hand, packages.json lost) is unsigned.
std::pair<std::string,std::string> Session::libraryOwner(const std::string& kind,const std::string& id){
    const auto file=kind=="asset"?signerFile(assets_,id):library().libraries()/id/"signer";
    std::string owner,here;
    {std::ifstream in(file);std::getline(in,owner);std::getline(in,here);}
    if(!owner.empty())return {owner,here};
    if(kind=="asset"?assets_.libraryVersion(id).empty():!fs::is_directory(file.parent_path()))return {};
    {std::lock_guard lock(recordedMutex);std::tie(owner,here)=recordedOwner(readRecorded(),kind,id);}
    if(owner.empty())owner="unsigned";
    writeAtomically(file,kind=="asset"?owner+'\n':owner+'\n'+here+'\n');
    return {owner,here};
}
std::string Session::ownerConflict(const std::string& kind,const std::string& id,const std::string& version,const std::string& signer,bool chosen){
    auto [owner,here]=libraryOwner(kind,id);
    if(kind=="asset")here=assets_.libraryVersion(id);
    const auto what=std::string(kind=="asset"?"the asset library ":"the library ")+id;
    if(owner=="unsigned" && signer!=owner && !chosen)return what+" is installed here unsigned; a signed package replaces it only when you choose to replace it";
    if(!owner.empty() && owner!=signer && owner!="unsigned")return what+" is installed here from the key "+owner+"; this package is signed by "+signer+", another publisher";
    if(!chosen && !version.empty() && !here.empty() && assets::older(version,here))return what+" "+here+" here is newer than this package's "+version;
    return {};
}
void Session::ownerKept(const std::string& kind,const std::string& id,const std::string& version,const std::string& signer){
    if(kind=="asset")writeAtomically(signerFile(assets_,id),signer+'\n');
    else{const auto file=library().libraries()/id/"signer";std::string here=version;
        if(here.empty()){std::ifstream in(file);std::getline(in,here);std::getline(in,here);} // none from a file: the last one known stays
        writeAtomically(file,signer+'\n'+here+'\n');}
}

Control::Installed Session::installParts(const Package4& p,StagedParts& staged,bool asLibraryOwn,const std::vector<std::string>& chosen,const std::vector<std::string>& optional,bool acceptUnsignedCode,bool checkOnly,bool replace,const std::optional<std::string>& recordAs,const std::map<std::string,AppConsent>& consent) {
    settleApps();
    Installed out;
    std::vector<Recorded> records;
    {std::lock_guard lock(recordedMutex);records=readRecorded();}
    const auto signer=p.signature.key.empty()?std::string("unsigned"):signing::keyId(p.signature.key);
    auto add=[&](const Installed& i){out.added+=i.added;out.skipped+=i.skipped;out.otherBuild=out.otherBuild || i.otherBuild;
        out.notes.insert(out.notes.end(),i.notes.begin(),i.notes.end());out.code.insert(out.code.end(),i.code.begin(),i.code.end());
        out.missingItems.insert(out.missingItems.end(),i.missingItems.begin(),i.missingItems.end());};
    // Shared asset libraries: the signer owns the ID here, one listing per version, never older than what is here.
    std::vector<StagedParts::Unit*> assetsToInstall;
    for(auto& u:staged.assets){
        const auto& part=p.parts[u.part];
        const auto here=assets_.libraryVersion(part.id);
        if(here.empty()){assetsToInstall.push_back(&u);continue;}
        const auto owner=libraryOwner("asset",part.id).first;
        if(owner!=signer && !(owner=="unsigned" && replace)) // an unsigned one replaced only by the user's choice
            refuse("the asset library "+part.id+" is installed here from the key "+owner+"; this package is signed by "+signer+", another publisher");
        if(here==part.version){
            if(const auto listing=recordedListing(records,"assets",part.id,part.version);!listing.empty() && listing!=part.listing)
                refuse("the asset library "+part.id+" "+part.version+" here is not the one this package carries: one version has one set of files");
            continue; // the same: left as it is
        }
        if(assets::older(part.version,here)){out.notes.push_back(p.name+" carries the asset library "+part.id+" "+part.version+"; the newer "+here+" here is kept");continue;}
        assetsToInstall.push_back(&u);
    }
    // Libraries: the chosen optional ones; one version has one listing; the chosen items alone when items are named.
    std::vector<std::pair<StagedParts::Unit*,std::vector<std::string>>> librariesToInstall;
    for(auto& u:staged.libraries){
        const auto& part=p.parts[u.part];
        if(part.optional && !std::count(optional.begin(),optional.end(),part.id))continue;
        const bool locked=asLibraryOwn || u.package.id!=p.id;
        if(locked)libraryOwner("library",part.id); // kept now, before this package's record can replace the one it came from
        const auto listing=recordedListing(records,"library",part.id,part.version);
        if(!listing.empty() && listing!=part.listing)
            refuse("the library "+part.id+" "+part.version+" here is not the one this package carries: one version has one set of files");
        // Locked, under its own ID and not the one here already: the package's own library is refused; one it carries (an init library) is left as it is here.
        if(const auto why=locked && listing.empty()?ownerConflict("library",part.id,part.version,signer,replace):std::string();!why.empty()){
            if(u.package.id==p.id)refuse(why);
            out.notes.push_back(p.name+" carries the library "+part.id+" "+part.version+", not installed: "+why);continue;}
        std::vector<std::string> items;
        for(const auto& i:part.items)if(std::count(chosen.begin(),chosen.end(),i.id))items.push_back(i.id);
        if(!chosen.empty() && items.empty())continue;
        librariesToInstall.push_back({&u,items});
    }
    for(const auto& id:chosen)if(std::none_of(staged.libraries.begin(),staged.libraries.end(),[&](const auto& u){const auto& i=p.parts[u.part].items;return std::any_of(i.begin(),i.end(),[&](const auto& x){return x.id==id;});}))
        refuse("no item "+id+" in that package");
    // Skipped build parts: verify their manifest build claims against the held part's verified installed builds.
    for(const auto& part:p.parts){
        if(part.kind!="build" || part.platform!=platform() || (!part.root.empty() && part.root!="-"))continue;
        if(verifiedHeldBuilds(records,part).empty())refuse("a build part does not match the build installed here");
    }
    // Apps (RFC 0022, "Packaging"): this device's build of each, judged against the keys trusted for apps; a revoked key's
    // never goes in. A version here already is left as it is (one version, one set of files). An update is held to the one
    // key its newest version here was installed by, which must still be trusted for apps (another key that co-signed a
    // copy counts for nothing), and never older or equal in value under another name. A first install takes no data another
    // publisher's app left. What it may do is the person's to confirm (#710): a first install, and an update asking for a
    // permission the version here was not granted, go in only with every permission it asks for in `consent`, which only
    // the trusted client gives (json_rpc.cpp); the time of that yes is recorded with the grant.
    struct AppInstall { size_t part; Signer signer; std::string key; std::vector<std::string> permissions; uint64_t confirmed; };
    std::string unconfirmed; // the apps that wait for the person's yes
    std::vector<AppInstall> appsToInstall;
    std::map<std::string,std::vector<std::string>> appGrants; // what the record says each app is granted
    for(size_t n=0;n<p.parts.size();++n){
        const auto& part=p.parts[n];
        if(part.kind!="app" || part.platform!=platform())continue;
        auto s=judge("app",part.signatures);s.name=part.name;s.version=part.version;s.platform=part.platform;
        const auto what="the app "+part.name+" "+part.version;
        if(s.status=="revoked")refuse(what+" is signed by a revoked key ("+s.key+")");
        if(part.root.empty() || part.root=="-"){
            // Skipped as already held: it must actually be installed here with the same listing, and keeps its grants.
            const auto here=appRecord(part.id,part.version);
            if(!here.read || here.listing!=part.listing)refuse(what+" is not installed here");
            appGrants[part.id]=here.permissions;
            continue;
        }
        if(deviceName(part.id))refuse("the app ID "+part.id+" names a device on Windows");
        if(const auto twin=appCaseTwin(part.id);!twin.empty())refuse("the app "+twin+" is installed or has kept data here, whose ID differs from "+part.id+" in case alone");
        std::vector<std::string> asked;
        {
            const auto bytes=state_files::read(part.root/"app.json",256*1024);
            const std::unique_ptr<json_value_s,decltype(&std::free)> doc{json_parse(bytes.data(),bytes.size()),&std::free};
            if(const V list=member(doc.get(),"permissions"))for(auto x:array(list,64)){
                const auto name=text(x);
                if(!appPermissions.count(name))refuse(what+" asks for an unknown permission: "+name);
                if(!std::count(asked.begin(),asked.end(),name))asked.push_back(name);
            }
        }
        const auto key=s.status=="unsigned"?std::string():s.publicKey;
        const auto versions=appVersions(part.id);
        std::optional<std::vector<std::string>> granted; // the newest version's here, for an update
        uint64_t confirmed=0;
        if(std::count(versions.begin(),versions.end(),part.version)){
            const auto here=appRecord(part.id,part.version);
            if(!here.read)refuse("the record of "+what+" here cannot be read; remove it and install it again");
            if(here.listing!=part.listing)refuse(what+" here is not the one this package carries: one version has one set of files");
            appGrants[part.id]=here.permissions;
            continue;
        }
        for(const auto& v:versions)if(sameVersion(v,part.version))refuse(what+" is the same version as the "+v+" here, under another name");
        if(!versions.empty()){
            const auto newest=versions.back();
            if(assets::older(part.version,newest))refuse("the app "+part.name+" "+newest+" here is newer than this package's "+part.version);
            const auto here=appRecord(part.id,newest);
            if(!here.read)refuse("the record of the app "+part.name+" "+newest+" here cannot be read, so no update can be held to its publisher; remove it and install it again");
            if(here.key.empty())refuse("the app "+part.name+" "+newest+" here was installed unsigned, so no update can be shown to be its publisher's; remove it first");
            const auto by=std::find_if(part.signatures.begin(),part.signatures.end(),[&](const auto& x){return x.key==here.key;});
            if(by==part.signatures.end())refuse(what+" is not signed by the key that installed it ("+signing::keyId(here.key)+")");
            auto pinned=judge("app",{*by});
            if(pinned.status!="trusted")refuse(what+" is signed by the key that installed it, which is not trusted for apps here");
            pinned.name=s.name;pinned.version=s.version;pinned.platform=s.platform;s=pinned;
            granted=here.permissions;confirmed=here.confirmed;
        }else{
            bool read=true;
            const auto owner=dataOwner(part.id,read);
            std::error_code e;
            const bool data=!fs::is_empty(dataHome()/"AppData"/part.id,e) && !e;
            if(!read || (owner && (owner->first!=part.id || owner->second!=key)) || (!owner && data))
                refuse("there is kept data of the app "+(owner?owner->first:part.id)+" here that is not this publisher's; remove that data first (apps.removeData)");
        }
        // Confirmed: every permission it asks for is in the person's yes, given for this version and this signing key (what the
        // prompt showed). Needed for a first install and for an update asking more.
        const auto shown=s.status=="unsigned"?std::string():s.publicKey;
        auto yes=consent.find(part.id);
        if(yes!=consent.end() && (yes->second.version!=part.version || yes->second.key!=shown))yes=consent.end();
        const bool asksMore=!granted || std::any_of(asked.begin(),asked.end(),[&](const auto& x){return !std::count(granted->begin(),granted->end(),x);});
        if(asksMore){
            if(yes!=consent.end() && std::all_of(asked.begin(),asked.end(),[&](const auto& x){return std::count(yes->second.permissions.begin(),yes->second.permissions.end(),x)>0;}))
                confirmed=uint64_t(std::chrono::duration_cast<std::chrono::seconds>(std::chrono::system_clock::now().time_since_epoch()).count());
            else unconfirmed+=(unconfirmed.empty()?"":", ")+part.name+" "+part.version;
        }
        s.id=part.id;s.permissions=asked;s.granted=granted;
        appGrants[part.id]=asked;
        appsToInstall.push_back({n,s,key,asked,confirmed});
    }
    const bool unknownApp=std::any_of(appsToInstall.begin(),appsToInstall.end(),[](const auto& a){return a.signer.status!="trusted";});
    // Its code is judged before anything goes in (RFC 0006): unknown code refuses the whole package. With an app of an unknown
    // source the builds' refusal is said here with the apps', in one.
    const auto decided=out.notes;
    if(staged.plugins)add(installUnpacked(staged.plugins->package,staged.plugins->into,false,{},acceptUnsignedCode || unknownApp,false,true,false,replace));
    for(const auto& a:appsToInstall)out.code.push_back(a.signer);
    // An app waiting for the person's yes asks for it first, unless builds of an unknown source wait for theirs: the prompt
    // marks an app's unknown publisher itself, so its yes is the yes to that app's code too (the client sends both).
    const bool unknownBuild=std::any_of(out.code.begin(),out.code.end(),[](const auto& s){return s.kind!="app" && (s.status=="unsigned" || s.status=="unknown");});
    if(!unconfirmed.empty() && (acceptUnsignedCode || !unknownBuild))
        throw CodeRefused("permissions","the app "+unconfirmed+" waits for you to confirm what it may do; install it from the install prompt",out.code);
    if(unknownApp && !acceptUnsignedCode){
        std::string unknown;
        for(const auto& s:out.code)if(s.status=="unsigned" || s.status=="unknown")
            unknown+=(unknown.empty()?"":", ")+s.name+" "+s.version+" ("+s.platform+")"+(s.status=="unsigned"?" unsigned":" by an unknown key "+s.key);
        throw CodeRefused("unknown-source","it runs code from an unknown source: "+unknown+"; install it accepting unsigned code to go ahead",out.code);
    }
    if(checkOnly)return out;
    out.code.clear();out.notes=decided; // judged again as each build goes in
    // An update is all or nothing (#220): each folder it changes is kept aside first, large files as hard links (every
    // writer here replaces those by rename), and put back with packages.json if any step fails, so the device is on the old version whole.
    // What this call adds fresh is removed instead.
    const auto aside=stagingFolder("install");
    std::vector<std::pair<fs::path,fs::path>> kept; // each folder and its copy
    std::vector<std::pair<std::string,std::string>> keptAssets; // each asset library kept aside, and its version then
    std::vector<std::function<void()>> undo;
    auto keep=[&](fs::path folder){
        std::error_code e;
        if(!fs::is_directory(fs::symlink_status(folder,e)))return;
        // Under its name on disk: on a case-insensitive file system an ID differing only in case finds it, and a rollback puts it back as it was.
        for(const auto& entry:fs::directory_iterator(folder.parent_path(),e))if(fs::equivalent(entry.path(),folder,e))folder=entry.path();
        if(std::any_of(kept.begin(),kept.end(),[&](const auto& k){return k.first==folder;}))return;
        const auto to=aside/std::to_string(kept.size());
        fs::create_directories(to);
        for(auto i=fs::recursive_directory_iterator(folder);i!=fs::recursive_directory_iterator();++i){
            const auto there=to/fs::relative(i->path(),folder);
            if(i->is_symlink())fs::copy_symlink(i->path(),there);
            else if(i->is_directory())fs::create_directories(there);
            // Small files copied: some are rewritten in place (plugin.json, assets.tsv), which would change a link's copy too.
            else if(fs::file_size(i->path())<(1u<<20))fs::copy_file(i->path(),there);
            else{fs::create_hard_link(i->path(),there,e);if(e){e.clear();fs::copy_file(i->path(),there);}}
        }
        kept.push_back({folder,to});
    };
    std::string recorded;
    {std::lock_guard lock(recordedMutex);std::error_code e;if(fs::exists(recordedFile(),e)){const auto bytes=state_files::read(recordedFile(),16*1024*1024);recorded.assign(bytes.begin(),bytes.end());}}
    // A failure injected after a step (tests of the rollback): OSCAIRN_INSTALL_FAULT=assets, builds, libraries, apps or record.
    auto step=[](const char* done){if(const char* f=std::getenv("OSCAIRN_INSTALL_FAULT");f && std::string(f)==done)throw std::runtime_error(std::string("a failure injected after the ")+done);};
    try{
        for(auto* u:assetsToInstall){
            const auto& part=p.parts[u->part];
            const auto before=assets_.libraryVersion(part.id);
            if(before.empty())undo.push_back([this,id=part.id]{try{assets_.removeLibrary(id);}catch(const std::exception&){}});
            else{keep(assets_.root().parent_path()/"AssetLibraries"/part.id);keptAssets.push_back({part.id,before});}
            add(installUnpacked(u->package,u->into,false,{},acceptUnsignedCode,false,false,true,false));
            writeAtomically(signerFile(assets_,part.id),signer+'\n');
        }
        step("assets");
        if(staged.plugins){
            std::vector<fs::path> made;
            for(const auto& q:staged.plugins->package.plugins){
                const auto folder=storeFolder(q.format,q.id,q.version);
                if(fs::exists(folder))keep(folder);else made.push_back(folder);
            }
            undo.push_back([made]{std::error_code e;for(const auto& f:made)fs::remove_all(f,e);});
            add(installUnpacked(staged.plugins->package,staged.plugins->into,false,{},acceptUnsignedCode,false,false,false,replace));
            // Each plugin's own asset libraries (plugins[].assets), a root they stay installed for.
            for(const auto& q:p.plugins){
                std::error_code e;
                if(!fs::is_directory(storeFolder(q.format,q.id,q.version),e))continue;
                std::string needs;for(const auto& d:q.assets)needs+=d.id+'\t'+d.version+'\n';
                const auto list=storeFolder(q.format,q.id,q.version)/"assets.tsv";
                if(needs.empty())fs::remove(list,e);else state_files::write(list,needs.data(),needs.size());
            }
        }
        step("builds");
        // Required libraries, then the optional ones chosen (stageParts keeps the manifest's order; the roles sort them here).
        std::stable_sort(librariesToInstall.begin(),librariesToInstall.end(),[&](const auto& a,const auto& b){return !p.parts[a.first->part].optional && p.parts[b.first->part].optional;});
        for(auto& [u,items]:librariesToInstall){
            // The package's own library (an export's items) goes where the user chose; one it carries from another package
            // (an init library) is that package's, locked.
            const bool asLibrary=asLibraryOwn || u->package.id!=p.id;
            const auto root=library().libraries()/u->package.id;
            if(asLibrary && !fs::exists(root))undo.push_back([this,root]{std::error_code e;fs::remove_all(root,e);});
            else if(asLibrary)keep(root);
            add(installUnpacked(u->package,u->into,asLibrary,items,acceptUnsignedCode,false,false,false,false));
            // A locked library keeps its package's license texts, which an export of its items carries (RFC 0052).
            if(asLibrary)for(const auto& q:p.parts)if(q.kind=="licenses" && !q.root.empty() && q.root!="-"){
                std::error_code e;fs::remove_all(root/"Licenses",e);fs::copy(q.root,root/"Licenses",fs::copy_options::recursive);}
            // One the same as what is here (one version, one listing) is left as it is, its owner too.
            if(asLibrary && recordedListing(records,"library",p.parts[u->part].id,p.parts[u->part].version).empty())ownerKept("library",u->package.id,p.parts[u->part].version,signer);
        }
        step("libraries");
        // Each app beside its earlier versions, which stay until it has started once (appStarted, appFailed).
        for(const auto& app:appsToInstall){
            const auto& part=p.parts[app.part];
            const auto folder=appFolder(part.id,part.version);
            removeApp(folder); // an install of it cut short
            undo.push_back([folder]{removeApp(folder);});
            fs::create_directories(folder);
            moveInto(part.root,folder/platform());
            // A package keeps no file modes: the program app.json names for this device is made runnable, and nothing else.
            // One it does not name, or names outside its folder, leaves the app installed but unable to run here.
            {
                const auto bytes=state_files::read(folder/platform()/"app.json",256*1024);
                const std::unique_ptr<json_value_s,decltype(&std::free)> doc{json_parse(bytes.data(),bytes.size()),&std::free};
                const V program=doc?detail::member(detail::member(doc.get(),"builds"),platform()):nullptr;
                const fs::path relative=program && program->type==json_type_string?fs::path(text(program)):fs::path();
                std::error_code e;
                if(!relative.empty() && relative.is_relative() && !relative.has_root_name() && std::none_of(relative.begin(),relative.end(),[](const fs::path& c){return c==".." || c==".";}) &&
                   fs::is_regular_file(fs::symlink_status(folder/platform()/relative,e)))
                    fs::permissions(folder/platform()/relative,fs::perms::owner_exec|fs::perms::group_exec|fs::perms::others_exec,fs::perm_options::add,e);
            }
            std::string granted;for(const auto& x:app.permissions)granted+=(granted.empty()?"":",")+quote(x);
            writeAtomically(folder/"installed.json","{\"listing\":"+quote(part.listing)+",\"name\":"+quote(part.name)+",\"installed\":"+std::to_string(part.installed)+
                                                ",\"key\":"+quote(app.key)+",\"status\":"+quote(app.signer.status)+",\"permissions\":["+granted+"],\"confirmed\":"+std::to_string(app.confirmed)+"}\n");
            appWritable(folder,false); // the version whole, its record too
            std::error_code e;
            if(!fs::exists(ownerFile(part.id),e)){
                undo.push_back([id=part.id]{std::error_code x;fs::remove(ownerFile(id),x);});
                fs::create_directories(ownerFile(part.id).parent_path());
                writeAtomically(ownerFile(part.id),part.id+'\n'+app.key+'\n');
            }
            fs::create_directories(dataHome()/"AppData"/part.id);
            out.code.push_back(app.signer);
        }
        step("apps");
        if(recordAs)recordParts(p,optional,*recordAs,out.otherBuild,appGrants);
        step("record");
    }catch(...){
        std::error_code e;
        for(auto at=undo.rbegin();at!=undo.rend();++at)(*at)();
        for(const auto& [folder,copy]:kept){fs::remove_all(folder,e);fs::rename(copy,folder,e);}
        for(const auto& [id,version]:keptAssets)try{assets_.registerFolder(assets_.root().parent_path()/"AssetLibraries"/id/version,id);}catch(const std::exception&){}
        {std::lock_guard lock(recordedMutex);if(recorded.empty())fs::remove(recordedFile(),e);else writeAtomically(recordedFile(),recorded);}
        fs::remove_all(aside,e);
        library().rescan();
        throw;
    }
    {std::error_code e;fs::remove_all(aside,e);}
    // What it needs that it does not carry: each plugin's asset libraries, and the packages it names.
    for(const auto& q:p.plugins)for(const auto& d:q.assets)
        if(assets_.libraryRoot(d.id,d.version).empty())
            out.notes.push_back(q.name+" needs the asset library "+d.id+" "+d.version+" or later, which is not installed"+(assets_.libraryVersion(d.id).empty()?"":" (this device has "+assets_.libraryVersion(d.id)+")"));
    for(const auto& d:p.dependencies)
        if(!packageInstalled(d.id,d.version))out.notes.push_back(p.name+" needs the package "+d.id+" "+d.version+" or later, which is not installed");
    if(p.modelsFor && (!recordAs || recordAs->empty())){
        const auto mf=describeModelsFor(p.modelsFor->id,p.modelsFor->version);
        if(!mf.installed && !mf.warning.empty())out.notes.push_back(mf.warning);
        out.modelsFor=mf;
    }
    for(const auto& q:p.plugins)
        if(std::none_of(p.parts.begin(),p.parts.end(),[&](const auto& part){return part.kind=="build" && part.platform==platform() && std::any_of(part.builds.begin(),part.builds.end(),[&](const auto& b){return b.format==q.format && b.id==q.id && b.version==q.version;});}))
            out.notes.push_back(q.name+" "+q.version+" has no build for this device in the package");
    return out;
}

void Session::recordParts(const Package4& p,const std::vector<std::string>& optional,const std::string& repository,bool otherBuild,const std::map<std::string,std::vector<std::string>>& appGrants) {
    const auto existing=[&]{std::lock_guard lock(recordedMutex);return readRecorded();}();
    Recorded r{{p.id,p.release,"package",repository,otherBuild?std::string():p.manifestSha256,{},otherBuild},{}};
    if(!otherBuild && !p.signature.key.empty())r.package.signers.push_back(signing::keyId(p.signature.key));
    r.package.name=p.name;
    for(const auto& d:p.dependencies)r.needs.push_back({d.id,d.version});
    for(const auto& part:p.parts){
        if((part.kind=="build" || part.kind=="app") && part.platform!=platform())continue; // this device's builds are what it holds
        if(part.optional && !std::count(optional.begin(),optional.end(),part.id))continue;
        if(part.kind=="library" && !fs::is_directory(library().libraries()/part.id))continue; // copied into the user's own storage, or not chosen
        std::vector<std::string> grants;
        if(part.kind=="app"){
            const auto here=appRecord(part.id,part.version);
            if(!here.read || here.listing!=part.listing)continue; // never record an app part that is not installed with this listing
            grants=appGrants.count(part.id)?appGrants.at(part.id):here.permissions;
        }
        std::vector<std::tuple<std::string,std::string,std::string>> builds;
        if(part.kind=="build"){
            if(part.root.empty() || part.root=="-"){
                builds=verifiedHeldBuilds(existing,part);
                if(builds.empty())continue; // never record unverified manifest claims for a skipped build part
            }else{
                for(const auto& b:part.builds)builds.push_back({b.format,b.id,b.version});
            }
        }
        r.package.parts.push_back({part.kind,part.optional?"optional":"required",part.id,part.version,part.name,part.platform,uint32_t(part.items.size()),0,part.installed});
        r.listings.push_back(part.listing);
        r.grants.push_back(std::move(grants));
        for(const auto& b:builds)r.plugins.push_back(b);
        r.partBuilds.push_back(std::move(builds));
    }
    r.optional=optional;
    if(r.package.parts.empty())return; // its libraries copied into the user's own storage: no package is installed
    std::lock_guard lock(recordedMutex);
    auto all=readRecorded();
    // A format 4 package is installed at one release at a time; what it carries is its parts'.
    std::erase_if(all,[&](const auto& x){return x.package.id==p.id;});
    all.push_back(std::move(r));
    writeRecorded(all);
}

std::vector<HeldPart> Session::heldListings() {
    const auto libraries=library().installed();
    std::vector<HeldPart> out;
    std::lock_guard lock(recordedMutex);
    for(const auto& r:readRecorded())for(size_t i=0;i<r.package.parts.size() && i<r.listings.size();++i){
        const auto& q=r.package.parts[i];
        const bool here=q.kind=="library"?std::any_of(libraries.begin(),libraries.end(),[&](const auto& l){return l.id==q.id;}):
                        q.kind=="assets"?assets_.libraryVersion(q.id)==q.version:
                        q.kind=="build"?!r.package.otherBuild && q.platform==platform() && [&]{const auto& builds=(i<r.partBuilds.size() && !r.partBuilds[i].empty())?r.partBuilds[i]:r.plugins;return !builds.empty() && std::all_of(builds.begin(),builds.end(),[](const auto& p){return !storedPlugin(std::get<0>(p),std::get<1>(p),std::get<2>(p)).empty();});}():
                        q.kind=="app"?q.platform==platform() && [&]{const auto a=appRecord(q.id,q.version);return a.read && a.listing==r.listings[i];}():
                        false; // a licenses part goes beside each new build, so it is always read
        if(here && !r.listings[i].empty())out.push_back({q.kind,q.id,q.version,q.platform,r.listings[i],q.kind!="build"?BuildKeys{}:i<r.partBuilds.size() && !r.partBuilds[i].empty()?r.partBuilds[i]:r.plugins});
    }
    return out;
}

std::vector<std::pair<Control::InstalledPackage,std::vector<std::string>>> Session::packagesHolding(const std::string& format,const std::string& id,const std::string& version) {
    const auto libraries=library().installed();
    std::vector<std::pair<InstalledPackage,std::vector<std::string>>> out;
    std::lock_guard lock(recordedMutex);
    for(const auto& r:readRecorded()){
        // An export installed here holds builds too, but it is no plugin's source: its own library part has its ID.
        if(std::any_of(r.package.parts.begin(),r.package.parts.end(),[&](const auto& q){return q.kind=="library" && q.id==r.package.id;}))continue;
        if((r.package.kind=="package" || r.package.kind=="plugin") && present(r,libraries,assets_) && std::count(r.plugins.begin(),r.plugins.end(),std::make_tuple(format,id,version)))out.push_back({r.package,r.listings});
    }
    return out;
}

std::vector<Control::RemovalWarning> Session::removePackagePart(const std::string& id,const std::string& part) {
    std::lock_guard lock(recordedMutex);
    auto all=readRecorded();
    const auto r=std::find_if(all.begin(),all.end(),[&](const auto& x){return x.package.id==id && x.package.kind=="package";});
    if(r==all.end())refuse("no package "+id+" with parts is installed");
    const auto q=std::find_if(r->package.parts.begin(),r->package.parts.end(),[&](const auto& x){return x.id==part && x.kind=="library";});
    if(q==r->package.parts.end() || q->role!="optional")refuse(part+" is not an optional part of "+id+" installed here");
    auto& l=library();l.rescan();
    std::vector<Control::LibraryItem> removed;
    for(const auto& item:l.allItems())if(item.library==part)removed.push_back(item);
    const auto warnings=removalWarnings(l,assets_,removed);
    // Only that library goes: items the user copied or edited are the user's (RFC 0050, "Part roles").
    std::error_code e;
    fs::remove_all(l.libraries()/part,e);
    if(size_t(q-r->package.parts.begin())<r->grants.size())r->grants.erase(r->grants.begin()+(q-r->package.parts.begin()));
    if(size_t(q-r->package.parts.begin())<r->partBuilds.size())r->partBuilds.erase(r->partBuilds.begin()+(q-r->package.parts.begin()));
    r->listings.erase(r->listings.begin()+(q-r->package.parts.begin()));
    r->package.parts.erase(q);
    std::erase(r->optional,part);
    writeRecorded(all);
    l.rescan();l.forgetOrphans();
    return warnings;
}

void Session::forgetRemoved() {
    const auto libraries=library().installed();
    std::lock_guard lock(recordedMutex);
    auto all=readRecorded();
    if(std::erase_if(all,[&](const auto& r){return !present(r,libraries,assets_);}))writeRecorded(all);
}

std::vector<std::string> Session::packageDependents(const std::string& id) {
    const auto libraries=library().installed();
    std::vector<std::string> out;
    std::lock_guard lock(recordedMutex);
    for(const auto& r:readRecorded())
        if(r.package.id!=id && present(r,libraries,assets_) && (std::any_of(r.needs.begin(),r.needs.end(),[&](const auto& n){return n.first==id;}) ||
                                                                std::any_of(r.package.parts.begin(),r.package.parts.end(),[&](const auto& q){return q.kind=="assets" && q.id==id;})))
            out.push_back(r.package.id+(r.package.version.empty()?"":" "+r.package.version));
    return out;
}

bool Session::packageInstalled(const std::string& id,const std::string& least) {
    const auto all=installedPackages();
    return std::any_of(all.begin(),all.end(),[&](const auto& p){return p.id==id && (p.version.empty() || least.empty() || !assets::older(p.version,least));});
}

std::vector<Control::InstalledPackage> Session::installedPackages() {
    settleApps();
    const auto libraries=library().installed();
    std::vector<InstalledPackage> out;
    std::vector<std::vector<std::string>> builds; // each recorded one's plugin builds here
    {
        std::lock_guard lock(recordedMutex);
        for(const auto& r:readRecorded())if(present(r,libraries,assets_)){
            out.push_back(r.package);
            builds.emplace_back();
            for(const auto& [format,id,version]:r.plugins)if(const auto at=storedPlugin(format,id,version);!at.empty())builds.back().push_back(at.string());
            // Recorded before records carried names: a plugin package's first plugin's.
            if(r.package.name.empty() && r.package.kind=="plugin" && !r.plugins.empty())out.back().name=storedName(std::get<0>(r.plugins.front()),std::get<1>(r.plugins.front()),std::get<2>(r.plugins.front()));
        }
    }
    // Installed before installs were recorded: each asset library at its version, each locked library at a version unknown.
    auto listed=[&](const std::string& id){return std::any_of(out.begin(),out.end(),[&](const auto& p){return p.id==id || std::any_of(p.parts.begin(),p.parts.end(),[&](const auto& q){return q.id==id;});});};
    for(const auto& id:assets_.installedLibraries())if(!listed(id))out.push_back({id,assets_.libraryVersion(id),"asset",{}});
    for(const auto& l:libraries)if(!listed(l.id))out.push_back({l.id,{},"library",{}});
    const auto assetLibraries=assets_.libraries();
    for(auto& p:out){
        if(p.kind=="asset")p.dependency=assets_.libraryTerms(p.id).dependency;
        if(!p.name.empty())continue;
        if(p.kind=="library"){for(const auto& l:libraries)if(l.id==p.id)p.name=l.name;}
        else if(p.kind=="asset"){for(const auto& l:assetLibraries)if(l.id==p.id)p.name=l.name;}
    }
    for(auto& p:out)for(auto& q:p.parts)if(q.kind=="app"){const auto a=appRecord(q.id,q.version);if(a.read)q.status=a.status;}
    markWithdrawn(out,builds);
    return out;
}

void Session::uninstallLibrary(const std::string& id) { uninstallLibrary(id,false); }
void Session::uninstallLibrary(const std::string& id,bool evenIfUsed) {
    auto& l=library();
    const auto all=l.installed();
    if(std::none_of(all.begin(),all.end(),[&](const auto& x){return x.id==id;}))bad("no such library installed");
    if(!evenIfUsed){
        // Packages carrying this library (its own format 3 or 4 package, or a format 4 package holding it as a library part):
        // refuse while any installed package declares a dependency on one of them. (Removing the library folder leaves any
        // plugins a format 4 export also carried in place, so items using those plugins are not dependents of uninstallLibrary.)
        std::vector<std::string> holders{id};
        std::vector<Recorded> records;
        {std::lock_guard lock(recordedMutex);records=readRecorded();}
        for(const auto& r:records)if(r.package.kind=="package" && present(r,all,assets_) && r.package.id!=id &&
            std::any_of(r.package.parts.begin(),r.package.parts.end(),[&](const auto& q){return q.kind=="library" && q.id==id;}))
            holders.push_back(r.package.id);
        for(const auto& h:holders){
            std::string list;size_t n=0;
            for(const auto& r:records)if(r.package.id!=h && present(r,all,assets_) &&
                std::any_of(r.needs.begin(),r.needs.end(),[&](const auto& dep){return dep.first==h;}))
                {list+=(list.empty()?"":", ")+r.package.id+(r.package.version.empty()?"":" "+r.package.version);++n;}
            if(n)bad(h+" is needed by "+list+"; remove "+(n==1?"it":"them")+" first");
        }
    }
    fs::remove_all(l.libraries()/id); // readPackage: the ID is a plain name
    l.rescan();l.forgetOrphans();
    forgetRemoved();
}

std::vector<Control::InstalledPlugin> Session::installedPlugins() {
    // What each library item uses. shortcut: reads every item's document on each call; keep it in
    // the library's index when libraries reach thousands of items.
    std::vector<std::pair<std::string,std::set<std::tuple<std::string,std::string,std::string>>>> uses;
    // RFC 0043: a source that cannot be read keeps every version, as nothing says which it needs; never counted as unused.
    std::vector<std::string> unreadable;
    // A library folder the user added whose drive is away, or that cannot be listed, lists none of its items: it keeps them all.
    for(const auto& folder:libraryFolders()){
        std::error_code e;
        fs::directory_iterator listed(folder,e);
        if(e || !fs::is_directory(folder,e))unreadable.push_back(folder);
    }
    // Only Performances and Sounds pin plugin versions (their nodes); other item types hold none.
    // A document whose nodes cannot be read as the format says keeps every version too.
    auto pinsOf=[](V doc){
        const V nodes=member(doc,"nodes");
        if(!nodes || nodes->type!=json_type_array)bad("no nodes list");
        std::set<std::tuple<std::string,std::string,std::string>> plugins;
        for(auto node:nodeList(doc)){
            const V plugin=member(node,"plugin");
            const auto format=text(field(plugin,"format")),id=text(field(plugin,"id")),version=text(field(plugin,"version"));
            if(format.empty() || id.empty() || version.empty())bad("a node names no plugin");
            plugins.insert({format,id,version});
        }
        return plugins;
    };
    for(const auto& item:library().items()){
        const auto type=itemType(item.kind);
        if(!type || (type->format!="oscairn.performance" && type->format!="oscairn.sound"))continue; // a type whose documents hold no plugins
        try{
            const auto bytes=state_files::read(fs::path(item.path)/type->document,4*1024*1024);
            const std::unique_ptr<json_value_s,decltype(&std::free)> doc{json_parse(bytes.data(),bytes.size()),&std::free};
            if(!doc)bad("not JSON");
            uses.push_back({item.name.empty()?"Untitled":item.name,pinsOf(doc.get())});
        }catch(const std::exception&){unreadable.push_back(item.name.empty()?"Untitled":item.name);}
    }
    // Performances saved outside the library (performance.save's folders), as they are while their folder is here.
    std::vector<std::pair<std::string,std::set<std::tuple<std::string,std::string,std::string>>>> outside;
    for(const auto& [folder,saved]:assets_.roots()){
        std::error_code e;
        if(!fs::exists(folder,e) && fs::exists(folder.parent_path(),e))continue; // deleted from a folder that is here: gone
        try{
            const auto bytes=state_files::read(folder/"performance.json",4*1024*1024);
            const std::unique_ptr<json_value_s,decltype(&std::free)> doc{json_parse(bytes.data(),bytes.size()),&std::free};
            if(!doc)bad("not JSON");
            outside.push_back({folder.string(),pinsOf(doc.get())});
        }catch(const std::exception&){unreadable.push_back(folder.string());} // away (a drive not here) or unreadable: it keeps them
    }
    // Kept moves (Moves/<move>/move.json): the version they moved from, which undoing them needs.
    std::vector<std::pair<std::string,std::tuple<std::string,std::string,std::string>>> moved;
    // A move still settling counts as kept too; one whose journal cannot be read keeps every version.
    {std::error_code e;for(const auto& m:fs::directory_iterator(dataHome()/"Moves",e)){
        if(!m.is_directory() || m.path().filename().string().front()=='.')continue;
        try{
            const auto bytes=state_files::read(m.path()/"move.json",1024*1024);
            const std::unique_ptr<json_value_s,decltype(&std::free)> doc{json_parse(bytes.data(),bytes.size()),&std::free};
            if(!doc)bad("not JSON");
            const V plugin=field(doc.get(),"plugin");
            moved.push_back({text(field(doc.get(),"date")),{text(field(plugin,"format")),text(field(plugin,"id")),text(field(plugin,"version"))}});
        }catch(const std::exception&){unreadable.push_back("kept move "+m.path().filename().string());}
    }}
    // The builds the undo history and an audition's set-aside Performance hold: edit.undo and audition.stop put them back.
    std::set<std::string> undoing,setAside;
    auto held=[](const Model* m,std::set<std::string>& into){
        if(m)for(const auto& [n,named]:m->nodes)if(named.second.host && named.second.host->failure().empty())into.insert(named.second.host->descriptor().path); // a stand-in holds no build
    };
    auto heldBySteps=[&](const std::vector<Step>& steps,std::set<std::string>& into){for(const auto& s:steps){held(s.before.get(),into);held(s.after.get(),into);}};
    heldBySteps(undo_,undoing);heldBySteps(redo_,undoing);
    if(audition_){held(audition_->before.get(),setAside);heldBySteps(audition_->undo,setAside);heldBySteps(audition_->redo,setAside);}
    std::vector<InstalledPlugin> out;
    std::error_code e;
    for(const auto* format:{"clap","lv2"})
        if(fs::is_directory(dataHome()/"Plugins"/format,e))for(const auto& entry:fs::directory_iterator(dataHome()/"Plugins"/format,e)){
            const auto leaf=entry.path().filename().string();
            if(entry.is_directory() && leaf.front()=='.' && leaf.size()>9 && leaf.compare(leaf.size()-9,9,".removing")==0){std::error_code ignored;fs::remove_all(entry.path(),ignored);} // a removal cut short
            if(!entry.is_directory() || leaf.front()=='.')continue;
            auto p=storedIdentity(entry.path());
            if(p.id.empty() || p.format!=format || storeFolder(p.format,p.id,p.version)!=entry.path())continue;
            if(!p.claimKey.empty() && !storedSignedBy(p.format,p.id,p.version,p.claimKey)){p.opensStateFrom.clear();p.soundChanges.clear();p.claimKey.clear();} // a claim no stored build's signer made is shown as none
            for(const auto& [forPlatform,build]:storedBuilds(p.format,p.id,p.version)){
                p.platforms.push_back(forPlatform);
                if(fs::is_regular_file(build,e))p.bytes+=fs::file_size(build,e);
                else for(const auto& f:fs::recursive_directory_iterator(build,e))if(f.is_regular_file())p.bytes+=f.file_size();
            }
            for(const auto& [name,plugins]:uses)if(plugins.count({p.format,p.id,p.version}))p.usedBy.push_back(name);
            const auto here=realFolder(entry.path()/platform());
            for(const auto& n:nodes_)if(inside(written(graph_.host(n.first).descriptor().path),here) && graph_.host(n.first).failure().empty())p.open=true; // a stand-in plays nothing
            // What keeps it (RFC 0043): the items using it, the open Performance, Performances saved outside the library, kept moves, a keep mark.
            for(const auto& name:p.usedBy)p.keptBy.push_back({"item",name});
            if(p.open)p.keptBy.push_back({"open","the open Performance"});
            auto among=[&](const std::set<std::string>& paths){return std::any_of(paths.begin(),paths.end(),[&](const auto& x){return inside(written(x),here);});};
            if(among(undoing))p.keptBy.push_back({"undo","the open Performance's undo history"});
            if(among(setAside))p.keptBy.push_back({"audition","the Performance set aside for an audition"});
            for(const auto& [folder,plugins]:outside)if(plugins.count({p.format,p.id,p.version}))p.keptBy.push_back({"outside",folder});
            for(const auto& [date,plugin]:moved)if(plugin==std::make_tuple(p.format,p.id,p.version))p.keptBy.push_back({"move",date});
            if(p.kept)p.keptBy.push_back({"kept",""});
            for(const auto& what:unreadable)p.keptBy.push_back({"unreadable",what});
            out.push_back(std::move(p));
        }
    // The newest installed version of each plugin is never offered for removal, so new sounds have one.
    for(auto& p:out)p.newest=std::none_of(out.begin(),out.end(),[&](const auto& q){return q.format==p.format && q.id==p.id && assets::older(p.version,q.version);});
    std::sort(out.begin(),out.end(),[](const auto& a,const auto& b){return std::tie(a.name,a.version)<std::tie(b.name,b.version);});
    return out;
}

void Session::removePlugin(const std::string& format,const std::string& id,const std::string& version,const std::string& forPlatform) { removePlugin(format,id,version,forPlatform,false); }

void Session::keepPlugin(const PluginVersion& plugin,bool keep) {
    const auto folder=storeFolder(plugin.format,plugin.id,plugin.version);
    auto p=storedIdentity(folder);
    if(p.id!=plugin.id || p.version!=plugin.version || p.format!=plugin.format)bad("that plugin is not installed");
    p.kept=keep;
    writeIdentity(folder,p);
}

// RFC 0043: never on its own; what keeps each version is read again just before it goes.
std::vector<Control::UnusedPlugin> Session::removeUnusedPlugins(const std::vector<PluginVersion>& remove) {
    if(versionJobRunning())bad("a version job is running; wait for it to finish");
    std::vector<UnusedPlugin> out;
    auto unused=[](const InstalledPlugin& p){return p.keptBy.empty() && !p.newest;};
    if(remove.empty()){for(const auto& p:installedPlugins())if(unused(p))out.push_back({p.format,p.id,p.version,p.name,p.bytes});return out;}
    for(const auto& r:remove){
        const auto all=installedPlugins(); // read again just before each removal
        const auto p=std::find_if(all.begin(),all.end(),[&](const auto& q){return q.format==r.format && q.id==r.id && q.version==r.version;});
        if(p==all.end())bad(r.id+" "+r.version+" is not installed");
        UnusedPlugin u{p->format,p->id,p->version,p->name,p->bytes,false,p->keptBy};
        if(p->newest)u.keptBy.push_back({"newest",""});
        if(unused(*p))try{removePlugin(p->format,p->id,p->version,{},false);u.removed=true;}catch(const std::exception& e){u.keptBy.push_back({"refused",e.what()});}
        out.push_back(std::move(u));
    }
    return out;
}
void Session::removePlugin(const std::string& format,const std::string& id,const std::string& version,const std::string& forPlatform,bool evenIfUsed) {
    if(!forPlatform.empty() && !knownPlatform(forPlatform))bad("unknown platform "+forPlatform);
    const auto folder=storeFolder(format,id,version);
    const auto p=storedIdentity(folder);
    if(p.id!=id || p.version!=version || p.format!=format)bad("that plugin is not installed");
    // This device's build of a plugin of a package another package needs.
    if(!evenIfUsed && (forPlatform.empty() || forPlatform==platform())){
        std::vector<InstalledPackage> holders;
        {std::lock_guard lock(recordedMutex);for(const auto& r:readRecorded())if(std::count(r.plugins.begin(),r.plugins.end(),std::make_tuple(format,id,version)))holders.push_back(r.package);}
        for(const auto& h:holders)refuseDependents(*this,h.id,h.version,h.kind);
    }
    if(forPlatform.empty() || forPlatform==platform()){
        const auto here=realFolder(folder/platform());
        for(const auto& n:nodes_)if(inside(written(graph_.host(n.first).descriptor().path),here) && graph_.host(n.first).failure().empty())
            bad("the open Performance plays "+(p.name.empty()?id:p.name)+"; remove it from the Performance or open another first");
    }
    std::error_code e;
    if(!forPlatform.empty()){
        if(!fs::is_directory(folder/forPlatform,e))bad("that plugin has no "+forPlatform+" build installed");
        fs::remove_all(folder/forPlatform);
        if(!storedBuilds(format,id,version).empty()){forgetRemoved();return;}
    }
    // Out of the store's sight first, so a removal cut short leaves nothing half there.
    const auto gone=folder.parent_path()/("."+folder.filename().string()+".removing");
    fs::remove_all(gone,e);fs::rename(folder,gone);fs::remove_all(gone,e);
    forgetRemoved();
}

// What removing a package means (packages.removal): everything is read once (the packages with
// what each needs, what each library item uses), then who uses a package is reckoned in memory,
// for the package and for each of its dependencies once it and the unused before it are gone.
Control::PackageRemoval Session::packageRemoval(const std::string& id,const std::string& version) {
    using Key=std::tuple<std::string,std::string,std::string>;
    struct Unit { PackagePart part; bool listed=true; std::set<Key> plugins; std::vector<fs::path> folders; std::set<std::string> hashes; std::vector<std::pair<std::string,std::string>> needs;
                  std::set<std::string> assetIds = {}, libraryIds = {}, appIds = {}; }; // the asset libraries, libraries and apps it holds: its own ID, or a format 4 package's parts
    struct Use { std::string library,name; std::set<Key> plugins; std::vector<assets::Ref> refs; bool unknown=false; };
    using Going=std::vector<std::pair<std::string,std::string>>; // packages leaving: an ID, at a version or (empty) every one
    auto bytes=[](const fs::path& root){uint64_t n=0;std::error_code e;for(const auto& f:fs::recursive_directory_iterator(root,e))if(f.is_regular_file(e))n+=f.file_size(e);return n;};

    std::vector<Unit> units;
    {
        const auto installed=installedPackages();
        std::vector<Recorded> records;
        {std::lock_guard lock(recordedMutex);records=readRecorded();}
        for(const auto& p:installed){
            Unit u{{p.id,p.version,p.kind,p.name.empty()?p.id:p.name}};
            for(const auto& r:records)if(r.package.id==p.id && r.package.version==p.version && r.package.kind==p.kind){
                if(p.kind=="plugin" || p.kind=="package")u.plugins.insert(r.plugins.begin(),r.plugins.end()); // builds a library archive carried stay in the store when it goes
                u.needs=r.needs;
            }
            if(p.kind=="asset")u.assetIds.insert(p.id);
            if(p.kind=="library")u.libraryIds.insert(p.id);
            // A format 4 package's asset libraries are held by every package carrying them: each counts as its own.
            for(const auto& q:p.parts){if(q.kind=="assets")u.assetIds.insert(q.id);if(q.kind=="library")u.libraryIds.insert(q.id);if(q.kind=="app")u.appIds.insert(q.id);}
            for(const auto& a:u.assetIds){const auto held=assets_.hashes(a);u.hashes.insert(held.begin(),held.end());}
            for(const auto& [f,i,v]:u.plugins)u.folders.push_back(realFolder(storeFolder(f,i,v)/platform()));
            units.push_back(std::move(u));
        }
    }
    // The asset libraries each stored plugin needs (assets.tsv): its package's needs, or its own when no package is recorded for it.
    std::error_code e;
    for(const auto* format:{"clap","lv2"})
        for(const auto& entry:fs::directory_iterator(dataHome()/"Plugins"/format,e)){
            std::ifstream in(entry.path()/"assets.tsv");std::string line;std::vector<std::pair<std::string,std::string>> needs;
            while(std::getline(in,line))if(const auto tab=line.find('\t');tab!=std::string::npos)needs.push_back({line.substr(0,tab),line.substr(tab+1)});
            if(needs.empty())continue;
            const auto p=storedIdentity(entry.path());const Key key{p.format,p.id,p.version};
            auto holder=std::find_if(units.begin(),units.end(),[&](const Unit& u){return u.plugins.count(key)>0;});
            if(holder==units.end()){units.push_back({{p.id,p.version,"plugin",p.name.empty()?p.id:p.name},false,{key},{realFolder(entry.path()/platform())}});holder=units.end()-1;}
            holder->needs.insert(holder->needs.end(),needs.begin(),needs.end());
        }

    // What each library item with a document uses, and each Performance saved outside the library (as assetLibraryUsers reckons them).
    std::vector<Use> uses;
    auto pluginsOf=[](const fs::path& document){
        const auto bytes=state_files::read(document,4*1024*1024);
        const std::unique_ptr<json_value_s,decltype(&std::free)> doc{json_parse(bytes.data(),bytes.size()),&std::free};
        std::set<Key> out;
        if(doc)for(auto node:nodeList(doc.get())){const V plugin=field(node,"plugin");out.insert({text(field(plugin,"format")),text(field(plugin,"id")),text(field(plugin,"version"))});}
        return out;
    };
    auto& l=library();l.rescan();
    for(const auto& item:l.items()){
        if(item.inPlace || documentOf(item.kind).empty())continue;
        Use u{item.library,item.name.empty()?"Untitled":item.name};
        try{const auto document=fs::path(item.path)/documentOf(item.kind);u.refs=assetsOf(document);u.plugins=pluginsOf(document);}
        catch(const std::exception&){u.unknown=true;} // unknown use is not proven unused
        uses.push_back(std::move(u));
    }
    for(const auto& [folder,saved]:assets_.roots()){
        const auto document=folder/"performance.json";
        Use u{{},folder.string(),{},saved};
        if(fs::exists(document,e)){try{u.refs=assetsOf(document);u.plugins=pluginsOf(document);}catch(const std::exception&){}}
        else if(fs::exists(folder.parent_path(),e))continue; // its folder is gone from a folder that is there
        uses.push_back(std::move(u));
    }

    auto among=[](const Going& going,const Unit& u){return std::any_of(going.begin(),going.end(),[&](const auto& g){return g.first==u.part.id && (g.second.empty() || g.second==u.part.version);});};
    // Who uses the package `target` names, once those in `going` are gone.
    auto dependentsOf=[&](const std::pair<std::string,std::string>& target,const Going& going){
        std::vector<const Unit*> it;
        for(const auto& u:units)if(among({target},u))it.push_back(&u);
        auto refs=[&](const std::vector<assets::Ref>& all){return std::any_of(all.begin(),all.end(),[&](const auto& r){return std::any_of(it.begin(),it.end(),[&](const Unit* u){return !u->assetIds.empty() && (u->assetIds.count(r.library) || u->hashes.count(r.sha256));});});};
        auto used=[&](const Use& x){
            if(x.unknown)return std::any_of(it.begin(),it.end(),[](const Unit* u){return u->part.kind!="library";});
            if(std::any_of(it.begin(),it.end(),[&](const Unit* u){return u->libraryIds.count(x.library);}))return false; // its own library's items
            return refs(x.refs) || std::any_of(it.begin(),it.end(),[&](const Unit* u){return std::any_of(u->plugins.begin(),u->plugins.end(),[&](const Key& k){return x.plugins.count(k)>0;});});
        };
        auto loaded=[&](const PluginHost& h){
            const auto build=written(h.descriptor().path);
            return refs(h.assetDependencies()) || std::any_of(it.begin(),it.end(),[&](const Unit* u){return std::any_of(u->folders.begin(),u->folders.end(),[&](const fs::path& f){return inside(build,f);});});
        };
        // A need another version of it that stays still meets is no dependence on this one.
        auto met=[&](const std::string& least){return std::any_of(units.begin(),units.end(),[&](const Unit& u){
            return u.part.id==target.first && !among({target},u) && !among(going,u) && (least.empty() || u.part.version.empty() || !assets::older(u.part.version,least));});};
        std::map<std::string,uint32_t> counts;PackageDependent own{"own"};
        for(const auto& x:uses)if(used(x)){
            if(!x.library.empty()){++counts[x.library];continue;}
            ++own.items;if(own.examples.size()<5)own.examples.push_back(x.name);
        }
        std::vector<PackageDependent> out;
        for(const auto& u:units){
            if(u.part.id==target.first || among(going,u))continue;
            const bool needs=std::any_of(u.needs.begin(),u.needs.end(),[&](const auto& n){return n.first==target.first && !met(n.second);});
            uint32_t items=0;for(const auto& l:u.libraryIds)if(counts.count(l))items+=counts[l];
            if(needs || items)out.push_back({u.part.kind,u.part.id,u.part.name,u.part.version,items});
        }
        if(own.items)out.push_back(std::move(own));
        for(const auto& n:nodes_)if(const auto& h=graph_.host(n.first);h.failure().empty() && loaded(h)){out.push_back({"open",{},"the open Performance"});break;} // a stand-in plays nothing
        for(const auto& w:warm_)if(loaded(*w.host)){out.push_back({"warm",{},"an instance kept warm"});break;}
        return out;
    };

    // A package's size, walked only for what the answer reports (every package's files took seconds on a device).
    auto sized=[&](const Unit& u){
        uint64_t n=0;
        for(const auto& l:u.libraryIds)n+=bytes(library().libraries()/l);
        for(const auto& a:u.assetIds)if(const auto root=assets_.libraryRoot(a,{});!root.empty())n+=bytes(root);
        for(const auto& [f,i,v]:u.plugins)n+=bytes(storeFolder(f,i,v));
        for(const auto& a:u.appIds)for(const auto& v:appVersions(a,true))n+=bytes(appFolder(a,v));
        return n;
    };
    PackageRemoval out;
    const std::pair<std::string,std::string> target{id,version};
    std::vector<std::string> wanted,candidates;
    for(const auto& u:units)if(u.listed && among({target},u)){if(wanted.empty()){out.package=u.part;out.package.bytes=sized(u);wanted.push_back(id);}else{out.package.version.clear();out.package.bytes+=sized(u);}}
    if(wanted.empty())bad("no package "+id+(version.empty()?"":" "+version)+" is installed");
    out.dependents=dependentsOf(target,{});
    // Its dependencies, direct and through them; then, to a fixed point, each that nothing staying uses.
    for(size_t i=0;i<wanted.size();++i)
        for(const auto& u:units)if(u.listed && u.part.id==wanted[i] && (i>0 || among({target},u)))
            for(const auto& n:u.needs)if(!std::count(wanted.begin(),wanted.end(),n.first)){wanted.push_back(n.first);candidates.push_back(n.first);}
    Going going{target};
    for(bool more=true;std::exchange(more,false);)
        for(const auto& c:candidates){
            if(std::any_of(going.begin(),going.end(),[&](const auto& g){return g.first==c;}) || !dependentsOf({c,{}},going).empty())continue;
            bool here=false;
            for(const auto& u:units)if(u.listed && u.part.id==c){out.unused.push_back(u.part);out.unused.back().bytes=sized(u);here=true;}
            if(here){going.push_back({c,{}});more=true;}
        }
    std::set<std::string> removedLibraries;
    for(const auto& u:units)if(u.listed && among({target},u))for(const auto& library:u.libraryIds)removedLibraries.insert(library);
    std::vector<Control::LibraryItem> removed;
    for(const auto& item:l.allItems())if(removedLibraries.count(item.library))removed.push_back(item);
    out.warnings=removalWarnings(l,assets_,removed);
    return out;
}

std::vector<Control::PackagePart> Session::uninstallPackage(const std::string& id,const std::string& version,const std::vector<std::string>& withUnused,bool allUnused,bool evenIfUsed,bool withData) {
    settleApps();
    const auto removal=packageRemoval(id,version);
    const auto name=removal.package.name+(removal.package.version.empty()?"":" "+removal.package.version);
    std::string list;
    for(const auto& d:removal.dependents){
        if(d.kind=="open")bad("the open Performance uses "+name+"; remove it from the Performance or open another first");
        if(d.kind=="warm")bad("an instance of "+name+" is kept warm for the next Performance change; let it go first (memory.release)");
        list+=(list.empty()?"":", ")+(d.kind=="own"?std::to_string(d.items)+" of your own":d.name+((d.kind=="library" || d.kind=="package") && d.items?" ("+std::to_string(d.items)+(d.items==1?" item)":" items)"):d.kind=="library" || d.version.empty()?"":" "+d.version));
    }
    if(!list.empty() && !evenIfUsed)bad(name+" is used by "+list+"; nothing was removed");
    // An app it carries that runs (RFC 0022): never removed from under its process.
    auto runs=[&](const std::string& which,const std::string& at){
        if(appRunning_)for(const auto& p:installedPackages())if(p.id==which && (at.empty() || p.version==at))
            for(const auto& q:p.parts)if(q.kind=="app" && appRunning_(q.id))return q.name;
        return std::string();};
    if(const auto app=runs(id,version);!app.empty())bad(app+" is running; close it before removing "+name);
    std::vector<Recorded> records;
    {std::lock_guard lock(recordedMutex);records=readRecorded();}
    std::vector<PackagePart> removed;
    auto remove=[&](const std::string& which,const std::string& at,bool anyway,bool data){
        for(const auto& p:installedPackages()){
            if(p.id!=which || (!at.empty() && p.version!=at))continue;
            if(p.kind=="library")uninstallLibrary(p.id,anyway);
            else if(p.kind=="asset")uninstallAssetLibrary(p.id,anyway);
            else if(p.kind=="package"){
                // Its libraries and builds go; each asset library it carries goes too unless another package carries it or a root uses it (RFC 0050).
                {std::lock_guard lock(recordedMutex);auto all=readRecorded();std::erase_if(all,[&](const auto& x){return x.package.id==p.id && x.package.kind=="package";});writeRecorded(all);}
                // What another installed package holds too (an export and the package it came from) stays.
                auto heldElsewhere=[&](auto&& holds){return std::any_of(records.begin(),records.end(),[&](const Recorded& r){return r.package.id!=p.id && holds(r);});};
                for(const auto& q:p.parts)if(q.kind=="library" && !heldElsewhere([&](const Recorded& r){return std::any_of(r.package.parts.begin(),r.package.parts.end(),[&](const auto& x){return x.kind=="library" && x.id==q.id;});}))
                    {std::error_code e;fs::remove_all(library().libraries()/q.id,e);}
                library().rescan();library().forgetOrphans();
                for(const auto& r:records)if(r.package.id==p.id && r.package.kind=="package")
                    for(const auto& [f,i,v]:r.plugins)
                        if(storedIdentity(storeFolder(f,i,v)).id==i && !heldElsewhere([&](const Recorded& o){return std::count(o.plugins.begin(),o.plugins.end(),std::make_tuple(f,i,v))>0;}))removePlugin(f,i,v,{},anyway);
                for(const auto& q:p.parts)if(q.kind=="assets" && !assets_.libraryVersion(q.id).empty())
                    try{uninstallAssetLibrary(q.id,false);}catch(const std::exception&){} // still used or carried: kept
                // Its apps, every version here; an app's data stays unless asked (RFC 0022, "Packaging").
                for(const auto& q:p.parts)if(q.kind=="app" && !heldElsewhere([&](const Recorded& r){return std::any_of(r.package.parts.begin(),r.package.parts.end(),[&](const auto& x){return x.kind=="app" && x.id==q.id;});})){
                    for(const auto& v:appVersions(q.id,true))removeApp(appFolder(q.id,v));
                    std::error_code e;
                    if(data)deleteAppData(q.id); // its owner record goes with it; kept data stays its publisher's
                }
            }
            else for(const auto& r:records)if(r.package.id==p.id && r.package.version==p.version && r.package.kind==p.kind)
                for(const auto& [f,i,v]:r.plugins)if(storedIdentity(storeFolder(f,i,v)).id==i)removePlugin(f,i,v,{},anyway);
            removed.push_back({p.id,p.version,p.kind,p.name.empty()?p.id:p.name});
        }
    };
    remove(id,version,true,withData); // what uses it was reckoned above, by the same removal
    // In the order reckoned, each after what used it; never anyway, so one something still uses now stays.
    std::string last;
    for(const auto& u:removal.unused)if(u.id!=std::exchange(last,u.id) && (allUnused || std::count(withUnused.begin(),withUnused.end(),u.id)) && runs(u.id,{}).empty())remove(u.id,{},false,false);
    return removed;
}

std::string Session::appStarted(const std::string& app,const std::string& version) {
    settleApps();
    const auto versions=appVersions(app);
    if(versions.empty() || versions.back()!=version)bad("the app "+app+" "+version+" is not the newest installed");
    for(const auto& v:appVersions(app,true))if(v!=version)removeApp(appFolder(app,v));
    return version;
}

std::string Session::appFailed(const std::string& app,const std::string& version) {
    settleApps();
    const auto versions=appVersions(app);
    if(versions.empty() || versions.back()!=version)bad("the app "+app+" "+version+" is not the newest installed");
    if(versions.size()<2)bad("the app "+app+" "+version+" has no earlier version here to go back to");
    const auto back=versions[versions.size()-2];
    const auto kept=appRecord(app,back);
    if(!kept.read)bad("the record of the app "+app+" "+back+" here cannot be read, so it is not made the app again");
    {
        // Its package's record names the version kept: the next update offered is this one again.
        std::lock_guard lock(recordedMutex);
        auto all=readRecorded();
        for(auto& r:all)for(size_t i=0;i<r.package.parts.size();++i)if(auto& q=r.package.parts[i];q.kind=="app" && q.id==app && q.platform==platform()){
            q.version=back;q.installed=kept.installed;if(!kept.name.empty())q.name=kept.name;
            if(i<r.listings.size())r.listings[i]=kept.listing;
            if(i<r.grants.size())r.grants[i]=kept.permissions;
        }
        writeRecorded(all);
    }
    removeApp(appFolder(app,version));
    return back;
}

void Session::removeAppData(const std::string& app) {
    // By the exact ID only: on a volume that ignores case another case would name an installed app's folder.
    std::error_code e;
    for(const auto& entry:fs::directory_iterator(dataHome()/"Apps",e)){
        const auto name=entry.path().filename().string();
        if(lowered(name.substr(0,name.rfind('@')))==lowered(app))bad("the app "+name.substr(0,name.rfind('@'))+" is installed; remove its package with its data instead");
    }
    for(const auto& entry:fs::directory_iterator(dataHome()/"AppData",e))
        if(const auto name=entry.path().filename().string();name!=app && lowered(name)==lowered(app))bad("no data is kept under exactly the ID "+app+"; it is "+name+"'s");
    if(appRunning_ && appRunning_(app))bad("the app "+app+" is running; close it first");
    deleteAppData(app);
}

// What an install or removal cut short is swept: versions being removed, and versions without their record. A complete
// version is never swept, whatever packages.json names (another package may name an older one), so no update and no
// running app loses its files here; and nothing is swept while packages.json is missing or cannot be read.
void Session::settleApps() {
    bool ok=true;std::error_code e;
    {std::lock_guard lock(recordedMutex);if(!fs::exists(recordedFile(),e))return;readRecorded(&ok);}
    if(!ok)return;
    std::vector<fs::path> going;
    for(const auto& entry:fs::directory_iterator(dataHome()/"Apps",e)){
        const auto name=entry.path().filename().string();
        if(name.starts_with(".")?name.ends_with(".removing"):!fs::exists(entry.path()/"installed.json",e))going.push_back(entry.path());
    }
    for(const auto& f:going)removeApp(f);
}

void Session::addPluginBuild(const std::string& format,const std::string& id,const std::string& version,const std::string& forPlatform,const std::string& path) {
    if(format!="clap")bad("only CLAP plugin builds can be added; LV2 plugins are installed on each device");
    if(id.empty() || id.size()>256 || version.size()>128)bad("invalid plugin ID or version");
    if(!knownPlatform(forPlatform))bad("unknown platform "+forPlatform);
    if(forPlatform==platform())bad("this device's build is the one it loads; add builds for other platforms");
    const fs::path build=path;std::error_code e;
    if(build.extension()!=".clap" || !fs::exists(build,e) || fs::is_symlink(build,e))bad("not a CLAP build: "+path);
    if(fs::is_directory(build,e))for(const auto& f:fs::recursive_directory_iterator(build))if(f.is_symlink())bad("a link in the build: "+f.path().string());
    std::string name=storedName(format,id,version);
    for(const auto& n:nodes_)if(const auto& d=graph_.host(n.first).descriptor();d.id==id && d.version==version && !d.name.empty())name=d.name;
    storeBuild(format,id,version,name,forPlatform,build,buildSignatures(build,format,id,version,forPlatform,bundleDigest(build)));
}

std::vector<Control::RemovalWarning> Session::deleteLibraryItem(const std::string& id) {
    auto& l=library();
    const auto* item=l.find(id);
    if(!item)bad("no such library item");
    if(item->inPlace)bad("an item indexed in place is a file of your own: the library never removes it; take its folder out of the library instead");
    const auto removed=*item;
    const auto warnings=removalWarnings(l,assets_,{removed});
    fs::remove_all(removed.path);
    l.rescan();l.forgetOrphans();
    return warnings;
}

void Session::libraryEdit(const std::string& id,const PerformanceInfo& edit) {
    auto& l=library();
    const auto* item=l.find(id);
    if(!item)bad("no such library item");
    if(!item->library.empty())bad("a locked library's items cannot be edited; copy it into your own first");
    if(item->readOnly)bad("it is read-only: the package of its type is not installed, or it is indexed in place");
    const auto doc=fs::path(item->path)/documentOf(item->kind);
    auto info=readInfo(doc,formatOf(item->kind));
    checkInfo(edit);
    info.name=edit.name;info.description=edit.description;info.tags=edit.tags;info.color=edit.color;
    writeInfo(doc,info);
    // The open Performance, if it is this one, so saving it keeps the edit.
    if(info_.id==id){info_.name=info.name;info_.description=info.description;info_.tags=info.tags;info_.color=info.color;}
    l.rescan();
}

std::string Session::libraryCopy(const std::string& id) {
    auto& l=library();
    const auto* item=l.find(id);
    if(!item)bad("no such library item");
    const auto from=*item;
    if(from.readOnly)bad("it is read-only: the package of its type is not installed, or it is indexed in place");
    const bool locked=!from.library.empty();
    const auto name=locked?from.name:(from.name.empty()?"Untitled":from.name)+" copy";
    const auto to=l.newFolder(name,from.kind);
    fs::create_directories(to.parent_path());
    fs::copy(from.path,to,fs::copy_options::recursive);
    try{
        const auto doc=to/documentOf(from.kind);
        auto info=readInfo(doc,formatOf(from.kind));
        info.id=freshId();info.name=name;info.parent.clear();info.revision=freshId();
        info.hash=contentHash(doc);
        if(locked)info.origin={from.library,from.id,managedContentHash(doc)}; // as installing it as the user's own would
        writeInfo(doc,info);
        l.rescan();
        return info.id;
    }catch(...){std::error_code ignored;fs::remove_all(to,ignored);throw;}
}

Control::Setlist Session::setlist(const std::string& id) {
    const auto* item=library().find(id);
    if(!item || item->kind!="setlist")bad("no such setlist in the library");
    const auto bytes=state_files::read(fs::path(item->path)/documentOf("setlist"),1024*1024);
    auto s=readSetlist({reinterpret_cast<const char*>(bytes.data()),bytes.size()});
    s.info.id=item->id; // a copied folder's first one is the one listed
    return s;
}

std::string Session::saveSetlist(const Setlist& given) {
    auto& l=library();
    auto s=given;
    checkInfo(s.info);
    const auto* item=s.info.id.empty()?nullptr:l.find(s.info.id);
    if(item && (item->kind!="setlist" || !item->library.empty()))item=nullptr; // a locked library's: saved as a new one of the user's own
    fs::path folder;
    if(item){
        folder=item->path;
        const auto was=readInfo(folder/documentOf("setlist"),formatOf("setlist"));
        s.info.parent=was.revision;s.info.origin=was.origin;
    }else{
        s.info.id=freshId();s.info.parent.clear();s.info.origin={};
        folder=l.newFolder(s.info.name,"setlist");
    }
    s.info.revision=freshId();
    writeSetlist(folder,s);
    l.rescan();
    return s.info.id;
}
std::vector<Control::LibraryType> Session::libraryTypes() {
    const auto& lib=library();
    std::vector<LibraryType> out;
    for(const auto& t:itemTypes())
        out.push_back({t.id,t.kind(),t.name,t.plural,t.storage,t.owner,!t.owner.empty() && !lib.installedOwns(t)});
    return out;
}

std::vector<std::string> Session::libraryFolders() { return library().folders(); }
void Session::addLibraryFolder(const std::string& folder) { library().addFolder(folder); }
void Session::removeLibraryFolder(const std::string& folder) { library().removeFolder(folder); }

void Session::loadPerformanceFromLibrary(const std::string& id,bool fresh) {
    auto& l=library();
    const auto* item=l.find(id);
    if(!item || item->kind!="performance")bad("no such Performance in the library");
    loadPerformance(item->path,fresh);
    l.used(id);
}

void Session::remember(const fs::path& folder) {
    opened_=true;
    if(last_.empty())return;
    try{
        // Its library ID, found again where the library has moved it, and its folder for one outside the library.
        auto text="{\"performance\":"+quote(fs::weakly_canonical(folder).string())+(info_.id.empty()?std::string():",\"id\":"+quote(info_.id))+"}\n";
        if(text==remembered_)return; // written only when it changes: the same one opened again writes nothing
        writeAtomically(last_,text);
        remembered_=std::move(text);
    }
    catch(const std::exception& e){std::fprintf(stderr,"oscairn: the open Performance is not remembered: %s\n",e.what());}
}

std::string Session::reopenPerformance() {
    // Once, in an engine that has opened, saved and edited nothing: one still running when a UI comes back keeps what it has.
    const bool first=last_.empty();
    last_=dataHome()/"library"/"last.json";
    if(!first)return {};
    if(opened_ || !undo_.empty()){std::fprintf(stderr,"oscairn: the last Performance is not reopened: this engine has %s already\n",opened_?"opened or saved one":"been edited (a control moved counts)");return {};}
    std::string folder;
    try{
        const auto bytes=state_files::read(last_,64*1024);const std::unique_ptr<json_value_s,decltype(&std::free)> doc(json_parse(bytes.data(),bytes.size()),&std::free);
        folder=text(field(doc.get(),"performance"));
        remembered_.assign(bytes.begin(),bytes.end());
        if(const auto id=member(doc.get(),"id"))
            if(const auto* item=library().find(text(id)); item && item->kind=="performance")folder=item->path;
    }
    catch(const std::exception&){return {};} // none remembered
    const auto refusedBefore=refusedLoads_;
    try{
        std::error_code e;
        if(!fs::is_regular_file(fs::path(folder)/"performance.json",e))throw std::runtime_error("it is no longer there");
        // Read beside Untitled first (over the budget, refused), so one needing a plugin that is not here
        // leaves Untitled playing, not its stand-ins. shortcut: one that fits only as a cut is read at the
        // load instead and opens with its stand-ins, as any open does; check after the load if that matters.
        if(preparePerformance(folder) && prepared_)
            for(const auto& [node,name]:prepared_->names)if(const auto why=prepared_->next->host(node).failure();!why.empty())
                throw std::runtime_error("its plugin "+name+": "+why.substr(0,why.find("; its place"))); // a stand-in's place is not kept here: it is not opened
        loadPerformance(folder);
        clearHistory(); // undo starts from it, as from the startup instrument
        return {};
    }
    catch(const std::exception& x){
        prepared_.reset();preparedOpportunistic_=false;
        std::string why=x.what();if(why.starts_with("Performance: "))why.erase(0,13);
        auto notice="The last Performance, "+fs::path(folder).filename().string()+", did not open, so Untitled is open: "+why;
        notices_.push_back(notice);std::fprintf(stderr,"oscairn: %s\n",notice.c_str());
        if(refusedLoads_==refusedBefore)++refusedLoads_; // refused before the load (read beside, or gone): a refused load all the same
        refusal_=notice;
        return notice;
    }
}

bool Session::inLibrary(const std::string& path) {
    std::error_code e;
    const auto at=fs::weakly_canonical(path,e); // links and .. resolved: no way out
    if(e || path.empty())return false;
    for(const auto& root:{library().performances(),library().libraries()}){
        const auto r=fs::weakly_canonical(root,e);
        if(!e && std::mismatch(r.begin(),r.end(),at.begin(),at.end()).first==r.end() && at!=r)return true;
    }
    return false;
}
}
