// SPDX-License-Identifier: AGPL-3.0-or-later
#pragma once

#include <clap/events.h>

#include <array>
#include <cstdint>

namespace oscairn
{
    /// The platform clock: tempo, time signature and play position. Every plugin in a
    /// graph receives the same transport for a block.
    ///
    /// The clock runs from its own tempo (Internal) or follows an external MIDI clock
    /// (MidiClock), estimating the tempo from the pulse intervals and the position from
    /// the pulse count. Start and stop take effect at block boundaries.
    class Transport
    {
    public:
        enum class ClockSource
        {
            Internal,
            MidiClock
        };

        explicit Transport( double sampleRate, double tempo = 120.0 );

        /// How a tempo ramp moves from the tempo now to its target: straight in BPM, exponential
        /// in BPM, or an S-curve (smoothstep) in BPM.
        enum class TempoCurve
        {
            Linear,
            Exponential,
            SCurve
        };

        /// Internal tempo; also used while following MIDI clock until two pulses have arrived.
        /// A change keeps the current beat position and applies from there, and ends any ramp.
        void setTempo( double bpm ) noexcept;
        /// A tempo change that glides from the tempo now to `bpm` over `seconds`, along `curve`.
        /// The tempo moves sample by sample; `current()` carries the per-sample change in
        /// `tempo_inc` until the ramp ends. A ramp only runs on the internal clock; with MIDI
        /// clock as the source the incoming clock wins and a ramp is off.
        void rampTempo( double bpm, double seconds, TempoCurve curve ) noexcept;
        /// As `rampTempo`, over `beats` beats instead of a time.
        void rampTempoBeats( double bpm, double beats, TempoCurve curve ) noexcept;
        void rewind() noexcept {position_=0;anchorSample_=0;anchorBeats_=0;clockRunning_=false;pulses_=-1;lastPulseTime_=now_;intervalCount_=intervalNext_=0;endRamp();}
        void setPlaying( bool playing ) noexcept { playing_ = playing; }
        void setClockSource( ClockSource source ) noexcept;
        /// A new sample rate: the play position keeps its beat and its seconds; MIDI clock's tempo
        /// is measured again from the next pulses.
        void setSampleRate( double sampleRate ) noexcept;

        double  tempo() const noexcept;
        bool    playing() const noexcept;
        int64_t position() const noexcept { return position_; }

        /// External MIDI clock: clock (0xF8), start (0xFA), continue (0xFB), stop (0xFC)
        /// and song position pointer (0xF2, `songPosition` in sixteenth notes), stamped with
        /// their sample time on the transport's timeline. Feed messages in order once their
        /// time has passed: after processing the block they fall in, before current() for
        /// the next block.
        void midiClock( uint8_t status, int64_t sampleTime, uint16_t songPosition = 0 ) noexcept;

        /// The CLAP transport for a block starting now.
        clap_event_transport_t current() const noexcept;

        /// Moves time on by one block.
        void advance( uint32_t frames ) noexcept;

    private:
        // A tempo ramp in progress: from `from` to `to` over `total` (seconds, or beats when
        // `beats`), `done` of it past. `tempo_` is the tempo at the block's start while it runs.
        struct Ramp
        {
            double from = 0, to = 0, total = 0, done = 0;
            TempoCurve curve = TempoCurve::Linear;
            bool beats = false;
        };
        double   sampleRate_;
        double   tempo_;
        bool     playing_  = true;
        int64_t  now_      = 0; // samples since the transport was created
        int64_t  position_ = 0; // internal play position in samples
        // The internal beat position is anchorBeats_ at anchorSample_ (the last tempo
        // change), moving on at tempo_ from there.
        int64_t  anchorSample_ = 0;
        double   anchorBeats_  = 0.0;
        uint16_t tsigNum_  = 4;
        uint16_t tsigDen_  = 4;

        ClockSource source_ = ClockSource::Internal;
        bool      ramping_ = false;
        Ramp      ramp_{};

        // The ramp's tempo at `u` (0..1) and its slope there, and the per-sample tempo change
        // at the ramp's current position.
        double rampValue( double u ) const noexcept;
        double rampSlope( double u ) const noexcept;
        double tempoInc() const noexcept;
        void   stepRamp( uint32_t frames ) noexcept;
        void   startRamp( const Ramp& ramp ) noexcept;
        void   endRamp() noexcept; // at its target
        // MIDI clock state.
        bool                     clockRunning_ = false;
        int64_t                  pulses_       = -1; // pulse index of the last clock (24 per beat); -1 before the first
        int64_t                  lastPulseTime_ = 0;
        std::array<int64_t, 24>  intervals_{};       // the last beat's worth of pulse intervals
        size_t                   intervalCount_ = 0, intervalNext_ = 0;
    };
}
