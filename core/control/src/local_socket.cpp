// SPDX-License-Identifier: AGPL-3.0-or-later
#include "oscairn/local_socket.h"
#include "oscairn/json_rpc.h"
#include "oscairn/plugin_host.h" // ServiceThread
#include "sheredom/json.h"
#include "JsonInput.h"

#include <algorithm>
#include <array>
#include <atomic>
#include <cerrno>
#include <charconv>
#include <chrono>
#include <condition_variable>
#include <cstdlib>
#include <cstdio>
#include <cstring>
#include <deque>
#include <filesystem>
#include <map>
#include <fcntl.h>
#include <mutex>
#include <poll.h>
#include <set>
#include <stdexcept>
#include <thread>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/uio.h>
#include <sys/un.h>
#include <unistd.h>

namespace oscairn
{
    namespace
    {
        using Clock = std::chrono::steady_clock;
        [[noreturn]] void systemError(const char* operation)
        { throw std::system_error(errno,std::generic_category(),operation); }
        bool again() { return errno == EAGAIN || errno == EWOULDBLOCK; }
        struct Timeout : std::runtime_error { Timeout() : std::runtime_error("Local RPC timed out; outcome may be unknown") {} };
        void configure(int fd)
        {
            const int status=fcntl(fd,F_GETFL), flags=fcntl(fd,F_GETFD);
            if(status<0 || flags<0 || fcntl(fd,F_SETFL,status|O_NONBLOCK)<0 || fcntl(fd,F_SETFD,flags|FD_CLOEXEC)<0)
                systemError("configure socket");
#ifdef SO_NOSIGPIPE
            // An accepted socket has it from the listener already. Set again once its client has
            // closed (which it may do before it is accepted), macOS refuses with EINVAL: what counts is that it is on.
            int yes=1,on=0;socklen_t size=sizeof(on);
            if(setsockopt(fd,SOL_SOCKET,SO_NOSIGPIPE,&yes,sizeof(yes))<0 && (getsockopt(fd,SOL_SOCKET,SO_NOSIGPIPE,&on,&size)<0 || !on))
                systemError("SO_NOSIGPIPE");
#endif
        }
        sockaddr_un address(const std::string& path)
        {
            sockaddr_un result{};
            if(path.empty() || path.front()!='/' || path.find('\0')!=std::string::npos || path.size()>=sizeof(result.sun_path))
                throw std::invalid_argument("Unix socket requires an absolute path that fits sun_path");
            result.sun_family=AF_UNIX;
            std::memcpy(result.sun_path,path.c_str(),path.size()+1);
            return result;
        }
        ssize_t sendBytes(int fd,const char* p,size_t n)
        {
#ifdef MSG_NOSIGNAL
            return ::send(fd,p,n,MSG_NOSIGNAL);
#else
            return ::send(fd,p,n,0);
#endif
        }
        void waitFor(int fd,short events,Clock::time_point deadline)
        {
            for(;;)
            {
                const auto left=std::chrono::duration_cast<std::chrono::milliseconds>(deadline-Clock::now()).count();
                if(left<0)throw Timeout();
                pollfd p{fd,events,0};
                const auto result=::poll(&p,1,static_cast<int>(std::min<int64_t>(left+1,60000)));
                if(result<0 && errno==EINTR)continue;
                if(result<0)systemError("poll");
                if(result==0)continue;
                // Read buffered data before treating a simultaneous hangup as EOF.
                if(p.revents&events)return;
                if(p.revents&(POLLERR|POLLHUP|POLLNVAL))throw std::runtime_error("Local RPC disconnected");
            }
        }
        void closeOnExec(int fd){const int flags=fcntl(fd,F_GETFD);if(flags>=0)fcntl(fd,F_SETFD,flags|FD_CLOEXEC);}
        // One byte with a descriptor riding on it (SCM_RIGHTS): apps.connect's connection.
        ssize_t sendDescriptor(int fd,const char* p,int passed)
        {
            iovec io{const_cast<char*>(p),1};
            alignas(cmsghdr) char control[CMSG_SPACE(sizeof(int))]{};
            msghdr message{};message.msg_iov=&io;message.msg_iovlen=1;message.msg_control=control;message.msg_controllen=sizeof control;
            auto* header=CMSG_FIRSTHDR(&message);
            header->cmsg_level=SOL_SOCKET;header->cmsg_type=SCM_RIGHTS;header->cmsg_len=CMSG_LEN(sizeof(int));
            std::memcpy(CMSG_DATA(header),&passed,sizeof(int));
#ifdef MSG_NOSIGNAL
            return ::sendmsg(fd,&message,MSG_NOSIGNAL);
#else
            return ::sendmsg(fd,&message,0);
#endif
        }
        struct Stream
        {
            int fd=-1;
            std::string input,output;
            size_t sent=0;
            bool eof=false;
            bool takesDescriptors=false; // a client's: a server's stream closes any sent to it
            std::deque<std::pair<size_t,int>> descriptors; // to send, each with output's byte at that offset
            std::deque<int> received;
            explicit Stream(int socket,bool takes=false):fd(socket),takesDescriptors(takes)
            {
                try { configure(fd); } catch(...) { ::close(fd); fd=-1; throw; }
            }
            ~Stream(){close();}
            void close()
            {
                if(fd>=0)::close(fd);
                fd=-1;input.clear();output.clear();sent=0;
                for(const auto& d:descriptors)::close(d.second);
                for(int d:received)::close(d);
                descriptors.clear();received.clear();
            }
            size_t queue(std::string_view line) // where the line starts in output
            {
                if(line.size()+1>LocalServer::maxQueuedBytes-(output.size()-sent))
                    throw std::runtime_error("Local RPC output queue full");
                if(sent){output.erase(0,sent);for(auto& d:descriptors)d.first-=sent;sent=0;}
                const auto at=output.size();
                output.append(line);output+='\n';
                return at;
            }
            void flush()
            {
                size_t budget=65536;
                while(fd>=0 && sent<output.size() && budget)
                {
                    size_t n=std::min(budget,output.size()-sent);int passed=-1;
                    if(!descriptors.empty())
                    {
                        if(descriptors.front().first==sent){passed=descriptors.front().second;n=1;}
                        else n=std::min(n,descriptors.front().first-sent);
                    }
                    const auto written=passed<0?sendBytes(fd,output.data()+sent,n):sendDescriptor(fd,output.data()+sent,passed);
                    if(written<0 && errno==EINTR)continue;
                    if(written<0 && again())return;
                    if(written<=0)throw std::runtime_error("Local RPC write disconnected");
                    if(passed>=0){::close(passed);descriptors.pop_front();}
                    sent+=static_cast<size_t>(written);budget-=static_cast<size_t>(written);
                }
                if(sent==output.size()){output.clear();sent=0;}
            }
            // Reads at most one chunk; limit includes the newline delimiter. Callers
            // consume complete lines before requesting more bytes.
            bool read(size_t limit)
            {
                if(eof)return false;
                if(input.size()>=limit)throw std::runtime_error("Local RPC message too large");
                std::array<char,4096> buffer;
                iovec io{buffer.data(),std::min(buffer.size(),limit-input.size())};
                alignas(cmsghdr) char control[CMSG_SPACE(4*sizeof(int))];
                msghdr message{};
                ssize_t n;
                do
                {
                    message=msghdr{};message.msg_iov=&io;message.msg_iovlen=1;message.msg_control=control;message.msg_controllen=sizeof control;
#ifdef MSG_CMSG_CLOEXEC
                    n=::recvmsg(fd,&message,MSG_CMSG_CLOEXEC);
#else
                    n=::recvmsg(fd,&message,0);
#endif
                } while(n<0 && errno==EINTR);
                if(n<0 && again())return false;
                if(n<0)systemError("recv");
                if(message.msg_controllen>0)
                    for(auto* header=CMSG_FIRSTHDR(&message);header;header=CMSG_NXTHDR(&message,header))
                        if(header->cmsg_level==SOL_SOCKET && header->cmsg_type==SCM_RIGHTS)
                            for(size_t i=0;i<(header->cmsg_len-CMSG_LEN(0))/sizeof(int);++i)
                            {
                                int passed;std::memcpy(&passed,CMSG_DATA(header)+i*sizeof(int),sizeof(int));
                                closeOnExec(passed);
                                if(takesDescriptors && received.size()<8)received.push_back(passed);else ::close(passed);
                            }
                if(n==0){eof=true;return false;}
                input.append(buffer.data(),static_cast<size_t>(n));return true;
            }
            bool line(std::string& result)
            {
                const auto newline=input.find('\n');
                if(newline==std::string::npos)return false;
                result=input.substr(0,newline);input.erase(0,newline+1);return true;
            }
        };
        using detail::quote;
        using detail::member;
        using Document=std::unique_ptr<json_value_s,decltype(&std::free)>;
        Document frame(std::string_view line)
        {
            size_t depth=0;bool quoted=false,escaped=false;
            for(char c:line)
                if(quoted){if(escaped)escaped=false;else if(c=='\\')escaped=true;else if(c=='"')quoted=false;}
                else if(c=='"')quoted=true;
                else if(c=='[' || c=='{'){if(++depth>JsonRpc::maxDepth)throw std::runtime_error("Local RPC reply nesting limit");}
                else if((c==']' || c=='}') && depth)--depth;
            Document doc(json_parse(line.data(),line.size()),&std::free);
            if(!doc || doc->type!=json_type_object)throw std::runtime_error("Malformed local RPC response");
            const auto* version=member(doc.get(),"jsonrpc");
            if(!version || version->type!=json_type_string)throw std::runtime_error("Missing RPC version");
            const auto* text=static_cast<const json_string_s*>(version->payload);
            if(std::string_view(text->string,text->string_size)!="2.0")throw std::runtime_error("Unsupported RPC version");
            const auto* object=static_cast<const json_object_s*>(doc->payload);
            std::set<std::string_view> names;
            for(auto* a=object->start;a;a=a->next)
                if(!names.emplace(a->name->string,a->name->string_size).second)
                    throw std::runtime_error("Duplicate RPC envelope field");
            const auto* method=member(doc.get(),"method");
            const auto* result=member(doc.get(),"result");const auto* error=member(doc.get(),"error");
            if(member(doc.get(),"id"))
            {
                if(method || (result!=nullptr)==(error!=nullptr))throw std::runtime_error("Malformed RPC response envelope");
            }
            else if(!method || method->type!=json_type_string || result || error)
                throw std::runtime_error("Malformed RPC notification envelope");
            return doc;
        }
        std::string idToken(const json_value_s* id)
        {
            if(id->type==json_type_string){const auto* s=static_cast<const json_string_s*>(id->payload);return quote({s->string,s->string_size});}
            if(id->type==json_type_number){const auto* n=static_cast<const json_number_s*>(id->payload);return std::string(n->number,n->number_size);}
            return "null";
        }
        std::string methodOf(const json_value_s* request)
        {
            const auto* m=member(request,"method");
            if(!m || m->type!=json_type_string)return {};
            const auto* s=static_cast<const json_string_s*>(m->payload);return {s->string,s->string_size};
        }
        // A request taking longer than this holds the control thread: the helper answers the rest meanwhile.
        constexpr auto takeover=std::chrono::milliseconds(25);
        // What a safe request waits, at most, for the control thread to open a LoadWindow before it is refused as busy; the rest of the
        // 100 ms every request is answered in (docs/control-protocol.md) is the helper's pass and the client's own scheduling.
        constexpr auto gateWait=std::chrono::milliseconds(2);
        // Run by the helper during a long request when the control thread is in a LoadWindow: they read,
        // or play the open Performance through queues and atomics, and call no plugin's main-thread API.
        // Not controls.set: a parameter of a plugin in a worker is a round trip under that worker's lock,
        // which a load into the same plugin host holds for as long as the plugin's state takes.
        const std::set<std::string> duringLoad{"session.status","parts.meters","wires.meters","notes.send","notes.panic","subscribe","unsubscribe"};
    }

