// SPDX-License-Identifier: AGPL-3.0-or-later
// The graph's audio helpers read the environment (makeRealtime's audio cores) before the first Graph's constructor
// returns, so the environment may change after it: voice-importance-scenario's setenv, right after its first Graph,
// crashed a helper in getenv on CI (Linux arm64). Each try forks a child whose first Graph starts 16 helpers, then adds
// enough variables at once that environ moves (unmapped, past malloc's mmap threshold) while a late helper would read it.
// POSIX only: Windows reads no environment there.
#include "oscairn/graph.h"
#include <cstdio>
#include <cstdlib>
#include <string>
#ifndef _WIN32
#include <sys/wait.h>
#include <unistd.h>
#endif

int main()
{
#ifndef _WIN32
    setenv( "OSCAIRN_AUDIO_HELPERS", "16", 1 );
    for( int t = 0; t < 50; ++t )
    {
        const pid_t child = fork();
        if( child == 0 )
        {
            oscairn::Graph g( 48000, 128 );
            for( int i = 0; i < 20000; ++i ) setenv( ( "OSCAIRN_HELPERS_ENVIRONMENT_" + std::to_string( i ) ).c_str(), "1", 1 );
            _exit( 0 );
        }
        int status = 0;
        waitpid( child, &status, 0 );
        if( !WIFEXITED( status ) || WEXITSTATUS( status ) != 0 )
        {
            std::printf( "FAIL: try %d: the child died (signal %d) changing the environment after its first Graph\n", t, WIFSIGNALED( status ) ? WTERMSIG( status ) : 0 );
            return 1;
        }
    }
#endif
    std::printf( "ok: the environment changed after the first Graph, 50 tries\n" );
    return 0;
}
