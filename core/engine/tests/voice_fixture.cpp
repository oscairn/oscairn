// SPDX-License-Identifier: AGPL-3.0-or-later
// A polyphonic instrument whose every voice costs a fixed time, for RFC 0018's budget tests:
// 128 voices, a sine per voice at its velocity and per-note volume, a 1 s release and a 3 ms
// choke fade, a note ending with NOTE_END when its last voice does. OSCAIRN_FIXTURE_VOICE_US: the
// microseconds each sounding voice spends per 128 frames (default 0). OSCAIRN_FIXTURE_LAYERS: the
// voices each note plays, as an AWM2-class sound's elements, each half as loud as the one before
// (default 1). OSCAIRN_FIXTURE_VOICE_BUDGET=1: it offers oscairn.voice-budget, giving up its own
// voices within the host's limit through the SDK's voice-budget-plugin.hpp, as an engine outside
// the sound-contexts helper (a sampler playing regions) would. OSCAIRN_FIXTURE_SPIKE=CALL:CALLS:US: from
// its process call numbered CALL (from 1, in this instance) for CALLS calls, each spends US microseconds
// more, as a block held up from outside or a sustained load beside the voices. OSCAIRN_FIXTURE_OUTPUT=CALL:VALUE[:CALLS],...:
// its process calls CALL to CALL+CALLS-1 (one by default) write VALUE (nan, inf, any number) into the left channel's
// middle frame, as a plugin gone wrong (or legitimately loud). OSCAIRN_FIXTURE_BLOCK_US: the microseconds
// every block spends per 128 frames, sounding or not (default 0). OSCAIRN_FIXTURE_CPU_CLOCK=1: the time
// spent is the thread's CPU time, not the clock's, so the cost is exact however the thread is scheduled.
// OSCAIRN_FIXTURE_ASLEEP=1: the time spent is slept, not computed, so a busy machine does not hold a long block up.
// OSCAIRN_FIXTURE_NO_END=1: it sends no NOTE_END, as a plugin that loses them. OSCAIRN_FIXTURE_MIDI=1: it takes
// notes as MIDI only (its note port's one dialect), as a plugin of the MIDI world. OSCAIRN_FIXTURE_REPORT_ZERO=1 (with
// OSCAIRN_FIXTURE_VOICE_BUDGET): it reports no voices and no cost, and keeps to no limit, as a plugin whose report is wrong.
// OSCAIRN_FIXTURE_IGNORE_LIMIT=1 (with OSCAIRN_FIXTURE_VOICE_BUDGET): it reports its voices truly but keeps to no limit.
// OSCAIRN_FIXTURE_REPORT_US: the cost per voice it reports (default its real one), as a plugin's figure from another load.
// OSCAIRN_FIXTURE_SUSTAIN=1: it takes the sustain pedal (MIDI controller 64, any channel; its note port takes MIDI too,
// CLAP preferred, as a host sends a controller only to a port that takes MIDI): a note let go with the pedal down
// sounds on, at its cost, until the pedal comes up, as a piano's.
// With OSCAIRN_FIXTURE_VOICE_BUDGET it offers draft 2, reporting each block its least important voices through the
// SDK's Importance (RFC 0046), unless OSCAIRN_FIXTURE_DRAFT_1=1: then draft 1 alone, a four-entry table, as a plugin
// built before draft 2; or OSCAIRN_FIXTURE_NULL_IMPORTANCE=1: that table under both IDs, as a draft-1 engine rebuilt
// against draft 2's header whose table leaves importance null.
// OSCAIRN_FIXTURE_DECAY_S: a held or pedaled voice's level falls by 60 dB over this many seconds, as a piano's (default:
// none); OSCAIRN_FIXTURE_LEVEL: its sounds' output level, linear (default 1). OSCAIRN_FIXTURE_CHANNEL_US=CHANNEL:US: a voice
// of a note on that MIDI channel costs US microseconds instead (a lead beside a piano in one instance or one process, whose
// environment its worker took when it started).
#include <clap/clap.h>
#include <oscairn-clap/voice-budget-plugin.hpp>
#include <algorithm>
#include <array>
#include <chrono>
#include <cmath>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <ctime>
#include <thread>

