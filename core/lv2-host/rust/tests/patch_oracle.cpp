// SPDX-License-Identifier: AGPL-3.0-or-later
//
// The C++ Patch (core/lv2-host/Patch.h) as a program reading a script from stdin, one command per
// line, and printing one result per line, so tests/patch.rs can feed the same script through both and
// compare every line. argv[1] is the bundle the test writes from tests/manifest.ttl.in and
// tests/fixture.ttl; the plugin is <urn:oscairn:test:state>, which declares the two writable
// properties. Nothing opens a device.
//
//   port <n>                     the atom port bytes a request must fit (default 4096)
//   properties                   p <uri> <name> <type> <readable> <writable>, tab separated
//   request <uri> <kind> <value> r <0|1>; kind g (Get), b, i, l, f, d, s, P; f and d as exact bits
//                                in hex, s and P as <len>:<bytes>
//   pending                      n <count>
//   pop                          o <hex>, or o - when empty
//   clear                        c
//   collect <hex>                c <0|1>
//   service                      e <errors>
//   value <uri>                  v <kind> <value>, or v -
#include "../../Patch.h"
#include <cstdint>
#include <cstring>
#include <iostream>
#include <sstream>
#include <string>
#include <vector>

using oscairn::FilePath;
using oscairn::PropertyInfo;
using oscairn::PropertyType;
using oscairn::PropertyValue;
using oscairn::lv2::Patch;
using oscairn::lv2::Urids;

namespace
{
void print_hex(const uint8_t* data, size_t size)
{
    static const char* digits="0123456789abcdef";
    for(size_t i=0;i<size;++i)std::cout<<digits[data[i]>>4]<<digits[data[i]&15];
}

std::string read_hex(const std::string& text)
{
    std::string out;
    for(size_t i=0;i+1<text.size();i+=2)out.push_back(static_cast<char>(std::stoi(text.substr(i,2),nullptr,16)));
    return out;
}

void print(const PropertyValue& value)
{
    std::visit([](const auto& v){
        using T=std::decay_t<decltype(v)>;
        if constexpr(std::is_same_v<T,bool>)std::cout<<" b "<<(v?1:0);
        else if constexpr(std::is_same_v<T,int32_t>)std::cout<<" i "<<v;
        else if constexpr(std::is_same_v<T,int64_t>)std::cout<<" l "<<v;
        else if constexpr(std::is_same_v<T,float>){uint32_t bits;std::memcpy(&bits,&v,4);std::cout<<" f "<<std::hex<<bits<<std::dec;}
        else if constexpr(std::is_same_v<T,double>){uint64_t bits;std::memcpy(&bits,&v,8);std::cout<<" d "<<std::hex<<bits<<std::dec;}
        else if constexpr(std::is_same_v<T,std::string>)std::cout<<" s "<<v.size()<<":"<<v;
        else std::cout<<" P "<<v.value.size()<<":"<<v.value;
    },value);
}
}

int main(int argc,char** argv)
{
    if(argc<2){std::cerr<<"usage: patch-oracle <bundle>\n";return 2;}
    LilvWorld* world=lilv_world_new();
    // lilv_world_load_bundle reads <uri>/manifest.ttl, so the bundle URI ends in a slash.
    const std::string bundle_path=std::string(argv[1])+"/";
    LilvNode* bundle=lilv_new_file_uri(world,nullptr,bundle_path.c_str());
    lilv_world_load_bundle(world,bundle);
    lilv_node_free(bundle);
    const LilvPlugin* plugin=nullptr;
    const LilvPlugins* plugins=lilv_world_get_all_plugins(world);
    LILV_FOREACH(plugins,i,plugins)
    {
        const LilvPlugin* p=lilv_plugins_get(plugins,i);
        const LilvNode* uri=lilv_plugin_get_uri(p);
        if(uri && !std::strcmp(lilv_node_as_uri(uri),"urn:oscairn:test:state")){plugin=p;break;}
    }
    if(!plugin){std::cerr<<"the fixture plugin is not in the bundle\n";return 2;}
    Urids urids;
    LV2_URID_Map map{&urids,Urids::map};
    Patch patch(world,plugin,urids,&map);
    uint32_t portBytes=4096;
    std::string line;
    while(std::getline(std::cin,line))
    {
        std::istringstream in(line);
        std::string command;
        if(!(in>>command))continue;
        if(command=="port"){in>>portBytes;}
        else if(command=="properties")
        {
            for(const auto& info:patch.properties())
                std::cout<<"p\t"<<info.uri<<"\t"<<info.name<<"\t"<<static_cast<int>(info.type)<<"\t"<<(info.readable?1:0)<<"\t"<<(info.writable?1:0)<<"\n";
        }
        else if(command=="request")
        {
            std::string uri,kind;
            in>>uri>>kind;
            std::string rest;
            std::getline(in,rest);
            if(!rest.empty() && rest[0]==' ')rest.erase(0,1);
            if(kind=="g"){std::cout<<"r "<<patch.request(uri,nullptr,portBytes)<<"\n";continue;}
            PropertyValue value;
            if(kind=="b"){int v=0;in>>v;value=v!=0;}
            else if(kind=="i"){int32_t v=0;in>>v;value=v;}
            else if(kind=="l"){int64_t v=0;in>>v;value=v;}
            else if(kind=="f"){uint32_t bits=std::stoul(rest,nullptr,16);float v;std::memcpy(&v,&bits,4);value=v;}
            else if(kind=="d"){uint64_t bits=std::stoull(rest,nullptr,16);double v;std::memcpy(&v,&bits,8);value=v;}
            else if(kind=="s" || kind=="P")
            {
                const auto colon=rest.find(':');
                std::string text=colon==std::string::npos?std::string():rest.substr(colon+1);
                if(kind=="s")value=text;else value=FilePath{text};
            }
            else {std::cerr<<"unknown kind "<<kind<<"\n";return 2;}
            std::cout<<"r "<<patch.request(uri,&value,portBytes)<<"\n";
        }
        else if(command=="pending"){std::cout<<"n "<<patch.pending()<<"\n";}
        else if(command=="pop")
        {
            Patch::Packet packet;
            if(patch.pop(packet)){std::cout<<"o ";print_hex(packet.bytes.data(),packet.size);std::cout<<"\n";}
            else std::cout<<"o -\n";
        }
        else if(command=="clear"){patch.clear();std::cout<<"c\n";}
        else if(command=="collect")
        {
            std::string hex;
            in>>hex;
            const auto bytes=read_hex(hex);
            std::cout<<"c "<<patch.collect(reinterpret_cast<const LV2_Atom*>(bytes.data()))<<"\n";
        }
        else if(command=="service"){std::cout<<"e "<<patch.service()<<"\n";}
        else if(command=="value")
        {
            std::string uri;
            in>>uri;
            const auto value=patch.value(uri);
            if(value){std::cout<<"v";print(*value);std::cout<<"\n";}
            else std::cout<<"v -\n";
        }
        else {std::cerr<<"unknown command "<<command<<"\n";return 2;}
    }
    lilv_world_free(world);
    return 0;
}