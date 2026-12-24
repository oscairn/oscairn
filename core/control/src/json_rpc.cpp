// SPDX-License-Identifier: AGPL-3.0-or-later
#include "oscairn/json_rpc.h"
#include "oscairn/signing.h"
#include <oscairn/hardware.h>
#include "JsonInput.h"
#include "CurveJson.h"
#include "PropertyWire.h"
#include "sheredom/json.h"
#include "oscairn/item_types.h"
#include "oscairn/library.h"
#include "oscairn/setlist.h"

#include <algorithm>
#include <atomic>
#include <chrono>
#include <mutex>
#include <thread>
#include <array>
#include <cctype>
#include <charconv>
#include <cmath>
#include <cstdio>
#include <cstdlib>
#include <filesystem>
#include <fstream>
#include <limits>
#include <memory>
#include <locale>
#include <sstream>
#include <set>
#include <stdexcept>

namespace oscairn
{
    namespace
    {
        using Value = const json_value_s*;
        struct Failure
        {
            int code;
            std::string message;
            std::string data = "null";
        };
        [[noreturn]] void invalid( const char* message ) { throw Failure{ -32602, message }; }

        std::string_view view( const json_string_s* s ) { return { s->string, s->string_size }; }
        std::string_view string( Value v )
        {
            if( !v || v->type != json_type_string ) invalid( "Expected a string" );
            return view( static_cast<const json_string_s*>( v->payload ) );
        }
        using detail::member;
        void fields( Value v, std::initializer_list<std::string_view> allowed )
        {
            if( !v || v->type != json_type_object ) invalid( "Expected named parameters" );
            std::set<std::string_view> seen;
            for( auto* e = static_cast<const json_object_s*>( v->payload )->start; e; e = e->next )
                if( !seen.insert( view( e->name ) ).second ||
                    std::find( allowed.begin(), allowed.end(), view( e->name ) ) == allowed.end() )
                    invalid( "Unknown or duplicate parameter field" );
        }
        std::vector<Value> array( Value v, size_t limit, size_t minimum=1 )
        {
            if( !v || v->type != json_type_array ) invalid( "Expected an array" );
            const auto* a = static_cast<const json_array_s*>( v->payload );
            if( a->length < minimum || a->length > limit ) invalid( "Array size outside permitted range" );
            std::vector<Value> result;
            result.reserve( a->length );
            for( auto* e = a->start; e; e = e->next ) result.push_back( e->value );
            return result;
        }
        std::string_view numberText( Value v )
        {
            if( !v || v->type != json_type_number ) invalid( "Expected a number" );
            const auto* n = static_cast<const json_number_s*>( v->payload );
            return { n->number, n->number_size };
        }
        double number( Value v )
        {
            const auto s = numberText( v );
            double result = 0;
            // Floating from_chars requires macOS 26 in libc++; retain older targets.
            std::istringstream input{std::string(s)};
            input.imbue(std::locale::classic());
            input >> result;
            if( input.fail() || !input.eof() || !std::isfinite( result ) )
                invalid( "Expected a finite representable number" );
            return result;
        }
        uint32_t integer( Value v, uint32_t maximum = std::numeric_limits<uint32_t>::max() )
        {
            const auto n = number( v );
            if( n < 0 || n > maximum || std::floor( n ) != n ) invalid( "Integer outside permitted range" );
            return static_cast<uint32_t>( n );
        }
        // A whole number of either sign, exact in a double (RFC 0052's plain values of a stepped parameter).
        int64_t whole( Value v )
        {
            const auto n = number( v );
            if( std::abs( n ) > 9007199254740992.0 || std::floor( n ) != n ) invalid( "Integer outside permitted range" );
            return static_cast<int64_t>( n );
        }
        // A byte count: exact in a double up to 2^53 (a device with 4 GiB or more is not a 32-bit number).
        uint64_t bytes( Value v )
        {
            const auto n = number( v );
            if( n < 0 || n > 9007199254740992.0 || std::floor( n ) != n ) invalid( "Integer outside permitted range" );
            return static_cast<uint64_t>( n );
        }
        bool boolean( Value v )
        {
            if( !v || ( v->type != json_type_true && v->type != json_type_false ) ) invalid( "Expected a boolean" );
            return v->type == json_type_true;
        }

        // The parser preserves number tokens, so request IDs never pass through double.
        using detail::quote;
        std::string encode( double n )
        {
            if( !std::isfinite( n ) ) throw std::runtime_error( "Nonfinite control result" );
            char buffer[64];
            const auto result = std::to_chars( buffer, buffer + sizeof(buffer), n );
            if( result.ec != std::errc{} ) throw std::runtime_error( "Cannot encode number" );
            return { buffer, result.ptr };
        }
        // A control group of controllers.set (RFC 0024's control groups, as the app resolves them).
        template<class Names> size_t named( const Names& names, std::string_view name, const char* message )
        {
            const auto at = std::find_if( names.begin(), names.end(), [&]( const char* n ) { return name == n; } );
            if( at == names.end() ) invalid( message );
            return size_t( at - names.begin() );
        }
        ControlGroup controlGroup( Value v )
        {
            fields( v, {"role","kind","count","rows","modes","functions","scenes","paged","switches","panic","midi"} );
            ControlGroup g;
            static constexpr std::array<const char*, 4> roles{"notes","screen","assign","fixed"};
            g.role = ControlGroup::Role( named( roles, string( member( v, "role" ) ), "a group's role is notes, screen, assign or fixed" ) );
            g.kind = std::string( string( member( v, "kind" ) ) );
            g.count = integer( member( v, "count" ), 512 );
            if( const auto rows = member( v, "rows" ) )
                for( auto r : array( rows, 64, 0 ) ) { fields( r, {"name","bank"} ); g.rows.push_back( {std::string( string( member( r, "name" ) ) ), BankKind( named( bankKinds, string( member( r, "bank" ) ), "unknown bank" ) )} ); }
            if( const auto modes = member( v, "modes" ) ) for( auto m : array( modes, 16, 0 ) ) g.modes.push_back( std::string( string( m ) ) );
            if( const auto functions = member( v, "functions" ) ) for( auto f : array( functions, 512, 0 ) ) g.functions.push_back( std::string( string( f ) ) );
            g.scenes = member( v, "scenes" ) && boolean( member( v, "scenes" ) );
            g.paged = member( v, "paged" ) && boolean( member( v, "paged" ) );
            g.switches = member( v, "switches" ) && boolean( member( v, "switches" ) );
            g.panic = member( v, "panic" ) && boolean( member( v, "panic" ) );
            if( const auto m = member( v, "midi" ) )
            {
                fields( m, {"device","port","channel","channels","message","numbers","encodings","steps","latch","feedback"} );
                auto& x = g.midi;
                x.device = std::string( string( member( m, "device" ) ) );
                if( member( m, "port" ) ) { x.port = integer( member( m, "port" ) ); if( !x.port ) invalid( "ports count from 1" ); }
                auto channel = [&]( Value c ) { const auto n = integer( c, 16 ); if( !n ) invalid( "channels are 1 to 16" ); return n; };
                if( member( m, "channel" ) ) x.channel = channel( member( m, "channel" ) );
                if( const auto list = member( m, "channels" ) ) for( auto c : array( list, 512, 0 ) ) x.channels.push_back( channel( c ) );
                static constexpr std::array<const char*, 4> messages{"cc","note","pitchBend","pressure"};
                if( member( m, "message" ) ) x.message = ControlGroup::Midi::Message( named( messages, string( member( m, "message" ) ), "a group's message is cc, note, pitchBend or pressure" ) );
                if( const auto numbers = member( m, "numbers" ) ) for( auto n : array( numbers, 4096, 0 ) ) x.numbers.push_back( uint8_t( integer( n, 127 ) ) );
                if( const auto list = member( m, "encodings" ) )
                    for( auto e : array( list, 512, 0 ) )
                        x.encodings.push_back( string( e ) == "steps" ? Encoding::Steps : Encoding( named( encodings, string( e ), "unknown encoding" ) ) );
                if( const auto list = member( m, "steps" ) )
                    for( auto s : array( list, 512, 0 ) ) { const auto pair = array( s, 2, 2 ); x.steps.push_back( {uint8_t( integer( pair[0], 127 ) ), uint8_t( integer( pair[1], 127 ) )} ); }
                x.latch = member( m, "latch" ) && boolean( member( m, "latch" ) );
                x.feedback = member( m, "feedback" ) && boolean( member( m, "feedback" ) );
            }
            return g;
        }
        // An export's optional sign: {key, items, archive} (RFC 0006).
        Control::ExportSigning exportSigning( Value v )
        {
            Control::ExportSigning s{};
            if( !v ) return s;
            fields( v, { "key", "items", "archive" } );
            s.key = std::string( string( detail::member( v, "key" ) ) );
            s.items = detail::member( v, "items" ) && boolean( detail::member( v, "items" ) );
            s.archive = detail::member( v, "archive" ) && boolean( detail::member( v, "archive" ) );
            return s;
        }
        std::string join( const std::vector<std::string>& values )
        {
            std::string result = "[";
            for( const auto& value : values ) { if( result.size() > 1 ) result += ','; result += value; }
            return result + ']';
        }
        std::string error( std::string_view id, const Failure& f )
        {
            return "{\"jsonrpc\":\"2.0\",\"id\":" + std::string(id) + ",\"error\":{\"code\":" +
                std::to_string(f.code) + ",\"message\":" + quote(f.message) + ",\"data\":" + f.data + "}}";
        }
        NodeId node( Control& c, Value v, bool endpoint = false )
        {
            NodeId id;
            if( v && v->type == json_type_string )
            {
                try { id = c.nodeId( std::string(string(v)) ); }
                catch( const std::invalid_argument& ) { throw Failure{ -32001, "Unknown node" }; }
            }
            else id = integer(v);
            if( endpoint && (id == graphInput || id == graphOutput) ) return id;
            if( !c.hasNode(id) ) throw Failure{ -32001, "Unknown node" };
            return id;
        }
        uint32_t parameter( Control& c, NodeId n, Value v )
        {
            const auto id = integer(v);
            if( !c.hasParameter(n, id) ) throw Failure{ -32002, "Unknown parameter" };
            return id;
        }
        std::string devicesJson( const std::vector<DeviceRule>& rules );
        std::vector<DeviceRule> devicesFrom( Value v );
        std::string controllers( Control& c )
        {
            const auto s = c.controllerState();
            std::vector<std::string> positions;
            for( const auto p : s.positions ) positions.push_back( std::to_string( p ) );
            std::string object;
            for( const auto& [key, total] : s.navigation ) object += ( object.empty() ? "" : "," ) + quote( key ) + ':' + std::to_string( total );
            std::vector<std::string> waiting;
            for( const auto& w : s.waiting )
                waiting.push_back( "{\"control\":" + quote( w.control ) + ",\"kind\":\"" + assignmentKinds[size_t( w.target.kind )] + "\",\"node\":" + std::to_string( w.target.node ) +
                                   ",\"param\":" + std::to_string( w.target.param ) + ",\"id\":" + std::to_string( w.target.id ) + ",\"position\":" + encode( w.position ) + '}' );
            return "{\"positions\":" + join( positions ) + ",\"touched\":" + quote( s.touched ) + ",\"touches\":" + std::to_string( s.touches ) + ",\"navigation\":{" + object + "},\"waiting\":" + join( waiting ) + '}';
        }
        std::string transport( Control& c )
        {
            const auto s = c.transportState();
            return std::string("{\"playing\":") + ( s.playing ? "true" : "false" ) + ",\"tempo\":" + encode(s.tempo) +
                ",\"beat\":" + encode(s.beat) + ",\"clockSource\":" +
                quote(c.clockSource() == Transport::ClockSource::Internal ? "internal" : "midi") + ",\"clockOutputs\":" + devicesJson(s.clockOutputs) + '}';
        }
        // Exports of a take to a drive (record.export): each copies on a thread of its own, never on the control thread,
        // into a hidden folder beside the target that is renamed into place when whole, so nothing is written over and a
        // cancel or a failure leaves nothing behind.
        struct ExportJob
        {
            uint32_t take = 0;
            std::atomic<bool> cancel{false};
            std::atomic<uint64_t> copied{0}, total{0};
            std::mutex m;
            std::string state = "running", error, folder; // running, done, failed or cancelled
            std::thread worker;
        };
        struct ExportJobs
        {
            std::mutex m;
            std::map<uint32_t, std::shared_ptr<ExportJob>> jobs;
            uint32_t next = 1;
            ~ExportJobs() { for(auto& [id, j] : jobs) { j->cancel = true; if(j->worker.joinable()) j->worker.join(); } }
        };
        ExportJobs& exportJobs() { static ExportJobs jobs; return jobs; }
        // The copy: OSCAIRN_EXPORT_DELAY_MS slows each 64 KiB chunk (the tests' way to have a long copy).
        void runExport(const std::shared_ptr<ExportJob>& job, const std::filesystem::path& from, const std::filesystem::path& hidden, const std::filesystem::path& to, std::chrono::milliseconds delay)
        {
            namespace fs = std::filesystem;
            try
            {
                fs::create_directory(hidden);
                std::vector<char> chunk(64 * 1024);
                for(const auto& e : fs::recursive_directory_iterator(from))
                {
                    const auto target = hidden / fs::relative(e.path(), from);
                    if(e.is_directory()) { fs::create_directories(target); continue; }
                    std::ifstream in(e.path(), std::ios::binary);
                    std::ofstream out(target, std::ios::binary);
                    while(in)
                    {
                        if(job->cancel) throw std::runtime_error("cancelled");
                        in.read(chunk.data(), std::streamsize(chunk.size()));
                        out.write(chunk.data(), in.gcount());
                        if(!out) throw std::runtime_error("the drive could not be written (full?)");
                        job->copied += uint64_t(in.gcount());
                        if(delay.count()) std::this_thread::sleep_for(delay);
                    }
                }
                // The cancel flag is set under the job's lock, so a cancel lands either before this (nothing is renamed into
                // place) or after (the export is done, and a cancel then changes nothing).
                std::string refused;
                {
                    std::lock_guard l(job->m);
                    std::error_code ec;
                    if(job->cancel) refused = "cancelled";
                    else if(fs::exists(to, ec)) refused = "a folder of that name is already there";
                    else { fs::rename(hidden, to, ec); if(ec) refused = "the copy could not be put in place: " + ec.message(); }
                    if(refused.empty()) { job->state = "done"; job->folder = to.string(); }
                }
                if(!refused.empty()) throw std::runtime_error(refused);
            }
            catch(const std::exception& e)
            {
                std::error_code ignored;
                fs::remove_all(hidden, ignored);
                std::lock_guard l(job->m);
                job->state = job->cancel ? "cancelled" : "failed";
                job->error = job->cancel ? std::string() : e.what();
            }
        }
        std::string exportJson(uint32_t id, ExportJob& j)
        {
            std::lock_guard l(j.m);
            return "{\"job\":" + std::to_string(id) + ",\"state\":" + quote(j.state) + ",\"copied\":" + std::to_string(j.copied.load()) + ",\"total\":" + std::to_string(j.total.load()) +
                   ",\"error\":" + quote(j.error) + ",\"folder\":" + quote(j.folder) + '}';
        }
        // The size of a take's files on disk, 0 for what is not there (yet).
        uint64_t takeBytes(const Control::Take& t)
        {
            uint64_t sum=0;std::error_code ec;
            for(const auto& f:t.files){const auto n=std::filesystem::file_size(std::filesystem::path(t.folder)/f,ec);if(!ec)sum+=n;}
            return sum;
        }
        std::string takeJson(const Control::Take& t)
        {
            std::vector<std::string> files,overruns;
            for(const auto& f:t.files)files.push_back(quote(f));
            for(const auto& o:t.overruns)overruns.push_back("{\"start\":"+std::to_string(o.start)+",\"frames\":"+std::to_string(o.frames)+'}');
            return "{\"take\":"+std::to_string(t.take)+",\"state\":"+quote(t.state)+",\"folder\":"+quote(t.folder)+",\"files\":"+join(files)+
                ",\"start\":"+std::to_string(t.start)+",\"frames\":"+std::to_string(t.frames)+",\"sampleRate\":"+encode(t.sampleRate)+",\"overruns\":"+join(overruns)+
                ",\"droppedNotes\":"+std::to_string(t.droppedNotes)+",\"behind\":"+(t.behind?"true":"false")+",\"playing\":"+(t.playing?"true":"false")+",\"error\":"+quote(t.error)+",\"bytes\":"+std::to_string(takeBytes(t))+'}';
        }
        std::string status(Control& c)
        {
            const auto s = c.sessionStatus();
            auto endpoints = [](const std::vector<MidiEndpoint>& list) {
                std::vector<std::string> out;
                for(const auto& e : list)
                    out.push_back("{\"source\":" + std::to_string(e.source) + ",\"name\":" + quote(e.name) + ",\"kind\":\"" + endpointKinds[size_t(e.kind)] + "\",\"port\":" + std::to_string(e.port) + '}');
                return join(out);
            };
            auto channels=[](const auto& list){std::vector<std::string> result;for(const auto& ch:list)result.push_back("{\"deviceChannel\":"+std::to_string(ch.deviceChannel)+",\"name\":"+quote(ch.name)+",\"available\":"+(ch.available?"true":"false")+'}');return join(result);};
            return "{\"audioReady\":"+std::string(s.audioReady?"true":"false")+",\"audioInputs\":"+channels(s.audioInputs)+",\"audioOutputs\":"+channels(s.audioOutputs)+",\"audioDevice\":" + quote(s.audioDevice) + ",\"midiInputs\":" + endpoints(s.midiInputs) + ",\"midiOutputs\":" + endpoints(s.midiOutputs) +
                ",\"sampleRate\":" + encode(s.sampleRate) + ",\"bufferSize\":" + std::to_string(s.bufferSize) +
                ",\"cpuLoad\":" + encode(s.cpuLoad) + ",\"deadlineMisses\":" + std::to_string(s.deadlineMisses) + ",\"lateBlocks\":" + std::to_string(s.lateBlocks) + ",\"silentBlocks\":" + std::to_string(s.silentBlocks) + ",\"badOutputBlocks\":" + std::to_string(s.badOutputBlocks) + ",\"audioUnderruns\":" + std::to_string(s.audioUnderruns) + ",\"audioDeviceList\":" + std::to_string(s.audioDeviceList) + ",\"midiPortList\":" + std::to_string(s.midiPortList) + ",\"refusedLoads\":" + std::to_string(s.refusedLoads) + ",\"refusal\":" + quote(s.refusal) + ",\"mixedVersions\":" + [&] { std::vector<std::string> m; for(const auto& x : s.mixedVersions) { std::vector<std::string> v; for(const auto& y : x.versions) v.push_back(quote(y)); m.push_back("{\"format\":" + quote(x.format) + ",\"id\":" + quote(x.id) + ",\"versions\":" + join(v) + '}'); } return join(m); }() + ",\"ringOut\":{\"cut\":" + std::to_string(s.ringOut.cut) + ",\"faded\":" + std::to_string(s.ringOut.faded) + ",\"chokedOlder\":" + std::to_string(s.ringOut.chokedOlder) + ",\"partial\":" + std::to_string(s.ringOut.partial) + ",\"panicEnded\":" + std::to_string(s.ringOut.panicEnded) + ",\"limitEnded\":" + std::to_string(s.ringOut.limitEnded) + ",\"fadeEnded\":" + std::to_string(s.ringOut.fadeEnded) + ",\"kept\":" + std::to_string(s.ringOut.kept) + ",\"releasedSilent\":" + std::to_string(s.ringOut.releasedSilent) + ",\"releasedFaded\":" + std::to_string(s.ringOut.releasedFaded) + "}" + ",\"graphEventDrops\":" + std::to_string(s.graphEventDrops) + ",\"midiEventDrops\":" + std::to_string(s.midiEventDrops) +
                ",\"failures\":" + [&]{ std::vector<std::string> f; for(const auto& x : s.failures) f.push_back("{\"node\":" + std::to_string(x.node) + ",\"name\":" + quote(x.name) + ",\"reason\":" + quote(x.reason) + '}'); return join(f); }() +
                ",\"notices\":" + [&]{ std::vector<std::string> n; for(const auto& x : s.notices) n.push_back(quote(x)); return join(n); }() +
                ",\"workers\":" + [&]{ std::vector<std::string> w; for(const auto& x : s.workers) w.push_back("{\"node\":" + std::to_string(x.node) + ",\"name\":" + quote(x.name) + ",\"cpu\":" + encode(x.cpu) + ",\"memory\":" + std::to_string(x.memory) + ",\"block\":" + encode(x.block) + ",\"blockMax\":" + encode(x.blockMax) + ",\"allowance\":" + encode(x.allowance) + ",\"late\":" + std::to_string(x.late) + ",\"silent\":" + std::to_string(x.silent) + '}'); return join(w); }() +
                ",\"heldNotes\":" + [&]{ std::vector<std::string> h; for(const auto& x : s.heldNotes) { std::vector<std::string> keys; for(const auto k : x.keys) keys.push_back(std::to_string(k)); h.push_back("{\"source\":" + std::to_string(x.source) + ",\"keys\":" + join(keys) + '}'); } return join(h); }() + '}';
        }
        // RFC 0011 parts and wires, as graph.get reports them.
        std::string zonesJson( const std::vector<NoteZone>& zones )
        {
            std::vector<std::string> out;
            for( const auto& z : zones )
                out.push_back("{\"keys\":[" + std::to_string(z.lowKey) + "," + std::to_string(z.highKey) + "],\"velocities\":[" + encode(z.lowVelocity) + "," + encode(z.highVelocity) +
                    "],\"channels\":" + std::to_string(z.channels) + ",\"transpose\":" + std::to_string(z.transpose) + ",\"curve\":" + encode(z.curve) + ",\"fixedVelocity\":" + encode(z.fixedVelocity) + '}');
            return join(out);
        }
        std::vector<NoteZone> zonesFrom( Value v )
        {
            if( !v || v->type != json_type_array ) invalid("zones is an array");
            std::vector<NoteZone> zones;
            for( auto* e = static_cast<const json_array_s*>(v->payload)->start; e; e = e->next )
            {
                if( zones.size() == NoteZones::capacity ) invalid("At most eight zones");
                fields(e->value,{"keys","velocities","channels","transpose","curve","fixedVelocity"});
                NoteZone z;
                auto range = [&](Value r, auto&& read) {
                    if( !r || r->type != json_type_array || static_cast<const json_array_s*>(r->payload)->length != 2 ) invalid("A range is [low, high]");
                    const auto* first = static_cast<const json_array_s*>(r->payload)->start;
                    return std::pair{read(first->value), read(first->next->value)};
                };
                if( const auto k = member(e->value,"keys") ) { const auto [lo,hi] = range(k,[](Value x){return integer(x,127);}); z.lowKey = uint8_t(lo); z.highKey = uint8_t(hi); }
                if( const auto vel = member(e->value,"velocities") ) { const auto [lo,hi] = range(vel,[](Value x){return number(x);}); z.lowVelocity = lo; z.highVelocity = hi; }
                if( member(e->value,"channels") ) z.channels = uint16_t(integer(member(e->value,"channels"),0xFFFF));
                if( member(e->value,"transpose") ) { const auto t = number(member(e->value,"transpose")); if( t < -127 || t > 127 || t != std::floor(t) ) invalid("transpose is -127..127"); z.transpose = int8_t(t); }
                if( member(e->value,"curve") ) z.curve = number(member(e->value,"curve"));
                if( member(e->value,"fixedVelocity") ) z.fixedVelocity = number(member(e->value,"fixedVelocity"));
                if( !z.valid() ) invalid("Invalid zone");
                zones.push_back(z);
            }
            return zones;
        }
        std::string devicesJson( const std::vector<DeviceRule>& rules )
        {
            std::vector<std::string> out;
            for( const auto& r : rules )
                out.push_back(std::string("{\"kind\":\"") + deviceRuleKinds[size_t(r.kind)] + "\",\"port\":" + std::to_string(r.port) + ",\"pattern\":" + quote(r.pattern) + ",\"match\":\"" + deviceMatches[size_t(r.match)] + "\"}");
            return join(out);
        }
        std::vector<DeviceRule> devicesFrom( Value v )
        {
            if( !v || v->type != json_type_array ) invalid("devices is an array");
            std::vector<DeviceRule> rules;
            auto pick = [](const auto& names, std::string_view name, const char* error) {
                const auto at = std::find_if(names.begin(), names.end(), [&](const char* n) { return name == n; });
                if( at == names.end() ) invalid(error);
                return size_t(at - names.begin());
            };
            for( auto* e = static_cast<const json_array_s*>(v->payload)->start; e; e = e->next )
            {
                if( rules.size() == 16 ) invalid("At most 16 device rules");
                fields(e->value,{"kind","port","pattern","match"});
                DeviceRule r;
                r.kind = DeviceRule::Kind(pick(deviceRuleKinds, string(member(e->value,"kind")), "Unknown device rule kind"));
                if( member(e->value,"port") ) r.port = integer(member(e->value,"port"));
                if( member(e->value,"pattern") ) r.pattern = string(member(e->value,"pattern"));
                if( member(e->value,"match") ) r.match = DeviceRule::Match(pick(deviceMatches, string(member(e->value,"match")), "match is equals, contains or regex"));
                if( !r.valid() ) invalid("Invalid device rule");
                rules.push_back(r);
            }
            return rules;
        }
        PartInput inputFrom( Value in )
        {
            fields(in,{"kind","port","zones","devices","maxNotes","reserve","priority","receive"});
            PartInput input;
            const auto kind = string(member(in,"kind"));
            input.kind = kind == "notes" ? PartInput::Kind::Notes : kind == "audio" ? PartInput::Kind::Audio : kind == "none" ? PartInput::Kind::None : kind == "bus" ? PartInput::Kind::Bus : (invalid("input kind is notes, audio, none or bus"), PartInput::Kind::None);
            input.port = member(in,"port") ? integer(member(in,"port")) : 0;
            if( member(in,"zones") ) input.zones = zonesFrom(member(in,"zones"));
            if( member(in,"devices") ) input.devices = devicesFrom(member(in,"devices"));
            if( member(in,"maxNotes") ) input.maxNotes = uint16_t(integer(member(in,"maxNotes"),128));
            if( member(in,"reserve") ) input.reserve = uint16_t(integer(member(in,"reserve"),128));
            if( member(in,"priority") ) input.priority = uint8_t(integer(member(in,"priority"),10));
            if( const auto receive = member(in,"receive") )
            {
                if( receive->type != json_type_object ) invalid("a part's receive is an object");
                std::vector<std::pair<std::string,std::string>> classes;
                for( auto* e = static_cast<const json_object_s*>( receive->payload )->start; e; e = e->next )
                    classes.emplace_back( std::string( e->name->string, e->name->string_size ), std::string( string( e->value ) ) );
                input.pedals = pedalsFrom( classes ); input.functions = functionsFrom( classes );
            }
            return input;
        }
        const char* pressureName( PadAssignment::Pressure p ) { return p == PadAssignment::Pressure::Poly ? "poly" : p == PadAssignment::Pressure::Channel ? "channel" : "none"; }
        std::string padsJson( const PadMap& map )
        {
            std::vector<std::string> banks;
            for( const auto& bank : map.assignments )
            {
                std::vector<std::string> pads;
                for( const auto& a : bank ) pads.push_back("{\"note\":" + std::to_string(a.note) + ",\"channel\":" + std::to_string(a.channel) + ",\"velocity\":" + encode(a.velocity) + ",\"pressure\":\"" + pressureName(a.pressure) + "\"}");
                banks.push_back(join(pads));
            }
            return "{\"bank\":" + std::to_string(map.bank) + ",\"banks\":" + join(banks) + '}';
        }
        PadMap padsFrom( Value v )
        {
            fields(v,{"bank","banks"});
            PadMap map;
            map.bank = uint8_t(integer(member(v,"bank"),PadMap::banks - 1));
            const auto banks = member(v,"banks");
            if( !banks || banks->type != json_type_array || static_cast<const json_array_s*>(banks->payload)->length != PadMap::banks ) invalid("banks is eight arrays of 16 pads");
            size_t b = 0;
            for( auto* e = static_cast<const json_array_s*>(banks->payload)->start; e; e = e->next, ++b )
            {
                if( !e->value || e->value->type != json_type_array || static_cast<const json_array_s*>(e->value->payload)->length != PadMap::pads ) invalid("A bank is 16 pads");
                size_t i = 0;
                for( auto* q = static_cast<const json_array_s*>(e->value->payload)->start; q; q = q->next, ++i )
                {
                    fields(q->value,{"note","channel","velocity","pressure"});
                    auto& a = map.assignments[b][i];
                    a.note = uint8_t(integer(member(q->value,"note"),127));
                    const auto c = number(member(q->value,"channel")); if( c < -1 || c > 15 || c != std::floor(c) ) invalid("A pad channel is -1..15");
                    a.channel = int8_t(c);
                    a.velocity = number(member(q->value,"velocity"));
                    const auto p = string(member(q->value,"pressure"));
                    a.pressure = p == "poly" ? PadAssignment::Pressure::Poly : p == "channel" ? PadAssignment::Pressure::Channel : p == "none" ? PadAssignment::Pressure::None : (invalid("pressure is none, poly or channel"), PadAssignment::Pressure::None);
                }
            }
            if( !map.valid() ) invalid("Invalid pad map");
            return map;
        }
        const char* kindName( MacroTarget::Kind k ) { return k == MacroTarget::Kind::Parameter ? "parameter" : k == MacroTarget::Kind::PartLevel ? "partLevel" : k == MacroTarget::Kind::PartMute ? "partMute" : k == MacroTarget::Kind::Morph ? "morph" : k == MacroTarget::Kind::SendLevel ? "sendLevel" : "control"; }
        std::string macrosJson( const std::vector<Macro>& macros )
        {
            std::vector<std::string> out;
            for( const auto& m : macros )
            {
                std::vector<std::string> targets;
                for( const auto& t : m.targets )
                    targets.push_back(std::string("{\"kind\":\"") + kindName(t.kind) + "\",\"node\":" + std::to_string(t.node) + ",\"param\":" + std::to_string(t.param) +
                        ",\"part\":" + std::to_string(t.part) + ",\"bus\":" + std::to_string(t.bus) + ",\"control\":" + std::to_string(t.macro) + ",\"from\":" + std::to_string(t.sceneFrom) + ",\"to\":" + std::to_string(t.sceneTo) + ",\"start\":" + encode(t.start) + ",\"end\":" + encode(t.end) +
                        ",\"curve\":" + detail::curveJson(t, encode) + ",\"relative\":" + (t.relative ? "true" : "false") + ",\"base\":" + encode(t.base) + ",\"offIn\":" + [&] {
                            std::vector<std::string> ids; for( const auto id : t.offIn ) ids.push_back(std::to_string(id)); return join(ids); }() + '}');
                const std::string source = m.sourceNode ? "{\"node\":" + std::to_string(m.sourceNode) + ",\"lane\":" + std::to_string(m.sourceLane) + '}' : "null";
                out.push_back("{\"id\":" + std::to_string(m.id) + ",\"part\":" + std::to_string(m.part) + ",\"name\":" + quote(m.name) + ",\"value\":" + encode(m.value) + ",\"targets\":" + join(targets) + ",\"source\":" + source + '}');
            }
            return join(out);
        }
        std::vector<MacroTarget> targetsFrom( Control& c, Value list )
        {
            if( !list || list->type != json_type_array ) invalid("targets is an array");
            std::vector<MacroTarget> targets;
            for( auto* e = static_cast<const json_array_s*>(list->payload)->start; e; e = e->next )
            {
                fields(e->value,{"kind","node","param","part","bus","control","from","to","start","end","curve","relative","base","offIn"});
                MacroTarget t;
                const auto kind = string(member(e->value,"kind"));
                t.kind = kind == "parameter" ? MacroTarget::Kind::Parameter : kind == "partLevel" ? MacroTarget::Kind::PartLevel : kind == "partMute" ? MacroTarget::Kind::PartMute : kind == "control" ? MacroTarget::Kind::Macro : kind == "morph" ? MacroTarget::Kind::Morph : kind == "sendLevel" ? MacroTarget::Kind::SendLevel : (invalid("kind is parameter, partLevel, partMute, sendLevel, control or morph"), MacroTarget::Kind::Parameter);
                if( t.kind == MacroTarget::Kind::Parameter ) { t.node = node(c,member(e->value,"node")); t.param = integer(member(e->value,"param")); }
                if( t.kind == MacroTarget::Kind::PartLevel || t.kind == MacroTarget::Kind::PartMute || t.kind == MacroTarget::Kind::SendLevel ) t.part = integer(member(e->value,"part"));
                if( t.kind == MacroTarget::Kind::SendLevel ) t.bus = integer(member(e->value,"bus"));
                if( t.kind == MacroTarget::Kind::Macro ) t.macro = integer(member(e->value,"control"));
                if( t.kind == MacroTarget::Kind::Morph ) { t.sceneFrom = integer(member(e->value,"from")); t.sceneTo = integer(member(e->value,"to")); }
                if( member(e->value,"start") ) t.start = number(member(e->value,"start"));
                if( member(e->value,"end") ) t.end = number(member(e->value,"end"));
                if( const auto curve = member(e->value,"curve"); curve && !detail::curveFrom(curve, t) )
                    invalid("curve is linear, exponential, logarithmic, s-curve, {kind: db, min, max} (-144 <= min < max <= 0) or {kind: power, exponent} (0.1 to 10)");
                if( member(e->value,"relative") ) t.relative = boolean(member(e->value,"relative"));
                if( const auto off = member(e->value,"offIn") )
                {
                    if( off->type != json_type_array ) invalid("offIn is an array of scene IDs");
                    for( auto* x = static_cast<const json_array_s*>(off->payload)->start; x; x = x->next ) { if( t.offIn.size() == 256 ) invalid("At most 256 scenes"); t.offIn.push_back(integer(x->value)); }
                }
                targets.push_back(t);
            }
            return targets;
        }
        std::string wireRefJson( const WireRef& r )
        {
            return std::string("\"kind\":") + (r.kind == WireKind::Audio ? "\"audio\"" : "\"notes\"") + ",\"part\":" + std::to_string(r.part) + ",\"from\":" + std::to_string(r.from) +
                ",\"to\":" + std::to_string(r.to) + ",\"fromPort\":" + std::to_string(r.fromPort) + ",\"toPort\":" + std::to_string(r.toPort) + ",\"send\":" + std::to_string(r.send) +
                ",\"split\":" + std::to_string(r.split) + ",\"lane\":" + std::to_string(r.lane) + ",\"fader\":" + (r.fader ? "true" : "false");
        }
        std::string scenesJson( const Control::GraphState& g )
        {
            std::vector<std::string> scenes, parameters;
            auto flag = [](bool b) { return b ? "true" : "false"; };
            for( const auto& s : g.scenes )
            {
                std::vector<std::string> scope, off, offWires, parts, mixes, values, macros;
                for( size_t k = 0; k < sceneKinds.size(); ++k ) if( s.scope & (1u << k) ) scope.push_back(quote(sceneKinds[k]));
                for( const auto n : s.off ) off.push_back(std::to_string(n));
                for( const auto& r : s.offWires ) offWires.push_back('{' + wireRefJson(r) + '}');
                for( const auto& p : s.parts )
                {
                    std::vector<std::string> sends, lanes;
                    for( const auto& x : p.sends ) sends.push_back("{\"bus\":" + std::to_string(x.bus) + ",\"level\":" + encode(x.level) + '}');
                    for( const auto& l : p.lanes ) lanes.push_back("{\"split\":" + std::to_string(l.split) + ",\"lane\":" + std::to_string(l.lane) + ",\"level\":" + encode(l.level) +
                        ",\"pan\":" + encode(l.pan) + ",\"mute\":" + flag(l.mute) + ",\"solo\":" + flag(l.solo) + '}');
                    parts.push_back("{\"part\":" + std::to_string(p.part) + ",\"level\":" + encode(p.level) + ",\"pan\":" + encode(p.pan) + ",\"mute\":" + flag(p.mute) +
                        ",\"solo\":" + flag(p.solo) + ",\"sends\":" + join(sends) + ",\"lanes\":" + join(lanes) + (p.zones ? ",\"zones\":" + zonesJson(*p.zones) : std::string()) + '}');
                }
                for( const auto& m : s.wires ) mixes.push_back('{' + wireRefJson(m.wire) + ",\"level\":" + encode(m.level) + ",\"pan\":" + encode(m.pan) + ",\"mute\":" + flag(m.mute) + ",\"solo\":" + flag(m.solo) + '}');
                for( const auto& v : s.values ) values.push_back("{\"node\":" + std::to_string(v.at.node) + ",\"param\":" + std::to_string(v.at.param) + ",\"value\":" + encode(v.value) + '}');
                for( const auto& [m, v] : s.macros ) macros.push_back("{\"control\":" + std::to_string(m) + ",\"value\":" + encode(v) + '}');
                scenes.push_back("{\"id\":" + std::to_string(s.id) + ",\"name\":" + quote(s.name) + ",\"scope\":" + join(scope) +
                    ",\"glide\":" + std::to_string(s.glide) + ",\"curve\":" + quote(sceneCurves[size_t(s.curve)]) + ",\"launch\":" + quote(sceneLaunches[size_t(s.launch)]) + ",\"off\":" + join(off) + ",\"offWires\":" + join(offWires) +
                    ",\"parts\":" + join(parts) + ",\"wires\":" + join(mixes) + ",\"values\":" + join(values) + ",\"controls\":" + join(macros) +
                    ",\"master\":{\"level\":" + encode(s.masterLevel) + ",\"pan\":" + encode(s.masterPan) + '}' +
                    (s.tempo ? ",\"tempo\":" + encode(*s.tempo) + (s.tempoLength ? ",\"tempoLength\":" + encode(s.tempoLength) + ",\"tempoCurve\":" + quote(tempoCurves[size_t(s.tempoCurve)]) : std::string()) : std::string()) + '}');
            }
            for( const auto& at : g.untouched ) parameters.push_back("{\"node\":" + std::to_string(at.node) + ",\"param\":" + std::to_string(at.param) + '}');
            return ",\"scenes\":" + join(scenes) + ",\"sceneUntouched\":" + join(parameters) + ",\"scene\":" + std::to_string(g.scene) + ",\"controls\":" + macrosJson(g.macros) +
                ",\"master\":{\"level\":" + encode(g.masterLevel) + ",\"pan\":" + encode(g.masterPan) + '}';
        }
        std::string wireJson( const Wire& w )
        {
            std::vector<std::string> pairs, faders;
            for( const auto& [a,b] : w.channels ) pairs.push_back("[" + std::to_string(a) + "," + std::to_string(b) + "]");
            if( w.live ) for( const auto f : w.faders ) faders.push_back(std::to_string(f));
            return "{\"id\":" + std::to_string(w.id) + ",\"kind\":" + (w.kind == WireKind::Audio ? "\"audio\"" : "\"notes\"") +
                ",\"owner\":" + (w.owner == WireOwner::Part ? "\"part\",\"part\":" + std::to_string(w.part) : std::string("\"user\"")) +
                ",\"from\":" + std::to_string(w.from) + ",\"to\":" + std::to_string(w.to) + ",\"fromPort\":" + std::to_string(w.fromPort) +
                ",\"toPort\":" + std::to_string(w.toPort) + ",\"channels\":" + join(pairs) + ",\"level\":" + encode(w.level) + ",\"pan\":" + encode(w.pan) +
                ",\"mute\":" + (w.mute ? "true" : "false") + ",\"solo\":" + (w.solo ? "true" : "false") + ",\"zones\":" + zonesJson(w.zones) + ",\"send\":" + std::to_string(w.send) + ",\"split\":" + std::to_string(w.split) + ",\"lane\":" + std::to_string(w.lane) + ",\"fader\":" + (w.fader ? "true" : "false") + ",\"connected\":" + (w.connected ? "true" : "false") + ",\"enabled\":" + (w.enabled ? "true" : "false") +
                ",\"faders\":" + join(faders) + ",\"fixed\":" + encode(w.fixed) + ",\"fixedMute\":" + (w.fixedMute ? "true" : "false") + ",\"share\":" + encode(w.share) + '}';
        }
        const char* inputKind( PartInput::Kind k ) { return k == PartInput::Kind::Notes ? "notes" : k == PartInput::Kind::Audio ? "audio" : k == PartInput::Kind::Bus ? "bus" : "none"; }
        // A chain's entries: node IDs, and {"split":id} for a split.
        std::string chainJson( const std::vector<NodeId>& entries )
        {
            std::vector<std::string> chain;
            for( const auto n : entries ) chain.push_back(isSplit(n) ? "{\"split\":" + std::to_string(n & ~splitMark) + '}' : std::to_string(n));
            return join(chain);
        }
        std::string splitsJson( const std::vector<Split>& splits )
        {
            std::vector<std::string> out;
            for( const auto& s : splits )
            {
                std::vector<std::string> lanes;
                for( const auto& l : s.lanes )
                    lanes.push_back("{\"chain\":" + chainJson(l.chain) + ",\"zones\":" + zonesJson(l.zones) + ",\"level\":" + encode(l.level) + ",\"pan\":" + encode(l.pan) +
                        ",\"mute\":" + (l.mute ? "true" : "false") + ",\"solo\":" + (l.solo ? "true" : "false") + ",\"port\":" + std::to_string(l.port) + '}');
                out.push_back("{\"id\":" + std::to_string(s.id) + ",\"kind\":\"" + splitKinds[size_t(s.kind)] + "\",\"splitter\":" + std::to_string(s.splitter) +
                    ",\"joiner\":" + std::to_string(s.joiner) + ",\"lanes\":" + join(lanes) + '}');
            }
            return join(out);
        }
        ChainPlace placeFrom( Value p )
        {
            ChainPlace place;
            if( member(p,"split") ) place.split = integer(member(p,"split"));
            if( member(p,"lane") ) place.lane = integer(member(p,"lane"));
            return place;
        }
        // RFC 0033: a key's root and its scale's pitch classes above the root, with the scale's
        // name when it is one of the pads' scales (padScales), else null.
        std::string keyJson( const MusicalKey& k )
        {
            std::vector<int> steps; std::vector<std::string> text;
            for( int i = 0; i < 12; ++i ) if( k.scale >> i & 1 ) { steps.push_back(i); text.push_back(std::to_string(i)); }
            std::string name;
            for( const auto& [n, s] : padScales() ) if( s == steps ) name = n;
            return "{\"root\":" + std::to_string(k.root) + ",\"scale\":" + join(text) + ",\"name\":" + (name.empty() ? std::string("null") : quote(name)) + '}';
        }
        // A scale is a name from padScales, or pitch classes above the root (0 included).
        MusicalKey keyFrom( Value v )
        {
            fields(v,{"root","scale"});
            MusicalKey k{uint8_t(integer(member(v,"root"),11)),0};
            const auto scale = member(v,"scale");
            if( scale && scale->type == json_type_string )
            {
                const auto name = string(scale);
                const auto& scales = padScales();
                const auto found = std::find_if(scales.begin(),scales.end(),[&](const auto& s){ return s.first == name; });
                if( found == scales.end() ) invalid("Unknown scale");
                for( int i : found->second ) k.scale |= uint16_t(1u << i);
            }
            else for( auto s : array(scale,12) ) k.scale |= uint16_t(1u << integer(s,11));
            if( !k.valid() ) invalid("A scale holds its root, 0");
            return k;
        }

