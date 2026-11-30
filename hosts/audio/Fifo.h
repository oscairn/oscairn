// SPDX-License-Identifier: AGPL-3.0-or-later
#pragma once
// A first-in first-out of slots for one producer and one consumer (the producers of the engine's MIDI are serialized by
// the caller's lock): write() and read() give the slots as up to two runs, and take effect when the scope ends.

#include <atomic>
#include <cstddef>

namespace oscairn::host
{
    class Fifo
    {
    public:
        explicit Fifo( int slots ) : size_( slots ) {}
        struct Scope
        {
            int startIndex1 = 0, blockSize1 = 0, startIndex2 = 0, blockSize2 = 0;
            Fifo* fifo = nullptr; bool writing = false; int count = 0;
            Scope() = default;
            Scope( Scope&& o ) noexcept : startIndex1( o.startIndex1 ), blockSize1( o.blockSize1 ), startIndex2( o.startIndex2 ), blockSize2( o.blockSize2 ), fifo( o.fifo ), writing( o.writing ), count( o.count ) { o.fifo = nullptr; }
            Scope( const Scope& ) = delete;
            ~Scope()
            {
                if( !fifo ) return;
                ( writing ? fifo->written_ : fifo->read_ ).store( ( writing ? fifo->written_ : fifo->read_ ).load( std::memory_order_relaxed ) + size_t( count ), std::memory_order_release );
            }
        };
        int getNumReady() const { return int( written_.load( std::memory_order_acquire ) - read_.load( std::memory_order_acquire ) ); }
        /// Up to `n` slots to write, as many as there is room for.
        Scope write( int n ) { return take( n, size_ - getNumReady(), written_.load( std::memory_order_relaxed ), true ); }
        /// Up to `n` slots to read, as many as are ready.
        Scope read( int n ) { return take( n, getNumReady(), read_.load( std::memory_order_relaxed ), false ); }

    private:
        Scope take( int want, int have, size_t from, bool writing )
        {
            Scope s;
            const int n = want < have ? want : have;
            if( n <= 0 ) return s;
            const int start = int( from % size_t( size_ ) );
            s.startIndex1 = start;
            s.blockSize1 = start + n <= size_ ? n : size_ - start;
            s.startIndex2 = 0;
            s.blockSize2 = n - s.blockSize1;
            s.fifo = this; s.writing = writing; s.count = n;
            return s;
        }
        const int size_;
        std::atomic<size_t> written_{ 0 }, read_{ 0 };
    };
}