namespace {
const char* features[]{CLAP_PLUGIN_FEATURE_INSTRUMENT,nullptr};
const clap_plugin_descriptor_t descriptor{CLAP_VERSION,"org.oscairn.test.voices","Costly voices","Oscairn","","","","1","",features};
struct Voice { bool active=false,held=false,sustained=false; int32_t id=-1; int16_t channel=0,key=0; double velocity=0,volume=1,phase=0,level=1,layer=1; uint32_t chokeLeft=0; bool choking=false; uint64_t started=0,startedAt=0; };
struct Plugin {
    clap_plugin_t api{};const clap_host_t* host;
    double rate=48000,microseconds=0,blockMicroseconds=0,reportedMicroseconds=-1;bool cpuClock=false,asleep=false;uint32_t chokeFrames=144,layers=1,frames=128;
    std::array<Voice,128> voices{};uint64_t started=0,calls=0;
    long spikeAt=0,spikeCalls=0;double spikeUs=0; // OSCAIRN_FIXTURE_SPIKE
    bool noEnd=false; // OSCAIRN_FIXTURE_NO_END
    bool reportZero=false; // OSCAIRN_FIXTURE_REPORT_ZERO
    bool ignoreLimit=false; // OSCAIRN_FIXTURE_IGNORE_LIMIT
    bool takesSustain=false,pedal=false; // OSCAIRN_FIXTURE_SUSTAIN; the pedal down
    struct Bad { long at=0,calls=1; float value=0; }; std::array<Bad,8> bad{}; size_t badCount=0; // OSCAIRN_FIXTURE_OUTPUT
    oscairn::voices::Limits limits; // oscairn.voice-budget's, audio thread
    oscairn::voices::Importance<1> importance; // draft 2's report, audio thread
    bool draft1=false; // OSCAIRN_FIXTURE_DRAFT_1
    double decay=0,outputLevel=1; // OSCAIRN_FIXTURE_DECAY_S, OSCAIRN_FIXTURE_LEVEL
    int costlyChannel=-1;double channelMicroseconds=0; // OSCAIRN_FIXTURE_CHANNEL_US
    uint64_t framesDone=0; // its steady time, for the voices' ages
    double loudness(const Voice& v) const {return outputLevel*v.velocity*v.volume*v.level*v.layer*(v.choking?double(v.chokeLeft)/chokeFrames:1);}
    // A voice as the order sees it: a pedaled one is the pedal's, not the key's; its weight its cost against the others'.
    oscairn::voices::Candidate candidate(const Voice& v) const
    {
        const float weight=v.channel==costlyChannel && microseconds>0?float(channelMicroseconds/microseconds):1.f;
        return {0,true,v.held && !v.sustained,v.choking,false,loudness(v),v.started,v.sustained,double(framesDone-v.startedAt)*1000.0/rate,weight};
    }
    // Its limit: the instance's, or its one context's own where lower.
    uint32_t limit() const {const uint32_t own=limits.of(0,true).limit;return own && (!limits.limit || own<limits.limit)?own:limits.limit;}
    uint32_t sounding() const {uint32_t n=0;for(const auto& v:voices)n+=v.active && !v.choking;return n;}
    // The voice to give up by the extension's order (one context, 0, which a channel selects), or -1.
    int victim(uint32_t incoming)
    {
        std::array<oscairn::voices::Candidate,128> candidates{};
        for(size_t i=0;i<voices.size();++i)if(voices[i].active)candidates[i]=candidate(voices[i]);
        return oscairn::voices::victim(voices.size(),[&](size_t i){return voices[i].active?&candidates[i]:nullptr;},limits,incoming);
    }
    // Past a lowered limit: the voices its last importance report listed first, then victim()'s (RFC 0046's contract).
    int listed()
    {
        std::array<oscairn::voices::Candidate,128> candidates{};
        for(size_t i=0;i<voices.size();++i)if(voices[i].active)candidates[i]=candidate(voices[i]);
        return importance.next(voices.size(),[&](size_t i){return voices[i].active?&candidates[i]:nullptr;},limits);
    }
    void fadeOut(int i){if(i<0)return;auto& v=voices[size_t(i)];v.held=false;if(!v.choking){v.choking=true;v.chokeLeft=chokeFrames;}}
    static Plugin& self(const clap_plugin_t* p){return *static_cast<Plugin*>(p->plugin_data);}
    void end(Voice& v,uint32_t at,const clap_output_events_t* out)
    {
        clap_event_note_t e{};e.header={sizeof(e),at,CLAP_CORE_EVENT_SPACE_ID,CLAP_EVENT_NOTE_END,0};
        e.note_id=v.id;e.port_index=0;e.channel=v.channel;e.key=v.key;v.active=false;
        for(const auto& o:voices)if(o.active && o.id==v.id && o.channel==v.channel && o.key==v.key)return; // the note sounds on in another layer
        if(!noEnd)out->try_push(out,&e.header);
    }
    bool matches(const Voice& v,int32_t id,int16_t channel,int16_t key) const
    {return v.active && (id<0 || v.id==id) && (channel<0 || v.channel==channel) && (key<0 || v.key==key);}
    void event(const clap_event_header_t* h,uint32_t at,const clap_output_events_t* out)
    {
        if(h->space_id!=CLAP_CORE_EVENT_SPACE_ID)return;
        if(h->type==CLAP_EVENT_MIDI) // OSCAIRN_FIXTURE_MIDI: its notes as CLAP's
        {
            const auto& m=*reinterpret_cast<const clap_event_midi_t*>(h);const int kind=m.data[0]&0xf0;
            if(kind==0xb0 && m.data[1]==64)
            {
                if(!takesSustain)return;
                pedal=m.data[2]>=64;
                if(!pedal)for(auto& v:voices)if(v.sustained){v.sustained=false;v.held=false;}
                return;
            }
            clap_event_note_t n{};n.header={sizeof(n),h->time,CLAP_CORE_EVENT_SPACE_ID,CLAP_EVENT_NOTE_OFF,0};
            n.note_id=-1;n.channel=int16_t(m.data[0]&15);n.key=int16_t(m.data[1]);n.velocity=m.data[2]/127.0;
            if(kind==0x90 && m.data[2])n.header.type=CLAP_EVENT_NOTE_ON;
            else if(kind==0xb0 && (m.data[1]==120 || m.data[1]==123))n.key=-1;
            else if(kind!=0x80 && kind!=0x90)return;
            event(&n.header,at,out);return;
        }
        if(h->type==CLAP_EVENT_NOTE_ON || h->type==CLAP_EVENT_NOTE_OFF || h->type==CLAP_EVENT_NOTE_CHOKE)
        {
            const auto& n=*reinterpret_cast<const clap_event_note_t*>(h);
            if(h->type==CLAP_EVENT_NOTE_ON)
            {
                for(uint32_t l=0;l<layers;++l)
                {
                    if(limit() && sounding()>=limit())fadeOut(victim(0)); // within the host's limit
                    Voice* free=nullptr;for(auto& v:voices)if(!v.active){free=&v;break;}
                    if(!free){if(!l){Voice none;none.id=n.note_id;none.channel=n.channel;none.key=n.key;end(none,at,out);}return;}
                    *free=Voice{};free->active=free->held=true;free->id=n.note_id;free->channel=n.channel;free->key=n.key;free->velocity=n.velocity;
                    free->layer=std::ldexp(1.0,-int(l));free->started=++started;free->startedAt=framesDone+at;
                }
                return;
            }
            for(auto& v:voices)if(matches(v,n.note_id,n.channel,n.key))
            {
                if(h->type==CLAP_EVENT_NOTE_OFF && pedal && v.held){v.sustained=true;continue;} // the pedal holds it
                v.held=false;
                if(h->type==CLAP_EVENT_NOTE_CHOKE && !v.choking){v.choking=true;v.chokeLeft=chokeFrames;}
            }
        }
        else if(h->type==CLAP_EVENT_NOTE_EXPRESSION)
        {
            const auto& x=*reinterpret_cast<const clap_event_note_expression_t*>(h);
            if(x.expression_id==CLAP_NOTE_EXPRESSION_VOLUME)for(auto& v:voices)if(matches(v,x.note_id,x.channel,x.key))v.volume=std::clamp(x.value,0.0,4.0);
        }
    }
    void render(float* left,float* right,uint32_t from,uint32_t to,const clap_output_events_t* out)
    {
        const double release=std::exp(std::log(1e-4)/(rate*1.0)),sustain=decay>0?std::exp(std::log(1e-3)/(rate*decay)):1.0;
        for(auto& v:voices)if(v.active)
        {
            const double step=440*std::pow(2,(v.key-69)/12.0)/rate;
            for(uint32_t i=from;i<to;++i)
            {
                double gain=v.velocity*v.volume*v.level*v.layer*.1;
                if(v.choking){if(!v.chokeLeft){end(v,i,out);break;}gain*=double(v.chokeLeft--)/chokeFrames;}
                else if(!v.held && (v.level*=release)<1e-4){end(v,i,out);break;}
                else if(v.held)v.level*=sustain;
                const float s=float(std::sin(v.phase*2*M_PI)*gain);v.phase+=step;v.phase-=std::floor(v.phase);
                left[i]+=s;right[i]+=s;
            }
        }
    }
    explicit Plugin(const clap_host_t* h):host(h){
        if(const char* us=std::getenv("OSCAIRN_FIXTURE_VOICE_US"))microseconds=std::atof(us);
        if(const char* us=std::getenv("OSCAIRN_FIXTURE_BLOCK_US"))blockMicroseconds=std::atof(us);
        cpuClock=std::getenv("OSCAIRN_FIXTURE_CPU_CLOCK")!=nullptr;
        asleep=std::getenv("OSCAIRN_FIXTURE_ASLEEP")!=nullptr;
        noEnd=std::getenv("OSCAIRN_FIXTURE_NO_END")!=nullptr;
        takesSustain=std::getenv("OSCAIRN_FIXTURE_SUSTAIN")!=nullptr;
        reportZero=std::getenv("OSCAIRN_FIXTURE_REPORT_ZERO")!=nullptr;
        if(const char* us=std::getenv("OSCAIRN_FIXTURE_REPORT_US"))reportedMicroseconds=std::atof(us);
        ignoreLimit=reportZero || std::getenv("OSCAIRN_FIXTURE_IGNORE_LIMIT")!=nullptr;
        if(const char* l=std::getenv("OSCAIRN_FIXTURE_LAYERS"))layers=std::clamp(std::atoi(l),1,16);
        draft1=std::getenv("OSCAIRN_FIXTURE_DRAFT_1")!=nullptr;
        if(const char* d=std::getenv("OSCAIRN_FIXTURE_DECAY_S"))decay=std::atof(d);
        if(const char* l=std::getenv("OSCAIRN_FIXTURE_LEVEL"))outputLevel=std::atof(l);
        if(const char* c=std::getenv("OSCAIRN_FIXTURE_CHANNEL_US"))std::sscanf(c,"%d:%lf",&costlyChannel,&channelMicroseconds);
        if(const char* v=std::getenv("OSCAIRN_FIXTURE_SPIKE"))std::sscanf(v,"%ld:%ld:%lf",&spikeAt,&spikeCalls,&spikeUs);
        for(const char* v=std::getenv("OSCAIRN_FIXTURE_OUTPUT");v && *v && badCount<bad.size();){
            char word[32]{};long at=0,calls=1;
            if(std::sscanf(v,"%ld:%31[^:,]:%ld",&at,word,&calls)<2)break;
            bad[badCount++]={at,calls,std::strtof(word,nullptr)};
            v=std::strchr(v,',');if(v)++v;
        }
        api.desc=&descriptor;api.plugin_data=this;
        api.init=[](const clap_plugin_t*){return true;};
        api.destroy=[](const clap_plugin_t* p){delete &self(p);};
        api.activate=[](const clap_plugin_t* p,double rate,uint32_t,uint32_t){auto& s=self(p);s.rate=rate;s.chokeFrames=std::max<uint32_t>(1,uint32_t(rate*.003));return true;};
        api.deactivate=[](const clap_plugin_t*){};
        api.start_processing=[](const clap_plugin_t*){return true;};api.stop_processing=[](const clap_plugin_t*){};api.on_main_thread=[](const clap_plugin_t*){};
        api.reset=[](const clap_plugin_t* p){for(auto& v:self(p).voices)v.active=false;};
        api.process=[](const clap_plugin_t* p,const clap_process_t* b)->clap_process_status{
            auto& s=*static_cast<Plugin*>(p->plugin_data);
            float* left=b->audio_outputs[0].data32[0];float* right=b->audio_outputs[0].data32[1];
            s.frames=b->frames_count;
            while(s.limit() && s.sounding()>s.limit()){const int i=s.listed();if(i<0)break;s.fadeOut(i);}
            std::fill_n(left,b->frames_count,0.f);std::fill_n(right,b->frames_count,0.f);
            uint32_t sounding=0,costly=0;for(const auto& v:s.voices){sounding+=v.active && v.channel!=s.costlyChannel;costly+=v.active && v.channel==s.costlyChannel;}
            const auto began=std::chrono::steady_clock::now();
            auto cpuNow=[]{timespec t{};clock_gettime(CLOCK_THREAD_CPUTIME_ID,&t);return std::chrono::seconds(t.tv_sec)+std::chrono::nanoseconds(t.tv_nsec);};
            const auto cpuBegan=cpuNow();
            const auto* in=b->in_events;uint32_t done=0;
            for(uint32_t e=0;e<in->size(in);++e){
                const auto* h=in->get(in,e);const uint32_t at=std::min(h->time,b->frames_count);
                if(at>done){s.render(left,right,done,at,b->out_events);done=at;}
                s.event(h,at,b->out_events);
            }
            s.render(left,right,done,b->frames_count,b->out_events);
            for(size_t i=0;i<s.badCount;++i)if(long(s.calls+1)>=s.bad[i].at && long(s.calls+1)<s.bad[i].at+s.bad[i].calls)left[b->frames_count/2]=s.bad[i].value;
            // The voices' cost: busy, as DSP is, for their time.
            const long call=long(++s.calls);
            const double extra=s.spikeCalls && call>=s.spikeAt && call<s.spikeAt+s.spikeCalls?s.spikeUs:0;
            const auto spend=std::chrono::duration<double,std::micro>((s.microseconds*sounding+s.channelMicroseconds*costly+s.blockMicroseconds)*b->frames_count/128.0+extra);
            if(s.asleep)std::this_thread::sleep_for(spend);
            else if(s.cpuClock)while(cpuNow()-cpuBegan<spend){}
            else while(std::chrono::steady_clock::now()-began<spend){}
            s.framesDone+=b->frames_count;
            return CLAP_PROCESS_CONTINUE;
        };
        api.get_extension=[](const clap_plugin_t*,const char* id)->const void*{
            static const clap_plugin_audio_ports_t audio{
                [](const clap_plugin_t*,bool input)->uint32_t{return input?0:1;},
                [](const clap_plugin_t*,uint32_t i,bool input,clap_audio_port_info_t* p){if(input || i)return false;*p={};p->id=0;p->channel_count=2;p->flags=CLAP_AUDIO_PORT_IS_MAIN;p->port_type=CLAP_PORT_STEREO;p->in_place_pair=CLAP_INVALID_ID;std::strcpy(p->name,"Main");return true;}};
            static const clap_plugin_note_ports_t notes{
                [](const clap_plugin_t*,bool input)->uint32_t{return input?1:0;},
                [](const clap_plugin_t*,uint32_t i,bool input,clap_note_port_info_t* p){
                    if(!input || i)return false;
                    const auto dialect=std::getenv("OSCAIRN_FIXTURE_MIDI")?CLAP_NOTE_DIALECT_MIDI:CLAP_NOTE_DIALECT_CLAP;
                    // Taking the sustain pedal, it takes MIDI too: a host sends a controller only to a port that does.
                    const auto sustain=std::getenv("OSCAIRN_FIXTURE_SUSTAIN")?CLAP_NOTE_DIALECT_MIDI:0u;
                    *p={};p->id=0;p->supported_dialects=dialect|sustain;p->preferred_dialect=dialect;std::strcpy(p->name,"Notes");return true;}};
            if(!std::strcmp(id,CLAP_EXT_AUDIO_PORTS))return &audio;
            static const oscairn_plugin_voice_budget_t budget{
                [](const clap_plugin_t*){return true;},
                [](const clap_plugin_t* p,uint32_t limit,const oscairn_voice_budget_context_t* c,uint32_t n){if(!self(p).ignoreLimit)self(p).limits.set(limit,c,n);},
                [](const clap_plugin_t* p,double* cost)->uint32_t{auto& s=self(p);if(cost)*cost=s.reportZero?0:(s.reportedMicroseconds>=0?s.reportedMicroseconds:s.microseconds)*s.frames/128.0;uint32_t n=0;for(const auto& v:s.voices)n+=v.active && !s.reportZero;return n;},
                [](const clap_plugin_t* p,oscairn_voice_budget_note_t* out,uint32_t capacity)->uint32_t{
                    auto& s=self(p);oscairn::voices::Report<128> report;if(s.reportZero)return 0;
                    for(const auto& v:s.voices)if(v.active)report.add(v.id,0,v.channel,v.key,s.loudness(v));
                    return report.write(out,capacity);},
                [](const clap_plugin_t* p,oscairn_voice_budget_importance_t* out,uint32_t capacity)->uint32_t{
                    auto& s=self(p);if(s.reportZero)return 0;
                    std::array<oscairn::voices::Candidate,128> candidates{};
                    for(size_t i=0;i<s.voices.size();++i)if(s.voices[i].active)candidates[i]=s.candidate(s.voices[i]);
                    s.importance.list(s.voices.size(),[&](size_t i){return s.voices[i].active?&candidates[i]:nullptr;},s.limits);
                    return s.importance.write(out,capacity);}};
            if(!std::strcmp(id,CLAP_EXT_NOTE_PORTS))return &notes;
            static const oscairn_plugin_voice_budget_t fourEntries{budget.honors_volume,budget.set_limits,budget.active_voices,budget.notes};
            if(!std::getenv("OSCAIRN_FIXTURE_VOICE_BUDGET"))return nullptr;
            if(std::getenv("OSCAIRN_FIXTURE_NULL_IMPORTANCE") && (!std::strcmp(id,OSCAIRN_EXT_VOICE_BUDGET) || !std::strcmp(id,OSCAIRN_EXT_VOICE_BUDGET_DRAFT_2)))return &fourEntries;
            if(!std::strcmp(id,OSCAIRN_EXT_VOICE_BUDGET))return std::getenv("OSCAIRN_FIXTURE_DRAFT_1")?&fourEntries:&budget;
            if(!std::strcmp(id,OSCAIRN_EXT_VOICE_BUDGET_DRAFT_2) && !std::getenv("OSCAIRN_FIXTURE_DRAFT_1"))return &budget;
            return nullptr;
        };
    }
};
// And an effect whose block costs time, for the guard's tests (org.oscairn.test.costly-effect): stereo through,
// OSCAIRN_FIXTURE_EFFECT_US microseconds a block of 128 frames while its input sounds, scaled by the input's mean level over
// OSCAIRN_FIXTURE_EFFECT_LEVEL when that is set (at most the whole time), asleep on silence; as the voices, read at load.
const char* effectFeatures[]{CLAP_PLUGIN_FEATURE_AUDIO_EFFECT,nullptr};
const clap_plugin_descriptor_t effectDescriptor{CLAP_VERSION,"org.oscairn.test.costly-effect","Costly effect","Oscairn","","","","1","",effectFeatures};
struct Effect {
    clap_plugin_t api{};double microseconds=0,level=0;
    static Effect& self(const clap_plugin_t* p){return *static_cast<Effect*>(p->plugin_data);}
    Effect(){
        if(const char* us=std::getenv("OSCAIRN_FIXTURE_EFFECT_US"))microseconds=std::atof(us);
        if(const char* l=std::getenv("OSCAIRN_FIXTURE_EFFECT_LEVEL"))level=std::atof(l);
        api.desc=&effectDescriptor;api.plugin_data=this;
        api.init=[](const clap_plugin_t*){return true;};api.destroy=[](const clap_plugin_t* p){delete &self(p);};
        api.activate=[](const clap_plugin_t*,double,uint32_t,uint32_t){return true;};api.deactivate=[](const clap_plugin_t*){};
        api.start_processing=[](const clap_plugin_t*){return true;};api.stop_processing=[](const clap_plugin_t*){};
        api.reset=[](const clap_plugin_t*){};api.on_main_thread=[](const clap_plugin_t*){};
        api.process=[](const clap_plugin_t* p,const clap_process_t* b)->clap_process_status{
            const auto& s=self(p);const auto began=std::chrono::steady_clock::now();double sum=0;
            for(uint32_t c=0;c<2;++c)for(uint32_t i=0;i<b->frames_count;++i){const float x=b->audio_inputs[0].data32[c][i];b->audio_outputs[0].data32[c][i]=x;sum+=std::fabs(x);}
            if(sum==0)return CLAP_PROCESS_SLEEP;
            const double share=s.level>0?std::min(1.0,sum/(2.0*b->frames_count)/s.level):1;
            const auto spend=std::chrono::duration<double,std::micro>(s.microseconds*share*b->frames_count/128.0);
            while(std::chrono::steady_clock::now()-began<spend){}
            return CLAP_PROCESS_CONTINUE;};
        api.get_extension=[](const clap_plugin_t*,const char* id)->const void*{
            static const clap_plugin_audio_ports_t audio{
                [](const clap_plugin_t*,bool)->uint32_t{return 1;},
                [](const clap_plugin_t*,uint32_t i,bool input,clap_audio_port_info_t* p){if(i)return false;*p={};p->id=0;p->channel_count=2;p->flags=CLAP_AUDIO_PORT_IS_MAIN;p->port_type=CLAP_PORT_STEREO;p->in_place_pair=CLAP_INVALID_ID;std::strcpy(p->name,input?"In":"Out");return true;}};
            return std::strcmp(id,CLAP_EXT_AUDIO_PORTS)?nullptr:&audio;};
    }
};
const clap_plugin_factory_t factory{
    [](const clap_plugin_factory_t*)->uint32_t{return 2;},
    [](const clap_plugin_factory_t*,uint32_t i)->const clap_plugin_descriptor_t*{return i==0?&descriptor:i==1?&effectDescriptor:nullptr;},
    [](const clap_plugin_factory_t*,const clap_host_t* host,const char* id)->const clap_plugin_t*{
        if(!std::strcmp(id,descriptor.id))return &(new Plugin(host))->api;
        return std::strcmp(id,effectDescriptor.id)?nullptr:&(new Effect)->api;}};
}
extern "C" CLAP_EXPORT const clap_plugin_entry_t clap_entry{CLAP_VERSION,[](const char*){return true;},[]{},
    [](const char* id)->const void*{return std::strcmp(id,CLAP_PLUGIN_FACTORY_ID)?nullptr:&factory;}};