        std::string partJson( const Part& p )
        {
            const auto chain = chainJson(p.chain);
            return "{\"id\":" + std::to_string(p.id) + ",\"name\":" + quote(p.name) + ",\"input\":{\"kind\":\"" + inputKind(p.input.kind) +
                "\",\"port\":" + std::to_string(p.input.port) + ",\"zones\":" + zonesJson(p.input.zones) + ",\"devices\":" + devicesJson(p.input.devices) + ",\"maxNotes\":" + std::to_string(p.input.maxNotes) + ",\"reserve\":" + std::to_string(p.input.reserve) + ",\"priority\":" + std::to_string(p.input.priority) + ",\"receive\":" + pedalsJson(p.input.pedals,p.input.functions) + "},\"chain\":" + chain + ",\"splits\":" + splitsJson(p.splits) + ",\"output\":" + std::to_string(p.output) +
                ",\"level\":" + encode(p.level) + ",\"pan\":" + encode(p.pan) + ",\"mute\":" + (p.mute ? "true" : "false") + ",\"solo\":" + (p.solo ? "true" : "false") + ",\"bus\":" + std::to_string(p.bus) + ",\"sends\":" + [&]{ std::vector<std::string> v; for( const auto& s : p.sends ) v.push_back("{\"bus\":" + std::to_string(s.bus) + ",\"level\":" + encode(s.level) + '}'); return join(v); }()
                + ",\"midiOut\":{\"devices\":" + devicesJson(p.midiOut.devices) + ",\"channel\":" + std::to_string(p.midiOut.channel) + '}'
                + ",\"key\":" + (p.key ? keyJson(*p.key) : std::string("null"))
                + ",\"from\":" + (p.from.sound.empty() ? std::string("null") : "{\"sound\":" + quote(p.from.sound) + ",\"revision\":" + quote(p.from.revision) + ",\"name\":" + quote(p.from.name) + ",\"modified\":" + (p.from.modified ? "true" : "false") + '}') + '}';
        }

        // App permissions (RFC 0022, RFC 0026's by namespace): bit i is permissionNames[i].
        constexpr std::array<std::string_view,10> permissionNames{"play","edit","library","system","controls","midi","audio","background","network","files"};
        enum : uint32_t { Any = 0, Play = 1, Edit = 2, Library = 4, System = 8 };
        // What an app's connection needs for each method, and each topic it subscribes to (by the
        // topic's name, which no method shares): any one of these bits, Any for every app. Not
        // here: refused to apps, whatever they were granted. Reading what plays (the graph, its
        // values, the transport) takes Play or Edit.
        const std::map<std::string_view,uint32_t>& appGrants()
        {
            static const std::map<std::string_view,uint32_t> table{
                {"session.hello",Any},{"session.status",Any},{"subscribe",Any},{"unsubscribe",Any},{"hardware.capabilities",Any},{"audio.devices",Any},{"status",Any},
                {"apps.connect",Any},{"apps.request",Any},{"apps.answer",Any},{"apps.pong",Any},{"memory.reserve",Any},{"memory.unreserve",Any},
                {"notes.send",Play},{"notes.controller",Play},{"notes.panic",Play},{"transport.set",Play},{"scenes.select",Play},{"controls.set",Play},{"pads.play",Play},{"pads.pressure",Play},
                {"transport.get",Play|Edit},{"graph.get",Play|Edit},{"params.list",Play|Edit},{"params.get",Play|Edit},{"params.text",Play|Edit},{"widgets.data",Play|Edit},{"pads.get",Play|Edit},
                {"assignments.get",Play|Edit},{"assignments.link",Edit},{"assignments.latch",Edit},{"assignments.reset",Edit},{"assignments.takeUp",Edit},{"assignments.controls",Play|Edit},{"input.get",Play|Edit},{"input.set",Edit},{"harmony.get",Play|Edit},{"parts.meters",Play|Edit},{"wires.meters",Play|Edit},{"sounds.get",Play|Edit},{"effects.resources",Play|Edit},
                {"state.info",Play|Edit},{"window.info",Play|Edit},{"presets.list",Play|Edit},{"properties.list",Play|Edit},{"properties.get",Play|Edit},
                {"transport",Play|Edit},{"params.changed",Play|Edit},{"graph.changed",Play|Edit},{"controls.changed",Play|Edit},
                {"graph.add",Edit},{"graph.remove",Edit},{"graph.replace",Edit},{"graph.connect",Edit},{"graph.disconnect",Edit},{"graph.map",Edit},{"graph.unmap",Edit},
                {"graph.commit",Edit},{"graph.enable",Edit},{"graph.offMode",Edit},{"graph.role",Edit},{"master.set",Edit},{"effects.create",Edit},{"instruments.share",Edit},{"harmony.set",Edit},
                {"params.set",Edit},{"params.gesture",Edit},{"properties.set",Edit},{"properties.request",Edit},{"state.save",Edit},{"window.show",Edit},
                {"sounds.prepare",Edit},{"sounds.select",Edit},{"sounds.discard",Edit},{"pads.set",Edit},{"assignments.set",Edit},
                {"edit.undo",Edit},{"edit.redo",Edit},{"edit.history",Edit},
                {"parts.add",Edit},{"parts.remove",Edit},{"parts.insert",Edit},{"parts.removeNode",Edit},{"parts.move",Edit},{"parts.addSplit",Edit},{"parts.removeSplit",Edit},
                {"parts.addLane",Edit},{"parts.removeLane",Edit},{"parts.lane",Edit},{"parts.input",Edit},{"parts.output",Edit},{"parts.send",Edit},{"parts.level",Edit},
                {"parts.name",Edit},{"parts.useVersion",Edit},{"parts.solo",Edit},{"parts.pan",Edit},{"parts.midiOut",Edit},{"parts.saveSound",Edit},{"parts.loadSound",Edit},{"parts.fromSound",Edit},
                {"wires.connect",Edit},{"wires.disconnect",Edit},{"wires.enable",Edit},{"wires.mix",Edit},{"wires.zones",Edit},
                {"scenes.add",Edit},{"scenes.store",Edit},{"scenes.remove",Edit},{"scenes.name",Edit},{"scenes.scope",Edit},{"scenes.transition",Edit},{"scenes.tempo",Edit},{"scenes.untouched",Edit},
                {"controls.add",Edit},{"controls.remove",Edit},{"controls.name",Edit},{"controls.targets",Edit},{"controls.source",Edit},
                {"library.query",Library},{"library.favorite",Library},{"library.tag",Library},{"library.edit",Library},{"library.copy",Library},{"library.export",Library},{"library.exportLibrary",Library},{"setlists.get",Library},{"library.types",Library},{"library.folders",Library},{"library.addFolder",Library},{"library.removeFolder",Library},{"setlists.save",Library},
                {"library.rescan",Library},{"library.contents",Library},{"library.install",Library},{"library.libraries",Library},{"library.uninstall",Library},
                {"library.delete",Library},{"library.save",Library},{"library.load",Library},
                {"versions.plan",Library},{"versions.move",Library},{"versions.job",Library},{"versions.moves",Library},{"versions.undo",Library},{"versions.forget",Library},
                {"performance.save",Library},{"performance.load",Library},{"performance.reload",Library},{"performance.prepare",Library},{"performance.warmth",Library},{"performance.export",Library},{"performance.info",Library},
                {"performance.setInfo",Library},{"performance.contents",Library},{"performance.import",Library},{"budget.estimate",Library},
                {"audition.start",Library},{"audition.stop",Library},{"audition.switch",Library},{"audition.get",Library},
                {"assets.register",Library},{"assets.import",Library},{"assets.libraries",Library},{"assets.uninstall",Library},{"assets.collect",Library},{"assets.items",Library},{"assets.chosen",Library},{"assets.choose",Edit},
                {"record.start",Library},{"record.stop",Library},{"record.retro",Library},{"record.get",Library},{"record.takes",Library},{"record.delete",Library},
                {"record.rename",Library},{"record.play",Library},{"record.storage",Library},{"record.export",Library},{"record.exportJob",Library},{"record.exportCancel",Library},{"record",Library},
                {"packages.list",System},{"packages.findItem",System},{"packages.install",System},{"packages.addPart",System},{"packages.removePart",System},{"packages.job",System},{"packages.cancel",System},{"packages.installed",System},{"packages.removal",System},{"packages.uninstall",System},{"packages.preinstalled",System},{"packages.repositories",System},{"packages.addRepository",System},
                {"packages.removeRepository",System},{"packages.enableRepository",System},{"packages.setDeviceRepositories",System},
                {"trust.list",System},{"trust.set",System},{"trust.remove",System},{"keys.list",System},{"keys.make",System},
                {"plugins.list",System},{"plugins.remove",System},{"plugins.addBuild",System},{"plugins.keep",System},{"plugins.removeUnused",System},
                {"controllers.get",Play|Edit|System},{"controllers",Play|Edit|System},{"controllers.set",System},{"controllers.view",System},{"panel.lamps",System},{"system.rolandNextBoot",System},{"midi.ignore",System},
                {"controllers.inputs",System},{"controllers.choose",System},{"controllers.ignore",System},{"controllers.sceneSelect",System},
                {"engine.attach",System},{"engine.release",System},{"budget.set",System},{"budget.forget",System},{"performance.reopen",System},{"audio.set",System},
                {"memory.alwaysAvailable",System},{"memory.launch",System},{"memory.closed",System},{"apps.front",System},{"apps.started",System},{"apps.failed",System},{"apps.removeData",System},{"memory.lock",System},{"memory.letGo",System},{"memory.unlock",System},{"memory.shell",System},{"memory.state",System},{"memory.release",System},{"engine.timing",System},
                {"settings.keepTempo",Edit}};
            return table;
        }
        // RFC 0052's missingItems: each {type, id, sha256}.
        std::string itemRefsJson( const std::vector<Control::ItemRef>& list )
        {
            std::vector<std::string> out;
            for( const auto& r : list ) out.push_back("{\"type\":" + quote(r.type) + ",\"id\":" + quote(r.id) + ",\"sha256\":" + quote(r.sha256) + '}');
            return join(out);
        }
        // Who signed a build or an app, as library.contents, library.install and packages.job say it; an app's with its ID, the
        // permissions it asks for and those the newest version here was granted (null for a first install), for the install prompt.
        std::string signerJson( const Control::Signer& s )
        {
            auto list = [](const std::vector<std::string>& v){ std::vector<std::string> out; for( const auto& x : v ) out.push_back(quote(x)); return join(out); };
            return "{\"kind\":" + quote(s.kind) + ",\"name\":" + quote(s.name) + ",\"version\":" + quote(s.version) + ",\"platform\":" + quote(s.platform) +
                   ",\"status\":" + quote(s.status) + ",\"key\":" + quote(s.key) + ",\"keyName\":" + quote(s.keyName) + ",\"publicKey\":" + quote(s.publicKey) +
                   (s.kind == "app" ? ",\"id\":" + quote(s.id) + ",\"permissions\":" + list(s.permissions) + ",\"granted\":" + (s.granted ? list(*s.granted) : std::string("null")) : std::string()) + '}';
        }
        // An install's `grant` (#710): what the person confirmed in the install prompt, by app ID: {version, key, permissions},
        // the version and signing key (publicKey, "" when unsigned) the prompt showed.
        std::map<std::string,Control::AppConsent> grantOf( Value p )
        {
            std::map<std::string,Control::AppConsent> out;
            const auto g = member(p,"grant");
            if( !g ) return out;
            if( g->type != json_type_object ) invalid("grant is an object of {version, key, permissions} by app ID");
            size_t n = 0;
            for( auto* e = static_cast<const json_object_s*>(g->payload)->start; e; e = e->next )
            {
                if( ++n > 64 ) invalid("grant names at most 64 apps");
                fields(e->value,{"version","key","permissions"});
                auto& yes = out[std::string(e->name->string,e->name->string_size)];
                yes.version = std::string(string(member(e->value,"version")));
                yes.key = std::string(string(member(e->value,"key")));
                auto& list = yes.permissions;
                for( auto x : array(member(e->value,"permissions"),16,0) )
                {
                    const std::string name(string(x));
                    if( std::find(permissionNames.begin(),permissionNames.end(),name) == permissionNames.end() ) throw Failure{ -32602, "grant names an unknown permission: " + name };
                    list.push_back(name);
                }
            }
            return out;
        }
        [[noreturn]] void refuse( std::string_view method, uint32_t needs )
        {
            std::string names, list;
            for( size_t i = 0; i < permissionNames.size(); ++i )
                if( needs >> i & 1 ) { names += (names.empty() ? "" : " or ") + std::string(permissionNames[i]); list += (list.empty() ? "" : ",") + quote(permissionNames[i]); }
            throw Failure{ -32008, std::string(method) + " needs the " + names + " permission", "{\"permissions\":[" + list + "]}" };
        }
        // An app's call checked against its grants (above) before it runs. A path on the engine's
        // filesystem, by the field holding one, is refused too (RFC 0022: an app names what the
        // store holds), but a folder in the library's own (library.query's paths) to those reading
        // a Performance, and a repository's web address.
        void permitted( Control& c, uint32_t granted, std::string_view method, Value p )
        {
            const auto& table = appGrants();
            const auto rule = table.find(method);
            if( rule == table.end() ) throw Failure{ -32008, std::string(method) + " is not open to apps", R"({"permissions":[]})" };
            if( rule->second && !(rule->second & granted) ) refuse(method,rule->second);
            // Only the person confirms what an app may do (#710), through the trusted client: an app never gives itself a grant.
            if( (method == "library.install" || method == "packages.install" || method == "packages.addPart") && member(p,"grant") )
                throw Failure{ -32008, std::string(method) + " takes no grant from an app: only the person confirms what an app may do", R"({"permissions":[]})" };
            if( const auto topics = member(p,"topics"); method == "subscribe" && topics && topics->type == json_type_array )
                for( auto* e = static_cast<const json_array_s*>(topics->payload)->start; e; e = e->next )
                    if( const auto topic = e->value->type == json_type_string ? table.find(string(e->value)) : table.end(); topic != table.end() && topic->second && !(topic->second & granted) )
                        refuse(topic->first,topic->second);
            static const std::map<std::string_view,std::string_view> paths{
                {"performance.save","directory"},{"performance.load","directory"},{"performance.prepare","directory"},{"performance.warmth","directories"},{"budget.estimate","directory"},
                {"performance.contents","directory"},{"performance.import","directory"},{"performance.export","file"},{"library.export","file"},{"library.exportLibrary","file"},{"library.addFolder","folder"},{"library.removeFolder","folder"},{"record.export","folder"},
                {"library.contents","file"},{"library.install","file"},{"plugins.addBuild","path"},{"assets.register","folder"},{"assets.import","file"},
                {"state.save","directory"},{"sounds.prepare","state"},{"graph.add","path"},{"graph.replace","path"},
                {"packages.list","source"},{"packages.install","source"},{"packages.addRepository","address"}};
            const auto field = paths.find(method);
            const auto v = field == paths.end() ? nullptr : member(p,method=="performance.prepare" && member(p,"directories") ? "directories" : field->second);
            const auto text = v && v->type == json_type_string ? std::string(string(v)) : std::string();
            // A list of folders (performance.prepare's `directories`, performance.warmth's, issue 475):
            // each is read, so each must be in the library's own storage, as the single `directory` is.
            std::vector<std::string> listed;
            if(v && v->type == json_type_array)for(auto e:array(v,64))if(e->type==json_type_string)listed.emplace_back(string(e));
            const bool reads = method == "performance.load" || method == "performance.prepare" || method == "performance.warmth" || method == "budget.estimate" || method == "performance.contents" || method == "performance.import";
            const bool web = method.starts_with("packages.") && (text.starts_with("https://") || text.starts_with("http://"));
            const auto preset = method == "sounds.prepare" ? member(p,"preset") : nullptr; // a preset's URI may name a file
            const auto type = method == "properties.set" ? member(member(p,"value"),"type") : nullptr;
            // packages.setDeviceRepositories names its repositories in a list: each address a web one, never a folder's path.
            bool folderRepository = false;
            if( method == "packages.setDeviceRepositories" )
                if( const auto list = member(p,"repositories"); list && list->type == json_type_array )
                    for( auto e : array(list,64,0) )
                        if( const auto a = e->type == json_type_object ? member(e,"address") : nullptr; a && (a->type != json_type_string || !(string(a).starts_with("https://") || string(a).starts_with("http://"))) )
                            folderRepository = true;
            const bool inLibrary = v && v->type == json_type_array
                ? std::all_of(listed.begin(),listed.end(),[&](const auto& m){return c.inLibrary(m);})
                : reads && c.inLibrary(text);
            if( (v && !web && !inLibrary) || preset || folderRepository || (type && type->type == json_type_string && string(type) == "path") )
                throw Failure{ -32008, std::string(method) + " takes no file path from an app", R"({"permissions":[]})" };
            // Replacing what is installed (an older version, an unsigned library) is the user's own choice, never an app's.
            if( const auto replace = method == "packages.install" ? member(p,"replace") : nullptr; replace && replace->type == json_type_true )
                throw Failure{ -32008, "packages.install takes no replace from an app: replacing what is installed is the user's choice", R"({"permissions":[]})" };
        }

