// SPDX-License-Identifier: AGPL-3.0-or-later
// An envelope follower at its simplest: its audio goes through as it came, and every 32 samples, counted from its first,
// lane 0 is set to the left channel's level there.
#include <clap/clap.h>
#include <oscairn-clap/param-target.h>
#include <cmath>
#include <cstring>

namespace {
const char* features[]{CLAP_PLUGIN_FEATURE_AUDIO_EFFECT,nullptr};
const clap_plugin_descriptor_t descriptor{CLAP_VERSION,"org.oscairn.test.level","Level follower","Oscairn","","","","1","",features};
struct Plugin {
    clap_plugin_t api{};const clap_host_t* host;uint16_t space=UINT16_MAX;uint32_t next=0; // samples to the next point
    explicit Plugin(const clap_host_t* h):host(h){
        api.desc=&descriptor;api.plugin_data=this;
        api.init=[](const clap_plugin_t* p){
            auto& s=*static_cast<Plugin*>(p->plugin_data);
            const auto* registry=static_cast<const clap_host_event_registry_t*>(s.host->get_extension(s.host,CLAP_EXT_EVENT_REGISTRY));
            return registry && registry->query(s.host,OSCAIRN_EVENT_SPACE_PARAM_TARGET,&s.space);};
        api.destroy=[](const clap_plugin_t* p){delete static_cast<Plugin*>(p->plugin_data);};
        api.activate=[](const clap_plugin_t*,double,uint32_t,uint32_t){return true;};api.deactivate=[](const clap_plugin_t*){};
        api.start_processing=[](const clap_plugin_t*){return true;};api.stop_processing=[](const clap_plugin_t*){};
        api.reset=[](const clap_plugin_t*){};api.on_main_thread=[](const clap_plugin_t*){};
        api.process=[](const clap_plugin_t* p,const clap_process_t* b)->clap_process_status{
            auto& s=*static_cast<Plugin*>(p->plugin_data);
            for(uint32_t i=0;i<b->frames_count;++i){
                const float in=b->audio_inputs[0].data32[0][i];
                if(s.next==0){
                    oscairn_event_param_target_t e{};e.header={sizeof(e),i,s.space,OSCAIRN_EVENT_PARAM_TARGET,0};
                    e.note_id=e.port_index=e.channel=e.key=-1;e.value=std::fabs(in);
                    b->out_events->try_push(b->out_events,&e.header);s.next=32;
                }
                --s.next;
                const float right=b->audio_inputs[0].data32[1][i];
                b->audio_outputs[0].data32[0][i]=in;b->audio_outputs[0].data32[1][i]=right;
            }
            return CLAP_PROCESS_CONTINUE;
        };
        api.get_extension=[](const clap_plugin_t*,const char* id)->const void*{
            static const clap_plugin_audio_ports_t audio{
                [](const clap_plugin_t*,bool)->uint32_t{return 1;},
                [](const clap_plugin_t*,uint32_t i,bool,clap_audio_port_info_t* p){if(i)return false;*p={};p->channel_count=2;p->flags=CLAP_AUDIO_PORT_IS_MAIN;p->port_type=CLAP_PORT_STEREO;p->in_place_pair=CLAP_INVALID_ID;std::strcpy(p->name,"Main");return true;}};
            static const oscairn_plugin_param_target_lanes_t lanes{
                [](const clap_plugin_t*)->uint32_t{return 1;},
                [](const clap_plugin_t*,uint32_t i,oscairn_param_target_lane_info_t* l){if(i)return false;*l={};std::strcpy(l->name,"Level");return true;}};
            if(!std::strcmp(id,CLAP_EXT_AUDIO_PORTS))return &audio;if(!std::strcmp(id,OSCAIRN_EXT_PARAM_TARGET_LANES))return &lanes;return nullptr;
        };
    }
};
const clap_plugin_factory_t factory{[](const clap_plugin_factory_t*)->uint32_t{return 1;},[](const clap_plugin_factory_t*,uint32_t i){return i?nullptr:&descriptor;},
    [](const clap_plugin_factory_t*,const clap_host_t* host,const char* id)->const clap_plugin_t*{return std::strcmp(id,descriptor.id)?nullptr:&(new Plugin(host))->api;}};
}
extern "C" CLAP_EXPORT const clap_plugin_entry_t clap_entry{CLAP_VERSION,[](const char*){return true;},[](){},[](const char* id)->const void*{return std::strcmp(id,CLAP_PLUGIN_FACTORY_ID)?nullptr:&factory;}};
