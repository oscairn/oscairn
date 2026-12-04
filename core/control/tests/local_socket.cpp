// SPDX-License-Identifier: AGPL-3.0-or-later
#include "oscairn/local_socket.h"
#include "oscairn/session.h"
#include "oscairn/remote_control.h"
#include "oscairn/wav_file.h"
#include "AllocationGuard.h"
#include <algorithm>
#include <array>
#include <atomic>
#include <chrono>
#include <condition_variable>
#include <csignal>
#include <cstdlib>
#include <cstring>
#include <filesystem>
#include <fstream>
#include <iostream>
#include <mutex>
#include <stdexcept>
#include <thread>
#include <system_error>
#ifdef _WIN32
// RFC 0041: the same streams over Winsock's AF_UNIX (the transport's socketPair and connect); no descriptors handed over
// (apps.connect is refused on Windows), so the apps and permissions blocks are POSIX's.
#include "local_transport.h"
#include <random>
#include <windows.h>
#define SHUT_WR SD_SEND
using ssize_t = std::ptrdiff_t;
#else
#include <fcntl.h>
#include <spawn.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/un.h>
#include <sys/wait.h>
#include <unistd.h>
#endif
#include "../../test-support/relaxed.h"
using oscairn::test::relaxed;

#ifndef _WIN32
extern char** environ;
#endif