        std::string invoke( Control& c, JsonRpc& client, std::string_view method, Value p )
        {
            if( const auto granted = client.permissions() ) permitted(c,*granted,method,p);
            if( method == "session.hello" )
            {
                fields(p, {});
                return R"({"protocolVersion":1,"server":"oscairn","capabilities":["performance.save","performance.load","performance.reload","performance.prepare","performance.warmth","performance.reopen","performance.export","budget.set","budget.forget","budget.estimate","performance.info","performance.setInfo","library.query","library.favorite","library.tag","library.edit","library.copy","library.export","library.exportLibrary","setlists.get","setlists.save","library.types","library.folders","library.addFolder","library.removeFolder","audition.start","audition.stop","audition.switch","audition.get","record.start","record.stop","record.get","record.takes","library.rescan","library.contents","library.install","library.libraries","library.uninstall","library.delete","library.save","library.load","parts.saveSound","parts.loadSound","parts.fromSound","performance.contents","performance.import","state.info","state.save","window.info","window.show","presets.list","properties.list","properties.get","properties.set","properties.request","sounds.get","sounds.prepare","sounds.select","sounds.discard","sounds.presets","assets.register","assets.import","assets.libraries","assets.uninstall","assets.collect","session.status","engine.attach","engine.release","engine.timing","params.list","params.get","params.set","params.text","params.gesture","graph.audio-routing","graph.get","graph.add","effects.create","effects.resources","instruments.share","graph.remove","graph.replace","graph.connect","graph.disconnect","graph.map","graph.unmap","graph.commit","graph.offMode","parts.add","parts.remove","parts.insert","parts.removeNode","parts.move","parts.addSplit","parts.removeSplit","parts.addLane","parts.removeLane","parts.lane","parts.input","parts.output","parts.send","parts.level","parts.name","parts.solo","parts.pan","master.set","graph.role","parts.meters","wires.meters","edit.undo","edit.redo","edit.history","wires.connect","wires.disconnect","wires.enable","graph.enable","wires.mix","wires.zones","scenes.add","scenes.store","scenes.select","scenes.remove","scenes.name","scenes.scope","scenes.transition","scenes.tempo","scenes.untouched","controls.add","controls.remove","controls.name","controls.targets","controls.source","controls.set","subscribe","unsubscribe","transport.get","transport.set","notes.send","notes.controller","notes.panic","midi.ignore","controllers.set","controllers.view","controllers.get","controllers.inputs","controllers.choose","controllers.ignore","controllers.sceneSelect","pads.get","pads.set","pads.play","pads.pressure","assignments.get","assignments.set","assignments.link","assignments.latch","assignments.reset","assignments.takeUp","assignments.controls","input.get","input.set","parts.midiOut","trust.list","trust.set","trust.remove","packages.list","packages.findItem","packages.install","packages.addPart","packages.removePart","packages.job","packages.cancel","packages.installed","packages.removal","packages.uninstall","packages.preinstalled","packages.repositories","packages.addRepository","packages.removeRepository","packages.enableRepository","packages.setDeviceRepositories","keys.list","keys.make","memory.release","record.retro","record.delete","record.rename","record.play","record.storage","record.export","record.exportJob","record.exportCancel","harmony.get","harmony.set","hardware.capabilities","audio.devices","audio.set","panel.lamps","settings.keepTempo","system.rolandNextBoot"],"limits":{"messageBytes":65536,"depth":32,"batch":64,"parameterChanges":128}})";
            }
            if( method == "engine.attach" || method == "engine.release" )
            {
                fields(p,{});
                if( method == "engine.attach" ) client.attach(); else client.release();
                return R"({"accepted":true})";
            }
            // An updated app's first start, as its host saw it (RFC 0022, "Packaging"): the earlier versions go, or this one does.
            if( method == "apps.started" || method == "apps.failed" || method == "apps.removeData" )
            {
                if( method == "apps.removeData" ) fields(p,{"app"}); else fields(p,{"app","version"});
                auto plain = [&]( const char* field ) {
                    const std::string v( string(member(p,field)) );
                    if( v.empty() || v.size() > 64 || !std::isalnum(static_cast<unsigned char>(v.front())) || v.back() == '.' ||
                        !std::all_of(v.begin(),v.end(),[](char ch){ return std::isalnum(static_cast<unsigned char>(ch)) || ch == '.' || ch == '-' || ch == '_'; }) )
                        invalid("An app's ID and version are 1 to 64 letters, digits, dots, hyphens and underscores, beginning with a letter or digit and not ending in a dot");
                    return v;
                };
                const auto app = plain("app");
                if( method == "apps.removeData" ) { try{ c.removeAppData(app); return R"({"removed":true})"; } catch( const std::exception& e ) { throw Failure{-32005,e.what()}; } }
                const auto version = plain("version");
                try{ return "{\"version\":" + quote(method == "apps.started" ? c.appStarted(app,version) : c.appFailed(app,version)) + '}'; }
                catch( const std::exception& e ) { throw Failure{-32005,e.what()}; }
            }
            // Apps (RFC 0022): connections for apps, and requests and answers between them, which
            // the transport relays to the connection they are for.
            if( method.starts_with("apps.") && client.apps() )
            {
                auto* relay = client.apps();
                auto name = [&]( const char* field ) {
                    const std::string v( string(member(p,field)) );
                    if( v.empty() || v.size() > 128 || !std::all_of(v.begin(),v.end(),[](char ch){ return std::isalnum(static_cast<unsigned char>(ch)) || ch == '.' || ch == '-' || ch == '_'; }) )
                        invalid("An app or action is named with 1 to 128 letters, digits, dots, hyphens and underscores");
                    return v;
                };
                // An app's ID, which its host makes its data folder, log and cgroup of: the package rule (plain_id), so
                // never `.`, `..` or a hidden name.
                auto appId = [&] {
                    auto v = name("app");
                    if( v.size() > 64 || !std::isalnum(static_cast<unsigned char>(v.front())) || v.back() == '.' )
                        invalid("An app's ID is 1 to 64 letters, digits, dots, hyphens and underscores, beginning with a letter or digit and not ending in a dot");
                    return v;
                };
                auto text = [&]( const char* field ) {
                    if( !member(p,field) ) return std::string();
                    std::string v( string(member(p,field)) );
                    if( v.size() > 16384 ) invalid("An argument or result is at most 16 KiB");
                    return v;
                };
                if( method == "apps.front" ) { fields(p,{"app"}); c.appFront(appId()); return R"({"front":true})"; }
                if( method == "apps.connect" )
                {
                    fields(p,{"app","permissions"});
                    std::optional<uint32_t> permissions;
                    if( member(p,"permissions") ) permissions = 0;
                    if( permissions )
                        for( auto v : array(member(p,"permissions"),permissionNames.size(),0) )
                        {
                            const auto at = std::find(permissionNames.begin(),permissionNames.end(),string(v));
                            if( at == permissionNames.end() ) invalid("Unknown permission");
                            *permissions |= 1u << (at - permissionNames.begin());
                        }
                    return relay->connect(client,member(p,"app") ? appId() : std::string(),permissions);
                }
                if( method == "apps.request" ) { fields(p,{"app","action","argument"}); return relay->request(client,member(p,"app") ? appId() : std::string(),name("action"),text("argument")); }
                if( method == "apps.answer" ) { fields(p,{"request","result"}); return relay->answer(client,integer(member(p,"request")),text("result")); }
                if( method == "apps.pong" ) { fields(p,{"ping"}); return relay->pong(client,integer(member(p,"ping"))); }
            }
            if( method == "subscribe" || method == "unsubscribe" )
            {
                fields(p,{"topics","allChanges"});
                const auto topics = array(member(p,"topics"),7);
                const bool all = member(p,"allChanges") ? boolean(member(p,"allChanges")) : false;
                for( auto topic : topics )
                    if( string(topic) != "params.changed" && string(topic) != "transport" && string(topic) != "graph.changed" && string(topic) != "status" && string(topic) != "record" && string(topic) != "controllers" && string(topic) != "controls.changed" )
                        invalid("Unknown subscription topic");
                for( auto topic : topics ) client.subscription(string(topic),method == "subscribe",all);
                return R"({"accepted":true})";
            }
            if(method=="performance.save" || method=="performance.load") {
                if(method=="performance.save")fields(p,{"directory"});else fields(p,{"directory","fresh"});const auto directory=std::string(string(member(p,"directory")));
                try{if(method=="performance.save")c.savePerformance(directory);else c.loadPerformance(directory,member(p,"fresh") && boolean(member(p,"fresh")));}
                catch(const std::exception& e){throw Failure{-32005,e.what()};}
                return method=="performance.save"?R"({"saved":true})":R"({"loaded":true})";
            }
            if(method=="performance.reload") {
                fields(p,{});
                try{c.reloadPerformance();}
                catch(const std::exception& e){throw Failure{-32005,e.what()};}
                return R"({"reloaded":true})";
            }
            if(method=="performance.prepare") {
                // A single `directory` (as before) or a `directories` list (issue 475), nearest first.
                fields(p,{"directory","directories"});
                try{
                    if(member(p,"directories")){
                        std::vector<std::string> dirs;for(auto d:array(member(p,"directories"),64))dirs.push_back(std::string(string(d)));
                        const auto held=c.preparePerformances(dirs);
                        std::string out="{\"prepared\":"+(held.empty()?std::string("false"):held.front()?"true":"false")+",\"held\":[";
                        for(size_t i=0;i<held.size();++i){if(i)out+=',';out+=held[i]?"true":"false";}
                        return out+"]}";
                    }
                    return c.preparePerformance(member(p,"directory")?std::string(string(member(p,"directory"))):std::string())?R"({"prepared":true})":R"({"prepared":false})";
                }
                catch(const std::exception& e){throw Failure{-32005,e.what()};}
            }
            if(method=="performance.warmth") {
                fields(p,{"directories"});
                std::vector<std::string> dirs;for(auto d:array(member(p,"directories"),64))dirs.push_back(std::string(string(d)));
                const auto warm=c.performanceWarmth(dirs);
                std::string out="{\"warm\":[";
                for(size_t i=0;i<warm.size();++i){if(i)out+=',';out+=warm[i]?"true":"false";}
                return out+"]}";
            }
            // Resource budgets (RFC 0025).
            if(method=="budget.set") {
                fields(p,{"cpu","memory","device","system","floor","margin","available","appCap"});
                Control::Budget b;b.cpu=number(member(p,"cpu"));if(member(p,"memory"))b.memory=bytes(member(p,"memory"));
                for(auto [key,to]:{std::pair{"device",&b.device},{"system",&b.system},{"floor",&b.floor},{"margin",&b.margin},{"available",&b.available},{"appCap",&b.appCap}})if(member(p,key))*to=bytes(member(p,key));
                try{c.setBudget(b);}catch(const std::invalid_argument& e){throw Failure{-32602,e.what()};}
                return R"({"accepted":true})";
            }
            // Memory classes (RFC 0025): apps' reservations and launches.
            auto appMemory=[&](Value v){fields(v,{"app","reserve","dropNext"});return Control::AppMemory{std::string(string(member(v,"app"))),bytes(member(v,"reserve"))};};
            auto appList=[&](const std::vector<Control::AppMemory>& apps,bool state=false){std::vector<std::string> out;for(const auto& a:apps)out.push_back("{\"app\":"+quote(a.app)+",\"reserve\":"+std::to_string(a.reserve)+(state?",\"reason\":"+quote(a.reason)+",\"locked\":"+(a.locked?"true":"false"):std::string())+'}');return join(out);};
            if(method=="memory.alwaysAvailable") {
                fields(p,{"apps"});std::vector<Control::AppMemory> apps;for(auto a:array(member(p,"apps"),64))apps.push_back(appMemory(a));
                try{c.setAlwaysAvailable(apps);}catch(const std::invalid_argument& e){throw Failure{-32005,e.what()};}
                return R"({"accepted":true})";
            }
            if(method=="memory.launch") {
                const auto app=appMemory(p);Control::Launch l;
                try{l=c.launchApp(app,member(p,"dropNext") && boolean(member(p,"dropNext")));}catch(const std::invalid_argument& e){throw Failure{-32602,e.what()};}
                if(l.admitted)client.launched(app.app,true);
                return std::string("{\"admitted\":")+(l.admitted?"true":"false")+",\"offerNext\":"+(l.offerNext?"true":"false")+",\"reason\":"+quote(l.reason)+'}';
            }
            // Issue 360: an app reserves itself (reason: what it is doing) and ends it; the player's lock is the shell's or the UI's.
            if(method=="memory.reserve" || method=="memory.unreserve") {
                const bool end=method=="memory.unreserve";
                if(end)fields(p,{"app"});else fields(p,{"app","reason"});
                std::string app=client.app();
                if(member(p,"app")){const std::string named(string(member(p,"app")));if(!app.empty() && named!=app)throw Failure{-32008,"An app reserves only itself"};app=named;}
                if(app.empty())throw Failure{-32602,"memory.reserve names the app"};
                try{c.reserveApp(app,end?std::string():std::string(string(member(p,"reason"))));}catch(const std::invalid_argument& e){throw Failure{-32005,e.what()};}
                return end?R"({"ended":true})":R"({"reserved":true})";
            }
            if(method=="memory.lock" || method=="memory.unlock") {
                fields(p,{"app"});
                try{c.lockApp(std::string(string(member(p,"app"))),method=="memory.lock");}catch(const std::invalid_argument& e){throw Failure{-32005,e.what()};}
                return method=="memory.lock"?R"({"locked":true})":R"({"locked":false})";
            }
            if(method=="memory.letGo") {
                fields(p,{"app","force"});
                try{c.letGoApp(std::string(string(member(p,"app"))),member(p,"force") && boolean(member(p,"force")));}catch(const std::invalid_argument& e){throw Failure{-32005,e.what()};}
                return R"({"letGo":true})";
            }
            if(method=="memory.shell") {
                fields(p,{"bytes"});
                try{c.setShellMemory(bytes(member(p,"bytes")));}catch(const std::invalid_argument& e){throw Failure{-32005,e.what()};}
                return R"({"accepted":true})";
            }
            if(method=="memory.closed") {fields(p,{"app"});const std::string app(string(member(p,"app")));c.appClosed(app);client.launched(app,false);return R"({"closed":true})";}
            if(method=="engine.timing") {
                fields(p,{"reset"});const auto t=c.engineTiming(member(p,"reset") && boolean(member(p,"reset")));
                auto histogram=[](const Histogram& h){std::string b;for(auto n:h.counts)b+=(b.empty()?"":",")+std::to_string(n);
                    return "{\"count\":"+std::to_string(h.count())+",\"max\":"+encode(double(h.maxNs)/1e3)+",\"maxAt\":"+encode(double(h.maxAt)/1e9)+",\"maxCpu\":"+encode(double(h.maxCpuNs)/1e3)+",\"buckets\":["+b+"]}";};
                auto snapshot=[&](const BlockTiming::Snapshot& s){return "{\"seconds\":"+encode(s.seconds)+",\"steady\":"+histogram(s.steady)+",\"startup\":"+histogram(s.startup)+'}';};
                std::string bounds,workers;
                for(size_t i=0;i+1<Histogram::buckets;++i)bounds+=(bounds.empty()?"":",")+std::to_string(Histogram::upperMicroseconds(i));
                for(const auto& w:t.workers)workers+=std::string(workers.empty()?"":",")+"{\"node\":"+std::to_string(w.node)+",\"name\":"+quote(w.name)+",\"roundTrip\":"+snapshot(w.roundTrip)+",\"allowance\":"+encode(w.allowance)+",\"late\":"+std::to_string(w.late)+",\"silent\":"+std::to_string(w.silent)+
                    ",\"collect\":"+snapshot(w.collect)+",\"wake\":"+snapshot(w.wake)+",\"run\":"+snapshot(w.run)+",\"busy\":"+std::to_string(w.busy)+",\"missPanics\":"+std::to_string(w.missPanics)+
                    ",\"minorFaults\":"+std::to_string(w.minorFaults)+",\"majorFaults\":"+std::to_string(w.majorFaults)+",\"cpu\":"+snapshot(w.cpu)+",\"involuntarySwitches\":"+std::to_string(w.involuntarySwitches)+",\"parts\":"+[&]{std::vector<std::string> q;for(const auto& x:w.parts)q.push_back(quote(x));return join(q);}()+
                    ",\"guard\":{\"limit\":"+encode(w.guard.limit)+",\"took\":"+encode(w.guard.took)+",\"faded\":"+std::to_string(w.guard.faded)+",\"fadedForTotal\":"+std::to_string(w.guard.fadedForTotal)+",\"choked\":"+std::to_string(w.guard.choked)+",\"fadedForLoss\":"+std::to_string(w.guard.fadedForLoss)+",\"lost\":"+std::to_string(w.guard.lost)+",\"fadedForDeadline\":"+std::to_string(w.guard.fadedForDeadline)+",\"unfit\":"+std::to_string(w.guard.unfit)+",\"importanceMismatch\":"+std::to_string(w.guard.importanceMismatch)+",\"heldOff\":"+std::to_string(w.guard.heldOff)+"},\"called\":"+std::to_string(w.called)+",\"rested\":"+std::to_string(w.rested)+",\"events\":"+std::to_string(w.events)+",\"mostEvents\":"+std::to_string(w.mostEvents)+",\"asleep\":"+(w.asleep?"true":"false")+",\"controlSilences\":"+std::to_string(w.controlSilences)+"}";
                std::vector<std::string> instances;
                auto texts=[&](const std::vector<std::string>& v){std::vector<std::string> q;for(const auto& x:v)q.push_back(quote(x));return join(q);};
                for(const auto& i:t.instances)instances.push_back("{\"plugin\":"+quote(i.plugin)+",\"memory\":"+std::to_string(i.memory)+",\"inUse\":"+(i.inUse?"true":"false")+",\"idle\":"+encode(i.idle)+
                    ",\"nodes\":"+texts(i.nodes)+",\"parts\":"+texts(i.parts)+",\"worker\":"+quote(i.worker)+'}');
                const auto& o=t.open;
                const auto open="{\"name\":"+quote(o.name)+",\"reused\":"+std::to_string(o.reused)+",\"loaded\":"+std::to_string(o.loaded)+",\"kept\":"+std::to_string(o.kept)+",\"total\":"+encode(o.total)+",\"read\":"+encode(o.read)+
                    ",\"load\":"+encode(o.load)+",\"restore\":"+encode(o.restore)+",\"reset\":"+encode(o.reset)+",\"save\":"+encode(o.save)+",\"beside\":"+encode(o.beside)+",\"publish\":"+encode(o.publish)+
                    ",\"callbackMax\":{\"read\":"+encode(o.callbackRead)+",\"publish\":"+encode(o.callbackPublish)+",\"after\":"+encode(o.callbackAfter)+"}}";
                return "{\"warmupBlocks\":"+std::to_string(BlockTiming::warmupBlocks)+",\"bucketBounds\":["+bounds+"],\"callback\":"+snapshot(t.callback)+
                    ",\"lateness\":"+snapshot(t.lateness)+",\"workers\":["+workers+"],\"instances\":"+join(instances)+",\"cores\":"+quote(t.cores)+",\"open\":"+open+"}";
            }
            if(method=="memory.state") {
                fields(p,{});const auto m=c.memoryState();
                std::vector<std::string> recent;for(const auto& a:m.recent)recent.push_back("{\"app\":"+quote(a.app)+",\"letGo\":"+(a.letGo?"true":"false")+'}');
                return "{\"device\":"+std::to_string(m.device)+",\"reserved\":"+std::to_string(m.reserved)+",\"share\":"+std::to_string(m.share)+",\"floor\":"+std::to_string(m.floor)+
                    ",\"margin\":"+std::to_string(m.margin)+",\"committed\":"+std::to_string(m.committed)+",\"opportunistic\":"+std::to_string(m.opportunistic)+
                    ",\"available\":"+std::to_string(m.available)+",\"systemAvailable\":"+std::to_string(m.systemAvailable)+",\"shell\":"+std::to_string(m.shell)+
                    ",\"running\":"+appList(m.running,true)+",\"alwaysAvailable\":"+appList(m.alwaysAvailable)+",\"recent\":"+join(recent)+",\"nextPrepared\":"+(m.nextPrepared?"true":"false")+",\"nextCommitted\":"+(m.nextCommitted?"true":"false")+'}';
            }
            if(method=="memory.release") {fields(p,{});const auto r=c.releaseResidents();return "{\"instances\":"+std::to_string(r.instances)+",\"bytes\":"+std::to_string(r.bytes)+'}';}
            if(method=="budget.forget") {fields(p,{});c.forgetMeasurements();return R"({"forgotten":true})";}
            if(method=="budget.estimate") {
                fields(p,{"directory"});
                Control::Estimate e;
                try{e=c.estimate(member(p,"directory")?std::string(string(member(p,"directory"))):std::string());}catch(const std::exception& x){throw Failure{-32005,x.what()};}
                std::vector<std::string> plugins;
                for(const auto& x:e.plugins)plugins.push_back("{\"name\":"+quote(x.name)+",\"plugin\":"+quote(x.plugin)+",\"cpu\":"+encode(x.cpu)+",\"memory\":"+std::to_string(x.memory)+",\"measured\":"+(x.measured&&!x.earlier?"true":"false")+",\"earlier\":"+(x.earlier?"true":"false")+'}');
                return "{\"cpu\":"+encode(e.cpu)+",\"memory\":"+std::to_string(e.memory)+",\"fits\":"+(e.fits?"true":"false")+",\"seamless\":"+(e.seamless?"true":"false")+",\"fades\":"+(e.fades?"true":"false")+
                    ",\"longest\":"+encode(e.longest)+",\"cores\":"+std::to_string(e.cores)+",\"uncertain\":"+(e.uncertain?"true":"false")+
                    ",\"budget\":{\"cpu\":"+encode(e.budget.cpu)+",\"memory\":"+std::to_string(e.budget.memory)+"},\"plugins\":"+join(plugins)+'}';
            }
            if(method=="performance.export") {
                fields(p,{"file","editedSounds","sign"});
                std::vector<std::string> notes;
                try{for(const auto& n:c.exportPerformance(std::string(string(member(p,"file"))),member(p,"editedSounds") && boolean(member(p,"editedSounds")),exportSigning(member(p,"sign"))))notes.push_back(quote(n));}
                catch(const std::exception& e){throw Failure{-32005,e.what()};}
                return "{\"exported\":true,\"notes\":"+join(notes)+'}';
            }
            if(method=="audition.start") {
                fields(p,{"id","part","versions"});
                std::vector<Control::Compared> versions;
                if(member(p,"versions"))for(auto v:array(member(p,"versions"),64)){fields(v,{"format","id","from","to"});
                    versions.push_back({std::string(string(member(v,"format"))),std::string(string(member(v,"id"))),std::string(string(member(v,"from"))),std::string(string(member(v,"to")))});}
                try{c.auditionStart(std::string(string(member(p,"id"))),member(p,"part")?integer(member(p,"part")):0,versions);}
                catch(const std::invalid_argument& e){throw Failure{-32602,e.what()};}
                catch(const std::exception& e){throw Failure{-32005,e.what()};}
                return R"({"accepted":true})";
            }
            if(method=="audition.stop") {
                fields(p,{"keep"});
                try{c.auditionStop(member(p,"keep") && boolean(member(p,"keep")));}catch(const std::exception& e){throw Failure{-32005,e.what()};}
                return R"({"accepted":true})";
            }
            if(method=="audition.switch") {
                fields(p,{"side"});const std::string side(string(member(p,"side")));
                try{c.auditionSwitch(side);}catch(const std::invalid_argument& e){throw Failure{-32602,e.what()};}
                catch(const std::exception& e){throw Failure{-32005,e.what()};}
                return "{\"side\":"+quote(side)+'}';
            }
            if(method=="audition.get") {
                fields(p,{});const auto a=c.audition();
                return "{\"id\":"+quote(a.id)+",\"kind\":"+quote(a.kind)+",\"part\":"+std::to_string(a.part)+'}';
            }
            // A Settings-level option (issue #471): keep the current tempo when switching
            // Performances. With `keep` it saves the choice; without one it answers it.
            if(method=="settings.keepTempo") {
                if(member(p,"keep")) {
                    fields(p,{"keep"});
                    c.setKeepTempo(boolean(member(p,"keep")));
                    return "{\"accepted\":true,\"keep\":" + std::string(c.keepTempo()?"true":"false") + "}";
                }
                fields(p,{});
                return std::string("{\"keep\":") + (c.keepTempo()?"true":"false") + "}";
            }
            // The system-wide scene select (issue #15): the control that selects scenes by value in every
            // Performance. With `control` it saves the choice (empty: none); without one it answers it.
            if(method=="controllers.sceneSelect") {
                const bool set=member(p,"control");
                if(set) {
                    fields(p,{"control"});
                    try { c.setSceneSelect(std::string(string(member(p,"control")))); }
                    catch(const std::invalid_argument& e) { throw Failure{-32003,e.what()}; }
                } else fields(p,{});
                return std::string("{")+(set?"\"accepted\":true,":"")+"\"control\":"+quote(c.sceneSelect())+'}';
            }
            // RFC 0020's capture as a setting (issue #19): capture.policy gives the device's
            // default and maximum; capture.buffer with `seconds` saves a choice (Off 0, 10, 15,
            // 30, 60 or up to the maximum) and arms its rings, without one answers the choice
            // saved in the engine's config and the memory each choice costs at this sample rate
            // and channel count.
            if(method=="capture.policy") {
                fields(p,{"default","max"});
                c.setCaptureBufferPolicy(number(member(p,"default")),number(member(p,"max")));
                return R"({"accepted":true})";
            }
            if(method=="capture.buffer") {
                if(member(p,"seconds")) {
                    fields(p,{"seconds"});
                    const double seconds=number(member(p,"seconds"));
                    try{c.setCaptureBuffer(seconds);}
                    catch(const std::length_error& e){throw Failure{-32007,e.what(),R"({"reason":"memory"})"};}
                    catch(const std::invalid_argument& e){throw Failure{-32602,e.what(),R"({"reason":"invalid"})"};} // before logic_error: it derives from it
                    catch(const std::logic_error& e){throw Failure{-32007,e.what(),R"({"reason":"busy"})"};}
                    return "{\"accepted\":true,\"seconds\":"+encode(seconds)+",\"memory\":"+std::to_string(c.captureBufferBytes(seconds))+'}';
                }
                fields(p,{});
                std::string choices,memory;
                for(const double s : c.captureBufferChoices()){
                    if(!choices.empty()){choices+=',';memory+=',';}
                    choices+="{\"seconds\":"+encode(s)+",\"memory\":"+std::to_string(c.captureBufferBytes(s))+'}';
                    memory+="\""+encode(s)+"\":"+std::to_string(c.captureBufferBytes(s));
                }
                return "{\"seconds\":"+encode(c.captureBuffer())+",\"default\":"+encode(c.captureBufferDefault())+",\"max\":"+encode(c.captureBufferMax())+",\"choices\":["+choices+"],\"memory\":{"+memory+"}}";
            }
            // RFC 0020: recording.
            if(method=="record.start" || method=="record.retro") {
                if(method=="record.start")fields(p,{"taps","name","from","until","keepGoing"});else fields(p,{"seconds","taps"});
                std::vector<Control::RecordTap> taps;
                if(member(p,"taps"))for(auto v:array(member(p,"taps"),256,0)){
                    fields(v,{"kind","port","part","node","fader"});
                    Control::RecordTap t;const auto kind=string(member(v,"kind"));
                    using K=Control::RecordTap::Kind;
                    if(kind=="output")t.kind=K::Output;else if(kind=="input")t.kind=K::Input;else if(kind=="part")t.kind=K::Part;
                    else if(kind=="node")t.kind=K::Node;else if(kind=="notes")t.kind=K::Notes;else invalid("Unknown tap kind");
                    if(member(v,"port"))t.port=integer(member(v,"port"));
                    if(member(v,"part"))t.part=integer(member(v,"part"));
                    if(member(v,"node"))t.node=node(c,member(v,"node"));
                    if(member(v,"fader")){const auto f=string(member(v,"fader"));if(f!="post" && f!="pre")invalid("fader is post or pre");t.preFader=f=="pre";}
                    taps.push_back(t);
                }
                const auto refused=[](const std::exception& e,const char* reason){return Failure{-32007,e.what(),std::string("{\"reason\":\"")+reason+"\"}"};};
                if(method=="record.retro"){
                    const auto seconds=number(member(p,"seconds"));
                    if(!(seconds>=0 && seconds<=3600))invalid("seconds is 0 to 3600");
                    try{c.recordRetro(seconds,taps);}
                    catch(const std::length_error& e){throw refused(e,"memory");}
                    catch(const std::invalid_argument& e){throw refused(e,"unknownTap");}
                    catch(const std::logic_error& e){throw refused(e,"busy");}
                    return R"({"accepted":true})";
                }
                // When (RFC 0020 step 3): from now, seconds ago or a bar line; for a length or until stopped.
                Control::RecordWhen when;using When=Control::RecordWhen;
                if(const auto f=member(p,"from")){
                    if(f->type==json_type_string){if(string(f)!="now")invalid(R"(from is "now", {"secondsAgo":s} or {"bar":"next"|"last"})");}
                    else{
                        fields(f,{"secondsAgo","bar"});
                        if(member(f,"secondsAgo")){when.from=When::From::SecondsAgo;when.seconds=number(member(f,"secondsAgo"));if(!(when.seconds>=0 && when.seconds<=3600))invalid("secondsAgo is 0 to 3600");}
                        else if(member(f,"bar")){const auto b=string(member(f,"bar"));if(b!="next" && b!="last")invalid("bar is next or last");when.from=b=="next"?When::From::NextBar:When::From::LastBar;}
                        else invalid(R"(from is "now", {"secondsAgo":s} or {"bar":"next"|"last"})");
                    }
                }
                if(const auto u=member(p,"until")){
                    if(u->type==json_type_string){if(string(u)!="stop")invalid(R"(until is "stop", {"bars":n} or {"seconds":s})");}
                    else{
                        fields(u,{"bars","seconds"});
                        if(member(u,"bars")){when.until=When::Until::Bars;when.length=number(member(u,"bars"));}
                        else if(member(u,"seconds")){when.until=When::Until::Seconds;when.length=number(member(u,"seconds"));}
                        else invalid(R"(until is "stop", {"bars":n} or {"seconds":s})");
                        if(!(when.length>0 && when.length<=86400))invalid("a take's length is more than 0 and at most a day");
                    }
                }
                if(member(p,"keepGoing"))when.keepGoing=boolean(member(p,"keepGoing"));
                // A capture from the past reads the retroactive rings; with the buffer Off (issue
                // #19) there are none, so the capture is refused with the reason it is off.
                if(when.from==When::From::SecondsAgo && c.recordRetroSeconds()==0)
                    throw Failure{-32007,"the capture buffer is off; set capture.buffer to a length first",R"({"reason":"off"})"};
                try{return "{\"take\":"+std::to_string(c.recordStart(taps,member(p,"name")?std::string(string(member(p,"name"))):std::string(),when))+'}';}
                catch(const std::out_of_range& e){throw refused(e,"retro");}
                catch(const std::invalid_argument& e){throw refused(e,"unknownTap");}
                catch(const std::logic_error& e){throw refused(e,"busy");}
                catch(const std::exception& e){throw refused(e,"drive");}
            }
            if(method=="record.stop") {
                fields(p,{"take"});
                try{c.recordStop(integer(member(p,"take")));}catch(const std::invalid_argument& e){throw Failure{-32602,e.what()};}
                return R"({"accepted":true})";
            }
            if(method=="record.get" || method=="record.takes") {
                fields(p,{});
                std::vector<std::string> takes;uint32_t recording=0;
                for(const auto& t:c.recordTakes()){
                    if(t.state=="recording")recording=t.take;
                    takes.push_back(takeJson(t));
                }
                return method=="record.get"?"{\"recording\":"+std::to_string(recording)+",\"retro\":{\"seconds\":"+encode(c.recordRetroSeconds())+"},\"takes\":"+join(takes)+'}':"{\"takes\":"+join(takes)+'}';
            }
            if(method=="record.delete" || method=="record.rename" || method=="record.play") {
                if(method=="record.rename")fields(p,{"take","name"});else fields(p,{"take"});
                const auto take=integer(member(p,"take"));
                try{
                    if(method=="record.delete")c.recordDelete(take);
                    else if(method=="record.rename")c.recordRename(take,std::string(string(member(p,"name"))));
                    else c.recordPlay(take);
                }
                catch(const std::length_error& e){throw Failure{-32007,e.what(),R"({"reason":"memory"})"};}
                catch(const std::invalid_argument& e){throw Failure{-32602,e.what()};}
                catch(const std::logic_error& e){throw Failure{-32007,e.what(),R"({"reason":"busy"})"};}
                catch(const std::exception& e){throw Failure{-32005,e.what()};}
                return R"({"accepted":true})";
            }
            if(method=="record.storage") {
                fields(p,{});
                std::error_code ec;auto at=dataHome()/"recordings";
                if(!std::filesystem::exists(at,ec))at=dataHome();
                const auto space=std::filesystem::space(at,ec);
                if(ec)throw Failure{-32005,"the recordings drive could not be read: "+ec.message()};
                return "{\"free\":"+std::to_string(space.available)+",\"capacity\":"+std::to_string(space.capacity)+'}';
            }
            if(method=="record.export") {
                fields(p,{"take","folder"});
                namespace fs=std::filesystem;
                const auto take=integer(member(p,"take"));const fs::path into{std::string(string(member(p,"folder")))};
                const auto all=c.recordTakes();
                const auto it=std::find_if(all.begin(),all.end(),[&](const Control::Take& t){return t.take==take;});
                if(it==all.end())throw Failure{-32602,"no such take"};
                if(it->state=="recording" || it->state=="waiting" || it->state=="finishing")throw Failure{-32007,"that take is still being written",R"({"reason":"busy"})"};
                std::error_code ec;
                if(!into.is_absolute() || !fs::is_directory(into,ec))throw Failure{-32602,"folder is not a folder that is there"};
                const auto to=into/fs::path(it->folder).filename();
                if(fs::exists(to,ec))throw Failure{-32005,"a folder of that name is already there"};
                auto& jobs=exportJobs();
                std::lock_guard lock(jobs.m);
                for(auto i=jobs.jobs.begin();i!=jobs.jobs.end();){
                    bool running;{std::lock_guard l(i->second->m);running=i->second->state=="running";}
                    if(running && i->second->take==take)throw Failure{-32007,"that take is being exported already",R"({"reason":"busy"})"};
                    if(!running && jobs.jobs.size()>16){i->second->worker.join();i=jobs.jobs.erase(i);}else ++i;
                }
                auto job=std::make_shared<ExportJob>();
                job->take=take;
                uint64_t total=0;
                for(const auto& e:fs::recursive_directory_iterator(it->folder,ec))if(e.is_regular_file(ec))total+=e.file_size(ec);
                job->total=total;
                const auto id=jobs.next++;
                jobs.jobs[id]=job;
                // Read here, on the request's thread: a test sets it around this call, and a thread reading it later would race that.
                const auto* slow=std::getenv("OSCAIRN_EXPORT_DELAY_MS");
                job->worker=std::thread(runExport,job,fs::path(it->folder),into/(".exporting-"+std::to_string(id)+" "+to.filename().string()),to,std::chrono::milliseconds(slow?std::atoi(slow):0));
                return "{\"job\":"+std::to_string(id)+'}';
            }
            if(method=="record.exportJob" || method=="record.exportCancel") {
                fields(p,{"job"});
                auto& jobs=exportJobs();
                std::shared_ptr<ExportJob> job;
                const auto id=uint32_t(integer(member(p,"job")));
                {std::lock_guard lock(jobs.m);const auto at=jobs.jobs.find(id);if(at==jobs.jobs.end())throw Failure{-32602,"no such export"};job=at->second;}
                if(method=="record.exportCancel"){std::lock_guard l(job->m);job->cancel=true;return R"({"accepted":true})";}
                return exportJson(id,*job);
            }
            if(method=="library.export") {
                fields(p,{"id","file","editedSounds","sign"});
                std::vector<std::string> notes;
                try{for(const auto& n:c.exportLibraryItem(std::string(string(member(p,"id"))),std::string(string(member(p,"file"))),member(p,"editedSounds") && boolean(member(p,"editedSounds")),exportSigning(member(p,"sign"))))notes.push_back(quote(n));}
                catch(const std::exception& e){throw Failure{-32005,e.what()};}
                return "{\"exported\":true,\"notes\":"+join(notes)+'}';
            }
            if(method=="library.exportLibrary") {
                fields(p,{"file","name","setlists","sign"});
                std::vector<std::string> setlists,notes;
                if(member(p,"setlists"))for(auto s:array(member(p,"setlists"),1000,0))setlists.push_back(std::string(string(s)));
                try{for(const auto& n:c.exportLibrary(std::string(string(member(p,"file"))),member(p,"name")?std::string(string(member(p,"name"))):std::string(),setlists,exportSigning(member(p,"sign"))))notes.push_back(quote(n));}
                catch(const std::exception& e){throw Failure{-32005,e.what()};}
                return "{\"exported\":true,\"notes\":"+join(notes)+'}';
            }
            // Item types (RFC 0023), and the folders indexed in place (step 3).
            if(method=="library.types") {
                fields(p,{});std::vector<std::string> out;
                for(const auto& t:c.libraryTypes())
                    out.push_back("{\"id\":"+quote(t.id)+",\"kind\":"+quote(t.kind)+",\"name\":"+quote(t.name)+",\"plural\":"+quote(t.plural)+",\"storage\":"+quote(t.storage)+
                                  ",\"owner\":"+quote(t.owner)+",\"readOnly\":"+(t.readOnly?"true":"false")+'}');
                return "{\"types\":"+join(out)+'}';
            }
            if(method=="library.folders") {
                fields(p,{});std::vector<std::string> out;
                for(const auto& f:c.libraryFolders())out.push_back(quote(f));
                return "{\"folders\":"+join(out)+'}';
            }
            if(method=="library.addFolder" || method=="library.removeFolder") {
                fields(p,{"folder"});const auto folder=std::string(string(member(p,"folder")));
                try{if(method=="library.addFolder")c.addLibraryFolder(folder);else c.removeLibraryFolder(folder);}
                catch(const std::invalid_argument& e){throw Failure{-32602,e.what()};}
                catch(const std::exception& e){throw Failure{-32005,e.what()};}
                return R"({"accepted":true})";
            }
            // Setlists (docs/setlist-format.md): the document itself, as the library keeps it.
            if(method=="setlists.get") {
                fields(p,{"id"});
                try{return "{\"setlist\":"+setlistJson(c.setlist(std::string(string(member(p,"id")))))+'}';}
                catch(const std::exception& e){throw Failure{-32005,e.what()};}
            }
            if(method=="setlists.save") {
                fields(p,{"setlist"});
                if(!member(p,"setlist"))invalid("Missing setlist");
                const std::unique_ptr<char,decltype(&std::free)> text{static_cast<char*>(json_write_minified(member(p,"setlist"),nullptr)),&std::free};
                if(!text)invalid("Missing setlist");
                Control::Setlist s;
                try{s=readSetlist(text.get());}catch(const std::exception& e){invalid(e.what());}
                try{return "{\"id\":"+quote(c.saveSetlist(s))+'}';}
                catch(const std::invalid_argument& e){throw Failure{-32602,e.what()};}
                catch(const std::exception& e){throw Failure{-32005,e.what()};}
            }
            // RFC 0021: the open Performance's info and the library of saved ones.
            if(method=="performance.info" || method=="performance.setInfo") {
                auto tags=[&](const std::vector<std::string>& v){std::vector<std::string> out;for(const auto& t:v)out.push_back(quote(t));return join(out);};
                if(method=="performance.setInfo") {
                    fields(p,{"name","description","tags","color"});Control::PerformanceInfo info;
                    info.name=std::string(string(member(p,"name")));info.description=std::string(string(member(p,"description")));
                    for(auto t:array(member(p,"tags"),32,0))info.tags.push_back(std::string(string(t)));
                    if(member(p,"color"))info.color=std::string(string(member(p,"color")));
                    try{c.setPerformanceInfo(info);}catch(const std::exception& e){throw Failure{-32005,e.what()};}
                } else fields(p,{});
                const auto i=c.performanceInfo();
                return "{\"id\":"+quote(i.id)+",\"name\":"+quote(i.name)+",\"description\":"+quote(i.description)+",\"tags\":"+tags(i.tags)+",\"color\":"+quote(i.color)+",\"unsaved\":"+(i.unsaved?"true":"false")+'}';
            }
            if(method=="library.query") {
                fields(p,{"text","tags","favorites","recent","limit","kind","type","source","id","maxVersion","fits"});Control::LibraryQuery q;
                // Item types the library indexes (RFC 0023), by kind or by ID.
                auto indexed=[](const std::string& t){const auto type=itemType(t);return type && type->indexed();};
                if(member(p,"id")){q.id=std::string(string(member(p,"id")));if(q.id.empty())invalid("Empty library ID");}
                if(member(p,"source")){q.source=std::string(string(member(p,"source")));if(q.source.empty())invalid("Empty library source");}
                if(member(p,"kind")){q.kind=std::string(string(member(p,"kind")));if(!indexed(q.kind) || itemType(q.kind)->kind()!=q.kind)invalid("Unknown library kind");}
                if(const auto t=member(p,"type")){
                    if(t->type==json_type_string)q.types.push_back(std::string(string(t)));
                    else for(auto x:array(t,32,1))q.types.push_back(std::string(string(x)));
                    for(const auto& x:q.types)if(!indexed(x) || itemType(x)->id!=x)invalid("Unknown item type");
                }
                if(member(p,"text"))q.text=std::string(string(member(p,"text")));
                if(member(p,"tags"))for(auto t:array(member(p,"tags"),32,0))q.tags.push_back(std::string(string(t)));
                if(member(p,"favorites"))q.favorites=boolean(member(p,"favorites"));
                if(member(p,"recent"))q.recent=boolean(member(p,"recent"));
                if(member(p,"limit")){q.limit=integer(member(p,"limit"));if(!q.limit || q.limit>1000)invalid("Invalid limit");}
                // RFC 0052: a picker's document version and its filter's plain value.
                if(member(p,"maxVersion"))q.maxVersion=integer(member(p,"maxVersion"));
                if(const auto f=member(p,"fits")){fields(f,{"field","value"});const auto field=std::string(string(member(f,"field")));
                    if(field.empty() || field.size()>32 || !std::all_of(field.begin(),field.end(),[](char c){return (c>='a' && c<='z') || (c>='0' && c<='9') || c=='-';}))invalid("Invalid fits field");
                    q.fits=std::pair<std::string,int64_t>{field,whole(member(f,"value"))};}
                Control::LibraryResult r;
                try{r=c.libraryQuery(q);}catch(const std::exception& e){throw Failure{-32005,e.what()};}
                std::vector<std::string> items,counts;
                for(const auto& i:r.items){std::vector<std::string> t;for(const auto& x:i.tags)t.push_back(quote(x));
                    const auto type=itemType(i.kind);
                    std::string fields; // what its extractor read (RFC 0023 step 4)
                    for(const auto& [k,v]:i.fields)fields+=std::string(fields.empty()?"":",")+quote(k)+':'+quote(v);
                    items.push_back("{\"id\":"+quote(i.id)+",\"kind\":"+quote(i.kind)+",\"type\":"+quote(type?type->id:i.kind)+",\"name\":"+quote(i.name)+",\"description\":"+quote(i.description)+",\"path\":"+quote(i.path)+",\"tags\":"+join(t)+",\"favorite\":"+(i.favorite?"true":"false")+",\"recent\":"+std::to_string(i.recent)+",\"color\":"+quote(i.color)+",\"revision\":"+quote(i.revision)+",\"hash\":"+quote(i.hash)+",\"version\":"+std::to_string(i.version)+",\"library\":"+quote(i.library)+(i.unfit.empty()?std::string():",\"unfit\":"+quote(i.unfit))+(i.missing?",\"missing\":true":"")+(i.readOnly?",\"readOnly\":true":"")+(i.inPlace?",\"inPlace\":true":"")+(fields.empty()?std::string():",\"fields\":{"+fields+'}')+'}');}
                for(const auto& [tag,n]:r.tags)counts.push_back("{\"tag\":"+quote(tag)+",\"count\":"+std::to_string(n)+'}');
                std::vector<std::string> colors,hidden;
                for(const auto& [tag,color]:r.tagColors)colors.push_back("{\"tag\":"+quote(tag)+",\"color\":"+quote(color)+'}');
                for(const auto& tag:r.hiddenTags)hidden.push_back(quote(tag));
                return "{\"items\":"+join(items)+",\"tags\":"+join(counts)+",\"total\":"+std::to_string(r.total)+",\"tagColors\":"+join(colors)+",\"hiddenTags\":"+join(hidden)+'}';
            }
            // A package's parts (RFC 0050), and the optional ones an install names (absent: the default).
            auto modelsForJson=[](const std::optional<Control::ModelsFor>& mf){
                if(!mf)return std::string();
                return ",\"modelsFor\":{\"id\":"+quote(mf->id)+",\"version\":"+quote(mf->version)+",\"installed\":"+(mf->installed?"true":"false")+
                       ",\"warning\":"+quote(mf->warning)+",\"repository\":"+quote(mf->repository)+",\"repositoryName\":"+quote(mf->repositoryName)+'}';
            };
            auto partsJson=[](const std::vector<Control::PackagePartInfo>& list){std::vector<std::string> out;for(const auto& q:list)out.push_back("{\"kind\":"+quote(q.kind)+",\"role\":"+quote(q.role)+",\"id\":"+quote(q.id)+
                ",\"version\":"+quote(q.version)+",\"name\":"+quote(q.name)+",\"platform\":"+quote(q.platform)+",\"items\":"+std::to_string(q.items)+",\"size\":"+std::to_string(q.size)+",\"installed\":"+std::to_string(q.installed)+",\"here\":"+(q.here?"true":"false")+
                (q.kind=="app"?",\"status\":"+quote(q.status):std::string())+'}');return join(out);};
            auto warningsJson=[](const std::vector<Control::RemovalWarning>& list){std::vector<std::string> out;for(const auto& w:list)out.push_back("{\"kind\":"+quote(w.kind)+",\"id\":"+quote(w.id)+",\"name\":"+quote(w.name)+'}');return join(out);};
            auto optionalOf=[&](Value v){std::optional<std::vector<std::string>> out;if(const auto o=member(v,"optional")){out.emplace();for(auto t:array(o,4096,0))out->push_back(std::string(string(t)));}return out;};
            // Libraries from archives (RFC 0021).
            if(method=="library.contents" || method=="library.install") {
                const bool install=method=="library.install";
                if(install)fields(p,{"file","asLibrary","items","acceptUnsignedCode","optional","grant"});else fields(p,{"file"});
                const auto file=std::string(string(member(p,"file")));
                std::vector<std::string> chosen;
                if(install && member(p,"items"))for(auto t:array(member(p,"items"),65536,0))chosen.push_back(std::string(string(t)));
                auto signer=signerJson;
                auto code=[&](const std::vector<Control::Signer>& list){std::vector<std::string> out;for(const auto& s:list)out.push_back(signer(s));return join(out);};
                try{
                    if(!install){
                        const auto a=c.archiveContents(file);std::vector<std::string> items;
                        for(const auto& i:a.items)items.push_back("{\"kind\":"+quote(i.kind)+",\"id\":"+quote(i.id)+",\"name\":"+quote(i.name)+'}');
                        const auto source=a.sourceUrl.empty()?std::string("null"):"{\"url\":"+quote(a.sourceUrl)+",\"revision\":"+quote(a.sourceRevision)+'}';
                        return "{\"id\":"+quote(a.id)+",\"name\":"+quote(a.name)+",\"kind\":"+quote(a.kind)+",\"items\":"+join(items)+",\"code\":"+code(a.code)+",\"signer\":"+signer(a.signer)+
                               ",\"license\":"+quote(a.license)+",\"source\":"+source+",\"format\":"+std::to_string(a.format)+",\"release\":"+quote(a.release)+",\"parts\":"+partsJson(a.parts)+modelsForJson(a.modelsFor)+'}';
                    }
                    c.confirmApps(grantOf(p));
                    struct Clear { Control& c; ~Clear() { c.confirmApps({}); } } clear{c};
                    const auto r=c.installArchive(file,member(p,"asLibrary") && boolean(member(p,"asLibrary")),chosen,member(p,"acceptUnsignedCode") && boolean(member(p,"acceptUnsignedCode")),optionalOf(p));
                    std::vector<std::string> notes;
                    for(const auto& n:r.notes)notes.push_back(quote(n));
                    return "{\"added\":"+std::to_string(r.added)+",\"skipped\":"+std::to_string(r.skipped)+",\"notes\":"+join(notes)+",\"code\":"+code(r.code)+",\"missingItems\":"+itemRefsJson(r.missingItems)+modelsForJson(r.modelsFor)+'}';
                }catch(const Control::CodeRefused& e){throw Failure{-32005,e.what(),"{\"reason\":"+quote(e.reason)+",\"code\":"+code(e.code)+'}'};} // its signers, to trust or to confirm
                catch(const std::invalid_argument& e){throw Failure{-32602,e.what()};}
                catch(const std::exception& e){throw Failure{-32005,e.what()};}
            }
            if(method=="library.libraries") {
                fields(p,{});std::vector<std::string> out;
                for(const auto& l:c.libraries())out.push_back("{\"id\":"+quote(l.id)+",\"name\":"+quote(l.name)+",\"items\":"+std::to_string(l.items)+'}');
                return "{\"libraries\":"+join(out)+'}';
            }
            if(method=="library.uninstall" || method=="library.delete") {
                const bool uninstall=method=="library.uninstall";
                fields(p,{uninstall?"library":"id"});const auto id=std::string(string(member(p,uninstall?"library":"id")));
                std::vector<Control::RemovalWarning> warnings;
                try{if(uninstall)c.uninstallLibrary(id);else warnings=c.deleteLibraryItem(id);}
                catch(const std::exception& e){throw Failure{-32005,e.what()};}
                return std::string(R"({"accepted":true)")+(warnings.empty()?"":",\"warnings\":"+warningsJson(warnings))+'}';
            }
            // The plugin store (RFC 0006).
            if(method=="plugins.list") {
                fields(p,{});std::vector<std::string> out;
                auto orNull=[](const std::string& s){return s.empty()?std::string("null"):quote(s);};
                auto keptBy=[](const std::vector<Control::KeptBy>& list){std::vector<std::string> out;for(const auto& k:list)out.push_back("{\"kind\":"+quote(k.kind)+",\"name\":"+quote(k.name)+'}');return join(out);};
                for(const auto& x:c.installedPlugins()){
                    std::vector<std::string> platforms,used;
                    for(const auto& s:x.platforms)platforms.push_back(quote(s));
                    for(const auto& s:x.usedBy)used.push_back(quote(s));
                    out.push_back("{\"format\":"+quote(x.format)+",\"id\":"+quote(x.id)+",\"version\":"+quote(x.version)+",\"name\":"+quote(x.name)+",\"platforms\":"+join(platforms)+
                                  ",\"bytes\":"+std::to_string(x.bytes)+",\"usedBy\":"+join(used)+",\"open\":"+(x.open?"true":"false")+",\"license\":"+quote(x.license)+
                                  ",\"opensStateFrom\":"+orNull(x.opensStateFrom)+",\"soundChanges\":"+orNull(x.soundChanges)+",\"claimKey\":"+orNull(x.claimKey)+
                                  ",\"kept\":"+(x.kept?"true":"false")+",\"newest\":"+(x.newest?"true":"false")+",\"keptBy\":"+keptBy(x.keptBy)+'}');
                }
                return "{\"plugins\":"+join(out)+'}';
            }
            if(method=="plugins.remove" || method=="plugins.addBuild") {
                const bool add=method=="plugins.addBuild";
                if(add)fields(p,{"format","id","version","platform","path"});else fields(p,{"format","id","version","platform"});
                const auto format=std::string(string(member(p,"format"))),id=std::string(string(member(p,"id"))),version=std::string(string(member(p,"version")));
                const auto platform=member(p,"platform")?std::string(string(member(p,"platform"))):std::string();
                try{if(add)c.addPluginBuild(format,id,version,platform,std::string(string(member(p,"path"))));else c.removePlugin(format,id,version,platform);}
                catch(const std::invalid_argument& e){throw Failure{-32602,e.what()};}
                catch(const std::exception& e){throw Failure{-32005,e.what()};}
                return R"({"accepted":true})";
            }
            // Removing unused plugin versions (RFC 0043), only when asked.
            if(method=="plugins.keep") {
                fields(p,{"format","id","version","keep"});
                try{c.keepPlugin({std::string(string(member(p,"format"))),std::string(string(member(p,"id"))),std::string(string(member(p,"version")))},boolean(member(p,"keep")));}
                catch(const std::exception& e){throw Failure{-32005,e.what()};}
                return R"({"accepted":true})";
            }
            if(method=="plugins.removeUnused") {
                fields(p,{"remove"});
                std::vector<Control::PluginVersion> remove;
                if(member(p,"remove"))for(auto v:array(member(p,"remove"),4096,0)){fields(v,{"format","id","version"});remove.push_back({std::string(string(member(v,"format"))),std::string(string(member(v,"id"))),std::string(string(member(v,"version")))});}
                std::vector<Control::UnusedPlugin> done;
                try{done=c.removeUnusedPlugins(remove);}catch(const std::exception& e){throw Failure{-32005,e.what()};}
                std::vector<std::string> out;
                for(const auto& u:done){
                    std::vector<std::string> kept;for(const auto& k:u.keptBy)kept.push_back("{\"kind\":"+quote(k.kind)+",\"name\":"+quote(k.name)+'}');
                    out.push_back("{\"format\":"+quote(u.format)+",\"id\":"+quote(u.id)+",\"version\":"+quote(u.version)+",\"name\":"+quote(u.name)+",\"bytes\":"+std::to_string(u.bytes)+
                                  (remove.empty()?std::string():",\"removed\":"+std::string(u.removed?"true":"false")+",\"keptBy\":"+join(kept))+'}');
                }
                return "{\"plugins\":"+join(out)+'}';
            }
            // Moving library items to a newer plugin version (RFC 0043).
            if(method=="versions.plan" || method=="versions.move") {
                const bool move=method=="versions.move";
                if(move)fields(p,{"plugin","to","items","withoutClaim"});else fields(p,{"plugin","to","scope"});
                const auto plugin=member(p,"plugin");fields(plugin,{"format","id","version"});
                const Control::PluginVersion from{std::string(string(member(plugin,"format"))),std::string(string(member(plugin,"id"))),std::string(string(member(plugin,"version")))};
                const auto to=std::string(string(member(p,"to")));
                auto ids=[&](Value list){std::vector<std::string> out;for(auto v:array(list,10000,0))out.push_back(std::string(string(v)));return out;};
                try{
                    uint64_t job=0;
                    if(move)job=c.moveVersions(from,to,ids(member(p,"items")),member(p,"withoutClaim") && boolean(member(p,"withoutClaim")));
                    else{
                        const auto s=member(p,"scope");fields(s,{"items","library","setlist","all"});
                        Control::VersionScope scope;
                        if(member(s,"items"))scope.items=ids(member(s,"items"));
                        if(member(s,"library"))scope.library=std::string(string(member(s,"library")));
                        if(member(s,"setlist"))scope.setlist=std::string(string(member(s,"setlist")));
                        scope.all=member(s,"all") && boolean(member(s,"all"));
                        job=c.planVersionMove(from,to,scope);
                    }
                    return "{\"job\":"+std::to_string(job)+'}';
                }catch(const std::invalid_argument& e){throw Failure{-32602,e.what()};}
                catch(const std::logic_error& e){throw Failure{-32007,e.what(),R"({"reason":"busy"})"};}
                catch(const std::exception& e){throw Failure{-32005,e.what(),move && std::string(e.what()).rfind("Stop the transport",0)==0?R"({"reason":"playing"})":"null"};}
            }
            if(method=="parts.useVersion") {
                fields(p,{"plugin","to","nodes","withoutClaim"});
                const auto plugin=member(p,"plugin");fields(plugin,{"format","id","version"});
                const Control::PluginVersion from{std::string(string(member(plugin,"format"))),std::string(string(member(plugin,"id"))),std::string(string(member(plugin,"version")))};
                std::vector<NodeId> nodes;
                if(member(p,"nodes"))for(auto v:array(member(p,"nodes"),256,0))nodes.push_back(node(c,v));
                Control::VersionUsed used;
                try{used=c.useVersion(from,std::string(string(member(p,"to"))),nodes,member(p,"withoutClaim") && boolean(member(p,"withoutClaim")));}
                catch(const std::invalid_argument& e){throw Failure{-32602,e.what()};}
                catch(const std::exception& e){throw Failure{-32005,e.what()};}
                auto value=[](const std::optional<double>& v){return v?encode(*v):std::string("null");};
                std::vector<std::string> changes;
                for(const auto& x:used.changes)changes.push_back("{\"node\":"+quote(x.node)+",\"param\":"+std::to_string(x.param)+",\"name\":"+quote(x.name)+",\"before\":"+value(x.before)+",\"after\":"+value(x.after)+'}');
                return "{\"revision\":"+std::to_string(used.revision)+",\"changes\":"+join(changes)+'}';
            }
            if(method=="versions.job") {
                fields(p,{"job"});
                Control::VersionJob j;
                try{j=c.versionJob(integer(member(p,"job")));}catch(const std::invalid_argument& e){throw Failure{-32602,e.what()};}
                auto value=[](const std::optional<double>& v){return v?encode(*v):std::string("null");};
                auto modelValue=[](const std::optional<std::string>& v){return v?quote(*v):std::string("null");};
                std::vector<std::string> items;
                for(const auto& i:j.items){
                    std::vector<std::string> changes, models;
                    for(const auto& x:i.changes)changes.push_back("{\"node\":"+quote(x.node)+",\"param\":"+std::to_string(x.param)+",\"name\":"+quote(x.name)+",\"before\":"+value(x.before)+",\"after\":"+value(x.after)+'}');
                    for(const auto& x:i.models)models.push_back("{\"node\":"+quote(x.node)+",\"picker\":"+quote(x.picker)+",\"type\":"+quote(x.type)+",\"id\":"+quote(x.id)+",\"before\":"+modelValue(x.before)+",\"after\":"+modelValue(x.after)+'}');
                    items.push_back("{\"id\":"+quote(i.id)+",\"name\":"+quote(i.name)+",\"kind\":"+quote(i.kind)+",\"status\":"+quote(i.status)+",\"locked\":"+(i.locked?"true":"false")+
                                    ",\"nodes\":"+std::to_string(i.nodes)+",\"changes\":"+join(changes)+",\"models\":"+join(models)+",\"reason\":"+quote(i.reason)+'}');
                }
                const auto claim=j.claim?"{\"opensStateFrom\":"+quote(j.claim->opensStateFrom)+",\"soundChanges\":"+(j.claim->soundChanges.empty()?std::string("null"):quote(j.claim->soundChanges))+",\"key\":"+quote(j.claim->key)+",\"checked\":"+(j.claim->checked?"true":"false")+'}':std::string("null");
                return "{\"state\":"+quote(j.state)+",\"error\":"+quote(j.error)+",\"checked\":"+std::to_string(j.checked)+",\"total\":"+std::to_string(j.total)+",\"items\":"+join(items)+",\"claim\":"+claim+
                       ",\"move\":"+(j.move.empty()?std::string("null"):quote(j.move))+'}';
            }
            if(method=="versions.moves") {
                fields(p,{});std::vector<std::string> out;
                for(const auto& m:c.versionMoves()){
                    std::vector<std::string> ids;for(const auto& i:m.items)ids.push_back(quote(i));
                    out.push_back("{\"move\":"+quote(m.move)+",\"date\":"+quote(m.date)+",\"plugin\":{\"format\":"+quote(m.plugin.format)+",\"id\":"+quote(m.plugin.id)+",\"version\":"+quote(m.plugin.version)+"},\"to\":"+quote(m.to)+
                                  ",\"items\":"+join(ids)+",\"undoable\":"+(m.undoable?"true":"false")+'}');
                }
                return "{\"moves\":"+join(out)+'}';
            }
            if(method=="versions.undo" || method=="versions.forget") {
                fields(p,{"move"});
                const auto move=std::string(string(member(p,"move")));
                try{
                    if(method=="versions.forget"){c.forgetVersionMove(move);return R"({"accepted":true})";}
                    std::vector<std::string> out;
                    for(const auto& u:c.undoVersionMove(move))out.push_back("{\"id\":"+quote(u.id)+",\"savedSince\":"+(u.savedSince?"true":"false")+'}');
                    return "{\"items\":"+join(out)+'}';
                }catch(const std::invalid_argument& e){throw Failure{-32602,e.what()};}
                catch(const std::logic_error& e){throw Failure{-32007,e.what(),R"({"reason":"busy"})"};}
                catch(const std::exception& e){throw Failure{-32005,e.what()};}
            }
            // The trust store (RFC 0006).
            if(method=="trust.list") {
                fields(p,{});std::vector<std::string> out;
                try{for(const auto& k:c.trustedKeys()){std::vector<std::string> scope;for(const auto& s:k.scope)scope.push_back(quote(s));
                    out.push_back("{\"id\":"+quote(k.id)+",\"key\":"+quote(k.key)+",\"name\":"+quote(k.name)+",\"scope\":"+join(scope)+",\"revoked\":"+(k.revoked?"true":"false")+'}');}}
                catch(const std::exception& e){throw Failure{-32005,e.what()};}
                return "{\"keys\":"+join(out)+'}';
            }
            if(method=="trust.set" || method=="trust.remove") {
                const bool set=method=="trust.set";
                if(set)fields(p,{"key","name","scope","revoked"});else fields(p,{"id"});
                Control::TrustedKey k;
                if(set){k.key=std::string(string(member(p,"key")));k.name=std::string(string(member(p,"name")));
                    for(auto s:array(member(p,"scope"),4,0))k.scope.push_back(std::string(string(s)));
                    k.revoked=member(p,"revoked") && boolean(member(p,"revoked"));}
                try{if(set)c.setTrustedKey(k);else c.removeTrustedKey(std::string(string(member(p,"id"))));}
                catch(const std::invalid_argument& e){throw Failure{-32602,e.what()};}
                catch(const std::exception& e){throw Failure{-32005,e.what()};}
                return R"({"accepted":true})";
            }
            // A revocation list's withdrawal (RFC 0031): null when there is none.
            auto withdrawn=[](const Control::Withdrawal& w){return w.reason.empty()?std::string("null"):"{\"repository\":"+quote(w.repository)+",\"reason\":"+quote(w.reason)+",\"date\":"+quote(w.date)+'}';};
            // Package repositories (RFC 0031): jobs off the control thread, asked about by number.
            if(method=="packages.findItem") {
                fields(p,{"type","sha256","id"});
                const auto type=std::string(string(member(p,"type"))),sha256=std::string(string(member(p,"sha256")));
                const auto id=member(p,"id")?std::string(string(member(p,"id"))):std::string();
                try{
                    std::vector<std::string> matches;
                    for(const auto& x:c.findItem(type,sha256,id))matches.push_back("{\"repository\":"+quote(x.repository)+",\"package\":"+quote(x.package)+",\"release\":"+quote(x.release)+",\"part\":"+quote(x.part)+",\"id\":"+quote(x.id)+",\"sha256\":"+quote(x.sha256)+",\"exact\":"+(x.exact?"true":"false")+'}');
                    return "{\"matches\":"+join(matches)+'}';
                }catch(const std::invalid_argument& e){throw Failure{-32602,e.what()};}
                catch(const std::exception& e){throw Failure{-32005,e.what()};}
            }
            if(method=="packages.list" || method=="packages.install") {
                const bool install=method=="packages.install";
                if(install)fields(p,{"source","id","version","acceptUnsignedCode","replace","optional","grant"});else fields(p,{"source"});
                const auto source=std::string(string(member(p,"source")));
                c.confirmApps(grantOf(p)); // copied into the job
                struct Clear { Control& c; ~Clear() { c.confirmApps({}); } } clear{c};
                try{
                    const auto job=install?c.installFromRepository(source,std::string(string(member(p,"id"))),member(p,"version")?std::string(string(member(p,"version"))):std::string(),
                                                                   member(p,"acceptUnsignedCode") && boolean(member(p,"acceptUnsignedCode")),member(p,"replace") && boolean(member(p,"replace")),optionalOf(p))
                                          :c.listRepository(source);
                    return "{\"job\":"+std::to_string(job)+'}';
                }catch(const std::invalid_argument& e){throw Failure{-32602,e.what()};}
                catch(const std::logic_error& e){throw Failure{-32007,e.what(),R"({"reason":"busy"})"};}
                catch(const std::exception& e){throw Failure{-32005,e.what()};}
            }
            // An installed package's optional part, added from its repository or removed alone (RFC 0050).
            if(method=="packages.addPart" || method=="packages.removePart") {
                const bool add=method=="packages.addPart";
                if(add)fields(p,{"id","part","grant"});else fields(p,{"id","part"});
                const auto id=std::string(string(member(p,"id"))),part=std::string(string(member(p,"part")));
                if(add)c.confirmApps(grantOf(p)); // copied into the job (#718)
                struct Clear { Control& c; bool active; ~Clear() { if(active)c.confirmApps({}); } } clear{c,add};
                try{
                    if(add)return "{\"job\":"+std::to_string(c.addPackagePart(id,part))+'}';
                    const auto warnings=c.removePackagePart(id,part);
                    return std::string(R"({"accepted":true)")+(warnings.empty()?"":",\"warnings\":"+warningsJson(warnings))+'}';
                }catch(const std::invalid_argument& e){throw Failure{-32602,e.what()};}
                catch(const std::logic_error& e){throw Failure{-32007,e.what(),R"({"reason":"busy"})"};}
                catch(const std::exception& e){throw Failure{-32005,e.what()};}
            }
            // The packages installed here (RFC 0031).
            if(method=="packages.installed") {
                fields(p,{});std::vector<std::string> out;
                try{for(const auto& x:c.installedPackages()){
                    std::vector<std::string> signers;for(const auto& k:x.signers)signers.push_back(quote(k));
                    out.push_back("{\"id\":"+quote(x.id)+",\"version\":"+quote(x.version)+",\"kind\":"+quote(x.kind)+",\"repository\":"+quote(x.repository)+
                                  ",\"sha256\":"+quote(x.sha256)+",\"signers\":"+join(signers)+",\"otherBuild\":"+(x.otherBuild?"true":"false")+",\"withdrawn\":"+withdrawn(x.withdrawn)+",\"dependency\":"+(x.dependency?"true":"false")+",\"name\":"+quote(x.name)+(x.kind=="package"?",\"parts\":"+partsJson(x.parts):std::string())+'}');
                }}
                catch(const std::exception& e){throw Failure{-32005,e.what()};}
                return "{\"packages\":"+join(out)+'}';
            }
            // Removing an installed package of any kind: what it means, then the removal.
            if(method=="packages.removal" || method=="packages.uninstall") {
                const bool uninstall=method=="packages.uninstall";
                if(uninstall)fields(p,{"id","version","withUnused","evenIfUsed","withData"});else fields(p,{"id","version"});
                const auto id=std::string(string(member(p,"id"))),version=member(p,"version")?std::string(string(member(p,"version"))):std::string();
                auto part=[](const Control::PackagePart& x,bool bytes){return "{\"id\":"+quote(x.id)+",\"version\":"+quote(x.version)+",\"kind\":"+quote(x.kind)+",\"name\":"+quote(x.name)+(bytes?",\"bytes\":"+std::to_string(x.bytes):"")+'}';};
                try{
                    if(uninstall){
                        std::vector<std::string> with,removed;const auto* w=member(p,"withUnused");const bool all=w && w->type==json_type_true;
                        if(w && !all)for(auto s:array(w,256,0))with.push_back(std::string(string(s)));
                        for(const auto& x:c.uninstallPackage(id,version,with,all,member(p,"evenIfUsed") && boolean(member(p,"evenIfUsed")),member(p,"withData") && boolean(member(p,"withData"))))removed.push_back(part(x,false));
                        return "{\"removed\":"+join(removed)+'}';
                    }
                    const auto r=c.packageRemoval(id,version);std::vector<std::string> dependents,unused;
                    for(const auto& d:r.dependents){
                        std::vector<std::string> examples;for(const auto& e:d.examples)examples.push_back(quote(e));
                        dependents.push_back("{\"kind\":"+quote(d.kind)+",\"id\":"+quote(d.id)+",\"name\":"+quote(d.name)+",\"version\":"+quote(d.version)+",\"items\":"+std::to_string(d.items)+(d.kind=="own"?",\"examples\":"+join(examples):"")+'}');
                    }
                    for(const auto& u:r.unused)unused.push_back(part(u,true));
                    return "{\"package\":"+part(r.package,true)+",\"dependents\":"+join(dependents)+",\"unused\":"+join(unused)+(r.warnings.empty()?"":",\"warnings\":"+warningsJson(r.warnings))+'}';
                }catch(const std::exception& e){throw Failure{-32005,e.what()};}
            }
            // The packages that come with this release, and how installing them goes (RFC 0031).
            if(method=="packages.preinstalled") {
                fields(p,{});std::vector<std::string> out;
                Control::Preinstall x;
                try{x=c.preinstalled();}catch(const std::exception& e){throw Failure{-32005,e.what()};}
                for(const auto& q:x.packages)out.push_back("{\"id\":"+quote(q.id)+",\"name\":"+quote(q.name)+",\"version\":"+quote(q.version)+",\"state\":"+quote(q.state)+",\"error\":"+quote(q.error)+'}');
                return "{\"state\":"+quote(x.state)+",\"release\":"+quote(x.release)+",\"error\":"+quote(x.error)+",\"job\":"+std::to_string(x.job)+",\"packages\":"+join(out)+'}';
            }
            // The repositories this device knows (RFC 0031).
            if(method=="packages.repositories") {
                fields(p,{});std::vector<std::string> out;
                try{for(const auto& r:c.repositories())out.push_back("{\"address\":"+quote(r.address)+",\"name\":"+quote(r.name)+",\"key\":"+quote(r.key)+",\"id\":"+quote(signing::keyId(r.key))+
                                                                 ",\"origin\":"+quote(r.origin)+",\"enabled\":"+(r.enabled?"true":"false")+'}');}
                catch(const std::exception& e){throw Failure{-32005,e.what()};}
                return "{\"repositories\":"+join(out)+'}';
            }
            if(method=="packages.addRepository" || method=="packages.removeRepository" || method=="packages.enableRepository" || method=="packages.setDeviceRepositories") {
                auto repository=[&](Value r){fields(r,{"address","key","name"});
                    return Control::Repository{std::string(string(member(r,"address"))),member(r,"name")?std::string(string(member(r,"name"))):std::string(),std::string(string(member(r,"key"))),{}};};
                try{
                    if(method=="packages.addRepository")c.addRepository(repository(p));
                    else if(method=="packages.removeRepository"){fields(p,{"address"});c.removeRepository(std::string(string(member(p,"address"))));}
                    else if(method=="packages.enableRepository"){fields(p,{"address","enabled"});c.setRepositoryEnabled(std::string(string(member(p,"address"))),boolean(member(p,"enabled")));}
                    else{
                        fields(p,{"repositories","hideOfficial"});std::vector<Control::Repository> list;
                        for(auto r:array(member(p,"repositories"),64,0))list.push_back(repository(r));
                        c.setDeviceRepositories(list,member(p,"hideOfficial") && boolean(member(p,"hideOfficial")));
                    }
                }catch(const std::invalid_argument& e){throw Failure{-32602,e.what()};}
                catch(const std::exception& e){throw Failure{-32005,e.what()};}
                return R"({"accepted":true})";
            }
            if(method=="packages.cancel") {
                fields(p,{"job"});
                try{c.cancelPackageJob(integer(member(p,"job")));}catch(const std::invalid_argument& e){throw Failure{-32602,e.what()};}
                return R"({"accepted":true})";
            }
            if(method=="packages.job") {
                fields(p,{"job"});
                Control::PackageJob j;
                try{j=c.packageJob(integer(member(p,"job")));}catch(const std::invalid_argument& e){throw Failure{-32602,e.what()};}
                std::vector<std::string> packages,notes,code;
                for(const auto& x:j.packages){
                    std::vector<std::string> versions,tags;
                    for(const auto& t:x.tags)tags.push_back(quote(t));
                    for(const auto& v:x.versions){
                        std::string types;
                        for(const auto& [type,n]:v.types)types+=(types.empty()?"":",")+quote(type)+":"+std::to_string(n);
                        std::vector<std::string> needs;
                        for(const auto& [id,least]:v.dependencies)needs.push_back("{\"id\":"+quote(id)+",\"version\":"+quote(least)+'}');
                        std::vector<std::string> exports;
                        for(const auto& [platform,address]:v.exports)exports.push_back("{\"platform\":"+quote(platform)+",\"address\":"+quote(address)+'}');
                        versions.push_back("{\"version\":"+quote(v.version)+",\"channel\":"+quote(v.channel)+",\"yanked\":"+quote(v.yanked)+",\"incompatible\":"+quote(v.incompatible)+",\"sha256\":"+quote(v.sha256)+
                                           ",\"size\":"+std::to_string(v.size)+",\"installed\":"+std::to_string(v.installed)+",\"types\":{"+types+"},\"dependencies\":"+join(needs)+",\"withdrawn\":"+withdrawn(v.withdrawn)+
                                           ",\"exports\":"+join(exports)+(v.parts.empty()?std::string():",\"parts\":"+partsJson(v.parts))+modelsForJson(v.modelsFor)+'}');
                    }
                    packages.push_back("{\"id\":"+quote(x.id)+",\"name\":"+quote(x.name)+",\"summary\":"+quote(x.summary)+",\"license\":"+quote(x.license)+",\"publisher\":"+quote(x.publisher)+
                                       ",\"publisherKey\":"+quote(x.publisherKey)+",\"tags\":"+join(tags)+",\"versions\":"+join(versions)+'}');
                }
                for(const auto& n:j.installed.notes)notes.push_back(quote(n));
                std::vector<std::string> dependencies;for(const auto& [id,version]:j.installed.dependencies)dependencies.push_back("{\"id\":"+quote(id)+",\"version\":"+quote(version)+'}');
                for(const auto& s:j.installed.code)code.push_back(signerJson(s));
                return "{\"job\":"+std::to_string(j.id)+",\"state\":"+quote(j.state)+",\"error\":"+quote(j.error)+",\"reason\":"+quote(j.reason)+",\"repository\":"+quote(j.repository)+",\"name\":"+quote(j.name)+",\"claimedName\":"+quote(j.claimedName)+
                       ",\"rootKey\":"+quote(j.rootKey)+",\"serial\":"+std::to_string(j.serial)+",\"packages\":"+join(packages)+",\"package\":"+quote(j.package)+",\"version\":"+quote(j.version)+
                       ",\"installed\":{\"added\":"+std::to_string(j.installed.added)+",\"skipped\":"+std::to_string(j.installed.skipped)+",\"notes\":"+join(notes)+",\"code\":"+join(code)+",\"dependencies\":"+join(dependencies)+modelsForJson(j.installed.modelsFor)+'}'+
                       (j.progress?",\"progress\":{\"downloaded\":"+std::to_string(j.progress->first)+",\"total\":"+std::to_string(j.progress->second)+'}':std::string())+'}';
            }
            // Signing keys: names, IDs and public keys, never the private key.
            if(method=="keys.list" || method=="keys.make") {
                auto entry=[](const Control::SigningKey& k){return "{\"name\":"+quote(k.name)+",\"id\":"+quote(k.id)+",\"key\":"+quote(k.key)+'}';};
                try{
                    if(method=="keys.make"){fields(p,{"name"});return entry(c.makeSigningKey(std::string(string(member(p,"name")))));}
                    fields(p,{});std::vector<std::string> out;
                    for(const auto& k:c.signingKeys())out.push_back(entry(k));
                    return "{\"keys\":"+join(out)+'}';
                }catch(const std::invalid_argument& e){throw Failure{-32602,e.what()};}
                catch(const std::exception& e){throw Failure{-32005,e.what()};}
            }
            if(method=="library.tag") {
                fields(p,{"tag","hidden","color"});
                try{c.libraryTag(std::string(string(member(p,"tag"))),member(p,"hidden") && boolean(member(p,"hidden")),member(p,"color")?std::string(string(member(p,"color"))):std::string());}
                catch(const std::invalid_argument& e){throw Failure{-32602,e.what()};}
                catch(const std::exception& e){throw Failure{-32005,e.what()};}
                return R"({"accepted":true})";
            }
            if(method=="library.edit") {
                fields(p,{"id","name","description","tags","color"});Control::PerformanceInfo info;
                info.name=std::string(string(member(p,"name")));info.description=std::string(string(member(p,"description")));
                for(auto t:array(member(p,"tags"),32,0))info.tags.push_back(std::string(string(t)));
                if(member(p,"color"))info.color=std::string(string(member(p,"color")));
                try{c.libraryEdit(std::string(string(member(p,"id"))),info);}catch(const std::exception& e){throw Failure{-32005,e.what()};}
                return R"({"accepted":true})";
            }
            if(method=="library.copy") {
                fields(p,{"id"});
                try{return "{\"id\":"+quote(c.libraryCopy(std::string(string(member(p,"id")))))+'}';}catch(const std::exception& e){throw Failure{-32005,e.what()};}
            }
            if(method=="library.favorite") {
                fields(p,{"id","favorite"});
                try{c.libraryFavorite(std::string(string(member(p,"id"))),boolean(member(p,"favorite")));}catch(const std::exception& e){throw Failure{-32005,e.what()};}
                return R"({"accepted":true})";
            }
            if(method=="library.rescan") {
                fields(p,{});
                try{return "{\"items\":"+std::to_string(c.libraryRescan())+'}';}catch(const std::exception& e){throw Failure{-32005,e.what()};}
            }
            if(method=="parts.saveSound") {
                fields(p,{"part","name","new"});Control::SoundSaved saved;
                try{saved=c.savePartAsSound(integer(member(p,"part")),member(p,"name")?std::string(string(member(p,"name"))):std::string(),member(p,"new")?boolean(member(p,"new")):false);}catch(const std::exception& e){throw Failure{-32005,e.what()};}
                std::vector<std::string> left;for(const auto& l:saved.left)left.push_back(quote(l));
                return "{\"id\":"+quote(saved.id)+",\"revision\":"+quote(saved.revision)+",\"left\":"+join(left)+'}';
            }
            if(method=="parts.loadSound") {
                fields(p,{"part","id"});std::vector<std::string> flagged;
                try{for(const auto& f:c.loadSound(integer(member(p,"part")),std::string(string(member(p,"id")))))flagged.push_back(quote(f));}catch(const std::exception& e){throw Failure{-32005,e.what()};}
                return "{\"accepted\":true,\"flagged\":"+join(flagged)+'}';
            }
            if(method=="performance.contents") {
                fields(p,{"directory"});std::vector<std::string> parts,scenes;
                try{const auto held=c.performanceContents(std::string(string(member(p,"directory"))));
                    for(const auto& x:held.parts)parts.push_back("{\"id\":"+std::to_string(x.id)+",\"name\":"+quote(x.name)+",\"bus\":"+(x.bus?"true":"false")+'}');
                    for(const auto& x:held.scenes)scenes.push_back("{\"id\":"+std::to_string(x.id)+",\"name\":"+quote(x.name)+'}');}
                catch(const std::exception& e){throw Failure{-32005,e.what()};}
                return "{\"parts\":"+join(parts)+",\"scenes\":"+join(scenes)+'}';
            }
            if(method=="performance.import") {
                fields(p,{"directory","parts","scenes"});std::vector<uint32_t> chosen,scenes;
                if(member(p,"parts"))for(auto x:array(member(p,"parts"),256,0))chosen.push_back(integer(x));
                if(member(p,"scenes"))for(auto x:array(member(p,"scenes"),256,0))scenes.push_back(integer(x));
                Control::Imported r;
                try{r=c.importPerformance(std::string(string(member(p,"directory"))),chosen,scenes);}catch(const std::exception& e){throw Failure{-32005,e.what()};}
                std::vector<std::string> parts,notes;for(const auto id:r.parts)parts.push_back(std::to_string(id));for(const auto& n:r.notes)notes.push_back(quote(n));
                return "{\"parts\":"+join(parts)+",\"notes\":"+join(notes)+",\"missingItems\":"+itemRefsJson(r.missingItems)+'}';
            }
            if(method=="parts.fromSound") {
                fields(p,{"id"});
                try{return "{\"part\":"+std::to_string(c.partFromSound(std::string(string(member(p,"id")))))+'}';}catch(const std::exception& e){throw Failure{-32005,e.what()};}
            }
            if(method=="library.save" || method=="library.load") {
                if(method=="library.save")fields(p,{"name","new"});else fields(p,{"id","fresh"});
                try{
                    if(method=="library.save")return "{\"id\":"+quote(c.savePerformanceToLibrary(member(p,"name")?std::string(string(member(p,"name"))):std::string(),member(p,"new")?boolean(member(p,"new")):false))+'}';
                    c.loadPerformanceFromLibrary(std::string(string(member(p,"id"))),member(p,"fresh") && boolean(member(p,"fresh")));return R"({"loaded":true})";
                }catch(const std::exception& e){throw Failure{-32005,e.what()};}
            }
            if(method=="performance.reopen") {fields(p,{});return "{\"notice\":"+quote(c.reopenPerformance())+'}';}
            if(method=="state.info") {
                fields(p,{"node"});return std::string("{\"supported\":")+(c.supportsState(node(c,member(p,"node")))?"true}":"false}");
            }
            if(method=="state.save") {
                fields(p,{"node","directory"});const auto n=node(c,member(p,"node"));
                try{c.saveState(n,std::string(string(member(p,"directory"))));}
                catch(const std::runtime_error& e){throw Failure{-32005,e.what()};}
                return R"({"saved":true})";
            }
            if(method=="window.info") {
                fields(p,{"node"});return std::string("{\"available\":")+(c.hasPluginWindow(node(c,member(p,"node")))?"true}":"false}");
            }
            if(method=="window.show") {
                fields(p,{"node","show","title"});const auto n=node(c,member(p,"node"));
                const bool show=boolean(member(p,"show"));
                try{c.showPluginWindow(n,show,member(p,"title")?std::string(string(member(p,"title"))):std::string());}
                catch(const std::runtime_error& e){throw Failure{-32005,e.what()};}
                return show?R"({"shown":true})":R"({"shown":false})";
            }
            if(method=="presets.list") {
                fields(p,{"node"});std::vector<std::string> values;const auto n=node(c,member(p,"node"));
                std::vector<PresetInfo> listed;
                try{listed=c.presets(n);}catch(const std::runtime_error& e){throw Failure{-32005,e.what()};} // why there are none
                for(const auto& v:listed)values.push_back("{\"uri\":"+quote(v.uri)+",\"name\":"+quote(v.name)+'}');
                return "{\"presets\":"+join(values)+'}';
            }
            if(method=="properties.list") {
                fields(p,{"node"});std::vector<std::string> values;
                for(const auto& v:c.properties(node(c,member(p,"node"))))values.push_back("{\"uri\":"+quote(v.uri)+",\"name\":"+quote(v.name)+",\"type\":"+quote(property_wire::typeName(v.type))+",\"readable\":"+(v.readable?"true":"false")+",\"writable\":"+(v.writable?"true":"false")+'}');
                return "{\"properties\":"+join(values)+'}';
            }
            if(method=="properties.get" || method=="properties.request" || method=="properties.set") {
                if(method=="properties.set")fields(p,{"node","uri","value"});else fields(p,{"node","uri"});
                const auto n=node(c,member(p,"node"));const auto uri=std::string(string(member(p,"uri")));
                const auto properties=c.properties(n);const auto found=std::find_if(properties.begin(),properties.end(),[&](const auto& v){return v.uri==uri;});
                if(found==properties.end())invalid("Unknown property URI");
                if(method=="properties.get") {const auto v=c.propertyValue(n,uri);return "{\"value\":"+(v?property_wire::encode(*v,quote,encode):"null")+'}';}
                if(method=="properties.request" && !found->readable)invalid("Property is not readable");
                if(method=="properties.set" && !found->writable)invalid("Property is read-only");
                const bool ok=method=="properties.set"?c.setProperty(n,uri,property_wire::decode(member(p,"value"))):c.requestProperty(n,uri);
                if(!ok)throw Failure{-32005,"Property request rejected (type, size, capability or queue limit)"};
                return R"({"accepted":true})";
            }
            if(method=="sounds.get")
            {
                fields(p,{"node"});const auto s=c.sounds(node(c,member(p,"node")));
                std::vector<std::string> contexts;for(const auto& v:s.contexts)contexts.push_back("{\"id\":"+std::to_string(v.id)+",\"name\":"+quote(v.name)+",\"selectedChannels\":"+std::to_string(v.selectedChannels)+",\"activeVoices\":"+std::to_string(v.activeVoices)+",\"idle\":"+(v.idle?"true":"false")+'}');
                return "{\"capacity\":"+std::to_string(s.capacity)+",\"mode\":"+quote(s.mode)+",\"contexts\":"+join(contexts)+'}';
            }
            if(method=="sounds.prepare")
            {
                fields(p,{"node","name","parameters","state","preset","sfz","library","directory"});const auto n=node(c,member(p,"node"));
                std::vector<oscairn_sound_parameter_t> patch;
                auto optional=[&](const char* name){return member(p,name)?std::string(string(member(p,name))):std::string();};
                if(member(p,"parameters"))for(auto v:array(member(p,"parameters"),128,0)){fields(v,{"id","value"});patch.push_back({integer(member(v,"id")),number(member(v,"value"))});}
                try{return "{\"context\":"+std::to_string(c.prepareSound(n,std::string(string(member(p,"name"))),patch,optional("state"),optional("preset"),optional("sfz"),optional("library"),optional("directory")))+'}';}
                catch(const std::runtime_error& e){throw Failure{-32005,e.what()};}
            }
            if(method=="assets.items")
            {
                fields(p,{"type","maxVersion"});
                const auto type=std::string(string(member(p,"type")));
                uint32_t maxVersion=0;
                if(member(p,"maxVersion"))maxVersion=integer(member(p,"maxVersion"));
                try
                {
                    const auto r=c.assetItems(type,maxVersion);std::vector<std::string> items;
                    for(const auto& item:r.items)items.push_back("{\"type\":"+quote(type)+",\"id\":"+quote(item.id)+",\"name\":"+quote(item.name)+",\"sha256\":"+quote(item.hash)+",\"library\":"+quote(item.library)+",\"path\":"+quote(item.path)+",\"version\":"+std::to_string(item.version)+'}');
                    return "{\"items\":"+join(items)+",\"truncated\":"+(r.truncated?"true":"false")+'}';
                }
                catch(const std::invalid_argument& e){throw Failure{-32602,e.what()};}
                catch(const std::runtime_error& e){throw Failure{-32005,e.what()};}
            }
            // RFC 0052: the host-drawn item pickers of a node's layout, and a choice for one (an edit).
            if(method=="assets.chosen")
            {
                fields(p,{"node"});
                const auto n=node(c,member(p,"node"));
                std::vector<std::string> out;
                try
                {
                    for(const auto& x:c.chosenItems(n))
                        out.push_back("{\"picker\":"+quote(x.picker)+",\"type\":"+quote(x.type)+",\"id\":"+quote(x.id)+",\"sha256\":"+quote(x.sha256)+",\"name\":"+quote(x.name)+
                                      ",\"builtIn\":"+(x.builtIn?"true":"false")+",\"state\":"+quote(x.state)+(x.filterValue?",\"filterValue\":"+std::to_string(*x.filterValue):std::string())+'}');
                }
                catch(const std::invalid_argument& e){throw Failure{-32602,e.what()};}
                catch(const std::runtime_error& e){throw Failure{-32005,e.what()};}
                return "{\"choices\":"+join(out)+'}';
            }
            if(method=="assets.choose")
            {
                fields(p,{"node","picker","id","sha256"});
                const auto n=node(c,member(p,"node"));
                const auto picker=std::string(string(member(p,"picker"))),id=std::string(string(member(p,"id"))),sha256=std::string(string(member(p,"sha256")));
                try{c.chooseItem(n,picker,id,sha256);}
                catch(const std::invalid_argument& e){throw Failure{-32602,e.what()};}
                catch(const std::runtime_error& e){throw Failure{-32003,e.what()};}
                return R"({"accepted":true})";
            }
            if(method=="assets.register")
            {
                fields(p,{"folder"});
                try{const auto f=c.registerAssetFolder(std::string(string(member(p,"folder"))));return "{\"library\":"+quote(f.library)+",\"directory\":"+quote(f.directory)+'}';}
                catch(const std::runtime_error& e){throw Failure{-32005,e.what()};}
            }
            if(method=="assets.import")
            {
                fields(p,{"file"});
                try{const auto r=c.importAsset(std::string(string(member(p,"file"))));return "{\"library\":"+quote(r.library)+",\"path\":"+quote(r.path)+",\"sha256\":"+quote(r.sha256)+'}';}
                catch(const std::runtime_error& e){throw Failure{-32005,e.what()};}
            }
            if(method=="assets.libraries")
            {
                fields(p,{});std::vector<std::string> libraries;
                try{for(const auto& l:c.assetLibraries())libraries.push_back("{\"id\":"+quote(l.id)+",\"name\":"+quote(l.name)+",\"path\":"+quote(l.path)+",\"files\":"+std::to_string(l.files)+'}');}
                catch(const std::runtime_error& e){throw Failure{-32005,e.what()};}
                return "{\"libraries\":"+join(libraries)+'}';
            }
            if(method=="assets.uninstall")
            {
                fields(p,{"library"});
                try{c.uninstallAssetLibrary(std::string(string(member(p,"library"))));return R"({"accepted":true})";}
                catch(const std::runtime_error& e){throw Failure{-32005,e.what()};}
            }
            if(method=="assets.collect")
            {
                fields(p,{"remove"});const auto* remove=member(p,"remove");
                if(remove && remove->type!=json_type_true && remove->type!=json_type_false)throw Failure{-32602,"remove must be true or false"};
                try{
                    const auto r=c.collectAssets(remove && remove->type==json_type_true);std::vector<std::string> libraries;
                    for(const auto& l:r.libraries)libraries.push_back(quote(l));
                    return "{\"libraries\":"+join(libraries)+",\"files\":"+std::to_string(r.files)+",\"bytes\":"+std::to_string(r.bytes)+'}';
                }catch(const std::runtime_error& e){throw Failure{-32005,e.what()};}
            }
            if(method=="sounds.select" || method=="sounds.discard")
            {
                if(method=="sounds.select")fields(p,{"node","context","channel"});else fields(p,{"node","context","cutTail"});
                const auto n=node(c,member(p,"node")),id=integer(member(p,"context"));
                const double channel=member(p,"channel")?number(member(p,"channel")):-1;
                if(channel < -1 || channel>15 || std::floor(channel)!=channel)invalid("Invalid sound channel");
                if(!(method=="sounds.select"?c.selectSound(n,id,static_cast<int16_t>(channel)):c.discardSound(n,id,member(p,"cutTail")?boolean(member(p,"cutTail")):false)))
                    throw Failure{-32005,"Context unknown, busy, or selection queue full"};
                return R"({"accepted":true})";
            }
            if( method == "session.status" ) { fields(p,{}); return status(c); }
            // Roland's own system at the next power-on, on a device whose start names the file its boot script
            // honors (OSCAIRN_ROLAND_NEXT_BOOT, docs/fantom-0.md); elsewhere a quiet not-supported.
            if( method == "system.rolandNextBoot" )
            {
                fields(p,{"set"});
                const char* file = std::getenv("OSCAIRN_ROLAND_NEXT_BOOT");
                if( !file || !*file ) return R"({"supported":false,"set":false})";
                const std::filesystem::path path(file);
                std::error_code e;
                if( member(p,"set") )
                {
                    if( boolean(member(p,"set")) ) { std::ofstream out(path); if( !out ) throw Failure{-32005,"cannot write " + path.string()}; }
                    else if( std::filesystem::remove(path,e); e ) throw Failure{-32005,"cannot remove " + path.string() + ": " + e.message()};
                }
                return std::string(R"({"supported":true,"set":)") + (std::filesystem::exists(path,e) ? "true" : "false") + '}';
            }
            // The device panel's button lamps: by control name (the panel map's `lamp`) or lamp number.
            if( method == "panel.lamps" )
            {
                fields(p,{"set"});
                std::vector<Control::Lamp> lamps;
                for( const auto v : array(member(p,"set"),1024) )
                {
                    fields(v,{"control","lamp","on","level","color"});
                    Control::Lamp l;
                    if( !member(v,"control") ) l.number = uint16_t(integer(member(v,"lamp"),1023));
                    else
                    {
                        if( member(v,"lamp") ) invalid("A lamp is a control or a lamp number, not both");
                        l.control = std::string(string(member(v,"control")));
                    }
                    if( member(v,"on") )
                    {
                        if( member(v,"level") || member(v,"color") ) invalid("A lamp is on/off, a level or a color, not both");
                        l.on = boolean(member(v,"on"));
                    }
                    else if( member(v,"level") )
                    {
                        if( member(v,"color") ) invalid("A lamp is on/off, a level or a color, not both");
                        l.level = uint8_t(integer(member(v,"level"),255));
                    }
                    else
                    {
                        if( !member(v,"color") ) invalid("A lamp is on/off, a level or a color, not none");
                        if( l.control.empty() ) invalid("A color names a control's lamps; give its control, not a lamp number");
                        const auto r = array(member(v,"color"),3,3);
                        std::array<uint8_t,3> rgb;
                        for( size_t i = 0; i < 3; ++i ) rgb[i] = uint8_t(integer(r[i],255));
                        l.color = rgb;
                    }
                    lamps.push_back(std::move(l));
                }
                Control::Lamps r;
                try { r = c.setLamps(lamps); }
                catch( const std::runtime_error& e ) { throw Failure{-32005,e.what()}; }
                std::vector<std::string> unknown;
                for( const auto& u : r.unknown ) unknown.push_back(quote(u));
                return std::string("{\"supported\":") + (r.supported ? "true" : "false") + ",\"sent\":" + std::to_string(r.sent) + ",\"unknown\":" + join(unknown) + '}';
            }
            // The audio device (RFC 0024): what Settings lists and sets.
            if( method == "audio.devices" || method == "audio.set" )
            {
                Control::AudioSetting set;
                if( method == "audio.set" )
                {
                    fields(p,{"output","input","sampleRate","bufferSize"});
                    if( auto v = member(p,"output") ) set.output = std::string(string(v));
                    if( auto v = member(p,"input") ) set.input = std::string(string(v));
                    if( auto v = member(p,"sampleRate") ) set.sampleRate = integer(v);
                    if( auto v = member(p,"bufferSize") ) set.bufferSize = integer(v);
                }
                else fields(p,{});
                Control::AudioDevices d;
                try { d = method == "audio.set" ? c.setAudio(set) : c.audioDevices(); }
                catch( const std::runtime_error& e ) { throw Failure{-32005,e.what()}; }
                auto list = [](const std::vector<Control::AudioDevice>& devices) {
                    std::vector<std::string> out;
                    for( const auto& a : devices )
                    {
                        std::vector<std::string> rates, sizes;
                        for( auto r : a.sampleRates ) rates.push_back(encode(r));
                        for( auto b : a.bufferSizes ) sizes.push_back(std::to_string(b));
                        out.push_back("{\"name\":" + quote(a.name) + ",\"sampleRates\":" + join(rates) + ",\"bufferSizes\":" + join(sizes) + '}');
                    }
                    return join(out);
                };
                return "{\"outputs\":" + list(d.outputs) + ",\"inputs\":" + list(d.inputs) + ",\"output\":" + quote(d.output) + ",\"input\":" + quote(d.input) +
                    ",\"sampleRate\":" + encode(d.sampleRate) + ",\"bufferSize\":" + std::to_string(d.bufferSize) + ",\"source\":" + quote(d.source) +
                    ",\"fixed\":" + (d.fixed ? "true" : "false") + ",\"notice\":" + quote(d.notice) + '}';
            }
            if( method == "graph.get" )
            {
                fields(p,{});
                const auto graph = c.graphState();
                std::vector<std::string> nodes,connections,mappings;
                auto ports = [](const auto& source) {
                    std::vector<std::string> result;
                    for( const auto& port : source )
                        result.push_back("{\"id\":" + std::to_string(port.id) + ",\"name\":" + quote(port.name) +
                            ",\"channels\":" + std::to_string(port.channels) + ",\"flags\":" + std::to_string(port.flags) + '}');
                    return join(result);
                };
                auto lanes = [](const auto& list) {
                    std::vector<std::string> result;
                    for( const auto& [lane, name] : list ) result.push_back("{\"lane\":" + std::to_string(lane) + ",\"name\":" + quote(name) + '}');
                    return join(result);
                };
                for( const auto& n : graph.topology.nodes )
                    nodes.push_back("{\"id\":" + std::to_string(n.id) + ",\"name\":" + quote(graph.names.at(n.id)) +
                        ",\"plugin\":{\"id\":" + quote(n.plugin.id) + ",\"path\":" + quote(n.plugin.path) + ",\"name\":" + quote(n.plugin.name) +
                        ",\"version\":" + quote(n.plugin.version) + ",\"lanes\":" + lanes(n.plugin.lanes) + "},\"audioInputs\":" + ports(n.inputs) + ",\"audioOutputs\":" + ports(n.outputs) +
                        ",\"noteInputs\":" + std::to_string(n.noteInputs) + ",\"noteOutputs\":" + std::to_string(n.noteOutputs) +
                        ",\"enabled\":" + (graph.disabled.count(n.id) ? "false" : "true") + ",\"ringing\":" + (graph.ringing.count(n.id) ? "true" : "false") +
                        ",\"role\":" + (graph.roles.count(n.id) ? quote(graph.roles.at(n.id)) : std::string("null")) +
                        ",\"offMode\":" + (graph.offModes.count(n.id) ? quote(offModeNames[size_t(graph.offModes.at(n.id))]) : std::string("null")) +
                        ",\"shared\":" + (graph.shared.count(n.id) ? "{\"engine\":" + std::to_string(graph.shared.at(n.id).engine) + ",\"channel\":" + std::to_string(graph.shared.at(n.id).channel) +
                                         ",\"bus\":" + std::to_string(graph.shared.at(n.id).bus) + '}' : std::string("null")) +
                        ",\"parameterRevision\":" + std::to_string(graph.parameterRevisions.at(n.id)) + '}');
                auto edges = [&](const auto& list, const char* kind) {
                    for( const auto& [from,to] : list ) connections.push_back("{\"kind\":" + quote(kind) +
                        ",\"from\":" + std::to_string(from) + ",\"to\":" + std::to_string(to) +
                        ",\"draining\":" + (graph.topology.draining.count({from,to}) ? "true" : "false") + '}');
                };
                edges(graph.topology.notes,"notes");
                for(const auto& r:graph.topology.audioRoutes)
                    connections.push_back("{\"kind\":\"audio\",\"from\":"+std::to_string(r.from.node)+",\"to\":"+std::to_string(r.to.node)+
                        ",\"fromPort\":"+std::to_string(r.from.port)+",\"fromChannel\":"+std::to_string(r.from.channel)+
                        ",\"toPort\":"+std::to_string(r.to.port)+",\"toChannel\":"+std::to_string(r.to.channel)+
                        ",\"channels\":"+std::to_string(r.channels)+",\"gain\":"+encode(r.gain)+'}');
                for( const auto& m : graph.topology.mappings )
                    mappings.push_back("{\"from\":" + std::to_string(m.source) + ",\"lane\":" + std::to_string(m.lane) +
                        ",\"to\":" + std::to_string(m.target) + ",\"param\":" + std::to_string(m.param) + '}');
                return "{\"revision\":" + std::to_string(graph.revision) + ",\"staged\":" + (graph.staged ? "true" : "false") +
                    ",\"input\":" + std::to_string(graphInput) + ",\"output\":" + std::to_string(graphOutput) +
                    ",\"audioInputs\":"+ports(graph.topology.audioLayout.inputs)+",\"audioOutputs\":"+ports(graph.topology.audioLayout.outputs)+
                    ",\"nodes\":" + join(nodes) + ",\"connections\":" + join(connections) + ",\"mappings\":" + join(mappings) +
                    ",\"parts\":" + [&]{ std::vector<std::string> v; for( const auto& x : graph.parts ) v.push_back(partJson(x)); return join(v); }() +
                    ",\"wires\":" + [&]{ std::vector<std::string> v; for( const auto& x : graph.wires ) v.push_back(wireJson(x)); return join(v); }() + scenesJson(graph) + '}';
            }
            if(method=="effects.create") {
                fields(p,{"name","source"});
                try{return "{\"node\":"+std::to_string(c.addEffectContext(member(p,"name")?std::string(string(member(p,"name"))):"",node(c,member(p,"source"))))+'}';}
                catch(const std::runtime_error& e){throw Failure{-32004,e.what()};}
            }
            if(method=="instruments.share") {
                fields(p,{"name","source"});
                try{return "{\"node\":"+std::to_string(c.shareInstrument(member(p,"name")?std::string(string(member(p,"name"))):"",node(c,member(p,"source"))))+'}';}
                catch(const std::runtime_error& e){throw Failure{-32004,e.what()};}
            }
            if(method=="effects.resources") {
                fields(p,{"node"});const auto r=c.effectResources(node(c,member(p,"node")));
                if(!r)return "null";
                return "{\"sharedBytes\":"+std::to_string(r->shared_bytes)+",\"contextBytes\":"+std::to_string(r->context_bytes)+",\"capacity\":"+std::to_string(r->capacity)+",\"prepared\":"+std::to_string(r->prepared)+",\"tailActive\":"+(r->tail_active?"true":"false")+'}';
            }
            if( method == "graph.add" )
            {
                fields(p,{"name","path","pluginId"});
                const auto name = member(p,"name") ? std::string(string(member(p,"name"))) : "";
                const auto path = std::string(string(member(p,"path")));
                const auto plugin = member(p,"pluginId") ? std::string(string(member(p,"pluginId"))) : "";
                if( path.empty() || path.find('\0') != std::string::npos ) invalid("Invalid plugin path");
                try { return "{\"node\":" + std::to_string(c.add(name,path,plugin)) + '}'; }
                catch( const std::runtime_error& e ) { throw Failure{-32004,e.what()}; }
            }
            if( method == "graph.enable" ) { fields(p,{"node","enabled"}); c.setNodeEnabled(node(c,member(p,"node")),boolean(member(p,"enabled"))); return R"({"accepted":true})"; }
            if( method == "graph.role" ) { fields(p,{"node","role"}); const auto r = member(p,"role"); c.setNodeRole(node(c,member(p,"node")), r && r->type == json_type_null ? std::string() : std::string(string(r))); return R"({"accepted":true})"; }
            if( method == "graph.offMode" ) { fields(p,{"node","mode"}); const auto m=std::string(string(member(p,"mode"))); if(!validOffMode(m))invalid("Invalid off mode"); c.setNodeOffMode(node(c,member(p,"node")),offModeNamed(m)); return R"({"accepted":true})"; }
            if( method == "master.set" ) { fields(p,{"level","pan"}); c.setMaster(number(member(p,"level")),number(member(p,"pan"))); return R"({"accepted":true})"; }
            if(method=="graph.replace")
            {
                fields(p,{"node","path","pluginId","preset"});
                const auto path=std::string(string(member(p,"path")));
                if(path.empty() || path.find('\0')!=std::string::npos)invalid("Invalid plugin path");
                // Read in order, not as arguments: their evaluation order is the compiler's (clang left to right, GCC right to left), which changed which error came first.
                const auto id=node(c,member(p,"node"));
                const auto pluginId=std::string(string(member(p,"pluginId")));
                const auto preset=member(p,"preset")?std::string(string(member(p,"preset"))):std::string{};
                try{c.replace(id,path,pluginId,preset);}
                catch(const std::runtime_error& e){throw Failure{-32004,e.what()};}
                return "{\"revision\":"+std::to_string(c.graphState().revision)+'}';
            }
            if( method == "harmony.get" )
            {
                fields(p,{});
                std::vector<std::string> parts, scales;
                for( const auto& part : c.graphState().parts ) parts.push_back("{\"part\":" + std::to_string(part.id) + ",\"key\":" + (part.key ? keyJson(*part.key) : std::string("null")) + '}');
                for( const auto& s : padScales() ) scales.push_back(quote(s.first));
                return "{\"key\":" + keyJson(c.key()) + ",\"parts\":" + join(parts) + ",\"scales\":" + join(scales) + '}';
            }
            if( method == "harmony.set" )
            {
                fields(p,{"part","key"});
                const auto key = member(p,"key");
                try
                {
                    if( !member(p,"part") ) c.setKey(keyFrom(key));
                    else c.setPartKey(integer(member(p,"part")), key && key->type == json_type_null ? std::optional<MusicalKey>{} : keyFrom(key));
                }
                catch( const std::invalid_argument& e ) { throw Failure{-32003,e.what()}; }
                return R"({"accepted":true})";
            }
            if( method == "pads.get" ) { fields(p,{}); return padsJson(c.padMap()); }
            if( method == "pads.set" ) { fields(p,{"map"}); c.setPadMap(padsFrom(member(p,"map"))); return R"({"accepted":true})"; }
            if( method == "pads.play" )
            {
                fields(p,{"pad","on","velocity","channel"});
                const auto pad = integer(member(p,"pad"),PadMap::pads - 1);
                const bool on = boolean(member(p,"on"));
                const double velocity = member(p,"velocity") ? number(member(p,"velocity")) : (on ? 1.0 : 0.0);
                if( velocity < 0 || velocity > 1 ) invalid("velocity is 0..1");
                if( !c.pad(pad,on,velocity,member(p,"channel") ? int(integer(member(p,"channel"),15)) : 0) ) throw Failure{ -32005, "UI note queue full; emergency release scheduled" };
                return R"({"accepted":true})";
            }
            if( method == "pads.pressure" )
            {
                fields(p,{"pad","pressure"});
                const auto pressure = number(member(p,"pressure"));
                if( pressure < 0 || pressure > 1 ) invalid("pressure is 0..1");
                if( !c.padPressure(integer(member(p,"pad"),PadMap::pads - 1),pressure) ) throw Failure{ -32005, "UI note queue full; emergency release scheduled" };
                return R"({"accepted":true})";
            }
            if( method == "graph.remove" )
            {
                fields(p,{"node","userWires"});
                auto choice = UserWires::Remove;
                if( member(p,"userWires") )
                {
                    const auto s = string(member(p,"userWires"));
                    if( s == "reconnect" ) choice = UserWires::Reconnect; else if( s != "remove" ) invalid("userWires is remove or reconnect");
                }
                c.remove(node(c,member(p,"node")),choice);
                return R"({"accepted":true})";
            }
            if( method.substr(0,9) == "controls." )
            {
                try
                {
                    if( method == "controls.add" ) { fields(p,{"name","part"}); return "{\"control\":" + std::to_string(c.addMacro(member(p,"name") ? std::string(string(member(p,"name"))) : std::string(), member(p,"part") ? integer(member(p,"part")) : 0)) + '}'; }
                    if( method == "controls.remove" ) { fields(p,{"control"}); c.removeMacro(integer(member(p,"control"))); return R"({"accepted":true})"; }
                    if( method == "controls.name" ) { fields(p,{"control","name"}); c.setMacroName(integer(member(p,"control")),std::string(string(member(p,"name")))); return R"({"accepted":true})"; }
                    if( method == "controls.targets" ) { fields(p,{"control","targets"}); c.setMacroTargets(integer(member(p,"control")),targetsFrom(c,member(p,"targets"))); return R"({"accepted":true})"; }
                    if( method == "controls.source" ) { fields(p,{"control","node","lane"}); const auto from = member(p,"node") ? node(c,member(p,"node")) : NodeId(0); c.setMacroSource(integer(member(p,"control")),from,from && member(p,"lane") ? integer(member(p,"lane")) : 0); return R"({"accepted":true})"; }
                    if( method == "controls.set" ) { fields(p,{"control","value"}); const auto v = number(member(p,"value")); if( v < 0 || v > 1 ) invalid("value is 0..1"); c.setMacro(integer(member(p,"control")),v); return R"({"accepted":true})"; }
                }
                catch( const std::invalid_argument& e ) { throw Failure{-32003,e.what()}; }
            }
            // Physical controls' overrides (RFC 0011), by the control's logical identity.
            if( method == "assignments.get" )
            {
                fields(p,{});
                std::vector<std::string> out;
                for( const auto& o : c.assignments() )
                    out.push_back("{\"control\":" + quote(o.control) + ",\"kind\":\"" + assignmentKinds[size_t(o.target.kind)] + "\",\"node\":" + std::to_string(o.target.node) +
                                  ",\"param\":" + std::to_string(o.target.param) + ",\"id\":" + std::to_string(o.target.id) + ",\"part\":" + std::to_string(o.part) + ( o.passes ? ",\"passes\":true" : "" ) + '}');
                std::vector<std::string> unlinked;
                for( const auto& u : c.unlinked() ) unlinked.push_back( quote( u ) );
                std::string controls;
                for( const auto& m : c.momentary() ) controls += ( controls.empty() ? "" : "," ) + quote( m ) + ":{\"latch\":false}";
                return "{\"assignments\":" + join(out) + ",\"unlinked\":" + join(unlinked) + ",\"physicalControls\":{" + controls + "}}";
            }
            if( method == "assignments.latch" )
            {
                fields(p,{"control","latch"});
                try { c.latch(std::string(string(member(p,"control"))),boolean(member(p,"latch"))); }
                catch( const std::invalid_argument& e ) { throw Failure{-32003,e.what()}; }
                return R"({"accepted":true})";
            }
            if( method == "input.get" )
            {
                fields(p,{});
                return std::string("{\"aftertouch\":\"") + ( c.polyAftertouch() ? "poly" : "channel" ) + "\",\"controls\":" + ( c.controls() ? "true" : "false" ) + '}';
            }
            if( method == "input.set" )
            {
                fields(p,{"aftertouch","controls"});
                if( const auto a = member(p,"aftertouch") ) { const auto mode = string(a); if( mode != "channel" && mode != "poly" ) throw Failure{-32602,"aftertouch is channel or poly"}; c.setPolyAftertouch( mode == "poly" ); }
                if( const auto ctl = member(p,"controls") ) c.setControls( boolean(ctl) );
                return R"({"accepted":true})";
            }
            if( method == "assignments.reset" )
            {
                fields(p,{"control"});
                try { c.resetControl(std::string(string(member(p,"control")))); }
                catch( const std::invalid_argument& e ) { throw Failure{-32003,e.what()}; }
                return R"({"accepted":true})";
            }
            if( method == "assignments.takeUp" )
            {
                fields(p,{"part","node"});
                const auto part = integer(member(p,"part"));
                const auto one = member(p,"node");
                const NodeId only = one ? node(c,one) : 0;
                try { return "{\"added\":" + std::to_string(c.takeUp(part,only)) + '}'; }
                catch( const std::invalid_argument& e ) { throw Failure{-32003,e.what()}; }
            }
            if( method == "assignments.controls" )
            {
                fields(p,{"part"});
                auto target = [](const Assignment& a) { return "{\"kind\":\"" + std::string(assignmentKinds[size_t(a.kind)]) + "\",\"node\":" + std::to_string(a.node) + ",\"param\":" + std::to_string(a.param) + ",\"id\":" + std::to_string(a.id) + '}'; };
                std::vector<std::string> out;
                try
                {
                    for( const auto& s : c.controlStates(member(p,"part") ? integer(member(p,"part")) : 0) )
                    {
                        std::vector<std::string> also, parts;
                        for( const auto& a : s.also ) also.push_back(target(a));
                        for( const auto& [part,a] : s.parts ) parts.push_back("{\"part\":" + std::to_string(part) + ",\"target\":" + target(a) + '}');
                        out.push_back("{\"control\":" + quote(s.control) + ",\"function\":" + quote(s.function) + ",\"follows\":" + quote(s.follows) + ",\"status\":" + quote(s.status) +
                                      ",\"default\":{\"target\":" + target(s.defaultTarget) + ",\"label\":" + quote(s.defaultLabel) + ",\"layer\":" + quote(s.defaultLayer) + "},\"target\":" + target(s.target) +
                                      ",\"label\":" + quote(s.label) + ",\"layer\":" + quote(s.layer) + ",\"also\":" + join(also) + ",\"parts\":" + join(parts) + ",\"passes\":" + ( s.passes ? "true" : "false" ) +
                                      ",\"unlinked\":" + ( s.unlinked ? "true" : "false" ) + ",\"momentary\":" + ( s.momentary ? "true" : "false" ) + '}');
                    }
                }
                catch( const std::invalid_argument& e ) { throw Failure{-32003,e.what()}; }
                return "{\"controls\":" + join(out) + '}';
            }
            if( method == "assignments.link" )
            {
                fields(p,{"control","linked"});
                try { c.link(std::string(string(member(p,"control"))),boolean(member(p,"linked"))); }
                catch( const std::invalid_argument& e ) { throw Failure{-32003,e.what()}; }
                return R"({"accepted":true})";
            }
            if( method == "assignments.set" )
            {
                fields(p,{"control","kind","node","param","id","part","passes","stack"});
                Assignment t;
                const auto kind = string(member(p,"kind"));
                const auto at = std::find_if(assignmentKinds.begin(), assignmentKinds.end(), [&](const char* k) { return kind == k; });
                if( at == assignmentKinds.end() ) invalid("kind is none, parameter, control, partLevel, partMute, scene or panic");
                t.kind = Assignment::Kind(at - assignmentKinds.begin());
                if( t.kind == Assignment::Kind::Parameter ) { t.node = node(c,member(p,"node")); t.param = integer(member(p,"param")); }
                else if( t.kind != Assignment::Kind::None && t.kind != Assignment::Kind::Panic ) t.id = integer(member(p,"id"));
                const bool stack = member(p,"stack") && boolean(member(p,"stack"));
                if( stack && member(p,"part") && integer(member(p,"part")) ) invalid("stack adds to the Performance's assignments: part is 0");
                try
                {
                    if( stack ) c.addAssignment(std::string(string(member(p,"control"))),t);
                    else c.assign(std::string(string(member(p,"control"))),t,member(p,"part") ? integer(member(p,"part")) : 0,member(p,"passes") ? boolean(member(p,"passes")) : false);
                }
                catch( const std::invalid_argument& e ) { throw Failure{-32003,e.what()}; }
                return R"({"accepted":true})";
            }
            if( method.substr(0,7) == "scenes." )
            {
                try
                {
                    if( method == "scenes.add" ) { fields(p,{"name"}); return "{\"scene\":" + std::to_string(c.addScene(member(p,"name") ? std::string(string(member(p,"name"))) : std::string())) + '}'; }
                    if( method == "scenes.store" ) { fields(p,{"scene"}); c.storeScene(integer(member(p,"scene"))); return R"({"accepted":true})"; }
                    if( method == "scenes.select" ) { fields(p,{"scene"}); c.selectScene(integer(member(p,"scene"))); return R"({"accepted":true})"; }
                    if( method == "scenes.remove" ) { fields(p,{"scene"}); c.removeScene(integer(member(p,"scene"))); return R"({"accepted":true})"; }
                    if( method == "scenes.name" ) { fields(p,{"scene","name"}); c.setSceneName(integer(member(p,"scene")),std::string(string(member(p,"name")))); return R"({"accepted":true})"; }
                    if( method == "scenes.scope" )
                    {
                        fields(p,{"scene","scope"});
                        const auto list = member(p,"scope");
                        if( !list || list->type != json_type_array ) invalid("scope is an array of kinds");
                        uint32_t scope = 0;
                        for( auto* e = static_cast<const json_array_s*>(list->payload)->start; e; e = e->next )
                        {
                            const auto name = std::string(string(e->value));
                            const auto at = std::find(sceneKinds.begin(), sceneKinds.end(), name);
                            if( at == sceneKinds.end() ) invalid("a kind is enabled, mutes, mix, parameters, mappings or zones");
                            scope |= 1u << (at - sceneKinds.begin());
                        }
                        c.setSceneScope(integer(member(p,"scene")), scope);
                        return R"({"accepted":true})";
                    }
                    if( method == "scenes.transition" )
                    {
                        fields(p,{"scene","glide","curve","launch"});
                        auto pick = [&](const char* key, const auto& names) {
                            const auto v = member(p,key);
                            if( !v ) return size_t(0);
                            const auto name = std::string(string(v));
                            const auto at = std::find(names.begin(), names.end(), name);
                            if( at == names.end() ) invalid("curve is linear, ease or equal-power; launch is now, beat or bar");
                            return size_t(at - names.begin());
                        };
                        const auto glide = member(p,"glide") ? integer(member(p,"glide")) : 0;
                        c.setSceneTransition(integer(member(p,"scene")), glide, Scene::Curve(pick("curve", sceneCurves)), Scene::Launch(pick("launch", sceneLaunches)));
                        return R"({"accepted":true})";
                    }
                    if( method == "scenes.tempo" )
                    {
                        fields(p,{"scene","tempo","seconds","beats","curve"});
                        const auto tempo = member(p,"tempo"), seconds = member(p,"seconds"), beats = member(p,"beats");
                        if( seconds && beats ) invalid("A scene tempo change is over seconds or beats, not both");
                        if( (seconds || beats || member(p,"curve")) && !tempo ) invalid("A scene tempo change needs a tempo");
                        if( (seconds && !(number(seconds) > 0)) || (beats && !(number(beats) > 0)) ) invalid("A scene tempo change takes a positive length");
                        Transport::TempoCurve curve = Transport::TempoCurve::Linear;
                        if( member(p,"curve") )
                        {
                            const auto name = string(member(p,"curve"));
                            if( name == "linear" ) curve = Transport::TempoCurve::Linear;
                            else if( name == "exponential" ) curve = Transport::TempoCurve::Exponential;
                            else if( name == "s-curve" ) curve = Transport::TempoCurve::SCurve;
                            else invalid("Unknown tempo curve");
                        }
                        c.setSceneTempo(integer(member(p,"scene")), tempo ? std::optional<double>(number(tempo)) : std::nullopt,
                                        seconds ? number(seconds) : beats ? -number(beats) : 0.0, curve);
                        return R"({"accepted":true})";
                    }
                    if( method == "scenes.untouched" )
                    {
                        fields(p,{"parameters"});
                        const auto list = member(p,"parameters");
                        if( !list || list->type != json_type_array ) invalid("parameters is an array of {node, param}");
                        std::vector<SceneParameter> parameters;
                        for( auto* e = static_cast<const json_array_s*>(list->payload)->start; e; e = e->next )
                        {
                            fields(e->value,{"node","param"});
                            if( parameters.size() == 65536 ) invalid("At most 65536 untouched parameters");
                            parameters.push_back({node(c,member(e->value,"node")),integer(member(e->value,"param"))});
                        }
                        c.setSceneUntouched(parameters);
                        return R"({"accepted":true})";
                    }
                }
                catch( const std::invalid_argument& e ) { throw Failure{-32003,e.what()}; }
            }
            if( method == "edit.undo" || method == "edit.redo" || method == "edit.history" )
            {
                if( method == "edit.undo" ) c.undo();
                if( method == "edit.redo" ) c.redo();
                if( method == "edit.history" ) c.recordEdits(); // an edit that needs no commit is a step when answered, not at the tick
                const auto h = c.history();
                return "{\"undo\":" + quote(h.undo) + ",\"redo\":" + quote(h.redo) + '}';
            }
            if( method.substr(0,6) == "parts." || method.substr(0,6) == "wires." )
            {
                try
                {
                    if( method == "parts.add" )
                    {
                        fields(p,{"name","input","output"});
                        PartInput input;
                        if( const auto in = member(p,"input") ) input = inputFrom(in);
                        const auto name = member(p,"name") ? std::string(string(member(p,"name"))) : std::string();
                        const auto output = member(p,"output") ? std::optional<uint32_t>(integer(member(p,"output"))) : std::nullopt;
                        return "{\"part\":" + std::to_string(c.addPart(name,input,output)) + '}';
                    }
                    if( method == "parts.output" )
                    {
                        fields(p,{"part","bus","port"});
                        const auto bus = member(p,"bus") ? integer(member(p,"bus")) : 0;
                        if( bus && member(p,"port") ) invalid("A part plays through a bus or to a port, not both");
                        c.setPartOutput(integer(member(p,"part")),bus,member(p,"port") ? std::optional<uint32_t>(integer(member(p,"port"))) : std::nullopt);
                        return R"({"accepted":true})";
                    }
                    if( method == "parts.send" )
                    {
                        fields(p,{"part","bus","level"});
                        c.setSend(integer(member(p,"part")),integer(member(p,"bus")),member(p,"level") ? std::optional<double>(number(member(p,"level"))) : std::nullopt);
                        return R"({"accepted":true})";
                    }
                    if( method == "parts.level" ) { fields(p,{"part","level","mute"}); c.setPartLevel(integer(member(p,"part")),number(member(p,"level")),boolean(member(p,"mute"))); return R"({"accepted":true})"; }
                    if( method == "parts.pan" ) { fields(p,{"part","pan"}); c.setPartPan(integer(member(p,"part")),number(member(p,"pan"))); return R"({"accepted":true})"; }
                    if( method == "parts.solo" ) { fields(p,{"part","solo"}); c.setPartSolo(integer(member(p,"part")),boolean(member(p,"solo"))); return R"({"accepted":true})"; }
                    if( method == "parts.meters" || method == "wires.meters" )
                    {
                        std::vector<std::string> meters;
                        auto add = [&](const char* key, uint32_t id, double peak, const std::vector<double>& values, std::string more = {}) {
                            std::vector<std::string> channels;
                            for( const auto v : values ) channels.push_back( encode( v ) );
                            meters.push_back("{\"" + std::string(key) + "\":" + std::to_string(id) + ",\"peak\":" + encode(peak) + ",\"channels\":" + join(channels) + more + '}');
                        };
                        if( method == "parts.meters" ) for( const auto& m : c.partMeters() ) add("part", m.part, m.peak, m.channels, ",\"stolen\":" + std::to_string(m.stolen) + ",\"hardChokes\":" + std::to_string(m.hardChokes));
                        else for( const auto& m : c.wireMeters() ) add("wire", m.wire, m.peak, m.channels);
                        return "{\"meters\":" + join(meters) + '}';
                    }
                    if( method == "parts.name" ) { fields(p,{"part","name"}); c.setPartName(integer(member(p,"part")),std::string(string(member(p,"name")))); return R"({"accepted":true})"; }
                    if( method == "parts.input" ) { fields(p,{"part","input"}); c.setPartInput(integer(member(p,"part")),inputFrom(member(p,"input"))); return R"({"accepted":true})"; }
                    if( method == "parts.midiOut" )
                    {
                        fields(p,{"part","midiOut"});const auto out=member(p,"midiOut");fields(out,{"devices","channel"});
                        PartMidiOut midiOut;
                        if( member(out,"devices") ) midiOut.devices = devicesFrom(member(out,"devices"));
                        if( member(out,"channel") ) midiOut.channel = uint8_t(integer(member(out,"channel"),16));
                        c.setPartMidiOut(integer(member(p,"part")),midiOut);
                        return R"({"accepted":true})";
                    }
                    if( method == "wires.zones" ) { fields(p,{"wire","zones"}); c.setZones(integer(member(p,"wire")),zonesFrom(member(p,"zones"))); return R"({"accepted":true})"; }
                    if( method == "parts.remove" ) { fields(p,{"part"}); c.removePart(integer(member(p,"part"))); return R"({"accepted":true})"; }
                    if( method == "parts.insert" ) { fields(p,{"part","index","node","split","lane"}); c.insertIntoPart(integer(member(p,"part")),integer(member(p,"index")),node(c,member(p,"node")),placeFrom(p)); return R"({"accepted":true})"; }
                    if( method == "parts.removeNode" ) { fields(p,{"part","node"}); c.removeFromPart(integer(member(p,"part")),node(c,member(p,"node"))); return R"({"accepted":true})"; }
                    if( method == "parts.move" ) { fields(p,{"part","from","to","split","lane"}); c.movePartNode(integer(member(p,"part")),integer(member(p,"from")),integer(member(p,"to")),placeFrom(p)); return R"({"accepted":true})"; }
                    if( method == "parts.addSplit" )
                    {
                        fields(p,{"part","index","split","lane","kind","splitter","joiner"});
                        auto kind = Split::Kind::Copy;
                        if( member(p,"kind") )
                        {
                            const auto name = string(member(p,"kind"));
                            const auto at = std::find_if(splitKinds.begin(), splitKinds.end(), [&](const char* k) { return name == k; });
                            if( at == splitKinds.end() ) invalid("kind is copy, leftRight, midSide, bands or ports");
                            kind = Split::Kind(at - splitKinds.begin());
                        }
                        const NodeId splitter = member(p,"splitter") ? node(c,member(p,"splitter")) : 0, joiner = member(p,"joiner") ? node(c,member(p,"joiner")) : 0;
                        return "{\"split\":" + std::to_string(c.addSplit(integer(member(p,"part")),integer(member(p,"index")),placeFrom(p),kind,splitter,joiner)) + '}';
                    }
                    if( method == "parts.removeSplit" ) { fields(p,{"part","split"}); c.removeSplit(integer(member(p,"part")),integer(member(p,"split"))); return R"({"accepted":true})"; }
                    if( method == "parts.addLane" ) { fields(p,{"part","split"}); return "{\"lane\":" + std::to_string(c.addLane(integer(member(p,"part")),integer(member(p,"split")))) + '}'; }
                    if( method == "parts.removeLane" ) { fields(p,{"part","split","lane"}); c.removeLane(integer(member(p,"part")),integer(member(p,"split")),integer(member(p,"lane"))); return R"({"accepted":true})"; }
                    if( method == "parts.lane" )
                    {
                        // Fields left out keep their current values.
                        fields(p,{"part","split","lane","zones","level","pan","mute","solo"});
                        const auto part = integer(member(p,"part")), split = integer(member(p,"split")), lane = integer(member(p,"lane"));
                        Lane l;
                        for( const auto& x : c.graphState().parts ) if( x.id == part )
                            for( const auto& s : x.splits ) if( s.id == split && lane < s.lanes.size() ) l = s.lanes[lane];
                        if( member(p,"zones") ) l.zones = zonesFrom(member(p,"zones"));
                        if( member(p,"level") ) l.level = number(member(p,"level"));
                        if( member(p,"pan") ) l.pan = number(member(p,"pan"));
                        if( member(p,"mute") ) l.mute = boolean(member(p,"mute"));
                        if( member(p,"solo") ) l.solo = boolean(member(p,"solo"));
                        c.setLane(part,split,lane,l);
                        return R"({"accepted":true})";
                    }
                    if( method == "wires.connect" )
                    {
                        fields(p,{"kind","from","to","fromPort","toPort","channels","level","pan","zones"});
                        Wire w;
                        const auto kind = string(member(p,"kind"));
                        if( kind != "audio" && kind != "notes" ) invalid("Unknown wire kind");
                        w.kind = kind == "audio" ? WireKind::Audio : WireKind::Notes;
                        w.from = node(c,member(p,"from"),true); w.to = node(c,member(p,"to"),true);
                        if( w.kind == WireKind::Audio ) { w.fromPort = integer(member(p,"fromPort")); w.toPort = integer(member(p,"toPort")); }
                        else if( member(p,"fromPort") || member(p,"toPort") || member(p,"channels") ) invalid("Note wires have no ports or channels");
                        if( const auto pairs = member(p,"channels") )
                        {
                            if( pairs->type != json_type_array ) invalid("channels is an array of [from, to] pairs");
                            for( auto* e = static_cast<const json_array_s*>(pairs->payload)->start; e; e = e->next )
                            {
                                if( !e->value || e->value->type != json_type_array || static_cast<const json_array_s*>(e->value->payload)->length != 2 ) invalid("channels is an array of [from, to] pairs");
                                const auto* first = static_cast<const json_array_s*>(e->value->payload)->start;
                                w.channels.push_back({integer(first->value,Graph::maxAudioChannels - 1),integer(first->next->value,Graph::maxAudioChannels - 1)});
                                if( w.channels.size() > Graph::maxAudioChannels ) invalid("Too many channel pairs");
                            }
                        }
                        if( member(p,"zones") ) { if( w.kind != WireKind::Notes ) invalid("Only note wires have zones"); w.zones = zonesFrom(member(p,"zones")); }
                        if( member(p,"level") ) w.level = number(member(p,"level"));
                        if( member(p,"pan") ) w.pan = number(member(p,"pan"));
                        return "{\"wire\":" + std::to_string(c.connectPorts(w)) + '}';
                    }
                    if( method == "wires.disconnect" ) { fields(p,{"wire"}); c.disconnectWire(integer(member(p,"wire"))); return R"({"accepted":true})"; }
                    if( method == "wires.enable" ) { fields(p,{"wire","enabled"}); c.setWireEnabled(integer(member(p,"wire")),boolean(member(p,"enabled"))); return R"({"accepted":true})"; }
                    if( method == "wires.mix" )
                    {
                        fields(p,{"wire","level","pan","mute","solo"});
                        c.setMix(integer(member(p,"wire")),number(member(p,"level")),number(member(p,"pan")),boolean(member(p,"mute")),boolean(member(p,"solo")));
                        return R"({"accepted":true})";
                    }
                }
                catch( const std::invalid_argument& e ) { throw Failure{-32003,e.what()}; }
            }
            if( method == "graph.connect" || method == "graph.disconnect" )
            {
                fields(p,{"kind","from","to","fromPort","fromChannel","toPort","toChannel","channels","gain"});
                const auto kind = string(member(p,"kind"));
                if( kind != "audio" && kind != "notes" ) invalid("Unknown connection kind");
                const auto from = node(c,member(p,"from"),true), to = node(c,member(p,"to"),true);
                const bool explicitRoute=member(p,"fromPort") || member(p,"fromChannel") || member(p,"toPort") || member(p,"toChannel") || member(p,"channels") || member(p,"gain");
                if(explicitRoute && kind!="audio")invalid("Port/channel routing requires an audio connection");
                AudioConnection route{{from,0,0},{to,0,0}};
                if(explicitRoute)
                {
                    route.from.port=integer(member(p,"fromPort"));route.from.channel=integer(member(p,"fromChannel"));
                    route.to.port=integer(member(p,"toPort"));route.to.channel=integer(member(p,"toChannel"));
                    route.channels=member(p,"channels")?integer(member(p,"channels")):1;
                    route.gain=member(p,"gain")?number(member(p,"gain")):1.0;
                }
                try
                {
                    if(explicitRoute)
                    {if(method=="graph.connect")c.connectAudio(route);else c.disconnectAudio(route);}
                    else if( method == "graph.connect" )
                    {
                        if( kind == "audio" ) c.connectAudio(from,to); else c.connectNotes(from,to);
                    }
                    else { if( kind == "audio" ) c.disconnectAudio(from,to); else c.disconnectNotes(from,to); }
                }
                catch( const std::invalid_argument& e ) { throw Failure{-32003,e.what()}; }
                return R"({"accepted":true})";
            }
            if( method == "graph.map" || method == "graph.unmap" )
            {
                const bool map = method == "graph.map";
                if( map ) fields(p,{"from","lane","to","param"}); else fields(p,{"from","lane"});
                const auto from = node(c,member(p,"from")), lane = integer(member(p,"lane"));
                const auto to = map ? node(c,member(p,"to")) : 0;
                const auto param = map ? parameter(c,to,member(p,"param")) : 0;
                try { if( map ) c.mapParameter(from,lane,to,param); else c.unmapParameter(from,lane); }
                catch( const std::invalid_argument& e ) { throw Failure{-32003,e.what()}; }
                return R"({"accepted":true})";
            }
            if( method == "graph.commit" )
            {
                fields(p,{});
                try { c.commit(); }
                catch( const std::runtime_error& e ) { throw Failure{-32003,e.what()}; }
                return "{\"revision\":" + std::to_string(c.graphState().revision) + '}';
            }
            if( method == "params.gesture" )
            {
                fields(p,{"node","param","begin"});
                const auto n = node(c,member(p,"node"));
                const auto id = parameter(c,n,member(p,"param"));
                if( !c.parameterGesture(n,id,boolean(member(p,"begin"))) )
                    throw Failure{-32005,"Pending parameter command store full"};
                return R"({"accepted":true})";
            }
            if( method == "params.list" )
            {
                // A rich view's fields, a time field's seconds and an algorithm's routings, when it is part of one.
                auto view = [](const Control::ParamInfo& v) {
                    if(!v.view) return std::string();
                    std::string text = ",\"view\":" + std::to_string(v.view) + ",\"field\":" + quote(fieldName(v.field)) + ",\"index\":" + std::to_string(v.index);
                    if(!v.seconds.empty())
                    {
                        std::vector<std::string> seconds;
                        for(const auto s : v.seconds) seconds.push_back(encode(s));
                        text += ",\"seconds\":" + join(seconds);
                    }
                    if(v.algorithms.empty()) return text;
                    std::vector<std::string> routings;
                    for(const auto& a : v.algorithms)
                    {
                        std::vector<std::string> inputs;
                        for(size_t k = 0; k < 8; ++k) inputs.push_back(std::to_string(a[k]));
                        routings.push_back("{\"inputs\":" + join(inputs) + ",\"carriers\":" + std::to_string(a[8]) + ",\"feedbackFrom\":" + std::to_string(a[9]) + ",\"feedbackTo\":" + std::to_string(a[10]) + '}');
                    }
                    return text + ",\"algorithms\":" + join(routings);
                };
                fields(p, {"node"});
                const auto n = node(c, member(p,"node"));
                std::vector<std::string> values;
                for( const auto& v : c.parameters(n) )
                    values.push_back( "{\"id\":" + std::to_string(v.id) + ",\"name\":" + quote(v.name) +
                        ",\"minimum\":" + encode(v.minimum) + ",\"maximum\":" + encode(v.maximum) +
                        ",\"defaultValue\":" + encode(v.defaultValue) + ",\"stepped\":" + (v.stepped ? "true" : "false") +
                        ",\"flags\":" + std::to_string(v.flags) + ",\"module\":" + quote(v.module) +
                        ",\"widget\":" + quote(widgetName(v.widget)) + ",\"priority\":" + std::to_string(v.priority) + ",\"group\":" + std::to_string(v.group) +
                        (v.widget == OSCAIRN_WIDGET_RANGE ? ",\"rangeHigh\":" + std::to_string(v.rangeHigh) : std::string()) +
                        (v.role ? ",\"role\":" + quote(roleName(v.role)) : std::string()) + view(v) + '}' );
                return "{\"node\":" + std::to_string(n) + ",\"parameters\":" + join(values) + '}';
            }
            if( method == "params.get" || method == "params.set" )
            {
                const bool set = method == "params.set";
                fields(p, {"values"});
                struct Change { NodeId node; uint32_t param; double value; };
                std::vector<Change> changes;
                std::set<std::pair<NodeId, uint32_t>> addresses;
                // Validate the whole list before submitting anything to plugin queues.
                for( auto v : array(member(p,"values"), JsonRpc::maxParameterChanges) )
                {
                    if( set ) fields(v, {"node","param","value"});
                    else fields(v, {"node","param"});
                    const auto n = node(c, member(v,"node"));
                    const auto id = parameter(c, n, member(v,"param"));
                    if( !addresses.emplace(n,id).second ) invalid("Duplicate parameter address");
                    const auto value = set ? number(member(v,"value")) : 0.0;
                    if( set && (c.parameterInfo(n,id).flags & CLAP_PARAM_IS_READONLY) ) invalid("Parameter is read-only");
                    changes.push_back({n,id,value});
                }
                std::vector<std::string> values;
                struct Step { Control& c; bool open; ~Step() { if( open ) c.endStep(); } } step{ c, set };
                if( set ) c.beginStep(); // the values of one request are one step to undo
                for( const auto& change : changes )
                {
                    if( set && !c.setParameter(change.node, change.param, change.value) )
                        throw Failure{ -32005, "Pending parameter command store full", "{\"accepted\":" + std::to_string(values.size()) +
                            ",\"index\":" + std::to_string(values.size()) + '}' };
                    values.push_back("{\"node\":" + std::to_string(change.node) + ",\"param\":" + std::to_string(change.param) +
                        ",\"value\":" + encode(c.parameter(change.node,change.param)) + '}');
                }
                return "{\"values\":" + join(values) + '}';
            }
            if( method == "params.text" )
            {
                fields(p, {"node","param","value"});
                const auto n = node(c, member(p,"node"));
                const auto id = parameter(c,n,member(p,"param"));
                return "{\"text\":" + quote(c.parameterText(n,id,number(member(p,"value")))) + '}';
            }
            // RFC 0051: the numbers a plugin computes for its layout's widgets.
            if( method == "widgets.data" )
            {
                fields(p, {"node","feeds"});
                const auto n = node(c, member(p,"node"));
                std::vector<std::pair<std::string,std::optional<uint32_t>>> asked;
                for( auto f : array(member(p,"feeds"),OSCAIRN_WIDGET_DATA_MAX_FEEDS) )
                {
                    fields(f, {"name","revision"});
                    const std::string name( string(member(f,"name")) );
                    for( const auto& a : asked ) if( a.first == name ) invalid("Duplicate feed");
                    const auto revision = member(f,"revision");
                    asked.emplace_back(name, revision ? std::optional(integer(revision)) : std::nullopt);
                }
                std::vector<std::string> out;
                for( const auto& [name, known] : asked )
                    if( const auto feed = c.widgetFeed(n,name,known) )
                    {
                        auto entry = "{\"name\":" + quote(name) + ",\"revision\":" + std::to_string(feed->revision);
                        if( feed->values )
                        {
                            std::vector<std::string> numbers;
                            for( const float v : *feed->values ) { char text[32]; numbers.emplace_back(text, std::to_chars(text,text+sizeof text,v).ptr); }
                            entry += ",\"values\":" + join(numbers);
                        }
                        out.push_back(entry + '}');
                    }
                return "{\"feeds\":" + join(out) + '}';
            }
            if( method == "transport.get" ) { fields(p, {}); return transport(c); }
            // RFC 0004: the accelerators this engine offers plugins, read-only.
            if( method == "hardware.capabilities" ) { fields(p, {}); return hardware::current().json(); }
            if( method == "transport.set" )
            {
                fields(p, {"playing","tempo","clockSource","clockOutputs","ramp"});
                const auto play = member(p,"playing"), tempo = member(p,"tempo"), source = member(p,"clockSource"), outputs = member(p,"clockOutputs"), ramp = member(p,"ramp");
                if( !play && !tempo && !source && !outputs && !ramp ) invalid("No transport fields supplied");
                const auto clockOutputs = outputs ? devicesFrom(outputs) : std::vector<DeviceRule>{};
                const bool playing = play ? boolean(play) : false;
                const double bpm = tempo ? number(tempo) : 120;
                if( bpm < 1 || bpm > 1000 ) invalid("Tempo must be between 1 and 1000 BPM");
                const auto clock = source ? string(source) : "internal";
                if( clock != "internal" && clock != "midi" ) invalid("Unknown clock source");
                // A ramp: `seconds` or `beats` (one of them) and `curve`; it needs `tempo`.
                double length = 0; Transport::TempoCurve curve = Transport::TempoCurve::Linear;
                if( ramp )
                {
                    fields(ramp, {"seconds","beats","curve"});
                    const auto seconds = member(ramp,"seconds"), beats = member(ramp,"beats");
                    if( !tempo ) invalid("A tempo ramp needs a tempo");
                    if( seconds && beats ) invalid("A ramp is over seconds or beats, not both");
                    if( !seconds && !beats ) invalid("A ramp needs seconds or beats");
                    length = seconds ? number(seconds) : -number(beats);
                    if( !(std::abs(length) > 0) || (seconds ? length < 0 : length > 0) ) invalid("A ramp takes a positive length");
                    if( member(ramp,"curve") )
                    {
                        const auto name = string(member(ramp,"curve"));
                        if( name == "linear" ) curve = Transport::TempoCurve::Linear;
                        else if( name == "exponential" ) curve = Transport::TempoCurve::Exponential;
                        else if( name == "s-curve" ) curve = Transport::TempoCurve::SCurve;
                        else invalid("Unknown tempo curve");
                    }
                    if( length == 0 ) invalid("A ramp needs a length of seconds or beats");
                }
                if( ramp ) c.rampTempo(bpm,length,curve);
                else if( tempo ) c.setTempo(bpm);
                if( play ) c.setPlaying(playing);
                if( source ) c.setClockSource(clock == "internal" ? Transport::ClockSource::Internal : Transport::ClockSource::MidiClock);
                if( outputs ) c.setClockOutputs(clockOutputs);
                return R"({"accepted":true})";
            }
            if( method == "notes.panic" )
            {
                fields(p, {});
                c.allNotesOff();
                return R"({"accepted":true})";
            }
            if( method == "midi.ignore" )
            {
                fields(p, {"inputs"});
                std::vector<std::string> names;
                for(auto t:array(member(p,"inputs"),64,0))names.push_back(std::string(string(t)));
                c.ignoreMidiInputs(names);
                return R"({"accepted":true})";
            }
            if( method == "controllers.set" )
            {
                fields(p, {"groups","ports"});
                std::vector<ControlGroup> groups;
                for(auto g:array(member(p,"groups"),64,0))groups.push_back(controlGroup(g));
                std::vector<Control::ControllerPort> ports;
                for(auto x:array(member(p,"ports"),64,0))
                {
                    fields(x, {"input","device","port"});
                    const auto port = integer(member(x,"port"));
                    if(!port) invalid("ports count from 1");
                    ports.push_back({std::string(string(member(x,"input"))),std::string(string(member(x,"device"))),port});
                }
                c.setControllers(groups, ports);
                return R"({"accepted":true})";
            }
            if( method == "controllers.view" )
            {
                fields(p, {"part","screen","lists","positions"});
                Control::ControlView view;
                if(member(p,"lists"))view.lists = boolean(member(p,"lists"));
                if(member(p,"part"))view.part = integer(member(p,"part"));
                if(const auto s = member(p,"screen"))
                {
                    fields(s, {"name","params"});
                    ScreenPage page; page.name = std::string(string(member(s,"name")));
                    for(auto a:array(member(s,"params"),64,0))
                    {
                        fields(a, {"kind","node","param","id","high"});
                        Assignment t;
                        t.kind = Assignment::Kind(named(assignmentKinds, string(member(a,"kind")), "kind is parameter, control, partLevel, partMute or scene"));
                        uint32_t high = 0;
                        if( t.kind == Assignment::Kind::Parameter ) { t.node = node(c,member(a,"node")); t.param = integer(member(a,"param")); if(member(a,"high")) high = integer(member(a,"high")); }
                        else if( t.kind != Assignment::Kind::None ) t.id = integer(member(a,"id"));
                        page.params.push_back(t);
                        page.highs.push_back(high);
                    }
                    view.screen = std::move(page);
                }
                if(const auto list = member(p,"positions"))
                    for(auto x:array(list,64,0)) { fields(x, {"group","position"}); view.positions.push_back({integer(member(x,"group")), integer(member(x,"position"))}); }
                try { c.setControlView(view); } catch( const std::invalid_argument& e ) { throw Failure{-32003,e.what()}; }
                return R"({"accepted":true})";
            }
            if( method == "controllers.get" ) { fields(p, {}); return controllers(c); }
            // External controllers' ports (RFC 0024): what Settings lists and chooses.
            if( method == "controllers.inputs" || method == "controllers.choose" || method == "controllers.ignore" )
            {
                std::vector<Control::MidiPort> ports;
                try
                {
                    if( method == "controllers.choose" )
                    {
                        fields(p, {"input","profiles","automatic"});
                        const auto input = std::string(string(member(p,"input")));
                        const auto list = member(p,"profiles"), automatic = member(p,"automatic");
                        if( !list == !(automatic && boolean(automatic)) ) invalid("Give the profiles, or automatic: true");
                        std::optional<std::vector<std::string>> ids;
                        if( list ) { ids.emplace(); for( auto id : array(list,16,0) ) ids->push_back(std::string(string(id))); }
                        ports = c.chooseMidiPort(input, ids);
                    }
                    else if( method == "controllers.ignore" )
                    {
                        fields(p, {"input","ignored"});
                        ports = c.ignoreMidiPort(std::string(string(member(p,"input"))), boolean(member(p,"ignored")));
                    }
                    else { fields(p, {}); ports = c.midiPorts(); }
                }
                catch( const std::runtime_error& e ) { throw Failure{-32005,e.what()}; }
                auto ids = [](const std::vector<std::string>& list) { std::vector<std::string> out; for( const auto& id : list ) out.push_back(quote(id)); return join(out); };
                std::vector<std::string> out;
                for( const auto& port : ports )
                {
                    std::vector<std::string> profiles;
                    for( const auto& f : port.profiles ) profiles.push_back("{\"id\":" + quote(f.id) + ",\"name\":" + quote(f.name) + '}');
                    out.push_back("{\"name\":" + quote(port.name) + ",\"profiles\":" + join(profiles) + ",\"automatic\":" + (port.automatic ? "true" : "false") + ",\"chosen\":" + ids(port.chosen) +
                        ",\"playing\":" + ids(port.playing) + ",\"use\":" + quote(port.use) + ",\"ignored\":" + (port.ignored ? "true" : "false") + '}');
                }
                return "{\"inputs\":" + join(out) + '}';
            }
            if( method == "notes.send" )
            {
                fields(p, {"on","key","velocity","channel","input"});
                const bool on = boolean(member(p,"on"));
                const auto key = integer(member(p,"key"),127);
                const auto channel = member(p,"channel") ? integer(member(p,"channel"),15) : 0;
                const auto velocity = member(p,"velocity") ? number(member(p,"velocity")) : (on ? 1.0 : 0.0);
                if( velocity < 0 || velocity > 1 ) invalid("Velocity must be between 0 and 1");
                const auto input = member(p,"input") ? std::string(string(member(p,"input"))) : std::string();
                if( member(p,"input") && input.empty() ) invalid("Empty input name");
                if( !c.note(on,static_cast<int>(key),velocity,static_cast<int>(channel),input) )
                    throw Failure{ -32005, "UI note queue full; emergency release scheduled" };
                return R"({"accepted":true})";
            }
            if( method == "notes.controller" )
            {
                fields(p, {"controller","value","channel","input"});
                const auto controller = integer(member(p,"controller"),119);
                const auto value = integer(member(p,"value"),127);
                const auto channel = member(p,"channel") ? integer(member(p,"channel"),15) : 0;
                const auto input = member(p,"input") ? std::string(string(member(p,"input"))) : std::string();
                if( member(p,"input") && input.empty() ) invalid("Empty input name");
                if( !c.controller(static_cast<int>(controller),static_cast<int>(value),static_cast<int>(channel),input) )
                    throw Failure{ -32005, "UI note queue full; emergency release scheduled" };
                return R"({"accepted":true})";
            }
            throw Failure{ -32601, "Method not found" };
        }

