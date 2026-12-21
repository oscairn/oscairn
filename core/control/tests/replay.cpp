// SPDX-License-Identifier: AGPL-3.0-or-later
//
// oscairn-replay (RFC 0049 step 3): the C++ control layer driven in process from a transcript's
// requests and host lines; what it answers is recorded through OSCAIRN_TRANSCRIPT, which replay.py
// sets and then compares (the format is there). The Rust control layer gets a driver of its own.
//   oscairn-replay [--socket] [--fixture KEY=PATH]... TRANSCRIPT|-
// With "-" the lines come from stdin and each answer also goes to stdout, one line per line that
// has one, for a test that drives it live.
// With --socket each client is a connection of its own to a LocalServer in this process, sent one
// line at a time, so the server records the clients' lines in the transcript's order. What a socket
// cannot carry: restrict (an app's connection comes from apps.connect), so a client whose first line
// restricts it stays in process; a poll, which the server makes of every connection at its own
// ticks, so a connection's poll lines are the server's (replay.py run --socket leaves polls out);
// and a line past the message limit, which closes the connection unanswered, as the driver checks.
#include "oscairn/assets.h"
#include "oscairn/json_rpc.h"
#include "oscairn/local_socket.h"
#include "oscairn/session.h"
#include "oscairn/library.h"
#include "oscairn/package.h"
#include "oscairn/signing.h"
#include "AllocationGuard.h"
#include "local_transport.h"

#include <algorithm>
#include <atomic>
#include <condition_variable>
#include <mutex>
#include <thread>
#include <cctype>
#include <cmath>
#include <cstdio>
#include <cstring>
#include <filesystem>
#include <fstream>
#include <iostream>
#include <iterator>
#include <map>
#include <memory>
#include <optional>
#include <sstream>
#include <set>
#include <stdexcept>
#include <unistd.h>
#include <vector>

namespace
{
    namespace fs = std::filesystem;
    using oscairn::transcript::mark;

    std::string escaped( const std::string& s ) // for a path inside a JSON string
    {
        std::string out;
        for( const char c : s ) { if( c == '"' || c == '\\' ) out += '\\'; out += c; }
        return out;
    }

    void soundId( const fs::path& file, const std::string& id )
    {
        auto info = oscairn::readInfo(file,"oscairn.sound");
        info.id = id;
        oscairn::writeInfo(file,info);
        info.hash = oscairn::contentHash(file);
        oscairn::writeInfo(file,info);
    }

    struct AsyncState
    {
        std::mutex lock;
        std::condition_variable ready;
        std::vector<std::string> pending, replies;
        size_t count = 0;
        std::unique_ptr<oscairn::local::Stream> stream;
        std::atomic<bool> sent{false}, done{false}, stop{false};
        std::atomic<uint64_t> pollGeneration{0}, sentGeneration{0};
        std::exception_ptr error;
    };
    struct AsyncRun
    {
        uint32_t client = 0;
        std::shared_ptr<AsyncState> state;
        std::thread clientThread;
        bool grace = false;
    };

    static bool responseLine( const std::string& line ) { return line.starts_with("{\"jsonrpc\":\"2.0\",\"id\":"); }

