// miniaudio spike (#282): list devices; play a -30 dBFS 440 Hz sine into channels 0,1 of a 6-channel device for
// 10 s at 48 kHz with a 128-frame period; record per callback the interval, the time inside, frames per callback,
// the callback thread's scheduling policy, and malloc/free calls made inside the callback.
//   audio [DEVICE=hw:1,0] [CHANNELS=6] [RATE=48000] [FRAMES=128] [SECONDS=10] [null]   (null: miniaudio's null backend)
// miniaudio.h (v0.11.26) is not committed: build.sh fetches it.
#define _GNU_SOURCE
#define MINIAUDIO_IMPLEMENTATION
#define MA_NO_ENCODING
#define MA_NO_DECODING
#define MA_NO_GENERATION
#define MA_NO_RESOURCE_MANAGER
#define MA_NO_NODE_GRAPH
#define MA_ENABLE_ONLY_SPECIFIC_BACKENDS
#define MA_ENABLE_ALSA
#define MA_ENABLE_NULL
#include "miniaudio.h"
#include <dlfcn.h>
#include <math.h>
#include <pthread.h>
#include <sched.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>

// glibc's own entry points, so our malloc can count calls made while a thread has in_cb set and still allocate.
extern void* __libc_malloc(size_t);
extern void* __libc_calloc(size_t, size_t);
extern void* __libc_realloc(void*, size_t);
extern void __libc_free(void*);
static __thread int in_cb;
static volatile unsigned long cb_allocs;
void* malloc(size_t n) { if (in_cb) __atomic_add_fetch(&cb_allocs, 1, __ATOMIC_RELAXED); return __libc_malloc(n); }
void* calloc(size_t a, size_t b) { if (in_cb) __atomic_add_fetch(&cb_allocs, 1, __ATOMIC_RELAXED); return __libc_calloc(a, b); }
void* realloc(void* p, size_t n) { if (in_cb) __atomic_add_fetch(&cb_allocs, 1, __ATOMIC_RELAXED); return __libc_realloc(p, n); }
void free(void* p) { if (in_cb) __atomic_add_fetch(&cb_allocs, 1, __ATOMIC_RELAXED); __libc_free(p); }

#define N 20000
static unsigned long gap_us[N], in_us[N], frames_cb[N];
static unsigned count, channels = 6;
static long long last_ns;
static int pol = -1, prio;
static double phase, step, amp;

static long long now_ns(void) { struct timespec t; clock_gettime(CLOCK_MONOTONIC, &t); return t.tv_sec * 1000000000LL + t.tv_nsec; }

static void callback(ma_device* d, void* out, const void* in, ma_uint32 frames)
{
    (void)d; (void)in;
    long long t0 = now_ns();
    in_cb = 1;
    float* o = (float*)out;
    unsigned i = count;
    if (i == 0) { struct sched_param p; sched_getparam(0, &p); prio = p.sched_priority; pol = sched_getscheduler(0); }
    for (ma_uint32 f = 0; f < frames; f++) {
        float s = (float)(sin(phase) * amp); phase += step; if (phase > 6.283185307179586) phase -= 6.283185307179586;
        float* fr = o + (size_t)f * channels;
        for (unsigned c = 0; c < channels; c++) fr[c] = 0;
        fr[0] = s; fr[1] = s; // the profile's "main": [0, 1]
    }
    if (i < N) {
        gap_us[i] = last_ns ? (unsigned long)((t0 - last_ns) / 1000) : 0;
        frames_cb[i] = frames;
        in_us[i] = (unsigned long)((now_ns() - t0) / 1000);
        __atomic_store_n(&count, i + 1, __ATOMIC_RELEASE);
    }
    last_ns = t0;
    in_cb = 0;
}

static int cmp(const void* a, const void* b) { unsigned long x = *(const unsigned long*)a, y = *(const unsigned long*)b; return x < y ? -1 : x > y; }
static unsigned long pct(unsigned long* v, unsigned n, double p) { unsigned long* c = malloc(n * sizeof *c); memcpy(c, v, n * sizeof *c); qsort(c, n, sizeof *c, cmp); unsigned long r = c[(unsigned)((n - 1) * p + 0.5)]; free(c); return r; }
static unsigned long maxof(unsigned long* v, unsigned n) { unsigned long m = 0; for (unsigned i = 0; i < n; i++) if (v[i] > m) m = v[i]; return m; }

