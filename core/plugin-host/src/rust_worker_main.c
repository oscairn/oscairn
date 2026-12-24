/* SPDX-License-Identifier: AGPL-3.0-or-later */
/* oscairn-plugin-worker FD [MEMORY_LIMIT [SLOT]]: the plugin worker (core/engine/rust/src/worker), its entry. Only main is C:
 * the engine core's static library is one object, so a Rust main in it would clash with every other program's.
 * OSCAIRN_WORKER_ENTRY names another entry for a test worker (engine/rust/src/worker/hostile.rs). A sanitizer build's worker
 * is linked by rustc instead (engine/rust/examples/oscairn-plugin-worker.rs), so this one is never sanitized. */
#include <stdbool.h>

#ifndef OSCAIRN_WORKER_ENTRY
#define OSCAIRN_WORKER_ENTRY oscairn_plugin_worker_main
#endif
int OSCAIRN_WORKER_ENTRY(int argc, const char* const* argv, bool sanitized);

int main(int argc, char** argv) { return OSCAIRN_WORKER_ENTRY(argc, (const char* const*)argv, false); }