    struct LocalServer::Impl
    {
        Control& control;
        int listener=-1;
        std::string path;
        dev_t device=0;ino_t inode=0;
        // Held by the control thread through poll(), but while it runs a request; the helper takes it
        // to answer while that request runs on (help()), as do the relay's calls from either thread.
        std::recursive_mutex transport;
        // app: the app on this connection (RFC 0022), empty for any other client; main: the one
        // apps.connect gave its host (pinged, and sent requests), not one it asked for itself.
        struct Peer
        {
            Stream stream; JsonRpc rpc; uint64_t id;
            std::string app; bool main=false; uint64_t host=0;
            uint32_t pings=0,answered=0; uint64_t silentSince=0; // a ping unanswered since then, or 0
            std::vector<std::string> notices; // relayed to it, sent with its notifications
            // apps.connect's: a copy of the other end, held until this connection speaks (see connect).
            int kept=-1; uint64_t keptSince=0; bool spoke=false;
            bool held=false; // a line the helper may not answer waits, with the rest after it, for the control thread
            Peer(int fd,Control& c,uint64_t n):stream(fd),rpc(c),id(n){}
            ~Peer(){if(kept>=0)::close(kept);}
            void notice(std::string_view method,const std::string& params){notices.push_back("{\"jsonrpc\":\"2.0\",\"method\":"+quote(method)+",\"params\":"+params+'}');}
        };
        std::vector<std::unique_ptr<Peer>> peers;
        std::vector<std::unique_ptr<Peer>> joining; // apps' connections made while peers are walked
        uint64_t nextPeer=1,lastPing=0;
        // Apps whose every connection closed, and since when (RFC 0025): their memory reservation goes
        // once none is back within appGrace, so an app that dies without memory.closed holds none, and
        // one its host starts again at once (a new connection first, then the process) keeps its own.
        std::map<std::string,uint64_t> appsGone;
        // Apps launched (memory.launch) by a connection that closed, a shell killed: theirs goes the
        // same way unless another connection launched it or the app has one of its own.
        std::map<std::string,uint64_t> launchesGone;
        static constexpr uint64_t appGrace=3000000000;
        uint32_t nextRequest=1;
        int passing=-1; // the descriptor apps.connect is answered with, until it is queued
        struct Pending { uint64_t asker,answerer; };
        std::map<uint32_t,Pending> requests;
        struct Relay final : AppRelay
        {
            Impl& s;
            explicit Relay(Impl& server):s(server){}
            Peer& of(JsonRpc& rpc)
            {
                for(auto* list:{&s.peers,&s.joining})for(auto& p:*list)if(&p->rpc==&rpc)return *p;
                throw std::logic_error("apps: an adapter without its connection");
            }
            Peer* find(const std::function<bool(const Peer&)>& match)
            {
                Peer* found=nullptr; // the newest: an app restarted replaces its last connection
                for(auto* list:{&s.peers,&s.joining})for(auto& p:*list)if(p->stream.fd>=0 && match(*p))found=p.get();
                return found;
            }
            std::string connect(JsonRpc& rpc,const std::string& named,std::optional<uint32_t> permissions) override
            {
                std::lock_guard lock(s.transport);
                auto& from=of(rpc);
                const auto app=named.empty()?from.app:named; // an app's own, unnamed
                if(app.empty())throw std::invalid_argument("apps.connect names the app");
                if(!from.app.empty() && app!=from.app)throw std::invalid_argument("An app asks for connections for itself only");
                if(!from.app.empty() && permissions)throw std::invalid_argument("An app's connections keep its own permissions");
                if(s.passing>=0)throw std::invalid_argument("One connection per request");
                size_t apps=0;
                for(auto* list:{&s.peers,&s.joining})for(auto& p:*list)apps+=!p->app.empty();
                if(apps>=maxAppClients)throw std::invalid_argument("Too many app connections");
                int fds[2];
                if(::socketpair(AF_UNIX,SOCK_STREAM,0,fds)<0)throw std::invalid_argument(std::string("Cannot make a connection: ")+std::strerror(errno));
                closeOnExec(fds[1]);
                std::unique_ptr<Peer> peer;
                try{peer=std::make_unique<Peer>(fds[0],s.control,s.nextPeer++);}catch(...){::close(fds[1]);throw;}
                peer->app=app;peer->rpc.app(app);peer->main=from.app.empty();peer->host=from.app.empty()?from.id:from.host;
                // The other end in flight with no process holding it (sent, and the copy sent closed,
                // before the host reads it) the kernel may take for garbage when any Unix socket
                // closes meanwhile, and shut it: the app reads EOF at once. A copy is held here
                // until the connection speaks, so it is never only in flight.
                peer->kept=::fcntl(fds[1],F_DUPFD_CLOEXEC,0);
                peer->rpc.relayApps(this);
                peer->rpc.restrict(from.app.empty()?permissions.value_or(0):from.rpc.permissions().value_or(0)); // the host's grant; none when it gives none
                s.joining.push_back(std::move(peer));s.passing=fds[1];
                return "{\"app\":"+quote(app)+'}';
            }
            std::string request(JsonRpc& rpc,const std::string& app,const std::string& action,const std::string& argument) override
            {
                std::lock_guard lock(s.transport);
                auto& from=of(rpc);
                Peer* to=nullptr;
                if(!from.app.empty())
                {
                    if(!app.empty())throw std::invalid_argument("An app's requests go to its host, which decides who answers");
                    to=find([&](const Peer& p){return p.id==from.host;});
                    if(!to)throw std::invalid_argument("The app's host is gone");
                }
                else
                {
                    if(app.empty())throw std::invalid_argument("A request names the app it is for");
                    to=find([&](const Peer& p){return p.main && p.app==app && p.host==from.id;});
                    if(!to)throw std::invalid_argument(app+" is not connected");
                }
                const auto n=s.nextRequest++;
                s.requests[n]={from.id,to->id};
                to->notice("apps.requested","{\"request\":"+std::to_string(n)+",\"app\":"+quote(from.app)+",\"action\":"+quote(action)+",\"argument\":"+quote(argument)+'}');
                return "{\"request\":"+std::to_string(n)+'}';
            }
            std::string answer(JsonRpc& rpc,uint64_t request,const std::string& result) override
            {
                std::lock_guard lock(s.transport);
                auto& from=of(rpc);
                const auto it=s.requests.find(uint32_t(request));
                if(it==s.requests.end() || it->second.answerer!=from.id)throw std::invalid_argument("No such request for this connection");
                const auto asker=it->second.asker;s.requests.erase(it);
                if(auto* to=find([&](const Peer& p){return p.id==asker;}))
                    to->notice("apps.answered","{\"request\":"+std::to_string(request)+",\"result\":"+quote(result)+'}');
                return R"({"answered":true})";
            }
            std::string pong(JsonRpc& rpc,uint64_t ping) override
            {
                std::lock_guard lock(s.transport);
                auto& from=of(rpc);
                if(from.main && ping<=from.pings && ping>from.answered){from.answered=uint32_t(ping);if(from.answered==from.pings)from.silentSince=0;}
                return R"({"accepted":true})";
            }
        };
        Relay relay{*this};
        bool everAttached=false,abandoned=false; // abandoned: an attached UI left without releasing
        // watch(): the watcher waits on `watched` (what poll() left to look at) and the wake pipe,
        // which poll() writes when that set changed under it. armed: poll() ran since the last wake.
        struct Watch
        {
            std::function<void()> wake;
            std::mutex mutex;std::condition_variable armedOrStopping;
            std::vector<pollfd> watched;bool armed=false,stopping=false;
            int pipe[2]{-1,-1};
            ServiceThread thread; // off the audio path, its stack unlocked (RFC 0025)
            void run()
            {
                for(;;)
                {
                    std::vector<pollfd> fds;
                    {
                        std::unique_lock lock(mutex);armedOrStopping.wait(lock,[&]{return armed || stopping;});
                        if(stopping)return;
                        fds=watched;
                    }
                    fds.push_back({pipe[0],POLLIN,0});
                    if(::poll(fds.data(),nfds_t(fds.size()),-1)<0)continue; // EINTR
                    if(fds.back().revents){char drain[64];while(::read(pipe[0],drain,sizeof drain)>0){}continue;} // the set changed: look again
                    {std::lock_guard lock(mutex);armed=false;}
                    wake();
                }
            }
            void signal(){const char byte=0;[[maybe_unused]] const auto n=::write(pipe[1],&byte,1);} // a full pipe has a byte to read already
            ~Watch()
            {
                if(thread.joinable()){{std::lock_guard lock(mutex);stopping=true;}armedOrStopping.notify_one();signal();thread.join();}
                for(int fd:pipe)if(fd>=0)::close(fd);
            }
        };
        std::unique_ptr<Watch> watch;
        // A request that runs long (a Performance's load or prepare, a plugin opening) holds the
        // control thread. Past `takeover` the helper answers the other clients meanwhile: what needs
        // no Control (session.hello, the apps relay, pings) runs, what is safe during a load runs while
        // the control thread is in a LoadWindow (holding `gate`), every other request is refused as
        // busy (-32009: it did not run) and its client is told once the engine is free (engine.busy).
        std::mutex runMutex;std::condition_variable runStarted;
        std::atomic<uint64_t> started{0};std::atomic<bool> running{false},stopping{false};
        Peer* runner=nullptr;const std::string* runLine=nullptr;Clock::time_point runSince; // under transport
        std::string runMethod;bool served=false;std::set<uint64_t> refused;                 // what the helper did
        uint64_t hostNow=0;Clock::time_point hostAt;                                       // poll()'s clock, carried on:
        uint64_t clock()const{return hostNow+uint64_t(std::chrono::duration_cast<std::chrono::nanoseconds>(Clock::now()-hostAt).count());}
        std::thread helper;
        // Control's: the control thread holds it while a request runs, but in a LoadWindow; the helper
        // calls into Control only holding it, so Control is never touched by two threads at once.
        std::timed_mutex gate;bool gateTried=false,gateHeld=false; // the helper's, for one pass of serve()
        void answer(Peer& peer,const std::optional<std::string>& reply)
        {
            const int passed=std::exchange(passing,-1);
            if(!reply){if(passed>=0)::close(passed);return;}
            size_t at=0;
            try{at=peer.stream.queue(*reply);}catch(...){if(passed>=0)::close(passed);throw;}
            if(passed>=0)peer.stream.descriptors.push_back({at,passed}); // apps.connect's connection, with its reply
        }
        // Dispatches one of peer's requests on the control thread, `lock` (transport) let go meanwhile.
        std::optional<std::string> run(Peer& peer,const std::string& line,std::unique_lock<std::recursive_mutex>& lock)
        {
            runner=&peer;runLine=&line;runSince=Clock::now();served=false;
            {std::lock_guard g(runMutex);++started;running=true;}
            runStarted.notify_one();
            lock.unlock();
            struct Relock{Impl& s;std::unique_lock<std::recursive_mutex>& lock;~Relock(){s.running=false;lock.lock();s.runner=nullptr;s.runLine=nullptr;}};
            std::optional<std::string> reply;
            {Relock relock{*this,lock};
                std::unique_lock held(gate);LoadWindow::gate=&gate;
                struct Close{~Close(){LoadWindow::gate=nullptr;}} close;
                reply=peer.rpc.dispatch(line);}
            if(served)
            {
                // Those refused may ask again; silence while the engine could not read pongs is not an app's.
                const auto ms=std::to_string(std::chrono::duration_cast<std::chrono::milliseconds>(Clock::now()-runSince).count());
                for(auto* list:{&peers,&joining})
                    for(auto& p:*list)
                    {
                        if(refused.count(p->id))p->notice("engine.busy","{\"busy\":false,\"method\":"+quote(runMethod)+",\"ms\":"+ms+'}');
                        if(p->silentSince)p->silentSince=clock(); // now, not when poll() began
                        p->held=false;
                    }
                refused.clear();served=false;
            }
            return reply;
        }
        // The helper's answer to a line it reads while a request runs; nullopt sets held: a
        // notification (or a batch with one) has no reply to say it did not run, so it waits.
        std::optional<std::string> refuse(Peer& peer,const std::string& line)
        {
            if(!detail::jsonPreflight(line,JsonRpc::maxDepth).empty())return peer.rpc.dispatch(line); // its error; nothing runs
            Document doc(json_parse(line.data(),line.size()),&std::free);
            if(!doc || (doc->type!=json_type_object && doc->type!=json_type_array))return peer.rpc.dispatch(line);
            static const std::set<std::string> controlFree{"session.hello","apps.connect","apps.request","apps.answer","apps.pong"};
            if(doc->type==json_type_object && controlFree.count(methodOf(doc.get())))return peer.rpc.dispatch(line);
            if(doc->type==json_type_object && duringLoad.count(methodOf(doc.get())))
            {
                // Waited for once a pass, for at most gateWait: a load outside its windows refuses the pass's requests at once. Polled with
                // try_lock on the steady clock, not a timed wait: a timed wait on a CI runner's macOS ended up to 90 ms late (a 10 ms one took
                // 15 ms even here), and the refusal behind it broke the 100 ms every request is promised. try_lock is also what GCC 13's
                // ThreadSanitizer sees (pthread_mutex_clocklock, behind try_lock_for, it does not: it reported the unlock as one of an unlocked mutex).
                if(!gateHeld && !gateTried)
                {
                    gateTried=true;
                    for(const auto until=Clock::now()+gateWait;!(gateHeld=gate.try_lock()) && Clock::now()<until;)std::this_thread::yield();
                }
                if(gateHeld)return peer.rpc.dispatch(line);
            }
            const auto ms=std::to_string(std::chrono::duration_cast<std::chrono::milliseconds>(Clock::now()-runSince).count());
            std::vector<std::string> out;
            auto busy=[&](const json_value_s* request){
                const auto* id=member(request,"id");
                if(request->type!=json_type_object || !id)return false;
                out.push_back("{\"jsonrpc\":\"2.0\",\"id\":"+idToken(id)+",\"error\":{\"code\":-32009,\"message\":"+quote("The engine is busy ("+runMethod+"); this did not run. Ask again when it is done.")+
                              ",\"data\":{\"busy\":"+quote(runMethod)+",\"ms\":"+ms+"}}}");
                return true;};
            bool all=true;
            if(doc->type==json_type_object)all=busy(doc.get());
            else for(auto* e=static_cast<const json_array_s*>(doc->payload)->start;e && all;e=e->next)all=busy(e->value);
            if(!all){peer.held=true;return std::nullopt;}
            refused.insert(peer.id);
            if(doc->type==json_type_object)return out.front();
            std::string batch="[";for(const auto& r:out)batch+=(batch.size()>1?",":"")+r;return batch+']';
        }
        void accept(std::vector<std::unique_ptr<Peer>>& into)
        {
            if(listener<0)return;
            for(size_t i=0;i<maxClients;++i)
            {
                const auto fd=::accept(listener,nullptr,nullptr);
                if(fd<0 && errno==EINTR)continue;
                if(fd<0 && again())break;
                // ECONNABORTED, EMFILE and the like belong to that connection: never stop the engine.
                if(fd<0){std::fprintf(stderr,"oscairn: accept: %s\n",std::strerror(errno));break;}
                try{
                    auto counts=[](const auto& p){return p->app.empty() && p->stream.fd>=0;}; // a client gone during a long request is not let go of until it ends
                    if(size_t(std::count_if(peers.begin(),peers.end(),counts)+std::count_if(joining.begin(),joining.end(),counts))>=maxClients){::close(fd);continue;}
                    into.push_back(std::make_unique<Peer>(fd,control,nextPeer++));into.back()->rpc.relayApps(&relay);}
                catch(const std::exception& e){std::fprintf(stderr,"oscairn: a new control client: %s\n",e.what());}
            }
        }
        // Once a second, each host hears how long its apps have left a ping unanswered, then each
        // app's main connection is pinged; its client library answers (RFC 0022).
        void heartbeat(uint64_t now)
        {
            if(lastPing && now>=lastPing && now-lastPing<1000000000)return;
            lastPing=now;
            std::map<uint64_t,std::vector<std::string>> status;
            for(auto* list:{&peers,&joining})
                for(const auto& p:*list)
                    if(p->main && p->stream.fd>=0)
                        status[p->host].push_back("{\"app\":"+quote(p->app)+",\"silent\":"+std::to_string(p->silentSince && !served && now>p->silentSince?(now-p->silentSince)/1000000:0)+'}');
            for(auto* list:{&peers,&joining})
                for(auto& p:*list)
                    if(const auto it=status.find(p->id);it!=status.end())
                    {
                        std::string text;
                        for(const auto& a:it->second)text+=(text.empty()?"":",")+a;
                        p->notice("apps.status","{\"apps\":["+text+"]}");
                    }
            for(auto* list:{&peers,&joining})
                for(auto& p:*list)
                    if(p->main){++p->pings;if(!p->silentSince)p->silentSince=now;p->notice("apps.ping","{\"ping\":"+std::to_string(p->pings)+'}');}
        }
        // The helper's turn: the other clients read and answered once, without waiting. Under transport.
        void serve()
        {
            const auto now=clock();
            if(!served)
            {
                served=true;
                const Document doc(json_parse(runLine->data(),runLine->size()),&std::free);
                runMethod=doc && doc->type==json_type_object?methodOf(doc.get()):"a batch";
            }
            accept(joining); // not peers, which the control thread is walking
            for(auto* list:{&peers,&joining})
                for(size_t i=0;i<list->size();++i) // the relay may add to joining meanwhile
                {
                    auto& peer=*(*list)[i];auto& stream=peer.stream;
                    if(&peer==runner || stream.fd<0)continue;
                    try
                    {
                        size_t requests=0,reads=0;std::string line;
                        while(!peer.held && requests<maxRequestsPerTick)
                        {
                            if(stream.line(line))
                            {
                                if(line.size()>JsonRpc::maxMessageBytes)throw std::runtime_error("Request too large");
                                auto reply=refuse(peer,line);
                                if(peer.held){stream.input.insert(0,line+'\n');break;}
                                answer(peer,reply);++requests;peer.spoke=true;
                            }
                            else if(reads++>=16 || !stream.read(JsonRpc::maxMessageBytes+1))break;
                        }
                    }
                    catch(const std::exception&){stream.close();} // failure isolates this client
                }
            if(gateHeld)gate.unlock();
            gateHeld=gateTried=false;
            advanceEndings();
            heartbeat(now);
            for(auto* list:{&peers,&joining})
                for(auto& peer:*list)
                {
                    auto& stream=peer->stream;
                    if(stream.fd<0 || peer.get()==runner)continue;
                    try{if(!stream.eof)for(const auto& n:peer->notices)stream.queue(n);peer->notices.clear();stream.flush();
                        if(stream.eof && stream.input.find('\n')==std::string::npos && stream.output.empty())stream.close();} // gone: its place free for a client connecting meanwhile
                    catch(const std::exception&){stream.close();}
                }
        }
        void help()
        {
            for(;;)
            {
                uint64_t seen;
                {std::unique_lock g(runMutex);runStarted.wait(g,[&]{return stopping || running;});if(stopping)return;seen=started;}
                std::this_thread::sleep_for(takeover);
                std::unique_lock lock(transport);
                while(!stopping && running && started==seen)
                {
                    serve();
                    std::vector<pollfd> fds;
                    if(listener>=0)fds.push_back({listener,POLLIN,0});
                    for(auto* list:{&peers,&joining})
                        for(const auto& p:*list)
                            if(p->stream.fd>=0 && p.get()!=runner)fds.push_back({p->stream.fd,short((p->stream.eof || p->held?0:POLLIN)|(p->stream.output.empty()?0:POLLOUT)),0});
                    lock.unlock();
                    ::poll(fds.data(),nfds_t(fds.size()),10); // the pings' clock, and a closed fd, end it too
                    lock.lock();
                }
            }
        }
        // Issue 360: a Performance switch lets an app go and does not wait for it. In the background it is asked to save (apps.requested
        // app.save, from nobody; saveWait), its host to close it (app.close, answered when the process has ended; closeWait), then to
        // kill it (app.kill; killWait); each stage also ends when every connection of the app has closed. The stages are advanced from
        // serve(), run by either thread, and the control thread tells Control (appClosed) in poll(). Under `transport`.
        static constexpr auto saveWait=std::chrono::milliseconds(2000),closeWait=std::chrono::milliseconds(3000),killWait=std::chrono::milliseconds(2000);
        struct Ending{std::string app;uint64_t appPeer,host;std::vector<uint64_t> peers;int stage=0;uint32_t request=0;Clock::time_point until;}; // peers: the connections the app had, so a same-named app started again is not this one
        std::vector<Ending> endings;std::vector<std::string> ended;
        void letGo(const std::string& app)
        {
            std::lock_guard lock(transport);
            const auto* main=relay.find([&](const Peer& p){return p.main && p.app==app;});
            if(!main){ended.push_back(app);return;} // nobody to tell: the host's memory.closed, or the connections' end, is all there is
            std::vector<uint64_t> had;
            for(auto* list:{&peers,&joining})for(const auto& p:*list)if(p->app==app && p->stream.fd>=0)had.push_back(p->id);
            endings.push_back({app,main->id,main->host,had});
            advanceEndings();
        }
        void advanceEndings()
        {
            const auto now=Clock::now();
            for(auto it=endings.begin();it!=endings.end();)
            {
                auto& e=*it;
                const auto gone=!relay.find([&](const Peer& p){return std::ranges::find(e.peers,p.id)!=e.peers.end();});
                const bool answered=e.request && !requests.count(e.request);
                auto ask=[&](uint64_t who,const char* action,const std::string& argument,std::chrono::milliseconds wait){
                    requests.erase(e.request);e.request=0;
                    if(auto* peer=relay.find([&](const Peer& p){return p.id==who;}))
                    {
                        e.request=nextRequest++;requests[e.request]={0,who};
                        peer->notice("apps.requested","{\"request\":"+std::to_string(e.request)+",\"app\":\"\",\"action\":"+quote(action)+",\"argument\":"+quote(argument)+'}');
                    }
                    e.until=now+wait;++e.stage;};
                bool done=false;
                if(gone)done=true;
                else if(e.stage==0)ask(e.appPeer,"app.save","letGo",saveWait);
                else if(e.stage==1){if(answered || !e.request || now>=e.until)ask(e.host,"app.close",e.app,closeWait);}
                else if(e.stage==2){if(answered)done=true;else if(now>=e.until)ask(e.host,"app.kill",e.app,killWait);}
                else done=answered || now>=e.until;
                if(done){requests.erase(e.request);ended.push_back(e.app);it=endings.erase(it);}else ++it;
            }
        }
        explicit Impl(Control& c):control(c){helper=std::thread([this]{help();});c.onAppLetGo([this](const std::string& app){letGo(app);});}
        ~Impl()
        {
            control.onAppLetGo({});
            {std::lock_guard g(runMutex);stopping=true;}
            runStarted.notify_one();helper.join();
            watch.reset(); // before the sockets it watches close
            if(listener>=0)::close(listener);
            struct stat info{};
            if(!path.empty() && lstat(path.c_str(),&info)==0 && S_ISSOCK(info.st_mode) && info.st_dev==device && info.st_ino==inode)
                ::unlink(path.c_str());
        }
    };
    LocalServer::LocalServer(Control& c):impl_(std::make_unique<Impl>(c)){}
    LocalServer::~LocalServer()=default;
    size_t LocalServer::clients()const{return impl_->peers.size();}
    bool LocalServer::released()const
    {
        const auto& s=*impl_;
        return s.everAttached && !s.abandoned && std::none_of(s.peers.begin(),s.peers.end(),[](const auto& p){return p->rpc.attached() && !p->rpc.released();});
    }
    void LocalServer::listen(const std::string& path)
    {
        auto& s=*impl_;
        if(s.listener>=0 || !s.path.empty())throw std::logic_error("Local server already bound");
        const auto addr=address(path);
        struct stat parent{},existing{};
        const auto directory=std::filesystem::path(path).parent_path().string();
        if(lstat(directory.c_str(),&parent)<0)systemError("socket parent directory");
        if(!S_ISDIR(parent.st_mode) || parent.st_uid!=geteuid() || (parent.st_mode&077)!=0)
            throw std::runtime_error("Socket parent must be a private directory owned by this user: " + directory);
        if(lstat(path.c_str(),&existing)==0)throw std::runtime_error("Socket path already exists; refusing to replace it: " + path);
        if(errno!=ENOENT)systemError("socket path");
        const int fd=::socket(AF_UNIX,SOCK_STREAM,0);
        if(fd<0)systemError("socket");
        try
        {
            configure(fd);
            if(::bind(fd,reinterpret_cast<const sockaddr*>(&addr),sizeof(addr))<0)throw BindError(errno,path);
            s.path=path;
            if(lstat(path.c_str(),&existing)<0)systemError("stat bound socket");
            s.device=existing.st_dev;s.inode=existing.st_ino;
            if(::chmod(path.c_str(),0600)<0 || ::listen(fd,static_cast<int>(maxClients))<0)systemError("listen Unix socket");
            s.listener=fd;
        }
        catch(...){::close(fd);throw;}
    }
    bool LocalServer::adopt(int fd)
    {
        auto& s=*impl_;
        if(size_t(std::count_if(s.peers.begin(),s.peers.end(),[](const auto& p){return p->app.empty();}))>=maxClients){::close(fd);return false;}
        s.peers.push_back(std::make_unique<Impl::Peer>(fd,s.control,s.nextPeer++));s.peers.back()->rpc.relayApps(&s.relay);return true;
    }
    void LocalServer::watch(std::function<void()> wake)
    {
        auto& s=*impl_;
        if(s.watch)throw std::logic_error("Local server already watched");
        auto w=std::make_unique<Impl::Watch>();w->wake=std::move(wake);
        if(::socketpair(AF_UNIX,SOCK_STREAM,0,w->pipe)<0)systemError("socketpair");
        for(int fd:w->pipe)configure(fd);
        w->watched.push_back({s.listener,POLLIN,0});w->armed=s.listener>=0;
        w->thread=ServiceThread([w=w.get()]{w->run();});
        s.watch=std::move(w);
    }
    void LocalServer::poll(uint64_t now)
    {
        auto& s=*impl_;
        std::unique_lock lock(s.transport);
        s.hostNow=now;s.hostAt=Clock::now();
        s.accept(s.peers);
        for(auto& peer:s.peers)
        {
            auto& stream=peer->stream;
            try
            {
                size_t requests=0,reads=0;
                std::string line;
                while(requests<maxRequestsPerTick)
                {
                    if(stream.line(line))
                    {
                        if(line.size()>JsonRpc::maxMessageBytes)throw std::runtime_error("Request too large");
                        const bool wasAttached=peer->rpc.attached(),wasReleased=peer->rpc.released();
                        s.answer(*peer,s.run(*peer,line,lock));
                        if(!wasAttached && peer->rpc.attached()){s.everAttached=true;s.abandoned=false;} // a UI back after a crash keeps it again
                        // The last window quitting normally: the user quit the app, whatever crashed before.
                        if(!wasReleased && peer->rpc.released() && std::none_of(s.peers.begin(),s.peers.end(),[&](const auto& p){return p!=peer && p->rpc.attached() && !p->rpc.released();}))s.abandoned=false;
                        ++requests;peer->spoke=true;
                    }
                    else if(reads++>=16 || !stream.read(JsonRpc::maxMessageBytes+1))break;
                }
            }
            catch(const std::exception&){stream.close();} // failure isolates this client
        }
        for(auto& peer:s.joining)s.peers.push_back(std::move(peer));
        s.joining.clear();
        // A handed connection that spoke was received; one never used lets its copy go after 5 s,
        // so its end closed is seen.
        // shortcut: a host that leaves apps.connect's reply unread past 5 s can still lose the connection; a receipt from the client would close that.
        for(auto& peer:s.peers)
            if(peer->kept>=0)
            {
                if(!peer->keptSince)peer->keptSince=now;
                else if(peer->spoke || now<peer->keptSince || now-peer->keptSince>=5000000000){::close(peer->kept);peer->kept=-1;}
            }
        s.advanceEndings();
        s.heartbeat(s.clock()); // past a long request, poll()'s own time is stale
        // Then what changed, to every client: a request one client made reaches the others in this poll.
        bool more=false;
        for(auto& peer:s.peers)
        {
            auto& stream=peer->stream;
            if(stream.fd<0)continue;
            try
            {
                // End of a write-half: finish queued complete requests/responses first.
                if(!stream.eof)
                {
                    for(const auto& notice:peer->notices)stream.queue(notice);
                    for(auto& notice:peer->rpc.notifications(now))stream.queue(notice);
                }
                peer->notices.clear();
                stream.flush();
                const bool lines=stream.input.find('\n')!=std::string::npos;
                if(stream.eof && !lines && stream.output.empty())stream.close();
                more=more || lines; // over this poll's share: the rest at once, not at the next timer
            }
            catch(const std::exception&){stream.close();} // failure isolates this client
        }
        for(const auto& peer:s.peers)if(peer->stream.fd<0 && peer->rpc.attached() && !peer->rpc.released())s.abandoned=true;
        // A request to a connection that closed is canceled for its asker (the next poll says so).
        for(const auto& peer:s.peers)
            if(peer->stream.fd<0)
                std::erase_if(s.requests,[&](const auto& r){
                    if(r.second.answerer==peer->id)
                        if(auto* asker=s.relay.find([&](const Impl::Peer& p){return p.id==r.second.asker;}))
                            asker->notice("apps.answered","{\"request\":"+std::to_string(r.first)+",\"result\":\"\"}");
                    return r.second.answerer==peer->id || r.second.asker==peer->id;});
        // Timed by the clock, not poll()'s start: a long request (a load) may have run since, closing a
        // connection on the helper thread meanwhile.
        const auto gone=s.clock();
        for(const auto& peer:s.peers)if(peer->stream.fd<0)
        {
            if(!peer->app.empty())s.appsGone.emplace(peer->app,gone);
            for(const auto& app:peer->rpc.launched())s.launchesGone.emplace(app,gone);
        }
        std::erase_if(s.peers,[](const auto& peer){return peer->stream.fd<0;});
        auto release=[&](std::map<std::string,uint64_t>& apps,bool launches)
        {
            for(auto it=apps.begin();it!=apps.end();)
            {
                const auto& app=it->first;
                auto holds=[&](const auto& p){return p->app==app || (launches && std::ranges::find(p->rpc.launched(),app)!=p->rpc.launched().end());};
                auto connected=[&](const auto& list){return std::any_of(list.begin(),list.end(),[&](const auto& p){return holds(p) && p->stream.fd>=0;});};
                const bool back=connected(s.peers) || connected(s.joining);
                if(!back && gone>=it->second && gone-it->second<Impl::appGrace){++it;continue;}
                if(!back)s.control.appClosed(app); // the engine's own thread, as every request's
                it=apps.erase(it);
            }
        };
        release(s.appsGone,false);
        release(s.launchesGone,true);
        for(const auto& app:s.ended)s.control.appEnded(app);
        s.ended.clear();
        if(auto* w=s.watch.get())
        {
            // What the watcher looks at next: new requests, and room for replies held back.
            std::vector<pollfd> fds{{s.listener,POLLIN,0}};
            for(const auto& peer:s.peers)
            {
                const auto& stream=peer->stream;
                const short events=short((stream.eof?0:POLLIN)|(stream.output.empty()?0:POLLOUT));
                if(events)fds.push_back({stream.fd,events,0});
            }
            const auto same=[](const pollfd& a,const pollfd& b){return a.fd==b.fd && a.events==b.events;};
            bool changed;
            {
                std::lock_guard lock(w->mutex);
                changed=!std::equal(fds.begin(),fds.end(),w->watched.begin(),w->watched.end(),same);
                w->watched=std::move(fds);w->armed=true;
            }
            w->armedOrStopping.notify_one();
            if(changed)w->signal();
            if(more)w->wake();
        }
    }