int main(int argc, char** argv)
{
    const char* name = argc > 1 ? argv[1] : "hw:1,0";
    channels = argc > 2 ? (unsigned)atoi(argv[2]) : 6;
    unsigned rate = argc > 3 ? (unsigned)atoi(argv[3]) : 48000, frames = argc > 4 ? (unsigned)atoi(argv[4]) : 128, secs = argc > 5 ? (unsigned)atoi(argv[5]) : 10;
    int useNull = argc > 6 && !strcmp(argv[6], "null");
    step = 2 * M_PI * 440 / rate; amp = pow(10, -30.0 / 20);

    ma_backend backends[1] = { useNull ? ma_backend_null : ma_backend_alsa };
    ma_context_config cc = ma_context_config_init(); cc.threadPriority = ma_thread_priority_realtime; /* the default is "highest": SCHED_OTHER */
    ma_context ctx;
    if (ma_context_init(backends, 1, &cc, &ctx) != MA_SUCCESS) { puts("context init failed"); return 1; }
    printf("miniaudio %s, backend %s\n", ma_version_string(), ma_get_backend_name(ctx.backend));
    ma_device_info* pb; ma_uint32 npb; ma_device_info* cap; ma_uint32 ncap;
    ma_context_get_devices(&ctx, &pb, &npb, &cap, &ncap);
    for (ma_uint32 i = 0; i < npb; i++) printf("  playback device name=\"%s\" id=\"%s\"\n", pb[i].name, pb[i].id.alsa);

    ma_device_config cfg = ma_device_config_init(ma_device_type_playback);
    cfg.playback.format = ma_format_f32; cfg.playback.channels = channels; cfg.sampleRate = rate;
    cfg.periodSizeInFrames = frames; cfg.periods = 2;
    cfg.dataCallback = callback;
    cfg.playback.shareMode = ma_share_mode_exclusive; // as "hw:" is opened by JUCE: no plug layer
    ma_device_id id; memset(&id, 0, sizeof id);
    if (!useNull) { snprintf(id.alsa, sizeof id.alsa, "%s", name); cfg.playback.pDeviceID = &id; }
    ma_device dev;
    ma_result r = ma_device_init(&ctx, &cfg, &dev);
    if (r != MA_SUCCESS) { printf("device init failed: %s\n", ma_result_description(r)); return 1; }
    printf("opened \"%s\": %u Hz, %u ch, internal period %u frames x %u periods, internal format %d\n", dev.playback.name, dev.sampleRate,
           dev.playback.internalChannels, dev.playback.internalPeriodSizeInFrames, dev.playback.internalPeriods, dev.playback.internalFormat);
    if (ma_device_start(&dev) != MA_SUCCESS) { puts("start failed"); return 1; }
    sleep(secs);
    ma_device_uninit(&dev);
    unsigned n = count;
    if (n < 3) { puts("no callbacks"); return 1; }
    double nominal = frames * 1e6 / rate;
    unsigned long over = 0; for (unsigned i = 1; i < n; i++) if (gap_us[i] > 1.5 * nominal) over++;
    printf("callbacks %u; frames per callback min %lu max %lu\n", n, pct(frames_cb, n, 0) , maxof(frames_cb, n));
    printf("interval us: p50 %lu p99 %lu max %lu (nominal %.0f)\n", pct(gap_us + 1, n - 1, .5), pct(gap_us + 1, n - 1, .99), maxof(gap_us + 1, n - 1), nominal);
    printf("inside us: p50 %lu p99 %lu max %lu\n", pct(in_us, n, .5), pct(in_us, n, .99), maxof(in_us, n));
    puts("xruns reported: not available (miniaudio's ALSA backend recovers silently with snd_pcm_recover)");
    printf("callback thread: policy %d (%s), priority %d\n", pol, pol == 0 ? "SCHED_OTHER" : pol == 1 ? "SCHED_FIFO" : pol == 2 ? "SCHED_RR" : "?", prio);
    printf("malloc/calloc/realloc/free calls inside the callback: %lu\n", cb_allocs);
    printf("intervals over 1.5x nominal: %lu\n", over);
    ma_context_uninit(&ctx);
    return 0;
}
