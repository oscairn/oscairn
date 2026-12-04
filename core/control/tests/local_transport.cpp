// SPDX-License-Identifier: AGPL-3.0-or-later
// The control socket's transport (local_transport.h) on its own, on every platform, Windows included: the endpoint's
// rules, connect, request and reply in the line framing, a second client, and either end going away.
#include "local_transport.h"
#include <filesystem>
#include <fstream>
#include <iostream>
#include <random>
#include <stdexcept>
#include <string>
#ifdef _WIN32
#include <windows.h>
#else
#include <sys/socket.h>
#include <sys/stat.h>
#include <unistd.h>
#endif

namespace
{
    using namespace oscairn;
    using local::Stream;
    void check(bool value,const std::string& message){if(!value)throw std::runtime_error(message);}
    constexpr size_t limit=4*1024*1024;
    auto soon(){return local::Clock::now()+std::chrono::seconds(5);}
    // Not std::filesystem: Windows' AF_UNIX endpoint is a reparse point it may not follow.
    bool present(const std::string& path)
    {
#ifdef _WIN32
        return GetFileAttributesA(path.c_str())!=INVALID_FILE_ATTRIBUTES;
#else
        struct stat info{};return lstat(path.c_str(),&info)==0;
#endif
    }
    void remove(const std::string& path)
    {
#ifdef _WIN32
        check(DeleteFileA(path.c_str()),"remove "+path);
#else
        check(::unlink(path.c_str())==0,"remove "+path);
#endif
    }

    struct Folder
    {
        std::string path;
        Folder()
        {
            std::random_device random;
            path=(std::filesystem::temp_directory_path()/("oscairn-transport-"+std::to_string(random()))).string();
            local::makePrivateDirectory(path);
        }
        ~Folder(){std::error_code ignored;std::filesystem::remove_all(path,ignored);}
        std::string child(const std::string& name)const{return (std::filesystem::path(path)/name).string();}
    };
    bool refused(const std::string& path)
    {
        local::Identity identity;
        try{local::closeSocket(local::listen(path,8,identity));}
        catch(const local::BindFailed&){throw std::runtime_error("an invalid endpoint reached bind: "+path);}
        catch(const std::exception&){return true;}
        return false;
    }
    local::Socket acceptOne(local::Socket listener)
    {
        for(const auto until=soon();;)
        {
            const auto fd=::accept(listener,nullptr,nullptr);
            if(fd!=local::none)return fd;
            check(local::again() || local::interrupted(),"accept: "+local::lastError().message());
            local::waitFor(listener,POLLIN,until);
        }
    }
    // Moves what `from` has queued to `to` until a whole line arrives there.
    std::string carry(Stream& from,Stream& to)
    {
        std::string line;
        for(const auto until=soon();!to.line(line);)
        {
            from.flush();
            if(to.read(limit))continue;
            check(!to.eof,"the line's reader saw the end of the stream");
            check(local::Clock::now()<until,"a line did not arrive");
            pollfd fds[2]{{from.fd,short(from.output.empty()?0:POLLOUT),0},{to.fd,POLLIN,0}};
            local::poll(fds,2,10);
        }
        return line;
    }
    // The other end is gone: the read sees the end, or a hangup or reset.
    bool sawEnd(Stream& stream)
    {
        try
        {
            for(const auto until=soon();;)
            {
                if(stream.read(limit))continue;
                if(stream.eof)return true;
                local::waitFor(stream.fd,POLLIN,until);
            }
        }
        catch(const local::Timeout&){return false;}
        catch(const std::exception&){return true;}
    }
    bool writeFails(Stream& stream)
    {
        try{for(int i=0;i<20;++i){stream.queue("{\"after\":\"gone\"}");stream.flush();local::waitFor(stream.fd,POLLOUT,soon());}}
        catch(const local::Timeout&){return false;}
        catch(const std::exception&){return true;}
        return false;
    }
}