    struct LocalClient::Impl
    {
        std::unique_ptr<Stream> stream;
        uint64_t nextId=1;
        std::deque<std::string> messages;
        size_t messageBytes=0,notices=0; // notices: the notifications among messages
        std::set<uint64_t> unanswered;   // requests sent whose replies have not arrived
        std::set<uint64_t> abandoned;    // of those, waits that timed out: their replies are dropped
        Waits waits;
        static uint64_t idOf(const json_value_s* id)
        {
            if(id->type!=json_type_number)throw std::runtime_error("Unexpected RPC response ID");
            const auto* n=static_cast<const json_number_s*>(id->payload);uint64_t result=0;
            const auto parsed=std::from_chars(n->number,n->number+n->number_size,result);
            if(parsed.ec!=std::errc{} || parsed.ptr!=n->number+n->number_size)throw std::runtime_error("Unexpected RPC response ID");
            return result;
        }
        void receive()
        {
            if(!stream)throw std::runtime_error("Local RPC is not connected");
            std::string line;
            size_t reads=0;
            for(;;)
            {
                if(stream->line(line))
                {
                    const auto doc=frame(line);const auto* id=member(doc.get(),"id");
                    if(id && !unanswered.erase(idOf(id)))throw std::runtime_error("Mismatched RPC response ID");
                    if(id && abandoned.erase(idOf(id)))continue;
                    // Replies to requests sent without waiting count only against the byte bound.
                    if((!id && notices>=128) || line.size()>LocalServer::maxQueuedBytes-messageBytes)
                    {
                        // A reader that falls behind loses intermediate state, not its connection:
                        // queued notifications collapse into one resync; replies are never dropped.
                        static const std::string resync=R"({"jsonrpc":"2.0","method":"session.resync","params":{"topic":"all"}})";
                        std::erase_if(messages,[&](const std::string& m){const bool drop=!member(frame(m).get(),"id");if(drop)messageBytes-=m.size();return drop;});
                        messageBytes+=resync.size();messages.push_back(resync);notices=1;
                        if(!id)continue;
                        if(line.size()>LocalServer::maxQueuedBytes-messageBytes)
                            throw std::runtime_error("Local RPC receive queue full");
                    }
                    if(!id)++notices;
                    messageBytes+=line.size();messages.push_back(std::move(line));
                }
                else if(reads++>=16 || !stream->read(LocalServer::maxQueuedBytes))break;
            }
            if(stream->eof && messages.empty())throw std::runtime_error("Local RPC disconnected");
        }
    };
    LocalClient::LocalClient():impl_(std::make_unique<Impl>()){}
    LocalClient::~LocalClient()=default;
    void LocalClient::disconnect()noexcept{impl_->stream.reset();impl_->messages.clear();impl_->messageBytes=impl_->notices=0;impl_->unanswered.clear();impl_->abandoned.clear();}
    LocalClient::Waits LocalClient::waits()const{return impl_->waits;}
    bool LocalClient::connected()const{return impl_->stream && !impl_->stream->eof;}
    void LocalClient::adopt(int fd){disconnect();impl_->stream=std::make_unique<Stream>(fd,true);}
    int LocalClient::takeDescriptor()
    {
        if(!impl_->stream || impl_->stream->received.empty())return -1;
        const int fd=impl_->stream->received.front();impl_->stream->received.pop_front();return fd;
    }
    void LocalClient::connect(const std::string& path,unsigned timeoutMs)
    {
        disconnect();const auto addr=address(path);
        const int fd=::socket(AF_UNIX,SOCK_STREAM,0);if(fd<0)systemError("socket");
        adopt(fd);
        try
        {
            if(::connect(fd,reinterpret_cast<const sockaddr*>(&addr),sizeof(addr))<0)
            {
                if(errno!=EINPROGRESS && !again())systemError("connect Unix socket");
                waitFor(fd,POLLOUT,Clock::now()+std::chrono::milliseconds(timeoutMs));
                int error=0;socklen_t size=sizeof(error);
                if(getsockopt(fd,SOL_SOCKET,SO_ERROR,&error,&size)<0)systemError("connect status");
                if(error){errno=error;systemError("connect Unix socket");}
            }
        }
        catch(...){disconnect();throw;}
    }
    void LocalClient::poll()
    {
        try{impl_->receive();}catch(...){disconnect();throw;}
    }
    std::vector<std::string> LocalClient::takeNotifications()
    {
        std::vector<std::string> result;
        while(!impl_->messages.empty())
        {
            result.push_back(std::move(impl_->messages.front()));impl_->messages.pop_front();
        }
        impl_->messageBytes=impl_->notices=0;return result;
    }
    std::string LocalClient::call(std::string_view method,std::string_view params,unsigned timeoutMs)
    {
        const auto deadline=Clock::now()+std::chrono::milliseconds(timeoutMs);
        const auto id=send(method,params,timeoutMs);
        return wait(id,unsigned(std::max<int64_t>(0,std::chrono::duration_cast<std::chrono::milliseconds>(deadline-Clock::now()).count())));
    }
    uint64_t LocalClient::send(std::string_view method,std::string_view params,unsigned timeoutMs)
    {
        if(!impl_->stream)throw std::runtime_error("Local RPC is not connected");
        // Bound and frame params here; the server performs full JSON validation.
        if(params.size()>JsonRpc::maxMessageBytes || params.find('\n')!=std::string_view::npos || params.find('\r')!=std::string_view::npos)
            throw std::invalid_argument("Local RPC params must be a bounded single-line JSON object");
        // The server performs full JSON validation; this transport never rewrites params.
        const auto id=impl_->nextId++;
        const auto request="{\"jsonrpc\":\"2.0\",\"id\":"+std::to_string(id)+",\"method\":"+quote(method)+",\"params\":"+std::string(params)+'}';
        if(request.size()>JsonRpc::maxMessageBytes)throw std::invalid_argument("Local RPC request too large");
        const auto deadline=Clock::now()+std::chrono::milliseconds(timeoutMs);
        try
        {
            auto& stream=*impl_->stream;stream.queue(request);impl_->unanswered.insert(id);
            while(!stream.output.empty()){stream.flush();if(!stream.output.empty())waitFor(stream.fd,POLLOUT,deadline);}
            return id;
        }
        catch(...){disconnect();throw;}
    }
    std::string LocalClient::wait(uint64_t id,unsigned timeoutMs)
    {
        if(!impl_->stream)throw std::runtime_error("Local RPC is not connected");
        const auto began=Clock::now(),deadline=began+std::chrono::milliseconds(timeoutMs);
        struct Count{Waits& w;Clock::time_point began;~Count(){++w.count;w.time+=std::chrono::duration_cast<std::chrono::microseconds>(Clock::now()-began);}}count{impl_->waits,began};
        try
        {
            for(;;)
            {
                impl_->receive();
                // Replies to earlier requests sent without waiting stay queued, in order.
                for(auto it=impl_->messages.begin();it!=impl_->messages.end();++it)
                    if(const auto doc=frame(*it); member(doc.get(),"id") && Impl::idOf(member(doc.get(),"id"))==id)
                    {
                        auto result=std::move(*it);impl_->messageBytes-=result.size();impl_->messages.erase(it);return result;
                    }
                waitFor(impl_->stream->fd,POLLIN,deadline);
            }
        }
        // Slow is not gone: the connection stays, and the reply, should it come, is dropped.
        catch(const Timeout&){impl_->abandoned.insert(id);throw;}
        catch(...){disconnect();throw;}
    }
}
