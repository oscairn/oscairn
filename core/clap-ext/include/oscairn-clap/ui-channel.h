/* SPDX-License-Identifier: MIT */
#pragma once
#include <clap/clap.h>
#ifdef __cplusplus
extern "C" {
#endif

/* Rich data between a plugin and its UI (docs/rfcs/0048-plugin-sdk.md#2-the-ui-to-dsp-channel): meters,
 * scopes, spectra, a list for a browser. Parameters stay parameters, with their gestures: a channel only
 * carries what is on screen, never what a Performance keeps.
 *
 * The plugin declares its channels once, after init: they are the same for its whole life. The host
 * leaves out a channel with an empty name, a name or an id another has already, an unknown direction,
 * kind or type, a max_size of 0 or above OSCAIRN_UI_CHANNEL_MAX_SIZE, a float channel whose max_size is
 * not a whole number of floats, a max_rate of 0, or one that takes the channels' room together above
 * OSCAIRN_UI_CHANNEL_MAX_TOTAL (a latest channel's room is 3 times its max_size, a queue's
 * OSCAIRN_UI_CHANNEL_QUEUE_LENGTH times). A max_rate above OSCAIRN_UI_CHANNEL_MAX_RATE is that limit. A
 * plugin that offers the extension without count and get, or with a channel to the plugin and no
 * receive, is refused.
 *
 * To the UI: the plugin calls the host's write from process(). The host copies the message into room it
 * made at init: it never waits, locks or allocates. A `latest` channel keeps one message, a newer one
 * replacing it unread (meters, scopes). A `queue` keeps OSCAIRN_UI_CHANNEL_QUEUE_LENGTH and drops the
 * newest when full (events). A UI is given at most max_rate messages a second from a channel; the rest
 * wait in a queue (and so may be dropped) or are replaced. While no UI reads a channel, write takes
 * nothing and is_open says so, so a plugin need not compute what nobody sees.
 *
 * To the plugin: the host calls receive on the plugin's main thread, at most max_rate times a second;
 * the rest are dropped. A message is checked first: no longer than max_size, every float finite.
 *
 * Dropped messages are counted for each channel and shown in session.status. */
static const char OSCAIRN_EXT_UI_CHANNEL[] = "oscairn.ui-channel/draft-1";

static const uint32_t OSCAIRN_UI_CHANNEL_MAX_CHANNELS = 16;   /* the host reads no more */
static const uint32_t OSCAIRN_UI_CHANNEL_MAX_SIZE = 16384;    /* bytes in one message */
static const uint32_t OSCAIRN_UI_CHANNEL_MAX_TOTAL = 262144;  /* bytes of room for all of a plugin's channels */
static const uint32_t OSCAIRN_UI_CHANNEL_MAX_RATE = 60;       /* messages a second, the most any channel gets */
static const uint32_t OSCAIRN_UI_CHANNEL_QUEUE_LENGTH = 16;   /* messages a queue holds */

enum oscairn_ui_channel_direction
{
    OSCAIRN_UI_CHANNEL_TO_UI = 0,     /* the plugin writes from process(), the UI reads */
    OSCAIRN_UI_CHANNEL_TO_PLUGIN = 1, /* the UI sends, the plugin receives on its main thread */
};

enum oscairn_ui_channel_kind
{
    OSCAIRN_UI_CHANNEL_LATEST = 0, /* one message, a newer one replacing it */
    OSCAIRN_UI_CHANNEL_QUEUE = 1,  /* OSCAIRN_UI_CHANNEL_QUEUE_LENGTH messages in order, the newest dropped when full */
};

enum oscairn_ui_channel_type
{
    OSCAIRN_UI_CHANNEL_FLOATS = 0, /* native floats, each finite */
    OSCAIRN_UI_CHANNEL_BYTES = 1,  /* bytes the host does not read */
};

typedef struct oscairn_ui_channel_info
{
    clap_id id;         /* the plugin's own, unique among its channels */
    char name[64];      /* UTF-8, NUL-terminated: what a UI calls it */
    uint32_t direction; /* enum oscairn_ui_channel_direction */
    uint32_t kind;      /* enum oscairn_ui_channel_kind; a channel to the plugin is always a queue */
    uint32_t type;      /* enum oscairn_ui_channel_type */
    uint32_t max_size;  /* the longest message in bytes, 1 to OSCAIRN_UI_CHANNEL_MAX_SIZE */
    uint32_t max_rate;  /* messages a second, 1 to OSCAIRN_UI_CHANNEL_MAX_RATE */
} oscairn_ui_channel_info_t;

typedef struct oscairn_plugin_ui_channel
{
    /* [main-thread] How many channels get() has. */
    uint32_t(CLAP_ABI* count)(const clap_plugin_t* plugin);
    /* [main-thread] Fill `info` for the channel at `index`, below count(); false when it has none. */
    bool(CLAP_ABI* get)(const clap_plugin_t* plugin, uint32_t index, oscairn_ui_channel_info_t* info);
    /* [main-thread] A message from the UI on a channel to the plugin, checked. It may run beside
     * process(): what process() needs of it takes the plugin's own hand-over. Null when no channel
     * goes to the plugin. */
    void(CLAP_ABI* receive)(const clap_plugin_t* plugin, clap_id channel_id, const void* data, uint32_t size);
} oscairn_plugin_ui_channel_t;

/* The host's side, from clap_host.get_extension(OSCAIRN_EXT_UI_CHANNEL). */
typedef struct oscairn_host_ui_channel
{
    /* [audio-thread] A message on a channel to the UI, copied before it returns. False when it was not
     * taken: no UI reads the channel, it is no channel to the UI, it is too long, a float is not finite,
     * the call is not from process(), or a queue is full (counted as dropped). */
    bool(CLAP_ABI* write)(const clap_host_t* host, clap_id channel_id, const void* data, uint32_t size);
    /* [thread-safe] Whether a UI reads the channel now. */
    bool(CLAP_ABI* is_open)(const clap_host_t* host, clap_id channel_id);
} oscairn_host_ui_channel_t;

#ifdef __cplusplus
}
#endif