        // A key twice in any object of a request, at any depth (owner, 2026-12-11: neither first nor last wins).
        bool duplicated( Value v )
        {
            if( v->type == json_type_array )
            {
                for( auto* e = static_cast<const json_array_s*>(v->payload)->start; e; e = e->next ) if( duplicated(e->value) ) return true;
                return false;
            }
            if( v->type != json_type_object ) return false;
            std::set<std::string_view> seen;
            for( auto* e = static_cast<const json_object_s*>(v->payload)->start; e; e = e->next )
                if( !seen.insert(view(e->name)).second || duplicated(e->value) ) return true;
            return false;
        }
        // An ID is a string or an integer in signed 64 bits, as written: no fraction, no exponent (owner, 2026-12-11).
        // The parser has already refused leading zeros. -0 is refused too (owner, 2026-12-11).
        bool integerId( std::string_view n )
        {
            const bool negative = n.starts_with('-');
            if( n == "-0" ) return false;
            const auto digits = n.substr(negative ? 1 : 0);
            if( digits.empty() || digits.size() > 19 || !std::all_of(digits.begin(),digits.end(),[](char d){ return d >= '0' && d <= '9'; }) ) return false;
            return digits.size() < 19 || digits <= (negative ? "9223372036854775808" : "9223372036854775807");
        }