    struct Replay
    {
        std::map<std::string,std::string> fixtures; // KEY: its path, written <KEY> in the transcript
        std::unique_ptr<oscairn::Session> session;
        std::map<uint32_t,std::unique_ptr<oscairn::JsonRpc>> clients;
        uint32_t frames = 0;
        bool live = false;
        bool manual = false; // the concurrent transcript records client lines itself
        void record( uint32_t n, char tag, std::string_view text )
        {
            if( manual ) oscairn::transcript::record_manual(n,tag,text);
        }
        std::unique_ptr<AsyncRun> async;
        void startAsync( uint32_t n, size_t count )
        {
            ensureSocket();
            if( async || !server || !session || !count ) throw std::runtime_error("async needs one socket session and a positive response count");
            auto state = std::make_shared<AsyncState>();
            state->count = count;
            if( streams.contains(n) )
            {
                state->stream = std::move(streams[n]);
                streams.erase(n);
            }
            else state->stream = std::make_unique<oscairn::local::Stream>(oscairn::local::connect(endpoint,1000),true);
            if( !state->stream ) throw std::runtime_error("cannot connect the asynchronous client");
            async = std::make_unique<AsyncRun>();
            async->client = n;
            async->state = state;
            async->clientThread = std::thread([state] {
                size_t responses = 0;
                try
                {
                    std::vector<std::string> pending;
                    {
                        std::unique_lock lock(state->lock);
                        state->ready.wait(lock,[&]{return state->pending.size()>=state->count || state->done.load();});
                        if( state->done.load() ) return;
                        pending = state->pending;
                    }
                    for( const auto& line : pending ) state->stream->queue(line);
                    while( !state->stream->output.empty() ) state->stream->flush();
                    state->sentGeneration.store(state->pollGeneration.load(),std::memory_order_release);
                    state->sent.store(true,std::memory_order_release);
                    while( responses<state->count && !state->done.load() )
                    {
                        bool got = false;
                        for( std::string line; state->stream->line(line); )
                        {
                            if( responseLine(line) ) ++responses;
                            state->replies.push_back(line);
                            got = true;
                        }
                        if( !got )
                        {
                            if( state->stream->read(64 * oscairn::JsonRpc::maxMessageBytes) ) got = true;
                            else std::this_thread::sleep_for(std::chrono::milliseconds(1));
                        }
                    }
                    std::lock_guard lock(state->lock);
                    if( responses<state->count && !state->error )
                        state->error = std::make_exception_ptr(std::runtime_error("asynchronous client ended before all replies"));
                }
                catch( ... )
                {
                    std::lock_guard lock(state->lock);
                    if( !state->error ) state->error = std::current_exception();
                }
                state->done.store(true,std::memory_order_release);
                state->ready.notify_all();
            });
        }
        void queueAsync( uint32_t n, const std::string& message )
        {
            if( !async || n!=async->client ) throw std::runtime_error("request is not for the asynchronous client");
            record(n,'>',message);
            size_t ready = 0;
            {
                std::lock_guard lock(async->state->lock);
                if( async->state->pending.size()>=async->state->count ) throw std::runtime_error("too many asynchronous requests");
                async->state->pending.push_back(message);
                ready = async->state->pending.size();
                if( ready==async->state->count ) async->state->ready.notify_one();
            }
        }
        void prepareAsyncSend( uint32_t n )
        {
            if( !async || n==async->client ) return;
            {
                std::lock_guard lock(async->state->lock);
                if( async->state->pending.size()<async->state->count ) throw std::runtime_error("queue every asynchronous request before another client");
            }
            if( async->state->done.load() && !async->state->sent.load() ) throw std::runtime_error("asynchronous client failed before sending");
            while( !async->state->pollGeneration.load() ) std::this_thread::yield();
            if( !async->grace )
            {
                std::this_thread::sleep_for(std::chrono::milliseconds(50)); // rust/tests/slow_load.rs starts watchers past TAKEOVER
                async->grace = true;
            }
        }
        void finishAsync( uint32_t n )
        {
            if( !async || n!=async->client ) throw std::runtime_error("wait is not for the asynchronous client");
            auto state = async->state;
            {
                std::lock_guard lock(state->lock);
                if( state->pending.size()<state->count ) throw std::runtime_error("wait before every asynchronous request was queued");
            }
            state->stop.store(true,std::memory_order_release);
            if( async->clientThread.joinable() ) async->clientThread.join();
            if( state->stream )
            {
                while( state->stream->read(64 * oscairn::JsonRpc::maxMessageBytes) ) {}
                for( std::string line; state->stream->line(line); ) state->replies.push_back(line);
            }
            for( const auto& reply : state->replies ) record(n,'<',reply);
            streams[n] = std::move(state->stream);
            const auto error = state->error;
            async.reset();
            if( error ) std::rethrow_exception(error);
        }
        void cancelAsync()
        {
            if( !async ) return;
            auto state = async->state;
            state->stop.store(true,std::memory_order_release);
            state->done.store(true,std::memory_order_release);
            state->ready.notify_all();
            if( async->clientThread.joinable() ) async->clientThread.join();
            async.reset();
        }
        // The control thread stays here: only the transcript's socket clients move to driverThread.
        void runAsyncBlock( const std::vector<std::string>& block )
        {
            if( !async ) throw std::runtime_error("async block without async");
            auto state = async->state;
            auto* controlSession = session.get();
            auto* controlServer = server.get();
            auto driver = std::make_unique<Replay>(std::move(*this));
            auto done = std::make_shared<std::atomic<bool>>(false);
            std::exception_ptr driverFailure, controlFailure;
            std::thread driverThread([&] {
                struct Done
                {
                    std::shared_ptr<std::atomic<bool>> done;
                    ~Done() { done->store(true,std::memory_order_release); }
                } guard{done};
                try
                {
                    for( const auto& line : block ) driver->line(line);
                }
                catch( ... ) { driverFailure = std::current_exception(); }
                try { driver->cancelAsync(); }
                catch( ... ) { if( !driverFailure ) driverFailure = std::current_exception(); }
            });
            while( !done->load(std::memory_order_acquire) )
            {
                state->pollGeneration.fetch_add(1,std::memory_order_acq_rel);
                if( !controlFailure )
                {
                    try
                    {
                        controlServer->poll(0);
                        controlSession->service();
                    }
                    catch( ... )
                    {
                        controlFailure = std::current_exception();
                        state->stop.store(true,std::memory_order_release);
                        state->done.store(true,std::memory_order_release);
                        state->ready.notify_all();
                    }
                }
                if( !done->load(std::memory_order_acquire) ) std::this_thread::sleep_for(std::chrono::milliseconds(1));
            }
            driverThread.join();
            *this = std::move(*driver);
            if( driverFailure ) std::rethrow_exception(driverFailure);
            if( controlFailure ) std::rethrow_exception(controlFailure);
        }
        std::string endpoint; // --socket's
        std::unique_ptr<oscairn::LocalServer> server;
        std::map<uint32_t,std::unique_ptr<oscairn::local::Stream>> streams; // null once the server closed it
        std::set<uint32_t> app_clients; // descriptor-created apps: their server-written restrict lines are recorder-only
        std::vector<oscairn::MidiEndpoint> inputs; // the host's MIDI inputs, as "! input" lines gave them
        std::vector<oscairn::ControlGroup> panel; // the host profile's groups, as "! panel" lines gave them
        std::vector<oscairn::MidiEndpoint> outputs; // the host's MIDI outputs, as "! output" lines gave them
        uint32_t inputChannels = 0; // the session's audio inputs ("! session RATE FRAMES INPUTS")
        std::vector<kick::clap::Event> events; std::vector<uint8_t> sources; // "! event" lines', for the next render's first block
        std::vector<oscairn::Session::MidiClockEvent> clocks; // "! clock" lines', likewise
        void hostStatus() { oscairn::Control::SessionStatus status; status.midiInputs = inputs; status.midiOutputs = outputs; control().setHostStatus(status); }
        static std::vector<uint8_t> hexBytes( const std::string& hex )
        {
            if( hex.empty() || hex.size() % 2 || hex.size() > 6 || hex.find_first_not_of("0123456789abcdef") != std::string::npos ) return {};
            std::vector<uint8_t> bytes;
            for( size_t i = 0; i < hex.size() / 2; ++i ) bytes.push_back(uint8_t(std::stoul(hex.substr(i * 2,2),nullptr,16)));
            return bytes;
        }

