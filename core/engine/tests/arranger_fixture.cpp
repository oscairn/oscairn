// SPDX-License-Identifier: AGPL-3.0-or-later
// A small arranger (org.oscairn.test.arranger) for the host's side of oscairn#848. Every note it gets goes out on each of its
// eight note ports, on the MIDI channel of the port's number and as many semitones up, so a part shows which port it hears.
// What it plays now are read-only parameters, sent from process(): the section, the one waiting, and the chord held. A section
// asked for (parameter 10) waits for the next bar, which is 4096 samples whatever the tempo.
#include <clap/clap.h>
#include <atomic>
#include <cmath>
#include <cstdio>
#include <cstring>

namespace {
const char* features[]{CLAP_PLUGIN_FEATURE_NOTE_EFFECT,nullptr};
const clap_plugin_descriptor_t descriptor{CLAP_VERSION,"org.oscairn.test.arranger","Test Arranger","Oscairn","","","","1","",features};
constexpr int16_t ports=8;
constexpr uint32_t bar=4096;
constexpr clap_id sectionId=1,nextId=2,chordId=3,requestId=10;
struct Param{clap_id id;const char* name;double low,high,start;uint32_t flags;};
constexpr uint32_t shown=CLAP_PARAM_IS_STEPPED|CLAP_PARAM_IS_READONLY;
constexpr Param params[]{{sectionId,"Section",0,3,0,shown},{nextId,"Next section",-1,3,-1,shown},{chordId,"Chord",0,24,0,shown},
                         {requestId,"Section request",0,3,0,CLAP_PARAM_IS_STEPPED|CLAP_PARAM_IS_AUTOMATABLE}};
constexpr const char* sections[]{"Main A","Main B","Fill","Ending"};
constexpr const char* roots[]{"C","C#","D","Eb","E","F","F#","G","Ab","A","Bb","B"};

struct Plugin {
    clap_plugin_t api{};
    std::atomic<double> values[4]{0,-1,0,0};
    bool held[128]{};
    uint32_t left=bar;
    static Plugin& of(const clap_plugin_t* p){return *static_cast<Plugin*>(p->plugin_data);}
    void show(uint32_t at,double value,uint32_t time,const clap_output_events_t* out){
        if(values[at].exchange(value)==value)return;
        clap_event_param_value_t e{};
        e.header={sizeof e,time,CLAP_CORE_EVENT_SPACE_ID,CLAP_EVENT_PARAM_VALUE,0};
        e.param_id=params[at].id;e.note_id=e.port_index=e.channel=e.key=-1;e.value=value;
        out->try_push(out,&e.header);
    }
    double chord() const { // the lowest key held is the root, minor with the key three above it held too
        for(int k=0;k<128;++k)if(held[k])return 1+k%12+(k+3<128&&held[k+3]?12:0);
        return 0;
    }
    void take(const clap_event_header_t* h,const clap_output_events_t* out){
        if(h->space_id!=CLAP_CORE_EVENT_SPACE_ID)return;
        if(h->type==CLAP_EVENT_PARAM_VALUE){
            const auto& v=*reinterpret_cast<const clap_event_param_value_t*>(h);
            if(v.param_id!=requestId)return;
            values[3]=v.value;
            show(1,v.value==values[0]?-1:v.value,h->time,out);
            return;
        }
        if(h->type!=CLAP_EVENT_NOTE_ON&&h->type!=CLAP_EVENT_NOTE_OFF)return;
        auto e=*reinterpret_cast<const clap_event_note_t*>(h);
        const int16_t key=e.key;
        if(key<0||key>127)return;
        held[key]=h->type==CLAP_EVENT_NOTE_ON;
        e.note_id=-1;
        for(int16_t p=0;p<ports;++p){
            if(key+p>127)break;
            e.port_index=e.channel=p;e.key=int16_t(key+p);
            out->try_push(out,&e.header);
        }
        show(2,chord(),h->time,out);
    }
    clap_process_status process(const clap_process_t* b){
        const uint32_t count=b->in_events->size(b->in_events);
        uint32_t next=0;
        auto until=[&](uint32_t end){for(;next<count&&b->in_events->get(b->in_events,next)->time<end;++next)take(b->in_events->get(b->in_events,next),b->out_events);};
        for(uint32_t at=0;at<b->frames_count;){
            if(left>=b->frames_count-at){left-=b->frames_count-at;break;}
            at+=left;left=bar;
            until(at);
            if(values[1]>=0){show(0,values[1],at,b->out_events);show(1,-1,at,b->out_events);}
        }
        until(b->frames_count);
        return CLAP_PROCESS_CONTINUE;
    }
    Plugin(){
        api.desc=&descriptor;api.plugin_data=this;
        api.init=[](const clap_plugin_t*){return true;};api.destroy=[](const clap_plugin_t* p){delete &of(p);};
        api.activate=[](const clap_plugin_t*,double,uint32_t,uint32_t){return true;};api.deactivate=[](const clap_plugin_t*){};
        api.start_processing=[](const clap_plugin_t*){return true;};api.stop_processing=[](const clap_plugin_t*){};api.on_main_thread=[](const clap_plugin_t*){};
        api.reset=[](const clap_plugin_t* p){for(auto& h:of(p).held)h=false;};
        api.process=[](const clap_plugin_t* p,const clap_process_t* b)->clap_process_status{return of(p).process(b);};
        api.get_extension=[](const clap_plugin_t*,const char* id)->const void*{
            static const clap_plugin_note_ports_t notes{
                [](const clap_plugin_t*,bool input)->uint32_t{return input?1:ports;},
                [](const clap_plugin_t*,uint32_t i,bool input,clap_note_port_info_t* p){
                    if(i>=(input?1u:uint32_t(ports)))return false;
                    *p={};p->id=i;p->supported_dialects=p->preferred_dialect=CLAP_NOTE_DIALECT_CLAP;
                    std::snprintf(p->name,sizeof p->name,input?"Chords":"Track %u",i+1);return true;}};
            static const clap_plugin_params_t parameters{
                [](const clap_plugin_t*)->uint32_t{return 4;},
                [](const clap_plugin_t*,uint32_t i,clap_param_info_t* p){
                    if(i>3)return false;
                    *p={};p->id=params[i].id;p->flags=params[i].flags;p->min_value=params[i].low;p->max_value=params[i].high;p->default_value=params[i].start;
                    std::strcpy(p->name,params[i].name);return true;},
                [](const clap_plugin_t* p,clap_id id,double* value){for(uint32_t i=0;i<4;++i)if(params[i].id==id){*value=of(p).values[i];return true;}return false;},
                [](const clap_plugin_t*,clap_id id,double value,char* out,uint32_t size){
                    const int v=int(std::lround(value));
                    if(id==chordId){
                        if(v<0||v>24)return false;
                        if(v)std::snprintf(out,size,"%s%s",roots[(v-1)%12],v>12?"m":"");else std::snprintf(out,size,"N.C.");
                    }else{
                        if(v<-1||v>3)return false;
                        std::snprintf(out,size,"%s",v<0?"None":sections[v]);
                    }
                    return true;},
                [](const clap_plugin_t*,clap_id,const char*,double*){return false;},
                [](const clap_plugin_t* p,const clap_input_events_t* in,const clap_output_events_t* out){for(uint32_t i=0,n=in->size(in);i<n;++i)of(p).take(in->get(in,i),out);}};
            static const clap_plugin_state_t state{
                [](const clap_plugin_t* p,const clap_ostream_t* s){const double v=of(p).values[3];return s->write(s,&v,sizeof v)==int64_t(sizeof v);},
                [](const clap_plugin_t* p,const clap_istream_t* s){
                    double v=0;
                    if(s->read(s,&v,sizeof v)!=int64_t(sizeof v)||!(v>=0&&v<=3))return false;
                    auto& a=of(p);a.values[3]=v;a.values[0]=v;a.values[1]=-1;return true;}};
            if(!std::strcmp(id,CLAP_EXT_NOTE_PORTS))return &notes;
            if(!std::strcmp(id,CLAP_EXT_PARAMS))return &parameters;
            return std::strcmp(id,CLAP_EXT_STATE)?nullptr:&state;
        };
    }
};
const clap_plugin_factory_t factory{[](const clap_plugin_factory_t*)->uint32_t{return 1;},[](const clap_plugin_factory_t*,uint32_t i){return i?nullptr:&descriptor;},
    [](const clap_plugin_factory_t*,const clap_host_t*,const char* id)->const clap_plugin_t*{return std::strcmp(id,descriptor.id)?nullptr:&(new Plugin)->api;}};
}
extern "C" CLAP_EXPORT const clap_plugin_entry_t clap_entry{CLAP_VERSION,[](const char*){return true;},[](){},[](const char* id)->const void*{return std::strcmp(id,CLAP_PLUGIN_FACTORY_ID)?nullptr:&factory;}};