        std::optional<std::string> request( Control& c, JsonRpc& client, Value v )
        {
            if( v->type != json_type_object ) return error("null", {-32600,"Invalid Request"});
            if( duplicated(v) ) return error("null", {-32600,"Duplicate request member"});
            const auto version = member(v,"jsonrpc"), method = member(v,"method"), id = member(v,"id"), params = member(v,"params");
            if( !version || version->type != json_type_string || string(version) != "2.0" ||
                !method || method->type != json_type_string ||
                (id && id->type != json_type_string && !(id->type == json_type_number && integerId(numberText(id)))) ||
                (params && params->type != json_type_object && params->type != json_type_array) )
                return error("null", {-32600,"Invalid Request"});
            const std::string token = !id ? "null" :
                id->type == json_type_string ? quote(string(id)) : std::string(numberText(id));
            json_object_s emptyObject{nullptr,0};
            json_value_s emptyParams{&emptyObject,json_type_object};
            try
            {
                const auto result = invoke(c,client,string(method),params ? params : &emptyParams);
                if( id ) return "{\"jsonrpc\":\"2.0\",\"id\":" + token + ",\"result\":" + result + '}';
            }
            catch( const Failure& f ) { if( id ) return error(token,f); }
            catch( const std::invalid_argument& e ) { if( id ) return error(token,{-32602,e.what()}); }
            catch( const std::exception& ) { if( id ) return error(token,{-32603,"Internal error"}); }
            return std::nullopt;
        }