        bool overSocket( uint32_t n ) const { return server && !clients.contains(n); }
        void ensureSocket()
        {
            if( server ) return;
            if( !session ) throw std::runtime_error("socket needs a session");
            const auto folder = fs::path(fixtures.at("data"))/"socket";
            oscairn::local::makePrivateDirectory(folder.string());
            endpoint = (folder/"c.sock").string();
            server = std::make_unique<oscairn::LocalServer>(*session);
            server->listen(endpoint);
        }
        // A message to client n over its connection, made at its first line; what the server answered.
        std::vector<std::string> send( uint32_t n, const std::string& message )
        {
            if( async && n==async->client ) throw std::runtime_error("asynchronous request must use its queued line");
            prepareAsyncSend(n);
            record(n,'>',message);
            if( !streams.contains(n) ) streams[n] = std::make_unique<oscairn::local::Stream>(oscairn::local::connect(endpoint,1000),true);
            auto& stream = streams[n];
            if( !stream ) throw std::runtime_error("client " + std::to_string(n) + "'s connection was closed by the server");
            stream->queue(message);
            const bool wantsReply = async && message.find("\"id\"")!=std::string::npos;
            const auto deadline = std::chrono::steady_clock::now()+std::chrono::seconds(30); // local_socket.cpp's load-call bound
            std::vector<std::string> replies;
            for( int idle = 0; ( wantsReply ? std::chrono::steady_clock::now()<deadline : idle<3 ) && !stream->eof; )
            {
                bool got = false;
                try
                {
                    stream->flush();
                    if( !async ) server->poll(0);
                    while( stream->read(64 * oscairn::JsonRpc::maxMessageBytes) ) got = true;
                }
                catch( const std::exception& ) { stream->eof = true; } // the server closed it under the line
                for( std::string line; stream->line(line); ) replies.push_back(line);
                if( wantsReply && std::any_of(replies.begin(),replies.end(),[]( const auto& line ) { return responseLine(line) || line.starts_with('['); }) ) break;
                idle = got || !stream->output.empty() ? 0 : idle + 1;
                if( async ) std::this_thread::sleep_for(std::chrono::milliseconds(1));
            }
            if( wantsReply && replies.empty() && !stream->eof && std::chrono::steady_clock::now()>=deadline )
                throw std::runtime_error("timed out waiting for the asynchronous server's reply");
            const bool closed = stream->eof, over = message.size() > oscairn::JsonRpc::maxMessageBytes;
            if( closed ) stream.reset();
            if( over && !closed ) throw std::runtime_error("the server took a line of " + std::to_string(message.size()) + " bytes, past its limit");
            if( !over && closed ) throw std::runtime_error("the server closed client " + std::to_string(n) + "'s connection");
            if( replies.empty() ) replies.emplace_back();
            for( const auto& reply : replies ) record(n,'<',reply);
            return replies;
        }
        void app( uint32_t host, uint32_t client )
        {
            ensureSocket();
            auto& from=streams.at(host);
            if( from->received.empty() ) throw std::runtime_error("apps.connect did not hand over a descriptor");
            if( streams.contains(client) ) throw std::runtime_error("app client already exists");
            const auto fd=from->received.front();from->received.pop_front();
            streams[client]=std::make_unique<oscairn::local::Stream>(fd,true);
            app_clients.insert(client);
        }

