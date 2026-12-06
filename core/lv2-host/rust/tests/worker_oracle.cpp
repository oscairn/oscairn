// SPDX-License-Identifier: AGPL-3.0-or-later
//
// The C++ Worker (core/lv2-host/Worker.h) as a program reading a script from stdin, one command per
// line, and printing one result per line, so tests/worker.rs can feed the same script through both and
// compare every line. Nothing opens a device or a plugin.
//
//   attach offline|online   attach a fresh worker in that mode
//   schedule <hex>          schedule the bytes <hex> (no bytes: a zero-length packet)
//   respond-in-work <n>     the plugin's work answers n times
//   work-fails <0|1>        the plugin's work returns an error
//   block-work <0|1>        the first work waits until release-work
//   release-work            release the first work
//   emit                    deliver responses
//   endrun                  end_run
//   quiesce                 quiesce (prints q when it returns)
//   resume                  resume
//   finish                  finish
//
// Every command prints the drops and errors counts after it: d <drops> <errors>.
// Callbacks print as they happen: w <hex> (work), r <hex> (work_response), e (end_run), and
// s respond <status> for each answer the plugin's work makes.
#include "../../Worker.h"
#include <cstdio>
#include <cstring>
#include <iostream>
#include <memory>
#include <semaphore>
#include <string>

using oscairn::lv2::Worker;
namespace
{
struct Plugin
{
    Worker* worker=nullptr;
    bool offline=false,fail=false,block=false;
    unsigned respondInWork=1;
    std::binary_semaphore release{0},entered{0};
    // One write per line: the worker thread prints while the main thread does, and stdio locks per call.
    static void print(const char* tag,uint32_t size,const void* data)
    {
        std::string text=tag;
        if(size)
        {
            text+=' ';
            const auto* bytes=static_cast<const uint8_t*>(data);
            char hex[3];
            for(uint32_t i=0;i<size;++i){std::snprintf(hex,sizeof hex,"%02x",bytes[i]);text+=hex;}
        }
        text+='\n';
        std::fputs(text.c_str(),stdout);
    }
    static LV2_Worker_Status work(void* handle,LV2_Worker_Respond_Function respond,void* context,uint32_t size,const void* data)
    {
        auto& p=*static_cast<Plugin*>(handle);
        p.entered.release();
        print("w",size,data);
        if(p.block){p.block=false;p.release.acquire();}
        // The answer carries its ordinal in the first byte, so the order the responses come back in is
        // visible (the work's own bytes are all the same in the scripts).
        for(unsigned i=0;i<p.respondInWork;++i)
        {
            std::string answer;
            if(size)
            {
                answer.resize(size);
                std::memcpy(answer.data(),data,size);
                answer[0]=char(i+1);
            }
            std::printf("s respond %d\n",(int)respond(context,size,answer.empty()?nullptr:answer.data()));
        }
        return p.fail?LV2_WORKER_ERR_UNKNOWN:LV2_WORKER_SUCCESS;
    }
    static LV2_Worker_Status response(void* handle,uint32_t size,const void* data)
    {
        print("r",size,data);
        return LV2_WORKER_SUCCESS;
    }
    static LV2_Worker_Status end(void* handle)
    {
        std::printf("e\n");
        return LV2_WORKER_SUCCESS;
    }
    static constexpr LV2_Worker_Interface interface{work,response,end};
};
}
int main()
{
    std::unique_ptr<Worker> worker=std::make_unique<Worker>(true);
    Plugin plugin;
    plugin.worker=worker.get();
    std::string line;
    while(std::getline(std::cin,line))
    {
        if(line.rfind("attach ",0)==0)
        {
            plugin.offline=line.substr(7)=="offline";
            worker=std::make_unique<Worker>(plugin.offline);
            plugin.worker=worker.get();
            worker->attach(&plugin,&Plugin::interface);
        }
        else if(line=="schedule" || line.rfind("schedule ",0)==0)
        {
            const std::string hex=line.size()>9?line.substr(9):"";
            std::string bytes;
            for(size_t at=0;at+1<hex.size();at+=2)bytes.push_back(char(std::stoul(hex.substr(at,2),nullptr,16)));
            const auto status=worker->feature()->schedule_work(worker.get(),(uint32_t)bytes.size(),bytes.empty()?nullptr:bytes.data());
            std::printf("s schedule %d\n",(int)status);
        }
        else if(line.rfind("respond-in-work ",0)==0)plugin.respondInWork=(unsigned)std::stoul(line.substr(16));
        else if(line.rfind("work-fails ",0)==0)plugin.fail=std::stoul(line.substr(11))!=0;
        else if(line.rfind("block-work ",0)==0)plugin.block=std::stoul(line.substr(11))!=0;
        else if(line=="wait-work")plugin.entered.acquire();
        else if(line=="release-work")plugin.release.release();
        else if(line=="emit")worker->emitResponses();
        else if(line=="endrun")worker->endRun();
        else if(line=="quiesce"){worker->quiesce();std::printf("q\n");}
        else if(line=="resume")worker->resume();
        else if(line=="finish")worker->finish();
        else if(line.empty()){}
        else std::printf("? %s\n",line.c_str());
        std::printf("d %llu %llu\n",(unsigned long long)worker->drops(),(unsigned long long)worker->errors());
    }
    return 0;
}