        void preflight(std::string_view text) {
            const auto error=detail::jsonPreflight(text,JsonRpc::maxDepth);
            if(!error.empty())throw Failure{error=="JSON nesting limit exceeded"?-32006:-32700,std::string(error)};
        }

    }

    namespace
    {
        // OSCAIRN_TRANSCRIPT's file, opened at first use. Each line is flushed, so a crash keeps
        // what came before it. Clients may be served from two threads (the load window), so it locks.
        struct Transcript
        {
            std::mutex lock;
            std::FILE* file = nullptr;
            uint32_t clients = 0;
            Transcript() { if( const char* path = std::getenv("OSCAIRN_TRANSCRIPT"); path && *path ) file = std::fopen(path,"wb"); }
            // shortcut: a message is written as it came; the transports' framing keeps LF out of it, an in-process caller could put one in.
            void write( std::string_view prefix, std::string_view text )
            {
                std::fwrite(prefix.data(),1,prefix.size(),file);
                std::fwrite(text.data(),1,text.size(),file);
                std::fputc('\n',file);
                std::fflush(file);
            }
        };
        Transcript& recorder() { static Transcript t; return t; }
    }

    void transcript::mark( std::string_view line )
    {
        auto& t = recorder();
        if( !t.file ) return;
        std::lock_guard hold(t.lock);
        t.write({},line);
    }