        void answer( const std::string& line ) { if( live ) std::cout << line << '\n' << std::flush; }
        std::string expand( std::string line, bool json ) const
        {
            for( const auto& [key, path] : fixtures )
                for( size_t at; ( at = line.find('<' + key + '>') ) != std::string::npos; )
                    line.replace(at,key.size() + 2,json ? escaped(path) : path);
            return line;
        }
#ifdef _WIN32
        // <KEY> as a saved file on Windows holds a fixture's path: backslashed inside a JSON string, extended (\\?\) or not.
        std::string windowsWritten( std::string line, bool extended ) const
        {
            for( const auto& [key, path] : fixtures )
            {
                auto native = ( extended ? std::string("\\\\?\\") : std::string() ) + path;
                std::replace(native.begin(),native.end(),'/','\\');
                for( size_t at; ( at = line.find('<' + key + '>') ) != std::string::npos; ) line.replace(at,key.size() + 2,escaped(native));
            }
            return line;
        }
#endif
        oscairn::Session& control()
        {
            if( !session ) throw std::runtime_error("no '! session' line before this one");
            return *session;
        }
        oscairn::JsonRpc& client( uint32_t n )
        {
            auto& c = clients[n];
            if( !c ) c = std::make_unique<oscairn::JsonRpc>(control());
            return *c;
        }
        void render( uint32_t blocks, uint32_t length )
        {
            if( !length || length > frames ) throw std::runtime_error("render: frames beyond the session's block");
            std::vector<float> left(length), right(length);
            float* out[]{left.data(),right.data()};
            uint64_t hash = 1469598103934665603ull; // FNV-1a over the samples' bits
            bool silent = true;
            // The audio inputs: each channel a ramp, (frame + 7 * channel) % 64 / 64 - 0.5, over the whole render.
            std::vector<std::vector<float>> in(inputChannels,std::vector<float>(length));
            std::vector<const float*> ins;
            for( const auto& c : in ) ins.push_back(c.data());
            const auto blockEvents = std::move(events); const auto blockSources = std::move(sources); const auto blockClocks = std::move(clocks);
            events.clear(); sources.clear(); clocks.clear();
            std::string midi;
            for( uint32_t b = 0; b < blocks; ++b )
            {
                for( uint32_t c = 0; c < inputChannels; ++c )
                    for( uint32_t i = 0; i < length; ++i ) in[c][i] = float((size_t(b) * length + i + 7 * c) % 64) / 64.f - .5f;
                control().service();
                forbidAllocation = true;
                const bool first = b == 0;
                const bool ok = control().process(ins.data(),inputChannels,out,2,length,first ? std::span(blockEvents) : std::span<const kick::clap::Event>{},
                                                  first ? std::span(blockClocks) : std::span<const oscairn::Session::MidiClockEvent>{},first ? std::span(blockSources) : std::span<const uint8_t>{});
                forbidAllocation = false;
                if( !ok ) throw std::runtime_error("render failed");
                for( const auto& m : control().midiOutput() )
                {
                    char bytes[7] = "";
                    for( uint8_t i = 0; i < m.size; ++i ) std::snprintf(bytes + 2 * i,3,"%02x",m.bytes[i]);
                    midi += std::string(midi.empty() ? "" : ",") + '"' + std::to_string(b) + '/' + std::to_string(m.time) + ' ' + std::to_string(m.ports) + ' ' + bytes + '"';
                }
                control().service();
                for( const auto* channel : {&left,&right} )
                    for( const float x : *channel )
                    {
                        silent = silent && std::abs(x) <= 1e-6f;
                        uint32_t bits; std::memcpy(&bits,&x,4);
                        for( int i = 0; i < 4; ++i ) { hash ^= ( bits >> ( 8 * i ) ) & 0xff; hash *= 1099511628211ull; }
                    }
            }
            char hex[17];
            std::snprintf(hex,sizeof hex,"%016llx",static_cast<unsigned long long>(hash));
            const std::string reply = std::string("{\"silent\":") + ( silent ? "true" : "false" ) + ",\"hash\":\"" + hex + '"' + ( midi.empty() ? "" : ",\"midi\":[" + midi + ']' ) + '}';
            mark("< " + reply);
            answer(reply);
        }
        std::optional<std::pair<uint32_t,std::vector<std::string>>> repeat; // "! repeat N" until "! end"

