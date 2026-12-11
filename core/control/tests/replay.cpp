// SPDX-License-Identifier: AGPL-3.0-or-later
//
// oscairn-replay (RFC 0049 step 3): the C++ control layer driven in process from a transcript's
// requests and host lines; what it answers is recorded through OSCAIRN_TRANSCRIPT, which replay.py
// sets and then compares (the format is there). The Rust control layer gets a driver of its own.
//   oscairn-replay [--fixture KEY=PATH]... TRANSCRIPT|-
// With "-" the lines come from stdin and each answer also goes to stdout, one line per line that
// has one, for a test that drives it live.
#include "oscairn/json_rpc.h"
#include "oscairn/session.h"
#include "AllocationGuard.h"

#include <cctype>
#include <cmath>
#include <cstdio>
#include <cstring>
#include <filesystem>
#include <fstream>
#include <iostream>
#include <map>
#include <memory>
#include <optional>
#include <sstream>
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

    struct Replay
    {
        std::map<std::string,std::string> fixtures; // KEY: its path, written "<KEY>" in the transcript
        std::unique_ptr<oscairn::Session> session;
        std::map<uint32_t,std::unique_ptr<oscairn::JsonRpc>> clients;
        uint32_t frames = 0;
        bool live = false;

        void answer( const std::string& line ) { if( live ) std::cout << line << '\n' << std::flush; }
        std::string expand( std::string line, bool json ) const
        {
            for( const auto& [key, path] : fixtures )
                for( size_t at; ( at = line.find('<' + key + '>') ) != std::string::npos; )
                    line.replace(at,key.size() + 2,json ? escaped(path) : path);
            return line;
        }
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
            for( uint32_t b = 0; b < blocks; ++b )
            {
                control().service();
                forbidAllocation = true;
                const bool ok = control().process(out,length);
                forbidAllocation = false;
                if( !ok ) throw std::runtime_error("render failed");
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
            const std::string reply = std::string("{\"silent\":") + ( silent ? "true" : "false" ) + ",\"hash\":\"" + hex + "\"}";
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
            if( tag == '>' ) { answer(client(n).dispatch(expand(rest,true)).value_or("")); return; }
            if( tag != '!' ) throw std::runtime_error("unknown tag");
            std::istringstream words(rest);
            std::string word;
            words >> word;
            if( word == "poll" )
            {
                uint64_t now = 0;
                words >> now;
                std::string list = "[";
                for( const auto& event : client(n).notifications(now) ) list += ( list.size() > 1 ? "," : "" ) + event;
                answer(list + ']');
            }
            else if( word == "restrict" ) { uint32_t bits = 0; words >> bits; client(n).restrict(bits); }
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
                session = std::make_unique<oscairn::Session>(rate,frames);
                mark(text);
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
            else if( word == "repeat" ) // its lines, answers included, written once
            {
                uint32_t times = 0;
                words >> times;
                if( !times ) throw std::runtime_error("repeat N, N at least 1");
                repeat.emplace(times,std::vector<std::string>{});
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
            else throw std::runtime_error("unknown host line (! end without ! repeat?)");
        }
    };
}

int main( int argc, char** argv )
{
    Replay r;
    const char* from = nullptr;
    for( int i = 1; i < argc; ++i )
    {
        const std::string a = argv[i];
        if( a == "--fixture" && i + 1 < argc )
        {
            const std::string f = argv[++i];
            const auto eq = f.find('=');
            if( eq == std::string::npos ) return 2;
            r.fixtures[f.substr(0,eq)] = fs::path(f.substr(eq + 1)).generic_string();
        }
        else if( !from ) from = argv[i];
        else return 2;
    }
    if( !from ) { std::cerr << "usage: oscairn-replay [--fixture KEY=PATH]... TRANSCRIPT|-\n"; return 2; }
    // A data folder of the run's own, so a transcript never sees the user's: <data>.
    const auto data = fs::temp_directory_path() / ( "oscairn-replay-" + std::to_string(::getpid()) );
    fs::remove_all(data);
    fs::create_directories(data);
    ::setenv("OSCAIRN_DATA_HOME",data.string().c_str(),1);
    r.fixtures["data"] = data.generic_string();
    mark("! fixture data " + r.fixtures["data"]);
    r.live = std::strcmp(from,"-") == 0;
    std::ifstream file;
    if( !r.live ) file.open(from,std::ios::binary);
    std::istream& in = r.live ? std::cin : file;
    if( !in ) { std::cerr << "cannot read " << from << '\n'; return 2; }
    int status = 0, number = 0;
    for( std::string text; std::getline(in,text); )
    {
        ++number;
        try { r.line(text); }
        catch( const std::exception& e ) { std::cerr << from << ':' << number << ": " << e.what() << '\n'; status = 1; break; }
    }
    if( r.repeat && !status ) { std::cerr << from << ": ! repeat without ! end\n"; status = 1; }
    r.clients.clear();
    r.session.reset();
    std::error_code ignored;
    fs::remove_all(data,ignored);
    return status;
}
