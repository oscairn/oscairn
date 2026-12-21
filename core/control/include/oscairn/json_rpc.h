// SPDX-License-Identifier: AGPL-3.0-or-later
#pragma once

#include "oscairn/control.h"

#include <optional>
#include <string_view>

namespace oscairn
{
    class JsonRpc;
    /// Messages between apps (RFC 0022), which a transport holding several clients relays: it
    /// gives each client's adapter one of these. Each returns its result's JSON, or throws
    /// std::invalid_argument with why it was refused. The relay never interprets an action.
    class AppRelay
    {
    public:
        virtual ~AppRelay() = default;
        /// permissions: the host's grant for the app's connection (JsonRpc::restrict's bits); none
        /// from an app, whose connections keep its own.
        virtual std::string connect( JsonRpc& from, const std::string& app, std::optional<uint32_t> permissions ) = 0;
        virtual std::string request( JsonRpc& from, const std::string& app, const std::string& action, const std::string& argument ) = 0;
        virtual std::string answer( JsonRpc& from, uint64_t request, const std::string& result ) = 0;
        virtual std::string pong( JsonRpc& from, uint64_t ping ) = 0;
    };

    /// The control transcript (RFC 0049 step 3): with OSCAIRN_TRANSCRIPT naming a file, every JsonRpc
    /// in the process writes its requests, responses, notifications and restrictions there in order,
    /// and the host adds with mark() what it did between them (a render, its fixtures). The format
    /// and the replay that compares two transcripts: core/control/tests/replay.py.
    namespace transcript
    {
        void mark( std::string_view line );
        // Replay's concurrent mode records client lines itself, in transcript order.
        void record_manual( uint32_t client, char tag, std::string_view text );
    }

    /// Transport-independent JSON-RPC adapter. Call only on Control's thread, never
    /// from audio. No I/O (but the transcript, when on) or threads; one complete JSON document per dispatch call.
    /// nullopt means notification(s) only: a transport must send no response.
    /// See docs/control-protocol.md for methods, limits and partial queue acceptance.
    class JsonRpc
    {
    public:
        static constexpr size_t maxMessageBytes = 65536;
        static constexpr size_t maxDepth = 32;
        static constexpr size_t maxBatch = 64;
        static constexpr size_t maxParameterChanges = 128;

        explicit JsonRpc( Control& control ) : control_( control ) {}
        std::optional<std::string> dispatch( std::string_view message );
        /// One adapter per client. Host supplies monotonic time; no clock reads in core.
        /// Default notifications are throttled to 60 Hz; allChanges bypasses coalescing.
        std::vector<std::string> notifications( uint64_t nowNanoseconds );
        void subscription( std::string_view topic, bool enabled, bool allChanges = false );
        /// A managed engine's lifetime: this client is a UI that keeps it (engine.attach) and has
        /// quit normally (engine.release). The transport decides what they mean for the process.
        void attach() { attached_ = true; released_ = false; }
        void release() { released_ = true; }
        bool attached() const { return attached_; }
        bool released() const { return released_; }
        /// The apps this client's memory.launch admitted and no memory.closed of its own let go: let
        /// go by the transport when it closes, as an app's own connections are (a shell killed).
        const std::vector<std::string>& launched() const { return launched_; }
        void launched( const std::string& app, bool running )
        {
            std::erase( launched_, app );
            if( running ) launched_.push_back( app );
        }
        /// The apps.* methods go to `relay`; without one they are refused.
        void relayApps( AppRelay* relay ) { apps_ = relay; }
        AppRelay* apps() const { return apps_; }
        /// An app's connection (RFC 0022): only the methods and topics its permissions give (bit i
        /// for docs/control-protocol.md's i-th permission, play first), no file paths, and the rest
        /// refused (-32008). A client never restricted is trusted, as the shell's is.
        void restrict( uint32_t permissions );
        std::optional<uint32_t> permissions() const { return permissions_; }
        /// The app this connection is, set by the transport (empty for any other client): memory.reserve is its own.
        void app( std::string name ) { app_ = std::move( name ); }
        const std::string& app() const { return app_; }
        void record_transport( char tag, std::string_view text ) { record(tag,text); }

    private:
        std::optional<std::string> respond( std::string_view message );
        std::vector<std::string> pending( uint64_t nowNanoseconds );
        void record( char tag, std::string_view text );
        Control& control_;
        uint32_t client_ = 0; // its number in the transcript, from its first line there
        AppRelay* apps_ = nullptr;
        std::optional<uint32_t> permissions_;
        std::string app_;
        std::vector<std::string> launched_;
        bool params_ = false, transport_ = false, graph_ = false, allChanges_ = false;
        bool status_ = false, attached_ = false, released_ = false;
        uint64_t paramsCursor_ = 0, graphCursor_ = 0;
        std::optional<uint64_t> lastParams_, lastTransport_;
        std::string lastTransportValue_;
        std::optional<uint64_t> lastStatus_;
        std::string lastStatusValue_;
        bool record_ = false;
        std::optional<uint64_t> lastRecord_;
        std::string lastRecordValue_;
        std::map<uint32_t, std::string> recordStates_; // takes notified, by their state then
        bool controllers_ = false, values_ = false;
        std::optional<uint64_t> lastValues_;
        std::optional<Control::LiveValues> valuesSent_;
        std::optional<uint64_t> lastControllers_;
        std::string lastControllersValue_;
    };
}