        void line( const std::string& text )
        {
            if( repeat )
            {
                if( text.starts_with("! repeat") ) throw std::runtime_error("a repeat inside a repeat");
                if( text != "! end" ) { repeat->second.push_back(text); return; }
                const auto [times, body] = std::move(*repeat);
                repeat.reset();
                for( uint32_t i = 0; i < times; ++i ) for( const auto& l : body ) line(l);
                return;
            }
            if( text.empty() || text[0] == '#' ) { mark(text); return; }
            size_t at = 0;
            while( at < text.size() && std::isdigit(static_cast<unsigned char>(text[at])) ) ++at;
            const uint32_t n = at ? static_cast<uint32_t>(std::stoul(text.substr(0,at))) : 1;
            if( at == text.size() ) throw std::runtime_error("no tag");
            const char tag = text[at];
            const std::string rest = text.size() > at + 2 ? text.substr(at + 2) : "";
            if( tag == '<' ) return; // what was answered then; replay.py compares
            if( tag == '>' && async && n==async->client ) { queueAsync(n,expand(rest,true)); return; }
            if( tag == '>' && overSocket(n) ) { for( const auto& reply : send(n,expand(rest,true)) ) answer(reply); return; }
            if( tag == '>' )
            {
                const auto message = expand(rest,true);
                record(n,'>',message);
                const auto reply = client(n).dispatch(message);
                record(n,'<',reply.value_or(""));
                answer(reply.value_or(""));
                return;
            }
            if( tag != '!' ) throw std::runtime_error("unknown tag");
            std::istringstream words(rest);
            std::string word;
            words >> word;
            if( word == "poll" && overSocket(n) ) return; // the server's own, at its ticks
            if( word == "poll" )
            {
                uint64_t now = 0;
                words >> now;
                std::string list = "[";
                for( const auto& event : client(n).notifications(now) ) list += ( list.size() > 1 ? "," : "" ) + event;
                answer(list + ']');
            }
            else if( word == "manual" )
            {
                if( manual ) throw std::runtime_error("manual recording already enabled");
                manual = true;
                ::setenv("OSCAIRN_REPLAY_MANUAL","1",1);
                mark(text);
            }
            else if( word == "async" )
            {
                size_t count = 0;
                words >> count;
                if( !count ) throw std::runtime_error("async COUNT, COUNT at least 1");
                mark(text);
                startAsync(n,count);
            }
            else if( word == "wait" )
            {
                mark(text);
                finishAsync(n);
            }
            else if( word == "socket" )
            {
                ensureSocket();
                clients.erase(n);
                mark(text);
            }
            else if( word == "restrict" )
            {
                if( streams.contains(n) ) {
                    if(!app_clients.contains(n)) throw std::runtime_error("over a socket, restrict is a client's first line");
                } else {
                    uint32_t bits = 0; words >> bits; client(n).restrict(bits);
                    record(n,'!',"restrict " + std::to_string(bits));
                }
            }
            else if( word == "app" )
            {
                uint32_t host = 0, client = 0;words >> host >> client;
                if(!host || !client || host == client) throw std::runtime_error("app HOST CLIENT");
                app(host,client);mark(text);
            }
            else if( word == "fixture" )
            {
                std::string key;
                words >> key;
                if( key == "data" ) return; // this run's own, marked at the start
                if( !fixtures.contains(key) ) throw std::runtime_error("no --fixture " + key + "=PATH given");
                mark("! fixture " + key + ' ' + fixtures.at(key));
            }
            else if( word == "session" )
            {
                double rate = 0;
                words >> rate >> frames;
                if( session || rate <= 0 || !frames ) throw std::runtime_error("one session, with a rate and a block size");
                // INPUTS: an audio input port of that many channels, sent from the graph input (none: no inputs).
                if( !( words >> inputChannels ) ) inputChannels = 0;
                if( inputChannels > 8 ) throw std::runtime_error("session RATE FRAMES [INPUTS], INPUTS 1 to 8");
                oscairn::AudioLayout layout;
                if( inputChannels ) layout.inputs.push_back({0,"Input",inputChannels,0});
                session = std::make_unique<oscairn::Session>(rate,frames,oscairn::Lv2BufferLimits{},layout);
                mark(text);
                if( !endpoint.empty() ) { server = std::make_unique<oscairn::LocalServer>(*session); server->listen(endpoint); }
            }
            else if( word == "startup" ) // as an engine starts: a node played from the notes in, into the output, and no edit in the history
            {
                const auto line = expand(rest,false); // "startup NAME PATH", the path to the end of the line
                const auto space = line.find(' ',8);
                if( space == std::string::npos ) throw std::runtime_error("startup NAME PATH");
                const auto name = line.substr(8,space - 8), path = line.substr(space + 1);
                auto& s = control();
                const auto node = s.add(name,path);
                s.connectNotes(oscairn::graphInput,node);
                s.connectAudio(node,oscairn::graphOutput);
                s.commit();
                s.clearHistory();
                mark("! " + line);
            }
            else if( word == "render" )
            {
                uint32_t blocks = 0, length = 0;
                words >> blocks >> length;
                mark(text);
                render(blocks,length);
            }
            else if( word == "input" ) // "input SOURCE NAME": a MIDI input the host has (a USB one), its name to the end of the line
            {
                unsigned source = 0;
                std::string name;
                words >> source;
                std::getline(words >> std::ws,name);
                if( !source || source > 63 || name.empty() ) throw std::runtime_error("input SOURCE NAME, SOURCE 1 to 63");
                std::erase_if(inputs,[&]( const oscairn::MidiEndpoint& e ) { return e.source == source; });
                inputs.push_back({oscairn::MidiEndpoint::Kind::Usb,uint8_t(source),name,0});
                hostStatus();
                mark(text);
            }
            else if( word == "output" ) // "output NUMBER NAME": a MIDI output the host has (a USB one), its name to the end of the line
            {
                unsigned number = 0;
                std::string name;
                words >> number;
                std::getline(words >> std::ws,name);
                if( !number || number > 63 || name.empty() ) throw std::runtime_error("output NUMBER NAME, NUMBER 1 to 63");
                std::erase_if(outputs,[&]( const oscairn::MidiEndpoint& e ) { return e.source == number; });
                outputs.push_back({oscairn::MidiEndpoint::Kind::Usb,uint8_t(number),name,0});
                hostStatus();
                mark(text);
            }
            else if( word == "event" ) // "event SOURCE HEX": a message from that input (255: untagged) into the graph at the next render's first block, at frame 0
            {
                unsigned source = 256;
                std::string hex;
                words >> source >> hex;
                const auto bytes = hexBytes(hex);
                if( source > 255 || bytes.empty() ) throw std::runtime_error("event SOURCE HEX, 1 to 3 bytes in lowercase hex");
                auto at = [&]( size_t i ) { return i < bytes.size() ? bytes[i] : uint8_t(0); };
                events.push_back(kick::clap::Event::midi(at(0),at(1),at(2)));
                sources.push_back(uint8_t(source));
                mark(text);
            }
            else if( word == "clock" ) // "clock STATUS SAMPLE POSITION": a MIDI clock message (hex status) at an absolute sample, into the next render's first block
            {
                std::string status;
                int64_t sample = 0;
                unsigned position = 0;
                if( !( words >> status >> sample >> position ) || status.size() != 2 || position > 65535 ) throw std::runtime_error("clock STATUS SAMPLE POSITION");
                clocks.push_back({uint8_t(std::stoul(status,nullptr,16)),sample,uint16_t(position)});
                mark(text);
            }
            else if( word == "midi" ) // "midi SOURCE HEX": a message from that input to the controller input, as its MIDI thread hands it over
            {
                unsigned source = 0;
                std::string hex;
                words >> source >> hex;
                if( source > 255 || hex.empty() || hex.size() % 2 || hex.size() > 6 || hex.find_first_not_of("0123456789abcdef") != std::string::npos )
                    throw std::runtime_error("midi SOURCE HEX, 1 to 3 bytes in lowercase hex");
                uint8_t bytes[3]{};
                for( size_t i = 0; i < hex.size() / 2; ++i ) bytes[i] = uint8_t(std::stoul(hex.substr(i * 2,2),nullptr,16));
                control().controllerMidi(uint8_t(source),bytes,hex.size() / 2);
                mark(text);
            }
            else if( word == "panel" ) // "panel KIND COUNT ROLE FUNCTIONS FOLLOWS REST JUMP": a host profile's group (none: no groups)
            {
                // Each list comma-separated, "-" for none; REST's "x" for an unsprung control. The host's groups so far are set.
                std::string kind, role, functions, follows, rest;
                unsigned count = 0, jump = 0;
                words >> kind >> count >> role >> functions >> follows >> rest >> jump;
                const auto list = [](const std::string& text) {
                    std::vector<std::string> out;
                    if( text == "-" ) return out;
                    std::stringstream in(text);
                    for( std::string item; std::getline(in,item,','); ) out.push_back(item);
                    return out;
                };
                if( kind.empty() ) panel.clear();
                else
                {
                    using Role = oscairn::ControlGroup::Role;
                    const std::map<std::string,Role> roles{{"notes",Role::Notes},{"screen",Role::Screen},{"assign",Role::Assign},{"fixed",Role::Fixed}};
                    if( !count || !roles.count(role) || jump > 1 ) throw std::runtime_error("panel KIND COUNT ROLE FUNCTIONS FOLLOWS REST JUMP");
                    oscairn::ControlGroup g;
                    g.kind = kind; g.count = count; g.role = roles.at(role); g.jump = jump == 1;
                    g.functions = list(functions); g.follows = list(follows);
                    for( const auto& r : list(rest) ) g.rest.push_back(r == "x" ? std::numeric_limits<double>::quiet_NaN() : std::stod(r));
                    panel.push_back(std::move(g));
                }
                control().setHostControllers(panel,{},{});
                mark(text);
            }
            else if( word == "control" ) // "control NAME KIND VALUE": a panel's control by identity, as the host's panel thread plays it
            {
                std::string name, kind;
                double value = 0;
                words >> name >> kind >> value;
                using Kind = oscairn::ControlInput::Kind;
                const std::map<std::string,Kind> kinds{{"absolute",Kind::Absolute},{"relative",Kind::Relative},{"switch",Kind::Switch}};
                if( name.empty() || !kinds.count(kind) || !words ) throw std::runtime_error("control NAME KIND VALUE, KIND absolute, relative or switch");
                const bool played = control().controllerControl(name,{kinds.at(kind),value});
                mark(text);
                const std::string reply = std::string("{\"played\":") + ( played ? "true" : "false" ) + '}';
                mark("< " + reply);
                answer(reply);
            }
            else if( word == "sound-id" ) // give a saved Sound a deterministic ID and a matching content hash
            {
                const auto line = expand(rest,false);
                std::istringstream parts(line);
                std::string verb, file, id, more;
                parts >> verb >> file >> id;
                if( file.empty() || id.empty() || ( parts >> more ) ) throw std::runtime_error("sound-id FILE ID");
                soundId(file,id);
                mark("! " + line);
            }
            else if( word == "plugin-store" ) // install a fixture build into the version store used by parts.useVersion
            {
                std::string format, id, version, key, more;
                words >> format >> id >> version >> key;
                if( format.empty() || id.empty() || version.empty() || key.empty() || ( words >> more ) || !fixtures.contains(key) )
                    throw std::runtime_error("plugin-store FORMAT ID VERSION FIXTURE");
                const auto source = fixtures.at(key);
                const auto folder = fs::path(fixtures.at("data")) / "Plugins" / format / oscairn::pluginFolderName(id,version) / oscairn::platform();
                fs::create_directories(folder);
                fs::copy_file(source,folder / fs::path(source).filename(),fs::copy_options::overwrite_existing);
                mark(text);
            }
            else if( word == "claim" ) // sign both builds of a version claim and trust its fixed test key
            {
                std::string format, id, from, to, more;
                words >> format >> id >> from >> to;
                if( format.empty() || id.empty() || from.empty() || to.empty() || ( words >> more ) )
                    throw std::runtime_error("claim FORMAT ID FROM TO");
                const auto root = fs::path(fixtures.at("data"));
                const auto keyFile = root / "Keys/replay.key";
                if( !fs::exists(keyFile) )
                {
                    fs::create_directories(keyFile.parent_path());
                    const std::string contents = "oscairn-key-1\n4ccd089b28ff96da9db6c346ec114e0f5b8a319f35aba624da8cf6ed4fb8a6fb\n"; // files_vectors.cpp's test seed
#ifdef _WIN32
                    // fs::permissions only flips the read-only attribute here; the key takes the product's own DACL instead.
                    if( oscairn::local::writePrivateFile(keyFile.wstring(),contents) <= 0 )
                        throw std::runtime_error("cannot make the replay key");
#else
                    std::ofstream out(keyFile,std::ios::binary);
                    out << contents;
                    out.close();
                    fs::permissions(keyFile,fs::perms::owner_read | fs::perms::owner_write);
#endif
                }
                const auto key = oscairn::signing::loadKey(keyFile);
                auto buildAt = [&](const std::string& version) {
                    const auto folder = root / "Plugins" / format / oscairn::pluginFolderName(id,version) / oscairn::platform();
                    for( const auto& entry : fs::directory_iterator(folder) )
                        if( entry.is_regular_file() && entry.path().extension() == ".clap" ) return entry.path();
                    throw std::runtime_error("no build in " + folder.string());
                };
                for( const auto* version : {&from,&to} )
                {
                    const auto build = buildAt(*version);
                    const auto message = oscairn::signing::buildMessage(format,id,*version,oscairn::platform(),oscairn::bundleDigest(build));
                    oscairn::signing::writeSignatures(build.string() + ".sig",{{key.publicKey,oscairn::signing::sign(key,message)}});
                }
                std::ofstream manifest(root / "Plugins" / format / oscairn::pluginFolderName(id,to) / "plugin.json",std::ios::binary);
                manifest << "{\"format\":\"" << format << "\",\"id\":\"" << id << "\",\"version\":\"" << to
                         << "\",\"name\":\"Replay\",\"opensStateFrom\":\"" << from << "\",\"claimKey\":\"" << key.publicKey << "\"}\n";
                control().setTrustedKey({"",key.publicKey,"Replay",{"plugins"}});
                mark(text);
            }
            else if( word == "pressure" ) // one Session::memoryPressure report, for a deterministic pressure transcript
            {
                const bool released = control().memoryPressure();
                mark(text);
                const std::string reply = std::string("{\"released\":") + ( released ? "true" : "false" ) + '}';
                mark("< " + reply);
                answer(reply);
            }
            else if( word == "files" ) // FOLDER's files: each one's SHA-256, a JSON file's without its info block, and parsed
            {
                const auto line = expand(rest,false);
                const fs::path folder = line.substr(6);
                std::vector<fs::path> files;
                for( const auto& e : fs::recursive_directory_iterator(folder) ) if( e.is_regular_file() ) files.push_back(fs::relative(e.path(),folder));
                std::sort(files.begin(),files.end());
                std::string list;
                for( const auto& f : files )
                {
                    std::ifstream in(folder / f,std::ios::binary);
                    std::string text( (std::istreambuf_iterator<char>(in)), std::istreambuf_iterator<char>() );
                    const bool json = f.extension() == ".json";
                    std::string hashed = text;
                    if( const auto at = text.find(",\"info\":{"); json && at != std::string::npos ) // to its matching brace, outside strings
                    {
                        size_t end = at + 8, depth = 0;
                        for( bool quoted = false, escape = false; end < text.size(); ++end )
                        {
                            const char c = text[end];
                            if( quoted ) { if( escape ) escape = false; else if( c == '\\' ) escape = true; else if( c == '"' ) quoted = false; continue; }
                            if( c == '"' ) quoted = true; else if( c == '{' ) ++depth; else if( c == '}' && --depth == 0 ) break;
                        }
                        hashed = text.substr(0,at + 8) + text.substr(std::min(end + 1,text.size()));
                    }
                    while( json && !text.empty() && text.back() == '\n' ) text.pop_back();
                    list += ( list.empty() ? "" : "," ) + std::string("{\"path\":\"") + escaped(f.generic_string()) + "\",\"sha256\":\"" + oscairn::assets::sha256(hashed) + '"' + ( json ? ",\"json\":" + text : "" ) + '}';
                }
                mark("! " + line);
                const std::string reply = "{\"files\":[" + list + "]}";
                mark("< " + reply);
                answer(reply);
            }
            else if( word == "repeat" ) // its lines, answers included, written once
            {
                uint32_t times = 0;
                words >> times;
                if( !times ) throw std::runtime_error("repeat N, N at least 1");
                repeat.emplace(times,std::vector<std::string>{});
            }
            else if( word == "measurements" ) // a measurements.json for the admission transcript, in the run's own data folder
            {
                std::string json;
                std::getline(words,json);
                const auto first = json.find_first_not_of(" \t");
                if( first == std::string::npos ) throw std::runtime_error("measurements JSON");
                json.erase(0,first);
                if( json.size() > 4 * 1024 * 1024 || json.find('\0') != std::string::npos ) throw std::runtime_error("measurements JSON");
                const auto file = fs::path(fixtures.at("data")) / "measurements.json";
                std::ofstream(file,std::ios::binary | std::ios::trunc) << json << '\n';
                mark(text);
            }
            else if( word == "env" || word == "unenv" ) // a variable the control layer reads, set or removed
            {
                const auto line = expand(rest,false);
                const auto space = line.find(' ',word.size() + 1);
                const auto name = line.substr(word.size() + 1,space == std::string::npos ? std::string::npos : space - word.size() - 1);
                if( name.empty() || ( word == "env" ) == ( space == std::string::npos ) ) throw std::runtime_error("env NAME VALUE, unenv NAME");
                if( word == "env" ) ::setenv(name.c_str(),line.substr(space + 1).c_str(),1);
                else ::unsetenv(name.c_str());
                mark("! " + line);
            }
            else if( word == "touch" )
            {
                std::istringstream parts(rest);
                std::string verb, file, more;
                parts >> verb >> file;
                if( verb!="touch" || file.empty() || ( parts >> more ) ) throw std::runtime_error("touch FILE");
                file = expand(file,false);
                std::ofstream out(file,std::ios::binary | std::ios::trunc);
                if( !out ) throw std::runtime_error("cannot create " + file);
                mark("! touch " + file);
            }
            else if( word == "remove-tree" )
            {
                std::istringstream parts(rest);
                std::string verb, file, more;
                parts >> verb >> file;
                if( verb!="remove-tree" || file.empty() || ( parts >> more ) ) throw std::runtime_error("remove-tree FOLDER");
                file = expand(file,false);
                fs::remove_all(file);
                mark("! remove-tree " + file);
            }
            else if( word == "replace" || word == "remove" ) // a saved file damaged, or gone
            {
                const auto line = expand(rest,false);
                std::istringstream parts(rest); // split before the fixtures' paths go in, so FROM keeps its <KEY>s
                std::string verb, file, from, to, more;
                parts >> verb >> file;
                if( word == "replace" ) parts >> from >> to;
                if( file.empty() || ( word == "replace" && ( from.empty() || to.empty() ) ) || ( parts >> more ) )
                    throw std::runtime_error("replace FILE FROM TO, remove FILE");
                file = expand(file,false);
                if( word == "remove" ) { if( !fs::remove(file) ) throw std::runtime_error("no " + file + " to remove"); }
                else
                {
                    std::ifstream in(file,std::ios::binary);
                    std::string text( (std::istreambuf_iterator<char>(in)), std::istreambuf_iterator<char>() );
                    const auto pattern = from;
                    from = expand(pattern,false);
                    to = expand(to,false);
#ifdef _WIN32
                    for( const bool extended : {true,false} )
                        if( text.find(from) == std::string::npos && text.find(windowsWritten(pattern,extended)) != std::string::npos ) from = windowsWritten(pattern,extended);
#endif
                    if( !in || text.find(from) == std::string::npos ) throw std::runtime_error("no " + from + " in " + file);
                    for( size_t at = 0; ( at = text.find(from,at) ) != std::string::npos; at += to.size() ) text.replace(at,from.size(),to);
                    std::ofstream(file,std::ios::binary | std::ios::trunc) << text;
                }
                mark("! " + line);
            }
            else if( word == "asset-library" ) // a library in the sound asset store's registry, as assets.register leaves one
            {
                std::string id, fingerprint, name;
                words >> id >> fingerprint >> std::ws;
                std::getline(words,name);
                if( id.empty() || fingerprint.empty() || name.empty() ) throw std::runtime_error("asset-library ID FINGERPRINT NAME");
                const auto root = fs::path(fixtures.at("data")) / "assets";
                fs::create_directories(root);
                std::ofstream(root / "libraries.tsv",std::ios::binary | std::ios::app) << id << '\t' << fingerprint << '\t' << '\t' << name << '\n';
                mark(text);
            }
            else throw std::runtime_error("unknown host line (! end without ! repeat?)");
        }
    };
}