namespace
{
    using namespace oscairn;
    void check(bool value,const char* message){if(!value)throw std::runtime_error(message);}
    void check(bool value,const std::string& message){check(value,message.c_str());}
        struct TooSlow:std::runtime_error{using std::runtime_error::runtime_error;}; // a latency over its limit: a shared runner's stall adds to one, so the scenario may be run again
    using Fd=LocalSocket;
    std::array<Fd,2> pair()
    {
#ifdef _WIN32
        local::Socket ends[2];local::socketPair(ends);return {ends[0],ends[1]};
#else
        std::array<int,2> fds;check(socketpair(AF_UNIX,SOCK_STREAM,0,fds.data())==0,"socketpair");
        for(auto fd:fds)
        {
            fcntl(fd,F_SETFL,fcntl(fd,F_GETFL)|O_NONBLOCK);
#ifdef SO_NOSIGPIPE
            int yes=1;setsockopt(fd,SOL_SOCKET,SO_NOSIGPIPE,&yes,sizeof(yes));
#endif
        }
        return fds;
#endif
    }
    void closeFd(Fd fd)
    {
#ifdef _WIN32
        local::closeSocket(fd);
#else
        ::close(fd);
#endif
    }
    ssize_t send(Fd fd,std::string_view data)
    {
#ifdef _WIN32
        return ::send(fd,data.data(),int(data.size()),0);
#elif defined(MSG_NOSIGNAL)
        return ::send(fd,data.data(),data.size(),MSG_NOSIGNAL);
#else
        return ::send(fd,data.data(),data.size(),0);
#endif
    }
    std::string read(Fd fd)
    {
        std::string result;std::array<char,8192> buffer;
        for(;;){const auto n=recv(fd,buffer.data(),int(buffer.size()),0);if(n<=0)break;result.append(buffer.data(),size_t(n));}
        return result;
    }
    struct Fixture
    {
        Session session{48000,64};LocalServer server{session};
        std::array<float,64> left{},right{};
        explicit Fixture(const char* plugin)
        {
            const auto node=session.add("synth",plugin);
            session.connectNotes(graphInput,node);session.connectAudio(node,graphOutput);session.commit();
        }
        // The server belongs to the thread that polls it: a client thread has tick() adopt its socket, and waits until it has.
        std::mutex adoption;std::condition_variable adopted;std::vector<Fd> adopting;
        void adoptFromClient(Fd fd){std::unique_lock lock(adoption);adopting.push_back(fd);adopted.wait(lock,[&]{return adopting.empty();});}
        void tick()
        {
            {std::lock_guard lock(adoption);if(!adopting.empty()){for(const Fd fd:adopting)server.adopt(fd);adopting.clear();adopted.notify_all();}}
            const auto time=std::chrono::duration_cast<std::chrono::nanoseconds>(std::chrono::steady_clock::now().time_since_epoch()).count();
            server.poll(static_cast<uint64_t>(time));session.service();
            float* out[]{left.data(),right.data()};
            forbidAllocation=true;const bool ok=session.process(out,64);forbidAllocation=false;check(ok,"render");
        }
    };
    struct TemporaryDirectory
    {
#ifdef _WIN32
        char path[MAX_PATH]{};
        TemporaryDirectory() // private to this user, as a socket's folder must be (the transport's makePrivateDirectory)
        {
            // With forward slashes: the paths go into JSON strings unescaped, where a backslash is an escape.
            const auto made=(std::filesystem::temp_directory_path()/("oscairn-socket-"+std::to_string(std::random_device()()))).generic_string();
            check(made.size()<sizeof path,"temporary directory");std::strcpy(path,made.c_str());local::makePrivateDirectory(made);
        }
#else
#ifdef __APPLE__
        char path[64]="/private/tmp/oscairn-socket-XXXXXX";
#else
        char path[64]="/tmp/oscairn-socket-XXXXXX";
#endif
        TemporaryDirectory(){check(mkdtemp(path)!=nullptr,"temporary directory");}
#endif
        ~TemporaryDirectory(){std::error_code ignored;std::filesystem::remove_all(path,ignored);}
        std::string child(const std::string& name)const{return std::string(path)+'/'+name;}
    };
    template<class F> void clientWhileRendering(Fixture& fixture,F&& action)
    {
        std::atomic<bool> done=false;std::exception_ptr failure;
        std::thread client([&]{try{action();}catch(...){failure=std::current_exception();}done=true;});
        while(!done){fixture.tick();std::this_thread::yield();}
        client.join();if(failure)std::rethrow_exception(failure);
    }
    void framing(const char* plugin)
    {
        Fixture f(plugin);auto fd=pair();f.server.adopt(fd[0]);
        const std::string request=R"({"jsonrpc":"2.0","id":"🎹","method":"transport.set","params":{"tempo":139}})";
        check(send(fd[1],request.substr(0,32))==32,"send fragment");f.tick();
        check(f.session.transportState().tempo==120 && read(fd[1]).empty(),"partial request not executed");
        auto tail=request.substr(32)+"\r\n{broken\n{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"transport.get\"}\n";
        check(send(fd[1],tail)==static_cast<ssize_t>(tail.size()),"send coalesced lines");f.tick();
        const auto replies=read(fd[1]);
        check(replies.find("🎹")!=std::string::npos && replies.find("-32700")!=std::string::npos && replies.find("\"id\":2")!=std::string::npos,"framing preserves IDs and parse errors isolate a line");
        check(f.session.transportState().tempo==139,"complete request applied");
        closeFd(fd[1]);f.tick();check(f.server.clients()==0,"disconnect collected");

        fd=pair();f.server.adopt(fd[0]);
        std::string oversized(65538,' ');size_t written=0;
        for(int i=0;i<100 && f.server.clients();++i)
        {
            const auto n=send(fd[1],std::string_view(oversized).substr(written));if(n>0)written+=n;f.tick();
        }
        check(f.server.clients()==0,"oversized unterminated line disconnects");closeFd(fd[1]);
        fd=pair();f.server.adopt(fd[0]);
        const std::string half=R"({"jsonrpc":"2.0","id":3,"method":"transport.get"})" "\n";
        send(fd[1],half);shutdown(fd[1],SHUT_WR);f.tick();
        check(read(fd[1]).find("\"id\":3")!=std::string::npos,"write half-close drains the response");closeFd(fd[1]);
    }
    void slowReader(const char* plugin)
    {
        // Notifications pile up while a client is busy with calls; overflow becomes one resync, not a disconnect.
        Fixture f(plugin);auto fd=pair();f.server.adopt(fd[0]);LocalClient client;client.adopt(fd[1]);
        clientWhileRendering(f,[&]{client.call("subscribe",R"({"topics":["params.changed","transport"]})");});
        const auto synth=f.session.nodeId("synth");uint64_t now=1;
        float* out[]{f.left.data(),f.right.data()};
        for(int i=0;i<300;++i){check(f.session.setParameter(synth,1,(i%2)?.2:.8),"parameter change");check(f.session.process(out,64),"render");f.session.service();f.server.poll(now+=20000000);client.poll();}
        const auto notices=client.takeNotifications();
        check(notices.size()<=128 && std::any_of(notices.begin(),notices.end(),[](const auto& n){return n.find("session.resync")!=std::string::npos;}),"overflow becomes resync");
        clientWhileRendering(f,[&]{check(client.call("transport.get").find("\"tempo\"")!=std::string::npos,"replies continue after overflow");});
    }
#ifndef _WIN32 // both hand connections over as descriptors (apps.connect), which Windows does not yet
    // Apps (RFC 0022): a host asks for an app's connection and gets it as a descriptor; requests
    // and answers go between them through the engine, which pings the app and tells the host how
    // long a ping has gone unanswered; a request to an app that closes is canceled.
    void apps(const char* plugin)
    {
        Fixture f(plugin);
        auto fd = pair(); f.server.adopt(fd[0]);
        LocalClient host; host.adopt(fd[1]);
        LocalClient app, own;
        auto heard = [&](LocalClient& c, const std::string& wanted, std::string* out = nullptr) {
            for(int i = 0; i < 400; ++i)
            {
                c.poll();
                for(const auto& n : c.takeNotifications()) if(n.find(wanted) != std::string::npos) { if(out) *out = n; return true; }
                std::this_thread::sleep_for(std::chrono::milliseconds(5));
            }
            return false;
        };
        auto running_ = [&](LocalClient& c, const std::string& app) { return c.call("memory.state").find("\"app\":\"" + app + "\"") != std::string::npos; };
        auto number = [](const std::string& reply, const char* field) { const auto at = reply.find(std::string("\"") + field + "\":"); return at == std::string::npos ? 0 : std::stoi(reply.substr(at + std::strlen(field) + 3)); };
        clientWhileRendering(f, [&] {
            check(host.call("apps.connect", R"({"app":"com.example.setlist","permissions":["play"]})").find(R"("app":"com.example.setlist")") != std::string::npos, "apps.connect answers");
            const int given = host.takeDescriptor();
            check(given >= 0 && (fcntl(given, F_GETFD) & FD_CLOEXEC), "the connection comes as a descriptor, close-on-exec");
            app.adopt(given);
            // The app asks; its host hears, and answers.
            const auto asked = app.call("apps.request", R"({"action":"oscairn.pick.performance"})");
            std::string notice;
            check(heard(host, "apps.requested", &notice) && notice.find(R"("app":"com.example.setlist")") != std::string::npos && notice.find("oscairn.pick.performance") != std::string::npos, "the host hears the app's request");
            check(number(notice, "request") == number(asked, "request"), "with its number");
            check(host.call("apps.answer", "{\"request\":" + std::to_string(number(asked, "request")) + R"(,"result":"lib-7"})").find("answered") != std::string::npos, "the host answers");
            check(heard(app, R"("result":"lib-7")"), "the app gets the answer");
            check(app.call("apps.answer", "{\"request\":" + std::to_string(number(asked, "request")) + R"(,"result":"again"})").find("No such request") != std::string::npos, "only the one asked answers, once");
            // The host sends to the app.
            const auto sent = host.call("apps.request", R"({"app":"com.example.setlist","action":"oscairn.send.performance","argument":"lib-7"})");
            check(heard(app, R"("argument":"lib-7")", &notice) && notice.find(R"("app":"")") != std::string::npos, "the app hears the host's request");
            app.call("apps.answer", "{\"request\":" + std::to_string(number(sent, "request")) + R"(,"result":"Added to Friday"})");
            check(heard(host, "Added to Friday"), "the host gets the app's answer");
            check(host.call("apps.request", R"({"app":"com.example.other","action":"x"})").find("not connected") != std::string::npos, "a request for an app not connected is refused");
            check(app.call("apps.request", R"({"app":"com.example.other","action":"x"})").find("host") != std::string::npos, "an app cannot address another app");
            check(host.call("apps.request", R"({"app":"bad name","action":"x"})").find("letters") != std::string::npos, "names are checked");
            // An app may ask for more connections, for itself only; those are not pinged.
            check(app.call("apps.connect", R"({"app":"com.example.other"})").find("itself") != std::string::npos, "not for another app");
            app.call("apps.connect", R"({"app":"com.example.setlist"})");
            const int second = app.takeDescriptor();
            check(second >= 0, "a second connection for itself");
            own.adopt(second);
            check(own.call("transport.get").find("tempo") != std::string::npos, "which works as any client");
            // Each handed over works while other Unix sockets close, as a job's does when the next is
            // asked for. With no copy held while one was in flight, the kernel took about two in
            // five for garbage here and shut it: it read EOF at once.
            {
                std::atomic<bool> stop = false;
                std::thread closing([&] { while(!stop) { int p[2]; if(socketpair(AF_UNIX, SOCK_STREAM, 0, p) == 0) { closeFd(p[0]); closeFd(p[1]); } } });
                int lost = 0;
                for(int i = 0; i < 100; ++i)
                    try { app.call("apps.connect", "{}"); LocalClient job; job.adopt(app.takeDescriptor()); job.call("transport.get"); }
                    catch(const std::exception&) { ++lost; }
                stop = true; closing.join();
                check(lost == 0, std::to_string(lost) + " of 100 connections handed over were lost");
            }
            // Pings: unanswered, the host hears the app's silence grow; answered, it is gone.
            check(heard(app, "apps.ping", &notice), "the app is pinged");
            std::string status;
            for(int i = 0; i < 4 && number(status, "silent") < 900; ++i) heard(host, "apps.status", &status);
            check(number(status, "silent") >= 900, "a ping left unanswered shows as silence: " + status);
            check(heard(app, "apps.ping", &notice), "pinged again");
            app.call("apps.pong", "{\"ping\":" + std::to_string(number(notice, "ping")) + '}');
            for(int i = 0; i < 4; ++i) { heard(host, "apps.status", &status); if(status.find(R"("silent":0)") != std::string::npos) break; }
            check(status.find(R"("silent":0)") != std::string::npos && status.find("com.example.other") == std::string::npos, "answered, no silence; one entry per app: " + status);
            own.poll(); check(own.takeNotifications().empty(), "its own second connection is not pinged");
            // A request out to an app that closes is canceled.
            host.call("memory.launch", R"({"app":"com.example.setlist","reserve":31457280})"); // RFC 0025: its reservation, as its host asks before starting it
            const auto pending = host.call("apps.request", R"({"app":"com.example.setlist","action":"oscairn.send.performance","argument":"lib-8"})");
            app.disconnect();
            check(heard(host, "{\"request\":" + std::to_string(number(pending, "request")) + R"(,"result":""})"), "canceled when the app goes");
            // Its reservation stays while any connection of its own does, and goes about 3 s after the last
            // closes, though it never said memory.closed (an app that died); a connection back in time keeps it.
            auto reserved = [&] { return host.call("memory.state").find("com.example.setlist") != std::string::npos; };
            std::this_thread::sleep_for(std::chrono::milliseconds(3500));
            check(reserved(), "the reservation stays while the app's own second connection is open");
            own.disconnect();
            std::this_thread::sleep_for(std::chrono::milliseconds(1000));
            host.call("apps.connect", R"({"app":"com.example.setlist"})"); // started again at once by its host
            LocalClient again; again.adopt(host.takeDescriptor());
            std::this_thread::sleep_for(std::chrono::milliseconds(3000));
            check(reserved(), "and when it is started again within the grace");
            again.disconnect();
            bool released = false;
            for(int i = 0; i < 60 && !released; ++i) { std::this_thread::sleep_for(std::chrono::milliseconds(100)); released = !reserved(); }
            check(released, "an app gone without memory.closed releases its reservation");
            // An app a shell launched in its own process (no connection of its own: a settings
            // program) goes with that shell's connection, a shell killed without memory.closed.
            auto fd2 = pair(); f.adoptFromClient(fd2[0]);
            LocalClient shell; shell.adopt(fd2[1]);
            shell.call("memory.launch", R"({"app":"com.example.settings","reserve":1048576})");
            auto settings = [&] { return host.call("memory.state").find("com.example.settings") != std::string::npos; };
            check(settings(), "a shell's launch is reserved");
            shell.disconnect();
            std::this_thread::sleep_for(std::chrono::milliseconds(1000));
            check(settings(), "and kept within the grace");
            released = false;
            for(int i = 0; i < 60 && !released; ++i) { std::this_thread::sleep_for(std::chrono::milliseconds(100)); released = !settings(); }
            check(released, "a shell gone without memory.closed releases what it launched");
            // Issue 360: an app reserves only itself, the player's lock and letting go are the host's; an app let go is asked to
            // save first (apps.requested, app.save), has a bounded time to answer, and its host is then told to close it.
            host.call("apps.connect", R"({"app":"com.example.saver","permissions":["play"]})");
            LocalClient saver; saver.adopt(host.takeDescriptor());
            host.call("memory.launch", R"({"app":"com.example.saver","reserve":1048576})");
            check(saver.call("memory.reserve", R"({"reason":"playing"})").find(R"("reserved":true)") != std::string::npos, "an app reserves itself");
            check(saver.call("memory.reserve", R"({"app":"com.example.other","reason":"playing"})").find("only itself") != std::string::npos, "and no other app");
            check(saver.call("memory.lock", R"({"app":"com.example.saver"})").find("system") != std::string::npos, "the lock is not an app's");
            check(saver.call("apps.front", R"({"app":"com.example.saver"})").find("system") != std::string::npos && host.call("apps.front", R"({"app":"com.example.saver"})").find(R"("front":true)") != std::string::npos, "which app is in front is the shell's to say");
            auto state = host.call("memory.state");
            check(state.find(R"("reason":"playing","locked":false)") != std::string::npos, "memory.state reports the reason: " + state);
            check(host.call("memory.lock", R"({"app":"com.example.saver"})").find(R"("locked":true)") != std::string::npos && host.call("memory.state").find(R"("locked":true)") != std::string::npos, "the host locks it");
            check(host.call("memory.letGo", R"({"app":"com.example.saver"})").find("only the player's override") != std::string::npos && running_(host, "com.example.saver"), "a reserved, locked app is not let go");
            // The let-go does not wait: memory.letGo answers at once, and in the background the app is asked to save (2 s), its host to
            // close it (3 s), then to kill it (2 s). Cases: the app saves and the host ends it after 400 ms; the app is silent and the
            // host ends it; neither answers, so the kill is asked. The host's and the app's sides answer on threads of their own, the
            // let-go asked on a third connection.
            auto fd3 = pair(); f.adoptFromClient(fd3[0]);
            LocalClient control; control.adopt(fd3[1]);
            struct Case { bool saves, closes; int minMs, maxMs; };
            for(const Case k : {Case{true, true, 0, 1500}, Case{false, true, 1900, 3500}, Case{false, false, 4900, 7500}})
            {
                host.call("memory.launch", R"({"app":"com.example.saver","reserve":1048576})");
                using Clock = std::chrono::steady_clock;
                const auto began = Clock::now();
                auto since = [&] { return int(std::chrono::duration_cast<std::chrono::milliseconds>(Clock::now() - began).count()); };
                std::atomic<bool> done{false}; std::atomic<int> closeAt{-1}, killAt{-1};
                std::thread appSide([&] {
                    while(!done)
                    {
                        try { saver.poll(); } catch(const std::exception&) { return; }
                        for(const auto& n : saver.takeNotifications())
                            if(k.saves && n.find("app.save") != std::string::npos) saver.call("apps.answer", "{\"request\":" + std::to_string(number(n, "request")) + R"(,"result":"saved"})");
                        std::this_thread::sleep_for(std::chrono::milliseconds(5));
                    }
                });
                std::thread hostSide([&] {
                    while(!done)
                    {
                        try { host.poll(); } catch(const std::exception&) { return; }
                        for(const auto& n : host.takeNotifications())
                        {
                            if(n.find("app.kill") != std::string::npos) killAt = since();
                            if(n.find("app.close") != std::string::npos)
                            {
                                closeAt = since();
                                if(k.closes) { std::this_thread::sleep_for(std::chrono::milliseconds(400)); host.call("apps.answer", "{\"request\":" + std::to_string(number(n, "request")) + R"(,"result":"ended"})"); }
                            }
                        }
                        std::this_thread::sleep_for(std::chrono::milliseconds(5));
                    }
                });
                const auto reply = control.call("memory.letGo", R"({"app":"com.example.saver","force":true})", 3000);
                const auto took = since();
                check(reply.find(R"("letGo":true)") != std::string::npos && took < 500, "memory.letGo does not wait for the app: " + std::to_string(took) + " ms: " + reply);
                for(int i = 0; i < 100 && (k.closes ? closeAt < 0 : killAt < 0); ++i) std::this_thread::sleep_for(std::chrono::milliseconds(100));
                const int at = k.closes ? int(closeAt) : int(killAt);
                if(!k.closes) std::this_thread::sleep_for(std::chrono::milliseconds(2300)); // the kill's own time, so the next case starts clean
                else std::this_thread::sleep_for(std::chrono::milliseconds(700));
                done = true; appSide.join(); hostSide.join();
                check(at >= k.minMs && at < k.maxMs, std::string(k.closes ? "the host is asked to close it" : "the host is asked to kill it") + " at " + std::to_string(at) + " ms (saves " + std::to_string(k.saves) + ")");
                check((killAt >= 0) == !k.closes, "the kill is asked only when it did not end");
            }
            control.disconnect(); saver.disconnect(); // so the count of connections below is the host's alone
        });
        for(int i = 0; i < 500 && f.server.clients() != 1; ++i) { f.tick(); std::this_thread::sleep_for(std::chrono::milliseconds(10)); } // clients that left are counted out as the server polls
        check(f.server.clients() == 1, "the host remains");
    }
    // Permissions (RFC 0022 step 4): an app's connection may do what its host granted and no
    // more, names no file path but the library's own, and its own connections keep its grant;
    // the host's stays trusted.
    void permissions(const char* plugin)
    {
        const char* kept_ = std::getenv("OSCAIRN_DATA_HOME"); const std::string was_ = kept_ ? kept_ : ""; // the folder this test started with
        TemporaryDirectory home; ::setenv("OSCAIRN_DATA_HOME", home.path, 1); // a library of its own
        Fixture f(plugin);
        auto fd = pair(); f.server.adopt(fd[0]);
        LocalClient host; host.adopt(fd[1]);
        LocalClient app, own;
        auto has = [](const std::string& reply, const std::string& text) { return reply.find(text) != std::string::npos; };
        clientWhileRendering(f, [&] {
            check(has(host.call("apps.connect", R"({"app":"com.example.library","permissions":["library","bogus"]})"), "Unknown permission"), "a permission is one the engine knows");
            host.call("apps.connect", R"({"app":"com.example.library","permissions":["library"]})");
            app.adopt(host.takeDescriptor());
            for(const auto* method : {"graph.get", "params.list"})
            {
                const auto reply = app.call(method);
                check(has(reply, "-32008") && has(reply, std::string(method) + " needs the play or edit permission") && has(reply, R"("permissions":["play","edit"])"), std::string(method) + " refused, naming the permission: " + reply);
            }
            check(has(app.call("graph.add", R"({"path":"/x.clap"})"), "graph.add needs the edit permission"), "graph.add refused");
            check(has(app.call("params.set", R"({"values":[{"node":1,"param":1,"value":0.5}]})"), "params.set needs the edit permission"), "params.set refused");
            check(has(app.call("library.query"), R"("items":[])"), "library.query allowed");
            check(has(app.call("packages.install", R"({"source":"https://example.com","id":"x"})"), "packages.install needs the system permission"), "packages.install refused");
            check(has(app.call("trust.set", R"({"id":"x"})"), "trust.set needs the system permission"), "trust.set refused");
            // Moving sounds to a newer plugin version is the library's (RFC 0043), not an editor's.
            {
                LocalClient editor;
                host.call("apps.connect", R"({"app":"com.example.editor","permissions":["edit"]})");
                editor.adopt(host.takeDescriptor());
                const auto refused = editor.call("versions.plan", R"({"plugin":{"format":"clap","id":"x","version":"1"},"to":"2","scope":{"all":true}})");
                check(has(refused, "-32008") && has(refused, "versions.plan needs the library permission"), "versions.plan refused with edit only: " + refused);
                check(has(app.call("versions.moves"), R"("moves":[])"), "versions.moves allowed with library");
            }
            check(has(app.call("subscribe", R"({"topics":["status","transport"]})"), "transport needs the play or edit permission"), "a topic outside the grant is not subscribed");
            check(has(app.call("subscribe", R"({"topics":["status"]})"), "accepted") && has(app.call("session.status"), "result") && has(app.call("session.hello"), "protocolVersion"), "every app reads what it draws");
            check(has(app.call("debug.anything"), "debug.anything is not open to apps"), "a method not in the table is refused");
            // Paths: none but a Performance in the library, for reading it.
            check(has(host.call("library.save", R"({"name":"Friday"})"), "\"id\""), "the host saves a Performance");
            const auto listed = host.call("library.query");
            const auto at = listed.find("\"path\":\"") + 8;
            const auto path = listed.substr(at, listed.find('"', at) - at);
            check(!has(app.call("performance.prepare", "{\"directory\":\"" + path + "\"}"), "-32008"), "a library Performance's folder is named");
            check(has(app.call("performance.prepare", "{\"directory\":\"" + path + "/../..\"}"), "takes no file path"), "not a way out of it");
            check(has(app.call("performance.prepare", R"({"directory":"/tmp"})"), "takes no file path"), "nor any other folder");
            check(has(app.call("performance.save", "{\"directory\":\"" + path + "\"}"), "takes no file path"), "nor to write");
            // Its own connections keep its grant: never wider.
            check(has(app.call("apps.connect", R"({"permissions":["system"]})"), "keep its own"), "an app grants itself nothing");
            app.call("apps.connect", "{}");
            own.adopt(app.takeDescriptor());
            check(has(own.call("trust.list"), "needs the system permission") && has(own.call("library.query"), "items"), "its own connection has its grant");
            // The host is unaffected.
            check(has(host.call("graph.get"), "nodes") && has(host.call("trust.list"), "result") && has(host.call("debug.anything"), "Method not found"), "the host is trusted");
            check(has(app.call("engine.timing"), "engine.timing needs the system permission"), "engine.timing is a system diagnostic");
            check(has(host.call("engine.timing", R"({"reset":true})"), R"("warmupBlocks":512,"bucketBounds":[16,32,64,)") && has(host.call("engine.timing", R"({"reset":1})"), "-32602") &&
                  has(host.call("engine.timing", R"({"clear":true})"), "-32602"), "the host reads and resets it; its parameter checked");
        });
        ::setenv("OSCAIRN_DATA_HOME", was_.c_str(), 1);
    }
#endif
    // A managed engine's lifetime: it may stop once every UI that keeps it has quit normally;
    // one that leaves without releasing (a crash) keeps it until a UI attaches again, and a
    // client that never attached (a background job) does not count.
    void lifetime(const char* plugin)
    {
        Fixture f(plugin);
        auto connect = [&] { auto fd = pair(); f.server.adopt(fd[0]); auto c = std::make_unique<LocalClient>(); c->adopt(fd[1]); return c; };
        auto settle = [&] { for(int i = 0; i < 4; ++i) f.tick(); };
        check(!f.server.released(), "nothing attached: not released");
        auto desktop = connect(), kick = connect(), job = connect();
        clientWhileRendering(f, [&] { desktop->call("engine.attach"); kick->call("engine.attach"); job->call("transport.get"); });
        clientWhileRendering(f, [&] { desktop->call("engine.release"); });
        desktop.reset(); settle();
        check(!f.server.released(), "another window still keeps it");
        job.reset(); settle();
        check(!f.server.released(), "a background job's connection is not a window");
        kick.reset(); settle(); // the KICK window crashed: it left without releasing
        check(!f.server.released(), "a crash keeps the engine for the UI to come back to");
        auto back = connect();
        clientWhileRendering(f, [&] { back->call("engine.attach"); back->call("engine.release"); });
        back.reset(); settle();
        check(f.server.released(), "the last window quit normally: released");
        // Two windows; one crashes, the other quits normally: the user quit the app.
        Fixture g(plugin);
        auto join = [&] { auto fd = pair(); g.server.adopt(fd[0]); auto c = std::make_unique<LocalClient>(); c->adopt(fd[1]); return c; };
        auto first = join(), second = join();
        clientWhileRendering(g, [&] { first->call("engine.attach"); second->call("engine.attach"); });
        first.reset(); for(int i = 0; i < 4; ++i) g.tick();
        check(!g.server.released(), "one window crashed, the other still open");
        clientWhileRendering(g, [&] { second->call("engine.release"); });
        second.reset(); for(int i = 0; i < 4; ++i) g.tick();
        check(g.server.released(), "and the last one open quits normally: released");
    }
    void clientAndReconnect(const char* plugin)
    {
        Fixture f(plugin);auto fd=pair();f.server.adopt(fd[0]);
        clientWhileRendering(f,[&]{
            LocalClient client;client.adopt(fd[1]);
            check(client.call("session.hello").find("\"protocolVersion\":1")!=std::string::npos,"hello over socket");
            client.call("subscribe",R"({"topics":["transport","params.changed"]})");
            client.call("params.set",R"({"values":[{"node":"synth","param":1,"value":0.7}]})");
            client.call("notes.send",R"({"on":true,"key":60})");
            client.call("transport.get");
            check(!client.takeNotifications().empty(),"notifications interleaved with replies");
        });
        for(int i=0;i<100;++i){f.tick();check(f.left[0]>.69f,"audio continues when controller disconnects");}
        fd=pair();f.server.adopt(fd[0]);
        clientWhileRendering(f,[&]{
            LocalClient client;client.adopt(fd[1]);
            check(client.call("params.get",R"({"values":[{"node":"synth","param":1}]})").find("0.7")!=std::string::npos,"reconnected client sees existing state");
            client.call("notes.send",R"({"on":false,"key":60})");
        });
        f.tick();check(f.left[0]==0,"reconnected controller releases held note");
    }
    void pressure(const char* plugin)
    {
        Fixture f(plugin);auto slow=pair(),good=pair();
        int small=1024;setsockopt(slow[0],SOL_SOCKET,SO_SNDBUF,reinterpret_cast<const char*>(&small),sizeof(small));
        f.server.adopt(slow[0]);f.server.adopt(good[0]);
        std::string burst;
        for(int i=0;i<16;++i)burst+=R"({"jsonrpc":"2.0","id":1,"method":"session.hello"})" "\n";
        for(int i=0;i<1000 && f.server.clients()==2;++i){send(slow[1],burst);f.tick();}
        check(f.server.clients()==1,"slow reader disconnected at bounded output limit");
        send(good[1],R"({"jsonrpc":"2.0","id":2,"method":"transport.get"})" "\n");f.tick();
        check(read(good[1]).find("\"id\":2")!=std::string::npos,"slow reader does not block another client");
        closeFd(slow[1]);closeFd(good[1]);f.tick();
        std::vector<Fd> clients;
        for(size_t i=0;i<LocalServer::maxClients;++i){auto fd=pair();check(f.server.adopt(fd[0]),"accept within limit");clients.push_back(fd[1]);}
        auto excess=pair();check(!f.server.adopt(excess[0]),"client count bounded");closeFd(excess[1]);
        for(auto fd:clients)closeFd(fd);
        f.tick();check(f.server.clients()==0,"all connections cleaned");
    }
    void controllerCrash(const char* plugin,const char* executable,const std::string& socketPath={})
    {
        Fixture f(plugin);std::array<Fd,2> fd{Fd(-1),Fd(-1)};
        if(socketPath.empty()){fd=pair();f.server.adopt(fd[0]);}
        else f.server.listen(socketPath);
#ifdef _WIN32
        // No descriptor to inherit here: the controller connects to the socket's path, and is ended as SIGKILL would.
        check(!socketPath.empty(),"a controller in another process reaches the engine by its socket's path");
        std::wstring command=L"\""+std::filesystem::path(executable).wstring()+L"\" --crash-client-socket \""+std::filesystem::path(socketPath).wstring()+L"\"";
        STARTUPINFOW startup{};startup.cb=sizeof startup;PROCESS_INFORMATION started{};
        check(CreateProcessW(nullptr,command.data(),nullptr,nullptr,FALSE,0,nullptr,nullptr,&startup,&started)!=0,"spawn separate controller process");
        CloseHandle(started.hThread);
        struct Reap
        {
            HANDLE process;
            ~Reap(){if(process){TerminateProcess(process,9);WaitForSingleObject(process,INFINITE);CloseHandle(process);}}
        } child{started.hProcess};
#else
        posix_spawn_file_actions_t actions;
        check(posix_spawn_file_actions_init(&actions)==0,"spawn actions");
        // Reserve an inherited descriptor explicitly; the engine endpoint is CLOEXEC.
        if(socketPath.empty())
        {
            check(posix_spawn_file_actions_adddup2(&actions,fd[1],64)==0,"spawn socket descriptor");
            if(fd[1]!=64)check(posix_spawn_file_actions_addclose(&actions,fd[1])==0,"spawn close original");
        }
        std::string mode=socketPath.empty()?"--crash-client":"--crash-client-socket";
        std::string endpoint=socketPath.empty()?"64":socketPath;
        char* args[]{const_cast<char*>(executable),mode.data(),endpoint.data(),nullptr};pid_t pid=-1;
        const int result=posix_spawn(&pid,executable,&actions,nullptr,args,environ);
        posix_spawn_file_actions_destroy(&actions);if(fd[1]>=0)closeFd(fd[1]);
        check(result==0,"spawn separate controller process");
        struct Reap
        {
            pid_t pid;
            ~Reap(){if(pid>0){::kill(pid,SIGKILL);while(::waitpid(pid,nullptr,0)<0 && errno==EINTR){}}}
        } child{pid};
#endif
        const auto deadline=std::chrono::steady_clock::now()+std::chrono::seconds(15);
        while(!f.session.transportState().playing && std::chrono::steady_clock::now()<deadline)
        {f.tick();std::this_thread::yield();}
        check(f.session.transportState().playing,"child controller completed edits");
#ifdef _WIN32
        check(TerminateProcess(child.process,9)!=0,"kill controller process");DWORD code=0;
        check(WaitForSingleObject(child.process,10000)==WAIT_OBJECT_0 && GetExitCodeProcess(child.process,&code) && code==9,"controller died abruptly");
        CloseHandle(child.process);child.process=nullptr;
#else
        check(::kill(pid,SIGKILL)==0,"kill controller process");int status=0;
        check(::waitpid(pid,&status,0)==pid && WIFSIGNALED(status) && WTERMSIG(status)==SIGKILL,"controller died abruptly");child.pid=-1;
#endif
        for(int i=0;i<100;++i){f.tick();check(f.left[0]>.82f,"audio survives controller process crash");}
        check(f.server.clients()==0,"crashed connection collected");
        if(socketPath.empty()){fd=pair();f.server.adopt(fd[0]);}
        clientWhileRendering(f,[&]{
            LocalClient client;
            if(socketPath.empty())client.adopt(fd[1]);else client.connect(socketPath);
            RemoteControl remote(client);
            check(remote.parameter(remote.nodeId("synth"),1)==.83,"new controller recovers existing parameter state");
            check(remote.transportState().playing,"new controller recovers transport state");
            remote.note(false,60,0);
        });
        f.tick();check(f.left[0]==0,"new controller can release note after crash");
    }
    void clientFailures()
    {
        auto fd=pair();LocalClient client;client.adopt(fd[0]);
        bool timeout=false;try{client.call("session.hello","{}",10);}catch(const std::runtime_error&){timeout=true;}
        check(timeout && client.connected(),"a timeout keeps the connection");
        const auto sent=read(fd[1]);check(sent.find("\"id\":1,")!=std::string::npos && sent.find('\n')==sent.size()-1,"sent once, never replayed");
        send(fd[1],R"({"jsonrpc":"2.0","id":1,"result":{}})" "\n");
        for(int i=0;i<100;++i){client.poll();std::this_thread::sleep_for(std::chrono::milliseconds(1));}
        check(client.takeNotifications().empty() && client.connected(),"its late reply is dropped");closeFd(fd[1]);
        fd=pair();client.adopt(fd[0]);
        std::thread peer([&]{
            while(read(fd[1]).empty())std::this_thread::yield();
            send(fd[1],R"({"jsonrpc":"2.0","id":999,"result":{}})" "\n");closeFd(fd[1]);
        });
        bool mismatch=false;try{client.call("session.hello");}catch(const std::runtime_error&){mismatch=true;}
        peer.join();check(mismatch && !client.connected(),"mismatched response closes connection");
        fd=pair();client.adopt(fd[0]);
        std::thread finalReply([&]{
            while(read(fd[1]).empty())std::this_thread::yield();
            // IDs are monotonic across reconnects; failed calls are never reused.
            send(fd[1],R"({"jsonrpc":"2.0","id":3,"result":{"ok":true}})" "\n");closeFd(fd[1]);
        });
        std::string reply;std::exception_ptr failure;
        try{reply=client.call("session.hello");}catch(...){failure=std::current_exception();}
        finalReply.join();if(failure)std::rethrow_exception(failure);
        check(reply.find("\"ok\":true")!=std::string::npos,"final response survives simultaneous EOF");
        {
            // Requests sent without waiting: a later call's wait leaves their replies queued, in
            // order, for takeNotifications, and more of them than the notification bound is no overflow.
            auto sockets=pair();LocalClient pipelined;pipelined.adopt(sockets[0]);
            std::thread peer([&]{
                std::string got;
                while(std::count(got.begin(),got.end(),'\n')<201){got+=read(sockets[1]);std::this_thread::yield();}
                std::string replies;for(int id=1;id<=201;++id)replies+="{\"jsonrpc\":\"2.0\",\"id\":"+std::to_string(id)+",\"result\":{\"n\":"+std::to_string(id)+"}}\n";
                for(size_t sent=0;sent<replies.size();){const auto n=send(sockets[1],std::string_view(replies).substr(sent));if(n>0)sent+=size_t(n);else std::this_thread::yield();}
            });
            for(int i=0;i<200;++i)check(pipelined.send("transport.get")==uint64_t(i+1),"a request sent without waiting has the next ID");
            const auto last=pipelined.call("session.hello");peer.join();
            const auto queued=pipelined.takeNotifications();
            check(last.find("\"n\":201")!=std::string::npos && queued.size()==200 && queued.front().find("\"n\":1}")!=std::string::npos && queued.back().find("\"n\":200}")!=std::string::npos && pipelined.connected(),
                  "replies not waited for stay queued in order, beyond the notification bound");
            closeFd(sockets[1]);
        }
        for(const auto* invalid : {
            R"({"jsonrpc":"1.0","id":1,"result":{}})",
            R"({"jsonrpc":"2.0","id":1,"result":{},"error":{}})",
            R"({"jsonrpc":"2.0","id":1,"id":1,"result":{}})",
            R"({"jsonrpc":"2.0","method":17})"})
        {
            auto sockets=pair();LocalClient fresh;fresh.adopt(sockets[0]);
            send(sockets[1],std::string(invalid)+'\n');
            bool rejected=false;try{fresh.poll();}catch(const std::runtime_error&){rejected=true;}
            closeFd(sockets[1]);check(rejected && !fresh.connected(),"invalid server envelope closes connection");
        }
    }
    void typedClient(const char* plugin)
    {
        Fixture f(plugin);auto fd=pair();f.server.adopt(fd[0]);
        Control::SessionStatus host{"Test device",{{MidiEndpoint::Kind::Port,3,"Test MIDI",2}},48000,.25,64,7,{{2,"Input 3",true}},{{4,"Output 5",true},{5,"Output 6",false}},false};
        host.audioUnderruns=3;host.lateBlocks=2;host.silentBlocks=5;f.session.setHostStatus(host);
        clientWhileRendering(f,[&]{
            LocalClient client;client.adopt(fd[1]);RemoteControl remote(client);
            const auto synth=remote.nodeId("synth");
            check(remote.hasParameter(synth,1) && remote.parameters(synth).size()==1,"remote metadata snapshot");
            // RFC 0025's memory classes over the socket; with no CPU budget nothing is measured or refused.
            remote.setBudget({0,0,1000,100,300,50,77});
            remote.setAlwaysAvailable({{"oscairn.library",20}});
            check(remote.launchApp({"oscairn.setlist",30}).admitted,"a launch crosses the socket");
            auto memory=remote.memoryState();
            check(memory.device==1000 && memory.floor==300 && memory.margin==50 && memory.running.size()==1 && memory.running[0].app=="oscairn.setlist" &&
                  memory.running[0].reserve==30 && memory.alwaysAvailable.size()==1 && memory.alwaysAvailable[0].reserve==20 && memory.available==77,"the memory classes cross the socket");
            const auto released=remote.releaseResidents();
            check(released.instances==0 && released.bytes==0,"memory.release crosses the socket: nothing kept warm here");
            remote.appClosed("oscairn.setlist");
            check(remote.memoryState().running.empty(),"and an app closing");
            // engine.timing: the host's callback times, as the session recorded them, cross the socket.
            f.session.blockTimes(1'000,301'000,2'666'667);f.session.blockTimes(2'767'667,2'817'667,2'666'667);
            const auto timing=remote.engineTiming(true);
            check(timing.callback.startup.count()==2 && timing.callback.startup.maxNs==300'000 && timing.callback.startup.counts[5]==1 && timing.callback.seconds>0 &&
                  timing.lateness.startup.count()==1 && timing.lateness.startup.maxNs==100'000 && timing.callback.steady.count()==0,"the callback's timing crosses the socket");
            check(remote.engineTiming(false).callback.startup.count()==0,"and is reset");
            remote.setBudget({});
            check(remote.sessionStatus().audioDevice=="Test device" && remote.sessionStatus().midiInputs==std::vector<MidiEndpoint>{{MidiEndpoint::Kind::Port,3,"Test MIDI",2}},"host status crosses socket");
            check(remote.sessionStatus().audioInputs[0].deviceChannel==2 && !remote.sessionStatus().audioReady && !remote.sessionStatus().audioOutputs[1].available,"device mapping and unavailable channels cross socket");
            check(remote.sessionStatus().audioUnderruns==3 && remote.sessionStatus().deadlineMisses>=7,"the device's underruns cross the socket, apart from deadline misses");
            check(remote.sessionStatus().lateBlocks==2 && remote.sessionStatus().silentBlocks==5,"blocks played late and silenced cross the socket, apart from each other");
            const auto port=remote.graphState().topology.nodes[0].outputs[0].id;
            const AudioConnection route{{synth,port,0},{graphOutput,0,1},1,.5};
            const auto initial=remote.graphState().topology.audioRoutes.size();
            remote.connectAudio(route);
            const auto routes=remote.graphState().topology.audioRoutes;
            check(routes.size()==initial+1 && std::find(routes.begin(),routes.end(),route)!=routes.end(),"explicit remote route round trip");
            remote.disconnectAudio({route.from,route.to,route.channels});
            check(remote.graphState().topology.audioRoutes.size()==initial,"remote disconnect ignores gain");
            check(remote.graphState().topology.audioLayout.outputs[0].channels==2,"external port metadata crosses socket");
            check(remote.parameterText(synth,1,.5)=="0.500","remote plugin formatting");
            bool ignored=true;try{remote.ignoreMidiInputs({"Test MIDI"});remote.ignoreMidiInputs({});}catch(const std::exception&){ignored=false;}
            check(ignored,"MIDI inputs to ignore cross socket");
            remote.parameterGesture(synth,1,true);remote.setParameter(synth,1,.63);remote.parameterGesture(synth,1,false);
            check(remote.parameter(synth,1)==.63,"accepted value updates local cache");
            remote.setPlaying(true);remote.setTempo(131);remote.note(true,60,1);
            for(int i=0;i<10;++i){client.call("transport.get");remote.service();}
            check(remote.parameter(synth,1)==.63,"notification cache matches accepted value");
            // Graph edits use the same interface and refresh names/metadata.
            const auto effect=remote.add("effect",plugin);
            remote.disconnectAudio(synth,graphOutput);remote.connectAudio(synth,effect);remote.connectAudio(effect,graphOutput);remote.commit();
            check(remote.hasNode(effect) && !remote.graphState().staged,"remote graph snapshot after commit");
            remote.remove(effect);remote.connectAudio(synth,graphOutput);remote.commit();
            check(!remote.hasNode(effect),"remote removal refreshes cache");
            bool bad=false;try{remote.setParameter(synth,999,1);}catch(const std::invalid_argument&){bad=true;}
            check(bad,"remote invalid parameter follows typed error contract");
        });
        for(int i=0;i<10;++i)f.tick();
        check(f.left[0]>.62f,"typed remote client exit leaves audio running");
    }
    // An adapter given another's parameter info (the desktop's refresh, twice a second, on a fresh
    // connection) lists only the plugins whose info changed since, and reads every value as it is now.
    void knownParameters(const char* plugin)
    {
        Fixture f(plugin);
        std::vector<NodeId> effects;for(int i=0;i<5;++i)effects.push_back(f.session.add("effect"+std::to_string(i),plugin));f.session.commit();
        const auto synth=f.session.nodeId("synth");
        auto connect=[&]{auto fd=pair();f.server.adopt(fd[0]);auto c=std::make_unique<LocalClient>();c->adopt(fd[1]);return c;};
        auto started=[](LocalClient& c){const auto id=c.send("transport.get");c.wait(id);return id-1;}; // the requests its start sent
        auto first=connect(),second=connect(),third=connect();
        RemoteControl::KnownParameters known;uint64_t all=0,given=0,replaced=0;
        clientWhileRendering(f,[&]{
            RemoteControl full(*first);all=started(*first);known=full.knownParameters();
            RemoteControl seeded(*second,known);given=started(*second);
            check(known.size()==6 && seeded.knownParameters().size()==6 && seeded.parameters(effects[2]).size()==1 && seeded.parameters(effects[2])[0].name=="Value","each plugin's parameters known from what was given");
            full.replace(effects[0],plugin,"org.oscairn.test.control");
            check(full.knownParameters().at(effects[0]).first!=known.at(effects[0]).first && full.knownParameters().at(effects[1]).first==known.at(effects[1]).first,"a plugin replaced has new parameter info, the others the same");
        });
        std::cout<<"an adapter's start: "<<all<<" requests reading 6 plugins' parameters, "<<given<<" given their info\n";
        check(given+6==all,"given their info, no plugin's parameters are listed");
        check(f.session.setParameter(synth,1,.25),"a value changed after the info was read");
        for(int i=0;i<10;++i)f.tick(); // the plugin takes it and sends it back as its own
        clientWhileRendering(f,[&]{
            RemoteControl again(*third,known);replaced=started(*third);
            check(again.parameter(synth,1)==.25,"a value changed since shows, its plugin's info unchanged");
            check(again.parameters(effects[0]).size()==1,"and the plugin replaced is listed again");
        });
        check(replaced==given+1,"only the plugin replaced is listed");
    }
    // A graph another client changed is read again without waiting: service() returns at once,
    // and the cache shows the change, the node and its parameters, once the read's replies are in.
    void graphReadLater(const char* plugin)
    {
        Fixture f(plugin);auto fd=pair(),other=pair();f.server.adopt(fd[0]);f.server.adopt(other[0]);
        clientWhileRendering(f,[&]{
            LocalClient client;client.adopt(fd[1]);RemoteControl remote(client);
            LocalClient second;second.adopt(other[1]);RemoteControl editor(second);
            const auto effect=editor.add("effect",plugin);editor.commit();
            const auto before=client.waits().count;bool read=false;
            for(int i=0;i<2000 && !read;++i){read=remote.service();if(!read)std::this_thread::sleep_for(std::chrono::milliseconds(1));}
            check(client.waits().count==before,"a graph changed elsewhere is read without waiting");
            check(read && remote.hasNode(effect) && remote.hasParameter(effect,1) && remote.parameters(effect).size()==remote.parameters(remote.nodeId("synth")).size(),"and shows the node and its parameters once read");
        });
    }
    // A value the engine pushes while a graph read is out, after the read's graph, is newer than
    // what the read has: the cache shows it once the read is in, not the read's older value. The
    // server is polled by hand here, so the push lands between the read's replies.
    void pushedDuringRead(const char* plugin)
    {
        Fixture f(plugin);
        const auto knob=f.session.addMacro("Knob");f.session.commit();
        auto fd=pair(),other=pair();f.server.adopt(fd[0]);f.server.adopt(other[0]);
        LocalClient client,second;std::unique_ptr<RemoteControl> remote;
        clientWhileRendering(f,[&]{client.adopt(fd[1]);remote=std::make_unique<RemoteControl>(client);second.adopt(other[1]);second.call("session.hello");});
        std::this_thread::sleep_for(std::chrono::milliseconds(30)); // past the pushes' 60-a-second pace
        second.send("controls.name","{\"control\":"+std::to_string(knob)+",\"name\":\"Renamed\"}");second.send("graph.commit");
        for(int i=0;i<10 && !remote->reading();++i){f.tick();remote->service();} // the graph.changed, and the read sent
        check(remote->reading(),"a graph read out");
        for(int i=0;i<20 && remote->reading();++i)
        {
            if(i==0)second.send("controls.set","{\"control\":"+std::to_string(knob)+",\"value\":0.75}"); // served after the read's graph.get, pushed among its next replies
            f.tick();remote->service();
        }
        double value=-1;for(const auto& m:remote->graphState().macros)if(m.id==knob)value=m.value;
        check(!remote->reading() && value==.75,"the read in keeps the value pushed after its graph");
    }
    // A node removed by another client after a graph read's graph.get, and before its parameters
    // are asked for (a Performance loading while the desktop reads): the parameters' "Unknown
    // node" comes back ahead of the graph.changed behind it. That is a stale read, read again,
    // not a failure the client throws (which the desktop takes for the engine gone). The server
    // is polled by hand, the other client first, so the removal lands between the read's replies.
    void removedDuringRead(const char* plugin)
    {
        Fixture f(plugin);
        const auto effect=f.session.add("effect",plugin);const auto knob=f.session.addMacro("Knob");f.session.commit();
        auto fd=pair(),other=pair();f.server.adopt(other[0]);f.server.adopt(fd[0]);
        LocalClient client,second;std::unique_ptr<RemoteControl> remote;
        clientWhileRendering(f,[&]{client.adopt(fd[1]);remote=std::make_unique<RemoteControl>(client);second.adopt(other[1]);second.call("session.hello");});
        std::this_thread::sleep_for(std::chrono::milliseconds(30));
        second.send("controls.name","{\"control\":"+std::to_string(knob)+",\"name\":\"Renamed\"}");second.send("graph.commit");
        for(int i=0;i<10 && !remote->reading();++i){f.tick();remote->service();} // the graph.changed, and the read sent
        check(remote->reading(),"a graph read out");
        f.tick();remote->service(); // its graph answered, its parameters asked for
        second.send("graph.remove","{\"node\":"+std::to_string(effect)+",\"userWires\":\"remove\"}");second.send("graph.commit");
        bool threw=false;
        for(int i=0;i<40 && (remote->reading() || remote->hasNode(effect));++i){f.tick();try{remote->service();}catch(const std::exception&){threw=true;}}
        check(!threw,"a node removed during a graph read is no failure");
        check(!remote->reading() && !remote->hasNode(effect) && remote->hasNode(remote->nodeId("synth")),"the graph is read again without it");
    }
    // A mute sent after a graph read's graph.get, and answered before the engine's push of it
    // (pushes go at most 60 times a second), still shows once that older read is in.
    void editOverOlderRead(const char* plugin)
    {
        Fixture f(plugin);const auto part=f.session.addPart("Lead");f.session.commit();
        auto fd=pair(),other=pair();f.server.adopt(fd[0]);f.server.adopt(other[0]);
        LocalClient client,second;std::unique_ptr<RemoteControl> remote;
        clientWhileRendering(f,[&]{client.adopt(fd[1]);remote=std::make_unique<RemoteControl>(client);second.adopt(other[1]);second.call("session.hello");});
        std::this_thread::sleep_for(std::chrono::milliseconds(30));
        remote->setPartLevel(part,.5,false);remote->commit();
        for(int i=0;i<3;++i){f.tick();remote->service();} // its push sent: the next waits its turn
        second.send("parts.name","{\"part\":"+std::to_string(part)+",\"name\":\"Renamed\"}");second.send("graph.commit");
        for(int i=0;i<10 && !remote->reading();++i){f.tick();remote->service();}
        check(remote->reading(),"a graph read out, its graph.get not yet answered");
        remote->setPartLevel(part,.5,true);remote->commit();
        bool read=false;for(int i=0;i<20 && !read;++i){f.tick();read=remote->service();}
        bool muted=false;for(const auto& p:remote->graphState().parts)if(p.id==part)muted=p.mute;
        check(read && muted,"the read in shows the mute sent after its graph");
    }
    // Connecting reads its snapshots a few at once: on a server polled every 5 ms, as the engine
    // is, it takes five polls here (the hello; the rest and the graph; the parameters; the values;
    // and the one before the hello is sent), where it took nine, one per request.
    void connectPipelined(const char* plugin)
    {
        Fixture f(plugin);auto fd=pair();f.server.adopt(fd[0]);
        std::atomic<bool> done=false;int polls=0;
        std::thread connecting([&]{LocalClient client;client.adopt(fd[1]);RemoteControl remote(client);done=true;});
        while(!done && polls<100){f.tick();++polls;std::this_thread::sleep_for(std::chrono::milliseconds(5));}
        connecting.join();
        check(polls<=6,("connecting takes a few polls, not one per request: "+std::to_string(polls)).c_str());
    }
    // The views' polls go without waiting: service() gives each its reply, one of a kind out at
    // a time; a read forgotten is never given, and the next goes at once.
    void fetches(const char* plugin)
    {
        Fixture f(plugin);auto fd=pair();f.server.adopt(fd[0]);
        clientWhileRendering(f,[&]{
            LocalClient client;client.adopt(fd[1]);RemoteControl remote(client);
            remote.add("effect",plugin);remote.commit();
            std::optional<Control::History> history;std::optional<std::vector<PartMeter>> meters;bool window=true;
            const auto before=client.waits().count;
            check(remote.fetchHistory([&](auto h){history=h;}) && !remote.fetchHistory([](auto){}),"a read sent, and one of a kind at a time");
            check(remote.fetchPartMeters([&](auto m){meters=m;}) && remote.fetchPluginWindow(remote.nodeId("synth"),[&](bool w){window=w;}),"other reads beside it");
            for(int i=0;i<2000 && !(history && meters && !window);++i){remote.service();std::this_thread::sleep_for(std::chrono::milliseconds(1));}
            check(client.waits().count==before,"sent and taken without waiting");
            check(history && !history->undo.empty() && history->undo==remote.history().undo && meters && !window,"each given its reply");
            bool given=false;remote.fetchHistory([&](auto){given=true;});remote.forgetFetches();
            bool next=false;check(remote.fetchHistory([&](auto){next=true;}),"a read after forgetting goes at once");
            for(int i=0;i<2000 && !next;++i){remote.service();std::this_thread::sleep_for(std::chrono::milliseconds(1));}
            check(next && !given,"and the forgotten one's reply is never given");
        });
    }
    void effectClient(const char* synth,const char* delay)
    {
        Fixture f(synth);auto fd=pair();f.server.adopt(fd[0]);
        clientWhileRendering(f,[&]{
            LocalClient client;client.adopt(fd[1]);RemoteControl remote(client);
            check(!remote.effectResources(remote.nodeId("synth")),"unsupported resources cross socket");
            const auto first=remote.add("delay",delay),second=remote.addEffectContext("second",first);
            remote.connectAudio(remote.nodeId("synth"),first);remote.connectAudio(first,second);remote.connectAudio(second,graphOutput);remote.commit();
            const auto r=remote.effectResources(second);check(r && r->prepared==2 && r->capacity==16,"remote shared engine accounting");
            check(remote.setParameter(second,2,.7),"remote independent parameters");
            remote.remove(first);remote.commit();check(remote.hasNode(second),"remote child survives parent removal");
        });
    }
    void soundClient(const char* plugin)
    {
        Fixture f(plugin);auto fd=pair();f.server.adopt(fd[0]);
        clientWhileRendering(f,[&]{
            LocalClient client;client.adopt(fd[1]);RemoteControl remote(client);
            const auto node=remote.nodeId("synth");check(remote.sounds(node).capacity==8,"native capacity crosses socket");
            const auto id=remote.prepareSound(node,"Remote dark",{{1,.1},{2,.3}});
            check(remote.selectSound(node,id,2),"remote channel selection accepted");
            bool selected=false;
            for(int i=0;i<20 && !selected;++i)for(const auto& c:remote.sounds(node).contexts)if(c.id==id)selected=c.selectedChannels==4 && c.name=="Remote dark";
            check(selected && !remote.discardSound(node,id),"remote selection and busy retirement");
            check(remote.selectSound(node,0,2),"remote switch back");bool retired=false;
            for(int i=0;i<20 && !retired;++i)retired=remote.discardSound(node,id);
            check(retired,"remote retires silent outgoing context");
            const auto defaults=remote.prepareSound(node,"Defaults",{});check(remote.discardSound(node,defaults),"empty patch uses defaults");
            TemporaryDirectory saved;const auto file=(std::filesystem::path(saved.path)/"performance").string();
            remote.savePerformance(file);remote.loadPerformance(file);
            check(remote.nodeId("synth")!=node && !remote.hasNode(node),"remote Performance reload invalidates old node IDs");
            check(remote.sounds(remote.nodeId("synth")).contexts.size()==1,"remote restored sound list");
        });
    }
    // RFC 0025, a plugin update: a version with no record of its own is priced from the newest older
    // version's (`earlier`), and budget.estimate reaches that figure over the socket: the remote client
    // reads `earlier` true for such a plugin (control.h's Cost::earlier). The saved Performance is
    // estimated before the plugin plays, so the older version's figures still stand (playing would
    // give the version a record of its own and `earlier` would be false).
    void estimateEarlier(const char* plugin)
    {
        const char* kept_=std::getenv("OSCAIRN_DATA_HOME");const std::string was_=kept_?kept_:"";
        TemporaryDirectory root;const auto home=root.child("older");
        std::filesystem::create_directories(home);
        std::ofstream(home+"/measurements.json")<<"{\"version\":6,\"plugins\":{\"org.oscairn.test.control@0.0.1\":{\"cpu\":0.3,\"rest\":0.05,\"voice\":0.01,\"voices\":3,\"memory\":1000,\"samples\":10000}}}\n";
        ::setenv("OSCAIRN_DATA_HOME",home.c_str(),1);
        const auto dir=home+"/saved";
        {Session s(48000,64);const auto node=s.add("a",plugin);s.commit();s.savePerformance(dir);}
        Fixture f(plugin);f.session.setBudget({.9,0}); // a CPU budget reads the measurements (RFC 0025)
        auto fd=pair();f.server.adopt(fd[0]);
        { // the client asks and waits; the fixture's server answers without rendering audio, so the
          // version's own measurement is not started and the older version's figures stand.
            std::atomic<bool> done=false;std::exception_ptr failure;
            std::thread client([&]{try{
                LocalClient client;client.adopt(fd[1]);RemoteControl remote(client);
                const auto e=remote.estimate(dir);
                check(e.plugins.size()==1 && e.plugins.at(0).earlier,
                      "an update is priced from the older version's figures through the remote control: earlier true");
            }catch(...){failure=std::current_exception();}done=true;});
            while(!done){const auto time=std::chrono::duration_cast<std::chrono::nanoseconds>(std::chrono::steady_clock::now().time_since_epoch()).count();f.server.poll(time);f.session.service();std::this_thread::yield();}
            client.join();if(failure)std::rethrow_exception(failure);
        }
        ::setenv("OSCAIRN_DATA_HOME",was_.c_str(),1);
    }
    void instanceClient(const char* plugin)
    {
        TemporaryDirectory directory;const auto state=(std::filesystem::path(directory.path)/"sound").string();
        auto raw=loadPlugin(plugin,"org.kick.test.synth",48000,64);raw->setParameter(7,.25);raw->saveState(state);
        Fixture f(plugin);auto fd=pair();f.server.adopt(fd[0]);
        clientWhileRendering(f,[&]{
            LocalClient client;client.adopt(fd[1]);RemoteControl remote(client);
            const auto node=remote.nodeId("synth");check(remote.sounds(node).mode=="instances","remote hosted capability");
            const auto id=remote.prepareSound(node,"Saved",{},state);
            check(remote.selectSound(node,id),"remote prepared state selection");
            bool selected=false;for(int i=0;i<40 && !selected;++i)for(const auto& c:remote.sounds(node).contexts)if(c.id==id)selected=c.selectedChannels==65535;
            check(selected,"remote applied hosted selection");
            check(remote.supportsState(node),"remote state capability");
            const auto presets=remote.presets(node);
            check(presets.size()==1 && presets[0].name=="Synth only" && presets[0].uri.rfind("clap-preset:",0)==0 && remote.properties(node).empty(),
                  "the synth fixture's one CLAP preset reaches the remote client, not the others' presets; no properties");
            const auto exported=directory.child("exported");remote.setParameter(node,7,.75);remote.saveState(node,exported);
            auto restored=loadPlugin(plugin,"org.kick.test.synth",48000,64);restored->loadState(exported);
            check(restored->parameterValue(7)==.75,"remote export includes pending parameter edit on selected instance");
            bool refused=false;try{remote.saveState(node,exported);}catch(const std::exception&){refused=true;}check(refused,"remote export cannot overwrite state");
            check(remote.selectSound(node,0),"remote default selection");
            bool retired=false;for(int i=0;i<40 && !retired;++i)retired=remote.discardSound(node,id,true);
            check(retired,"remote explicit hosted retirement");
        });
    }
    // A long request (a Performance whose plugin's state takes 6 s to load) holds the control thread.
    // The other clients are answered at once meanwhile: what is safe during a load (reads, meters,
    // notes) runs while the load creates and restores an instance of its own (a LoadWindow), any
    // other request (a second load, an edit, controls.set) is refused as busy (it did not run), the
    // apps relay works, and those refused hear when the engine is free.
    // takeOver: the slow state goes to the playing instance, taken over (RFC 0021), outside any window,
    // so even the safe requests are refused. fail: the load fails after the slow state, the playing
    // Performance left as it was.
    enum class Load{fresh,takeOver,fail};
    void busyClient(const char* plugin,Load mode)
    {
        TemporaryDirectory directory;const auto saved=directory.child("slow"),marker=directory.child("slow-once");
        Fixture f(plugin);const auto control=f.session.addMacro("m");f.session.savePerformance(saved);
        if(mode==Load::takeOver){f.session.loadPerformance(saved);std::filesystem::remove_all(saved);f.session.savePerformance(saved);
            for(int i=0;i<4000;++i)f.tick();} // 3 s silent: free to be taken over
        if(mode==Load::fail){ // a note port layout it no longer has, found after the state loads
            std::ifstream in(saved+"/performance.json");std::string text((std::istreambuf_iterator<char>(in)),{});
            const auto at=text.find("\"noteInputs\":");check(at!=std::string::npos,"a saved node's note inputs");
            text[at+13]='9';std::ofstream(saved+"/performance.json",std::ios::trunc)<<text;}
        const auto socket=directory.child("control.sock");f.server.listen(socket);
        auto job=pair(),ui=pair(),host=pair(),gone=pair();f.server.adopt(job[0]);f.server.adopt(ui[0]);f.server.adopt(host[0]);f.server.adopt(gone[0]);
        std::ofstream(marker)<<'x';::setenv("KICK_FIXTURE_SLOW_LOAD_ONCE",marker.c_str(),1);
        using Clock=std::chrono::steady_clock;
        clientWhileRendering(f,[&]{
            LocalClient loader,watcher,shell;loader.adopt(job[1]);watcher.adopt(ui[1]);shell.adopt(host[1]);
            check(watcher.call("subscribe",R"({"topics":["graph.changed","params.changed"]})").find("accepted")!=std::string::npos,"subscribed before the load");
            check(watcher.call("parts.meters").find("\"meters\"")!=std::string::npos,"the meters read while it plays");
            const auto before=watcher.call("graph.get");
            std::atomic<bool> loaded=false;std::string reply;double seconds=0;
            std::thread loading([&]{const auto began=Clock::now();try{reply=loader.call("performance.load","{\"directory\":\""+saved+"\"}",30000);}catch(const std::exception& e){reply=e.what();}
                seconds=std::chrono::duration<double>(Clock::now()-began).count();loaded=true;});
            double slowest=0;size_t busy=0,calls=0,joined=0,cutOff=0;bool connected=false,left=false;std::string prepare,edit,moved;
            std::exception_ptr failed; // the load's thread joined first
            while(!loaded && !failed)try
            {
                // A client connecting meanwhile, many times over (more than the server's clients), says hello and leaves.
                try{LocalClient late;late.connect(socket);joined+=late.call("session.hello","{}",1000).find("protocolVersion")!=std::string::npos;}
                catch(const std::exception& e){if(!cutOff++)std::cerr<<"a client connecting during the load: "<<e.what()<<'\n';}
                for(const char* method:{"session.status","notes.send","parts.meters","wires.meters"})
                {
                    const auto params=std::string_view(method)=="notes.send"?R"({"on":false,"key":60})":"{}";
                    const auto began=Clock::now();std::string answer;
                    try{answer=watcher.call(method,params,1000);}catch(const std::exception& e){check(false,std::string("a call during the load failed: ")+e.what());}
                    slowest=std::max(slowest,std::chrono::duration<double>(Clock::now()-began).count());++calls;
                    busy+=answer.find("-32009")!=std::string::npos;
                    // notes.send may find its queue full: no audio is rendered here while the load holds this test's one thread.
                    if(answer.find("\"result\"")==std::string::npos && answer.find("-32009")==std::string::npos && answer.find("note queue full")==std::string::npos)check(false,std::string(method)+" during the load answered neither data nor busy: "+answer);
                }
                // An app started again meanwhile gets its connection; a second long request, and an edit, are refused.
#ifdef _WIN32 // refused there (no descriptor to hand over), but answered at once all the same
                if(!connected)connected=shell.call("apps.connect",R"({"app":"com.example.setlist"})",1000).find("not on Windows yet")!=std::string::npos;
#else
                if(!connected){shell.call("apps.connect",R"({"app":"com.example.setlist"})",1000);const int fd=shell.takeDescriptor();connected=fd>=0;if(fd>=0)closeFd(fd);}
#endif
                if(prepare.empty())prepare=watcher.call("performance.prepare","{\"directory\":\""+saved+"\"}",1000);
                if(edit.empty())edit=watcher.call("transport.set",R"({"tempo":90})",1000);
                if(moved.empty())moved=watcher.call("controls.set","{\"control\":"+std::to_string(control)+",\"value\":0.5}",1000);
                // A client asking and leaving at once.
                if(!left){send(gone[1],R"({"jsonrpc":"2.0","id":1,"method":"session.status"})" "\n");closeFd(gone[1]);left=true;}
                std::this_thread::sleep_for(std::chrono::milliseconds(20));
            }
            catch(...){failed=std::current_exception();}
            loading.join();if(failed)std::rethrow_exception(failed);
            check(seconds>=5,"the load was slow: "+std::to_string(seconds)+" s");
            std::cerr<<"busy: "<<calls<<" calls during a "<<seconds<<" s load, "<<busy<<" refused as busy, the slowest answered in "<<slowest*1000<<" ms; "<<joined<<" clients connected and said hello meanwhile\n";
            if(!(slowest<0.1))throw TooSlow("every call during it answered in under 100 ms, the slowest "+std::to_string(slowest*1000)+" ms");
            if(mode==Load::takeOver)check(busy>=calls/2,"outside a window the safe requests are refused as busy too");
            else check(busy*4<calls,"the safe requests run during the load, not refused as busy");
            check(connected,"apps.connect answered during the load");
            check(joined>LocalServer::maxClients && !cutOff,"clients connecting during the load are accepted and answered: "+std::to_string(joined)+" said hello, "+std::to_string(cutOff)+" cut off");
            check(prepare.find("-32009")!=std::string::npos,"a second long request during it is refused as busy: "+prepare);
            check(edit.find("-32009")!=std::string::npos,"an edit during it is refused as busy: "+edit);
            check(moved.find("-32009")!=std::string::npos,"a control moved during it is refused as busy: "+moved);
            if(mode==Load::fail)
            {
                check(reply.find("note port layout changed")!=std::string::npos,"the load fails: "+reply);
                {const auto after=watcher.call("graph.get");check(after.substr(after.find("\"result\""))==before.substr(before.find("\"result\"")),"the playing Performance as it was");}
                std::ofstream(marker)<<'x';std::filesystem::remove_all(saved);
                check(watcher.call("performance.save","{\"directory\":\""+saved+"\"}").find("\"result\"")!=std::string::npos,"saved again");
                check(loader.call("performance.load","{\"directory\":\""+saved+"\"}",30000).find("\"loaded\":true")!=std::string::npos,"and another load runs");
                return;
            }
            check(reply.find("\"loaded\":true")!=std::string::npos,"the load completes: "+reply);
            bool free=false,announced=false;
            for(int i=0;i<200 && !(free && announced);++i)
            {
                watcher.poll();
                for(const auto& n:watcher.takeNotifications()){free=free || n.find("\"engine.busy\"")!=std::string::npos;announced=announced || n.find("graph.changed")!=std::string::npos || n.find("session.resync")!=std::string::npos;}
                std::this_thread::sleep_for(std::chrono::milliseconds(5));
            }
            check(free,"those refused hear the engine is free");
            check(announced,"the load is announced");
            check(watcher.call("session.status").find("\"result\"")!=std::string::npos,"and answered again");
        });
        ::unsetenv("KICK_FIXTURE_SLOW_LOAD_ONCE");
    }
    void propertyClient(const char* plugin)
    {
        TemporaryDirectory directory;const auto sample=directory.child("sample.wav");
        writeWavFile(sample,std::vector<float>(48000,.25f),1,48000);
        Fixture f(plugin);auto fd=pair();f.server.adopt(fd[0]);
        clientWhileRendering(f,[&]{
            LocalClient client;client.adopt(fd[1]);RemoteControl remote(client);const auto node=remote.nodeId("synth");
            const std::string uri="http://lv2plug.in/plugins/eg-sampler#sample";
            const auto properties=remote.properties(node);bool found=false;
            for(const auto& p:properties)if(p.uri==uri)found=p.type==PropertyType::Path && p.writable;
            check(found,"remote LV2 property metadata");check(!remote.setProperty(node,uri,std::string(sample)),"remote rejects mismatched type");
            check(remote.setProperty(node,uri,FilePath{sample}),"remote accepts sample path");
            bool confirmed=false;for(int i=0;i<2000 && !confirmed;++i){
                const auto value=remote.propertyValue(node,uri);confirmed=value && std::holds_alternative<FilePath>(*value) && std::get<FilePath>(*value).value==sample;
                if(!confirmed)std::this_thread::sleep_for(std::chrono::milliseconds(1));
            }check(confirmed,"remote plugin-confirmed typed sample readback");
        });
    }
    void pathPolicy(const char* plugin)
    {
        TemporaryDirectory directory;Fixture f(plugin);
        auto rejected=[&](const std::string& path)
        {
            bool refused=false;
            try{LocalServer server(f.session);server.listen(path);}
            catch(const LocalServer::BindError&){throw std::runtime_error("Invalid endpoint reached bind instead of failing validation");}
            catch(const std::exception&){refused=true;}
            check(refused,"invalid endpoint must be refused");
        };
        rejected("relative.sock");rejected("/"+std::string(200,'a'));
        rejected(directory.child(std::string("bad\0name",8)));
        rejected(directory.child("missing/control.sock"));
        const auto occupied=directory.child("existing");
        {std::ofstream file(occupied);file<<"preserve me";check(file.good(),"can create ordinary file in private directory");}
        rejected(occupied);
        std::ifstream file(occupied);std::string contents;std::getline(file,contents);check(contents=="preserve me","existing file preserved");
        const auto link=directory.child("link");
        std::filesystem::create_symlink(occupied,link);rejected(link);
        check(std::filesystem::is_symlink(link),"existing symlink preserved");
        const auto alias=directory.child("alias");std::filesystem::create_directory_symlink(directory.path,alias);
        rejected(alias+"/control.sock");
#ifdef _WIN32
        const auto open=directory.child("open");std::filesystem::create_directory(open); // its DACL inherited from the folder above: not private
        rejected(open+"/control.sock");
#else
        check(chmod(directory.path,0755)==0,"make test directory nonprivate");
        rejected(directory.child("control.sock"));
        check(chmod(directory.path,0700)==0,"restore private directory");
#endif
        std::cout<<"ok: invalid socket paths, private-directory policy, existing-file preservation and filesystem writes\n";
    }
    int named(const char* plugin,const char* executable)
    {
        TemporaryDirectory directory;
        const std::string path=directory.child("control.sock");
        // Establish ordinary filesystem access before diagnosing a bind denial.
        {std::ofstream probe(directory.child("write-check"));probe<<"writable";check(probe.good(),"socket directory must be writable");}
        Fixture f(plugin);
        try{f.server.listen(path);}
        catch(const LocalServer::BindError& e)
        {
            if((e.code().value()==EPERM || e.code().value()==EACCES) && !std::getenv("OSCAIRN_REQUIRE_SOCKET_BIND"))
            {std::cout<<"SKIP: bind denied after path ownership/privacy checks and a successful file write: "<<e.what()
                      <<". Check sandbox/socket permissions. OSCAIRN_REQUIRE_SOCKET_BIND=1 makes this a failure.\n";return 77;}
            throw;
        }
#ifdef _WIN32
        // shortcut: not checked here. The transport gives the endpoint a DACL for the user and SYSTEM only, but its owner is
        // the token's default (Administrators in an elevated session, as on CI), which privateFile refuses; check it when the
        // transport sets the owner too.
#else
        struct stat info{};check(lstat(path.c_str(),&info)==0 && (info.st_mode&0777)==0600,"socket user-only permissions");
#endif
        bool refused=false;try{LocalServer other(f.session);other.listen(path);}catch(const std::runtime_error&){refused=true;}
        check(refused && std::filesystem::exists(std::filesystem::symlink_status(path)),"live endpoint never replaced"); // symlink_status: Windows cannot follow a socket's reparse point
        clientWhileRendering(f,[&]{LocalClient client;client.connect(path);check(client.call("session.hello").find("protocolVersion")!=std::string::npos,"pathname connect and accept");});
        {
            // A client that sends its requests and closes before it is accepted is still served,
            // and the replies written to its closed end cost the server no SIGPIPE (which would end this test).
#ifdef _WIN32 // no SIGPIPE there
            const Fd fd=local::connect(path,1000);
#else
            std::signal(SIGPIPE,SIG_DFL);
            const int fd=::socket(AF_UNIX,SOCK_STREAM,0);sockaddr_un to{};to.sun_family=AF_UNIX;std::strcpy(to.sun_path,path.c_str());
            check(fd>=0 && ::connect(fd,reinterpret_cast<const sockaddr*>(&to),sizeof(to))==0,"connect a short-lived client");
#endif
            const std::string requests=R"({"jsonrpc":"2.0","id":1,"method":"transport.set","params":{"tempo":141}})" "\n" R"({"jsonrpc":"2.0","id":2,"method":"session.hello"})" "\n";
            check(send(fd,requests)==ssize_t(requests.size()),"send and close");closeFd(fd);
            for(int i=0;i<20;++i)f.tick();
            check(f.session.transportState().tempo==141,"a client gone before it was accepted is still served");
        }
        const std::string temporary=directory.child("temporary.sock");
        {LocalServer other(f.session);other.listen(temporary);}
        check(!std::filesystem::exists(std::filesystem::symlink_status(temporary)),"server removes its own endpoint");
        {LocalServer other(f.session);other.listen(temporary);std::filesystem::remove(temporary);std::ofstream file(temporary);file<<"replacement";}
        check(std::filesystem::is_regular_file(temporary),"cleanup preserves replacement file");
        controllerCrash(plugin,executable,directory.child("crash.sock"));
        std::cout<<"ok: pathname listener, permissions, connect, cleanup and process crash/reconnect\n";return 0;
    }
}
// RFC 0011 parts and wires through the remote client and JSON-RPC.
void partsClient(const char* plugin,const char* delay)
{
    Fixture f(plugin);auto fd=pair(),fd2=pair();f.server.adopt(fd[0]);f.server.adopt(fd2[0]);
    const auto fx=f.session.add("fx",delay);f.session.commit();
    clientWhileRendering(f,[&]{
        LocalClient client;client.adopt(fd[1]);RemoteControl remote(client);
        const auto synth=remote.nodeId("synth");
        auto owned=[&](WireOwner o){size_t n=0;for(const auto& w:remote.graphState().wires)n+=w.owner==o;return n;};
        check(owned(WireOwner::User)==2 && owned(WireOwner::Part)==0,"the fixture's connections are user wires");
        const auto part=remote.addPart("Keys");
        remote.insertIntoPart(part,0,synth);remote.insertIntoPart(part,1,fx);
        auto g=remote.graphState();
        check(g.parts.size()==1 && g.parts[0].name=="Keys" && g.parts[0].chain==std::vector<NodeId>{synth,fx},"a part built over the socket");
        check(owned(WireOwner::Part)==3 && owned(WireOwner::User)==2,"its three wires, and the user wires kept");
        uint32_t out=0,in=0;
        for(const auto& n:g.topology.nodes){if(n.id==synth)out=n.outputs.front().id;if(n.id==fx)in=n.inputs.front().id;}
        Wire w;w.from=synth;w.fromPort=out;w.to=fx;w.toPort=in;w.channels={{0,1}};
        const auto id=remote.connectPorts(w);
        remote.setMix(id,.5,.25,true,false);
        bool found=false;
        for(const auto& x:remote.graphState().wires)if(x.id==id)
            found=x.owner==WireOwner::User && x.channels==w.channels && x.level==.5 && x.pan==.25 && x.mute && !x.solo && x.connected;
        check(found,"a user wire with explicit channels and its Mix settings read back");
        const auto room=remote.addPart("Room",{PartInput::Kind::Bus});
        remote.setSend(part,room,.25);remote.setPartOutput(part,room);
        auto withBus=remote.graphState().parts;
        check(withBus.size()==2 && withBus[0].bus==room && withBus[0].sends.size()==1 && withBus[0].sends[0].level==.25 && withBus[1].input.kind==PartInput::Kind::Bus,"a bus, a send and an output through it over the socket");
        {
            const auto verb=remote.addMacro("Verb");MacroTarget send;send.kind=MacroTarget::Kind::SendLevel;send.part=part;send.bus=room;
            remote.setMacroTargets(verb,{send});remote.setMacro(verb,.75);
            const auto sent=remote.graphState();
            check(sent.macros.size()==1 && sent.macros[0].targets[0].kind==MacroTarget::Kind::SendLevel && sent.macros[0].targets[0].part==part && sent.macros[0].targets[0].bus==room &&
                  std::abs(sent.parts[0].sends[0].level-.75)<1e-9,"a control over the socket drives a part's send");
            remote.removeMacro(verb);
        }
        remote.setSend(part,room,std::nullopt);remote.setPartOutput(part,0);remote.removePart(room);
        const auto verse=remote.addScene("Verse");remote.setPartLevel(part,.5,true);const auto chorus=remote.addScene("Chorus");
        remote.selectScene(verse);
        check(remote.graphState().scene==verse,"a scene selected shows at once, sent without waiting");
        // The engine's graph.changed is read without waiting: the fader the verse restores shows once it is in.
        for(int i=0;i<500 && !(remote.graphState().parts[0].level==1 && !remote.graphState().parts[0].mute);++i){remote.service();std::this_thread::sleep_for(std::chrono::milliseconds(1));}
        check(remote.graphState().scene==verse && remote.graphState().scenes.size()==2 && remote.graphState().parts[0].level==1 && !remote.graphState().parts[0].mute,"scenes over the socket: the verse restores the part's fader");
        remote.removeScene(chorus);remote.removeScene(verse);
        const auto knob=remote.addMacro("Super");MacroTarget level;level.kind=MacroTarget::Kind::PartLevel;level.part=part;level.start=1;level.end=0;level.curve=MacroTarget::Curve::SCurve;
        remote.setMacroTargets(knob,{level});remote.setMacro(knob,.25);
        check(remote.graphState().macros.size()==1 && remote.graphState().macros[0].targets[0].curve==MacroTarget::Curve::SCurve && std::abs(remote.graphState().parts[0].level-(1-.25*.25*(3-2*.25)))<1e-9,"a control over the socket drives the part's level along its curve");
        remote.removeMacro(knob);
        NoteZone split;split.highKey=59;split.transpose=12;
        const std::vector<DeviceRule> devices{{DeviceRule::Kind::BuiltIn},{DeviceRule::Kind::UsbNamed,DeviceRule::Match::Regex,0,"^Key\\w+"},{DeviceRule::Kind::Port,DeviceRule::Match::Contains,5}};
        remote.setPartInput(part,{PartInput::Kind::Notes,0,{split},devices});
        const auto zoned=remote.graphState().parts[0].input.zones;
        check(zoned.size()==1 && zoned[0].highKey==59 && zoned[0].transpose==12,"a part's zone set and read back over the socket");
        {const auto memo=remote.addScene("Memo");remote.setPartInput(part,{PartInput::Kind::Notes,0,{},devices});remote.selectScene(memo);
         const auto sp=remote.graphState().scenes.back().parts[0];
         check(sp.zones && sp.zones->size()==1 && (*sp.zones)[0].highKey==59 && (*sp.zones)[0].transpose==12,"a scene's memorised zones are read over the socket");
         for(int i=0;i<500 && remote.graphState().parts[0].input.zones.empty();++i){remote.service();std::this_thread::sleep_for(std::chrono::milliseconds(1));}
         check(remote.graphState().parts[0].input.zones.size()==1,"selecting it over the socket puts the zones back");
         remote.removeScene(memo);}
        check(remote.graphState().parts[0].input.devices==devices,"a part's device selector set and read back over the socket");
        {PartInput limited=remote.graphState().parts[0].input;limited.maxNotes=6;limited.reserve=2;limited.priority=9;limited.pedals=withPedalReceive(0,Pedal::Sustain,PedalReceive::None);limited.functions=withFunctionReceive(withFunctionReceive(0,Function::PitchBend,PedalReceive::None),Function::Modulation,PedalReceive::Own);remote.setPartInput(part,limited);}
        check(remote.graphState().parts[0].input.maxNotes==6,"a part's note limit set and read back over the socket");
        check(remote.graphState().parts[0].input.reserve==2 && remote.graphState().parts[0].input.priority==9,"its reserve and priority too");
        check(remote.graphState().parts[0].input.pedals==withPedalReceive(0,Pedal::Sustain,PedalReceive::None),"and whose pedals it takes");
        check(remote.graphState().parts[0].input.functions==withFunctionReceive(withFunctionReceive(0,Function::PitchBend,PedalReceive::None),Function::Modulation,PedalReceive::Own),"and whether it takes pitch bend and the mod wheel, by the same receive object");
        remote.link("lever:1",false);remote.latch("button:1",false);remote.setPolyAftertouch(false);
        {Assignment level;level.kind=Assignment::Kind::PartLevel;level.id=part;remote.assign("wheel:2",level,0,true);}
        check(remote.unlinked()==std::vector<std::string>{"lever:1"} && remote.momentary()==std::vector<std::string>{"button:1"} && !remote.polyAftertouch(),"an unlinked lever, a momentary switch and channel aftertouch set and read back over the socket");
        check(!remote.assignments().empty() && remote.assignments().back().passes && remote.assignments().back().part==0,"and a Performance's assignment that passes the wheel's function on");
        {bool refused=false;try{remote.latch("knob:1",false);}catch(const std::exception&){refused=true;}check(refused,"only a switch latches or not");}
        remote.link("lever:1",true);remote.latch("button:1",true);remote.setPolyAftertouch(true);remote.assign("wheel:2",{});
        check(remote.unlinked().empty() && remote.momentary().empty() && remote.polyAftertouch(),"and back to the defaults");
        check(remote.controller(64,127) && remote.controller(64,0,3),"a sustain pedal sent over the socket (notes.controller)");
        {bool refused=false;try{remote.controller(123,0);}catch(const std::exception&){refused=true;}check(refused,"all notes off is notes.panic's, not notes.controller's");}
        // Splits over the socket: a split at the end, a lane's Mix and zones, a third lane.
        const auto sp=remote.addSplit(part,2);
        Lane lane;lane.zones={split};lane.level=.5;lane.mute=true;remote.setLane(part,sp,1,lane);
        check(remote.addLane(part,sp)==2,"a third lane");
        g=remote.graphState();
        check(g.parts[0].chain.size()==3 && g.parts[0].chain[2]==(splitMark|sp) && g.parts[0].splits.size()==1 && g.parts[0].splits[0].lanes.size()==3,"a split and its lanes read back over the socket");
        const auto& l=g.parts[0].splits[0].lanes[1];
        check(l.level==.5 && l.mute && l.zones.size()==1 && l.zones[0].highKey==59,"a lane's Mix and zones read back over the socket");
        check(std::any_of(g.wires.begin(),g.wires.end(),[&](const Wire& w){return w.split==sp && w.lane==1 && w.mute;}),"the lane's join wire carries its Mix");
        // Undo over the socket. (The edits above are staged; committing makes them their own step.)
        remote.commit();
        const auto oldName=remote.graphState().parts[0].name;
        remote.setPartName(part,"Renamed");remote.commit();
        check(remote.history().undo=="Rename Renamed","the edit is named over the socket");
        check(remote.undo() && remote.graphState().parts[0].name==oldName && remote.history().redo=="Rename Renamed","undone over the socket");
        check(remote.redo() && remote.graphState().parts[0].name=="Renamed","redone over the socket");
        remote.undo();
        remote.setPartSolo(part,true);
        check(remote.graphState().parts[0].solo,"a part soloed over the socket");
        const auto meters=remote.partMeters();
        check(meters.size()==1 && meters[0].part==part && meters[0].peak>=0,"the parts' meters over the socket");
        const auto wireMeters=remote.wireMeters();
        check(!wireMeters.empty() && wireMeters[0].peak>=0,"the wires' meters over the socket");
        remote.setNodeEnabled(synth,false);remote.commit();
        check(remote.graphState().disabled.count(synth)==1,"a plugin switched off over the socket");
        remote.setNodeEnabled(synth,true);remote.commit();
        const auto firstWire=remote.graphState().wires.front().id;
        remote.setWireEnabled(firstWire,false);
        bool off=false;for(const auto& w:remote.graphState().wires)if(w.id==firstWire)off=!w.enabled;
        check(off && remote.graphState().disabled.empty(),"a wire switched off over the socket, the plugin on again");
        remote.setWireEnabled(firstWire,true);remote.commit();
        remote.setPartSolo(part,false);
        remote.removeSplit(part,sp);
        check(remote.graphState().parts[0].chain==std::vector<NodeId>{synth,fx} && remote.graphState().parts[0].splits.empty(),"the split removed over the socket");
        // A part's fader and pan moved elsewhere (another client, a scene's glide, a controller)
        // reach this client as controls.changed alone: the wires the Mix rows show follow them.
        {
            for(int quiet=0;quiet<50;){remote.service();quiet=remote.reading()?0:quiet+1;std::this_thread::sleep_for(std::chrono::milliseconds(1));} // the reads its own edits pushed
            LocalClient other;other.adopt(fd2[1]);
            other.call("parts.level","{\"part\":"+std::to_string(part)+",\"level\":0.25,\"mute\":false}");
            other.call("parts.pan","{\"part\":"+std::to_string(part)+",\"pan\":-0.5}");
            bool read=false;
            for(int i=0;i<2000 && !(remote.graphState().parts[0].level==.25 && remote.graphState().parts[0].pan==-.5);++i){read=remote.service() || read;std::this_thread::sleep_for(std::chrono::milliseconds(1));}
            check(!read && remote.graphState().parts[0].level==.25 && remote.graphState().parts[0].pan==-.5,"a fader and pan moved elsewhere arrive with no graph read");
            Wire w;for(const auto& x:remote.graphState().wires)if(x.owner==WireOwner::Part && x.part==part && x.fader)w=x;
            check(w.fader && std::abs(w.level-.25)<1e-12 && w.pan==-.5 && !w.mute,"and the part's fader wire, as its Mix row shows it, follows them");
        }
        bool refused=false;try{remote.insertIntoPart(99,0,synth);}catch(const std::exception&){refused=true;}
        check(refused,"an unknown part is refused over the socket");
        remote.movePartNode(part,1,0);remote.removeFromPart(part,fx);remote.disconnectWire(id);
        check(owned(WireOwner::User)==2,"part edits and wire removal over the socket keep the other user wires");
        remote.connectAudio(synth,fx);remote.connectAudio(fx,graphOutput);
        remote.remove(fx,UserWires::Reconnect);remote.removePart(part);remote.commit();
        size_t direct=0;for(const auto& x:remote.graphState().wires)direct+=x.from==synth && x.to==graphOutput && x.owner==WireOwner::User;
        check(direct==2 && !remote.hasNode(fx) && remote.graphState().parts.empty(),"removing a node reconnects its user wires");
    });
    check(f.session.parts().empty() && f.session.wires().size()==3,"the session agrees with the client");
}

int main(int argc,char** argv)
{
    if(argc<2)return 2;
    try
    {
        if(std::string_view(argv[1])=="--crash-client" || std::string_view(argv[1])=="--crash-client-socket")
        {
            if(argc!=3)return 2;
            LocalClient client;
            if(std::string_view(argv[1])=="--crash-client")client.adopt(std::stoi(argv[2]));else client.connect(argv[2]);
            RemoteControl remote(client);
            remote.setParameter(remote.nodeId("synth"),1,.83);remote.note(true,60,1);remote.setPlaying(true);
#ifdef _WIN32
            for(;;)Sleep(INFINITE); // parent deliberately kills this process
#else
            for(;;)::pause(); // parent deliberately kills this process
#endif
        }
        if(argc==3 && std::string_view(argv[2])=="--properties"){propertyClient(argv[1]);return 0;}
        if(argc==3 && std::string_view(argv[2])=="--instances"){instanceClient(argv[1]);return 0;}
        // The calls' latency is a worst case, and a stall of the machine only lengthens it: on a CI runner or in a sanitizer build up to three runs, and the first within the limit stands; elsewhere one.
        for(const auto& [flag,mode]:{std::pair{"--busy",Load::fresh},std::pair{"--busy-taken",Load::takeOver},std::pair{"--busy-failing",Load::fail}})
            if(argc==3 && std::string_view(argv[2])==flag)
            {
                for(int attempt=0;;++attempt)try{busyClient(argv[1],mode);return 0;}catch(const TooSlow&){if(attempt==(relaxed()?2:0))throw;std::cerr<<"busy: too slow, again\n";}
            }
        if(argc==4 && std::string_view(argv[2])=="--effects"){effectClient(argv[1],argv[3]);return 0;}
        if(argc==3 && std::string_view(argv[2])=="--sounds"){soundClient(argv[1]);return 0;}
        if(argc==4 && std::string_view(argv[2])=="--parts"){partsClient(argv[1],argv[3]);return 0;}
        if(argc==3 && std::string_view(argv[2])=="--path-policy"){pathPolicy(argv[1]);return 0;}
        if(argc==3 && std::string_view(argv[2])=="--named")return named(argv[1],argv[0]);
        if(argc!=2)return 2;
#ifdef _WIN32 // no descriptors handed over: no apps or permissions blocks, and the controller crash is --named's, by path
        framing(argv[1]);lifetime(argv[1]);slowReader(argv[1]);clientAndReconnect(argv[1]);pressure(argv[1]);clientFailures();typedClient(argv[1]);knownParameters(argv[1]);graphReadLater(argv[1]);pushedDuringRead(argv[1]);removedDuringRead(argv[1]);editOverOlderRead(argv[1]);connectPipelined(argv[1]);fetches(argv[1]);estimateEarlier(argv[1]);
#else
        framing(argv[1]);apps(argv[1]);permissions(argv[1]);lifetime(argv[1]);slowReader(argv[1]);clientAndReconnect(argv[1]);pressure(argv[1]);clientFailures();typedClient(argv[1]);knownParameters(argv[1]);graphReadLater(argv[1]);pushedDuringRead(argv[1]);removedDuringRead(argv[1]);editOverOlderRead(argv[1]);connectPipelined(argv[1]);fetches(argv[1]);estimateEarlier(argv[1]);controllerCrash(argv[1],argv[0]);
#endif
        std::cout<<"ok: real Unix streams, framing, backpressure, notifications, reconnect, continuing audio and client failures\n";
    }
    catch(const std::exception& e){std::cerr<<e.what()<<'\n';return 1;}
}