    void transcript::record_manual( uint32_t client, char tag, std::string_view text )
    {
        auto& t = recorder();
        if( !t.file ) return;
        std::lock_guard hold(t.lock);
        std::string prefix = client > 1 ? std::to_string(client) : std::string();
        prefix += tag;
        if( !text.empty() ) prefix += ' ';
        t.write(prefix,text);
    }

    // A line of this client's: "N> request", "N< response" ("N<" for none), "N! poll NOW" and so on;
    // the first client's number is left out. Concurrent replay records these itself instead.
    void JsonRpc::record( char tag, std::string_view text )
    {
        auto& t = recorder();
        if( !t.file || std::getenv("OSCAIRN_REPLAY_MANUAL") ) return; // not recording, or the replay driver records it
        std::lock_guard hold(t.lock);
        if( !client_ ) client_ = ++t.clients;
        t.write((client_ > 1 ? std::to_string(client_) : std::string()) + tag + (text.empty() ? "" : " "),text);
    }

    void JsonRpc::restrict( uint32_t permissions )
    {
        permissions_ = permissions;
        if( recorder().file ) record('!',"restrict " + std::to_string(permissions));
    }

    void JsonRpc::subscription( std::string_view topic, bool enabled, bool allChanges )
    {
        if( topic == "params.changed" )
        {
            if( enabled && !params_ ) { paramsCursor_ = control_.changeSequence(); lastParams_.reset(); }
            params_ = enabled; allChanges_ = allChanges;
        }
        else if( topic == "transport" )
        {
            if( enabled && !transport_ ) { lastTransport_.reset(); lastTransportValue_.clear(); }
            transport_ = enabled;
        }
        else if( topic == "graph.changed" )
        {
            if( enabled && !graph_ ) graphCursor_ = control_.changeSequence();
            graph_ = enabled;
        }
        else if(topic == "status")
        {
            if(enabled && !status_) { lastStatus_.reset(); lastStatusValue_.clear(); }
            status_ = enabled;
        }
        else if(topic == "record")
        {
            if(enabled && !record_) { lastRecord_.reset(); recordStates_.clear(); }
            record_ = enabled;
        }
        else if(topic == "controls.changed")
        {
            if(enabled && !values_) { lastValues_.reset(); valuesSent_.reset(); }
            values_ = enabled;
        }
        else if(topic == "controllers")
        {
            if(enabled && !controllers_) { lastControllers_.reset(); lastControllersValue_.clear(); }
            controllers_ = enabled;
        }
        else throw std::invalid_argument("Unknown subscription topic");
    }