int main()
{
    try
    {
        Folder folder;
        const auto path=folder.child("engine.sock");

        check(refused("relative.sock"),"a relative path is refused");
        check(refused(folder.child(std::string(200,'a'))),"a path past sun_path is refused");
        check(refused(folder.child(std::string("bad\0name",8))),"a path with a NUL is refused");
        check(refused(folder.child("missing")+"/engine.sock"),"a missing folder is refused");
        const auto occupied=folder.child("existing");
        {std::ofstream file(occupied);file<<"preserve me";check(file.good(),"an ordinary file in the private folder");}
        check(refused(occupied),"an existing file is never replaced");
        {std::ifstream file(occupied);std::string text;std::getline(file,text);check(text=="preserve me","the existing file is kept");}
        const auto open=folder.child("open");
        std::filesystem::create_directory(open); // inherits %TEMP%'s entries on Windows (Administrators too)
#ifndef _WIN32
        check(::chmod(open.c_str(),0755)==0,"a folder others can read");
#endif
        check(refused(open+"/engine.sock"),"a folder that is not private is refused");
        std::cout<<"ok: the endpoint's rules\n";

        local::Identity identity;
        const auto listener=local::listen(path,8,identity);
        check(present(path),"the endpoint is there");
        check(refused(path),"a live endpoint is never replaced");
        bool unreachable=false;try{local::closeSocket(local::connect(folder.child("nobody.sock"),500));}catch(const std::exception&){unreachable=true;}
        check(unreachable,"nothing listening: connect fails");

        Stream a(local::connect(path,1000),true),serverA(acceptOne(listener));
        a.queue(R"({"jsonrpc":"2.0","id":1,"method":"session.hello"})");
        check(carry(a,serverA)==R"({"jsonrpc":"2.0","id":1,"method":"session.hello"})","the request arrives whole");
        serverA.queue(R"({"jsonrpc":"2.0","id":1,"result":{}})");
        check(carry(serverA,a)==R"({"jsonrpc":"2.0","id":1,"result":{}})","the reply arrives whole");
        // Larger than a socket's buffers, and pipelined: written in parts, read in parts, split at the newline.
        const std::string big="{\"blob\":\""+std::string(600000,'x')+"\"}";
        a.queue(big);a.queue("{\"next\":2}");
        check(carry(a,serverA)==big && carry(a,serverA)=="{\"next\":2}","a long line and the one after it");
        std::cout<<"ok: connect, request and reply\n";

        Stream b(local::connect(path,1000),true),serverB(acceptOne(listener));
        b.queue("{\"from\":\"b\"}");a.queue("{\"from\":\"a\"}");
        check(carry(b,serverB)=="{\"from\":\"b\"}" && carry(a,serverA)=="{\"from\":\"a\"}","two clients, each its own");
        serverB.queue("{\"to\":\"b\"}");serverA.queue("{\"to\":\"a\"}");
        check(carry(serverA,a)=="{\"to\":\"a\"}" && carry(serverB,b)=="{\"to\":\"b\"}","each reply to its own client");
        std::cout<<"ok: a second client\n";

        a.close();
        check(sawEnd(serverA),"the server sees a client that went away");
        check(writeFails(serverA),"and writing to it fails, without ending the process");
        b.queue("{\"still\":true}");
        check(carry(b,serverB)=="{\"still\":true}","the other client is still served");
        serverB.close();
        check(sawEnd(b),"a client sees the server's end go away");
        std::cout<<"ok: the peer going away\n";

        local::Socket ends[2];local::socketPair(ends);
        Stream left(ends[0]),right(ends[1]);
        left.queue("ping");check(carry(left,right)=="ping","a socket pair carries a line");
        std::cout<<"ok: a socket pair\n";

        local::closeSocket(listener);
        local::removeEndpoint(path,identity);
        check(!present(path),"the server removes its own endpoint");
        const auto other=folder.child("other.sock");
        local::Identity otherIdentity;local::closeSocket(local::listen(other,8,otherIdentity));
        remove(other);{std::ofstream file(other);file<<"replacement";}
        local::removeEndpoint(other,otherIdentity);
        check(std::filesystem::is_regular_file(other),"cleanup keeps what replaced the endpoint");
        std::cout<<"ok: cleanup\n";
    }
    catch(const std::exception& e){std::cerr<<e.what()<<'\n';return 1;}
    return 0;
}