int main( int argc, char** argv )
{
    Replay r;
    const char* from = nullptr;
    bool socket = false;
    for( int i = 1; i < argc; ++i )
    {
        const std::string a = argv[i];
        if( a == "--socket" ) socket = true;
        else if( a == "--fixture" && i + 1 < argc )
        {
            const std::string f = argv[++i];
            const auto eq = f.find('=');
            if( eq == std::string::npos ) return 2;
            r.fixtures[f.substr(0,eq)] = fs::path(f.substr(eq + 1)).generic_string();
        }
        else if( !from ) from = argv[i];
        else return 2;
    }
    if( !from ) { std::cerr << "usage: oscairn-replay [--socket] [--fixture KEY=PATH]... TRANSCRIPT|-\n"; return 2; }
    // A data folder of the run's own, so a transcript never sees the user's: <data>.
    const auto data = fs::temp_directory_path() / ( "oscairn-replay-" + std::to_string(::getpid()) );
    fs::remove_all(data);
    fs::create_directories(data);
    ::setenv("OSCAIRN_DATA_HOME",data.string().c_str(),1);
    // The renders are offline, timed by no device: the load guard, which gives notes up when a block nears its deadline in
    // wall time, would make them depend on the machine's speed (under TSan, two runs differed: issue 350); the plugin
    // host's wall-clock deadline misses are not counted either, so session.status replays equal under load (issue 712).
    ::setenv("OSCAIRN_LOAD_GUARD","off",1);
    ::setenv("OSCAIRN_DEADLINE_MISSES","off",1);
    r.fixtures["data"] = data.generic_string();
    mark("! fixture data " + r.fixtures["data"]);
    r.live = std::strcmp(from,"-") == 0;
    // The endpoint's folder, private as the transport requires; short, for sun_path.
    const auto folder = fs::temp_directory_path() / ( "oscairn-cpp-" + std::to_string(::getpid()) );
    if( socket )
    {
        try { oscairn::local::makePrivateDirectory(folder.string()); }
        catch( const std::exception& e ) { std::cerr << "cannot make " << folder.string() << ": " << e.what() << '\n'; return 2; }
        r.endpoint = ( folder / "c.sock" ).string();
    }
    std::ifstream file;
    if( !r.live ) file.open(from,std::ios::binary);
    std::istream& in = r.live ? std::cin : file;
    if( !in ) { std::cerr << "cannot read " << from << '\n'; return 2; }
    auto directive = []( const std::string& text, uint32_t& client, std::string& word ) {
        size_t at = 0;
        while( at<text.size() && std::isdigit(static_cast<unsigned char>(text[at])) ) ++at;
        if( at==text.size() || text[at]!='!' ) return false;
        client = at ? static_cast<uint32_t>(std::stoul(text.substr(0,at))) : 1;
        std::istringstream words(text.substr(at+2));
        words >> word;
        return !word.empty();
    };
    int status = 0, number = 0;
    for( std::string text; std::getline(in,text); )
    {
        ++number;
        try
        {
            uint32_t asyncClient = 0;
            std::string word;
            if( directive(text,asyncClient,word) && word=="async" )
            {
                r.line(text);
                std::vector<std::string> block;
                bool waited = false;
                for( std::string line; std::getline(in,line); )
                {
                    ++number;
                    uint32_t client = 0;
                    std::string nested;
                    const bool directive_line = directive(line,client,nested);
                    if( directive_line && nested=="wait" && client==asyncClient )
                    {
                        block.push_back(line);
                        waited = true;
                        break;
                    }
                    size_t request_at = 0;
                    while( request_at<line.size() && std::isdigit(static_cast<unsigned char>(line[request_at])) ) ++request_at;
                    const bool request = request_at<line.size() && (line[request_at]=='>' || line[request_at]=='<');
                    const bool comment = line.empty() || line[0]=='#';
                    if( !request && !comment ) throw std::runtime_error("async block allows only client lines and wait");
                    block.push_back(line);
                }
                if( !waited ) throw std::runtime_error("async without wait");
                r.runAsyncBlock(block);
                continue;
            }
            r.line(text);
        }
        catch( const std::exception& e ) { std::cerr << from << ':' << number << ": " << e.what() << '\n'; status = 1; break; }
    }
    if( r.repeat && !status ) { std::cerr << from << ": ! repeat without ! end\n"; status = 1; }
    r.cancelAsync();
    r.streams.clear();
    r.server.reset();
    r.clients.clear();
    r.session.reset();
    std::error_code ignored;
    fs::remove_all(data,ignored);
    if( socket ) fs::remove_all(folder,ignored);
    return status;
}