    std::vector<std::string> JsonRpc::notifications( uint64_t now )
    {
        auto result = pending(now);
        if( recorder().file ) { record('!',"poll " + std::to_string(now)); record('<',join(result)); }
        return result;
    }

    std::vector<std::string> JsonRpc::pending( uint64_t now )
    {
        std::vector<std::string> result;
        auto send = [&](std::string_view method, const std::string& params) {
            result.push_back("{\"jsonrpc\":\"2.0\",\"method\":" + quote(method) + ",\"params\":" + params + '}');
        };
        auto due = [&](const auto& last) { return !last || now < *last || now - *last >= 16666667; };
        if( params_ && (allChanges_ || due(lastParams_)) )
        {
            const auto changes = control_.changesAfter(paramsCursor_);
            std::vector<std::string> values;
            std::map<std::pair<NodeId,uint32_t>,Control::Change> latest;
            auto append = [&](const Control::Change& change) {
                const auto kind = change.kind == Control::ChangeKind::Value ? "value" :
                    change.kind == Control::ChangeKind::GestureBegin ? "begin" : "end";
                values.push_back("{\"sequence\":" + std::to_string(change.sequence) + ",\"node\":" + std::to_string(change.node) +
                    ",\"param\":" + std::to_string(change.param) + ",\"kind\":" + quote(kind) +
                    ",\"source\":" + quote(change.plugin ? "plugin" : "control") +
                    (change.kind == Control::ChangeKind::Value ? ",\"value\":" + encode(change.value) : "") + '}');
            };
            auto flush = [&] {
                std::vector<Control::Change> ordered;
                for( const auto& [address,change] : latest ) ordered.push_back(change);
                std::sort(ordered.begin(),ordered.end(),[](const auto& a,const auto& b){return a.sequence < b.sequence;});
                for( const auto& change : ordered ) append(change);
                latest.clear();
            };
            bool lost = changes.lost;
            for( const auto& change : changes.events )
            {
                if( change.kind == Control::ChangeKind::Resync ) { lost = true; continue; }
                if( change.kind == Control::ChangeKind::Graph ) continue;
                if( !allChanges_ && change.kind == Control::ChangeKind::Value ) latest[{change.node,change.param}] = change;
                else { flush(); append(change); }
            }
            flush();
            if( lost ) send("session.resync",R"({"topic":"params.changed"})");
            if( !values.empty() ) send("params.changed","{\"changes\":" + join(values) + '}');
            paramsCursor_ = changes.latest;
            lastParams_ = now;
        }
        if( transport_ && due(lastTransport_) )
        {
            auto state = transport(control_);
            if( state != lastTransportValue_ ) { send("transport",state); lastTransportValue_ = std::move(state); }
            lastTransport_ = now;
        }
        // Values controls and faders play (RFC 0011's instant controls), only those that changed,
        // at most 60 times a second: what the views show and devices get back, with no graph read.
        if( values_ && due(lastValues_) )
        {
            const auto v = control_.liveValues();
            const auto* was = valuesSent_ ? &*valuesSent_ : nullptr;
            std::vector<std::string> controls, parts;
            for( const auto& [id, value] : v.controls )
                if( !was || std::find(was->controls.begin(), was->controls.end(), std::pair{id, value}) == was->controls.end() )
                    controls.push_back("{\"control\":" + std::to_string(id) + ",\"value\":" + encode(value) + '}');
            for( const auto& f : v.parts )
                if( !was || std::find(was->parts.begin(), was->parts.end(), f) == was->parts.end() )
                    parts.push_back("{\"part\":" + std::to_string(f.part) + ",\"level\":" + encode(f.level) + ",\"mute\":" + (f.mute ? "true" : "false") + ",\"pan\":" + encode(f.pan) + '}');
            const bool master = !was || was->masterLevel != v.masterLevel || was->masterPan != v.masterPan;
            // The interval runs from the last one sent, so a move after a pause goes at the next poll.
            if( !controls.empty() || !parts.empty() || master )
            {
                send("controls.changed", "{\"controls\":" + join(controls) + ",\"parts\":" + join(parts) +
                     (master ? ",\"master\":{\"level\":" + encode(v.masterLevel) + ",\"pan\":" + encode(v.masterPan) + '}' : std::string()) + '}');
                lastValues_ = now;
            }
            valuesSent_ = v;
        }
        // Controllers (RFC 0011's instant controls): positions and the control moved last, for learn.
        if( controllers_ && due(lastControllers_) )
        {
            auto state = controllers(control_);
            if( state != lastControllersValue_ ) { send("controllers",state); lastControllersValue_ = std::move(state); lastControllers_ = now; }
        }
        // Status carries CPU and memory figures that change on every look: 4 times a second is
        // enough for what it shows, and 60 cost every client tens of KB of JSON a second.
        if(status_ && (!lastStatus_ || now < *lastStatus_ || now - *lastStatus_ >= 250000000))
        {
            auto value = status(control_);
            if(value != lastStatusValue_) { send("status",value); lastStatusValue_ = std::move(value); }
            lastStatus_ = now;
        }
        // Recording (RFC 0020): the takes being written and each whose state changed since, at most
        // 10 times a second. Overruns, falling behind and errors are in each take, never dropped.
        if(record_ && (!lastRecord_ || now < *lastRecord_ || now - *lastRecord_ >= 100000000))
        {
            std::vector<std::string> takes;
            std::map<uint32_t,std::string> states;
            for(const auto& t : control_.recordTakes())
            {
                const bool live = t.state == "waiting" || t.state == "recording" || t.state == "finishing";
                const auto it = recordStates_.find(t.take);
                if(live || (it != recordStates_.end() && it->second != t.state)) takes.push_back(takeJson(t));
                if(live || it != recordStates_.end()) states[t.take] = t.state;
            }
            auto value = "{\"takes\":" + join(takes) + '}';
            if(!takes.empty() && value != lastRecordValue_) { send("record",value); lastRecordValue_ = std::move(value); }
            recordStates_ = std::move(states);
            lastRecord_ = now;
        }
        if( graph_ )
        {
            const auto changes = control_.changesAfter(graphCursor_);
            if( changes.lost || std::any_of(changes.events.begin(),changes.events.end(),[](const auto& c){return c.kind == Control::ChangeKind::Graph;}) )
                send("graph.changed","{\"revision\":" + std::to_string(control_.graphState().revision) + '}');
            graphCursor_ = changes.latest;
        }
        return result;
    }

    std::optional<std::string> JsonRpc::dispatch( std::string_view message )
    {
        if( !recorder().file ) return respond(message);
        record('>',message);
        auto response = respond(message);
        record('<',response.value_or(""));
        return response;
    }

    std::optional<std::string> JsonRpc::respond( std::string_view message )
    {
        try
        {
            if( message.size() > maxMessageBytes ) throw Failure{-32006,"Message size limit exceeded"};
            preflight(message);
            std::unique_ptr<json_value_s, decltype(&std::free)> root(json_parse(message.data(),message.size()), &std::free);
            if( !root ) throw Failure{-32700,"Parse error"};
            if( root->type != json_type_array ) return request(control_,*this,root.get());
            const auto* batch = static_cast<const json_array_s*>(root->payload);
            if( batch->length == 0 ) throw Failure{-32600,"Empty batch"};
            if( batch->length > maxBatch ) throw Failure{-32006,"Batch limit exceeded"};
            std::vector<std::string> responses;
            for( auto* e = batch->start; e; e = e->next )
                if( auto result = request(control_,*this,e->value) ) responses.push_back(std::move(*result));
            if( responses.empty() ) return std::nullopt;
            return join(responses);
        }
        catch( const Failure& f ) { return error("null",f); }
        catch( const std::exception& ) { return error("null",{-32603,"Internal error"}); }
    }
}
