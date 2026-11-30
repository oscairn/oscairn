// SPDX-License-Identifier: AGPL-3.0-or-later
#pragma once
// The engine's main thread: sleeps until another thread wakes it (a control socket's request, a control that moved) or the
// next tick, runs the work for what woke it, and ticks every 5 ms.

#include <chrono>
#include <condition_variable>
#include <mutex>
#include <utility>

namespace oscairn::host
{
    class ControlLoop
    {
    public:
        using Clock = std::chrono::steady_clock;
        /// From any thread but the audio thread's: the loop runs its wake work soon.
        void wake()
        {
            { std::lock_guard lock( mutex_ ); woken_ = true; }
            condition_.notify_one();
        }
        /// Runs until `done()` (asked after each wake and tick): `onWake` once for any number of wakes since, `onTick` every `tick`.
        template <class Done, class Wake, class Tick>
        void run( Done&& done, std::chrono::milliseconds tick, Wake&& onWake, Tick&& onTick )
        {
            auto next = Clock::now() + tick;
            while( !done() )
            {
                bool woken;
                {
                    std::unique_lock lock( mutex_ );
                    condition_.wait_until( lock, next, [this] { return woken_; } );
                    woken = std::exchange( woken_, false );
                }
                if( woken ) onWake();
                if( const auto now = Clock::now(); now >= next )
                {
                    onTick();
                    next += tick;
                    if( Clock::now() - next > 4 * tick ) next = Clock::now() + tick; // far behind (the machine stalled): on from now
                }
            }
        }

    private:
        std::mutex mutex_;
        std::condition_variable condition_;
        bool woken_ = false;
    };
}
