/* SPDX-License-Identifier: AGPL-3.0-or-later */
/* oscairn-plugin-worker-rust FD [MEMORY_LIMIT [SLOT]]: the plugin worker in Rust (core/engine/rust/src/worker), its
 * entry. Only main is C: the engine core's static library is one object, so a Rust main in it would clash with every
 * other program's. Whether this program is sanitized is the C compiler's to say. OSCAIRN_WORKER_ENTRY names another
 * entry for a test worker (engine/rust/src/worker/hostile.rs). */
#include <stdbool.h>

#ifndef OSCAIRN_WORKER_ENTRY
#define OSCAIRN_WORKER_ENTRY oscairn_plugin_worker_main
#endif
int OSCAIRN_WORKER_ENTRY(int argc, const char* const* argv, bool sanitized);

#if defined(__SANITIZE_ADDRESS__) || defined(__SANITIZE_THREAD__)
#define OSCAIRN_SANITIZED 1
#elif defined(__has_feature)
#if __has_feature(address_sanitizer) || __has_feature(thread_sanitizer)
#define OSCAIRN_SANITIZED 1
#endif
#endif
#ifndef OSCAIRN_SANITIZED
#define OSCAIRN_SANITIZED 0
#endif

int main(int argc, char** argv) { return OSCAIRN_WORKER_ENTRY(argc, (const char* const*)argv, OSCAIRN_SANITIZED); }
