/* Non-blocking HTTP client (`fetch`, src/std/web.ffx) on the wasm target.
 *
 * firefly_fetch_start hands the request to JavaScript (web/glue.js, `fetch`) together with the
 * program's deliver closure, which stays pinned (a GC root) until JavaScript has called it.
 * When the Promise settles, JavaScript queues the result and calls the closure through the
 * ff_call_closure0 export; the closure runs the Firefly side (`__fetch_pump`), which takes
 * finished requests with firefly_fetch_next. Results are copied into the Firefly heap only
 * there, after a GC poll, so no Firefly value is ever held by JavaScript across a collection
 * except the pinned closure. */
#include "firefly_rt.h"
#include <stdlib.h>
#include <string.h>

IMPORT("firefly", "fetch_start")
void ffjs_fetch_start(int32_t id, int32_t deliver, int32_t method, int32_t url, int32_t headers, int32_t body);
IMPORT("firefly", "fetch_next_len") int32_t ffjs_fetch_next_len(void);
IMPORT("firefly", "fetch_take") void ffjs_fetch_take(void *dst);

static i64 next_id = 1;

i64 firefly_fetch_start(i64 method, i64 url, i64 headers, i64 body, i64 deliver, i64 background) {
    (void)background; /* always asynchronous in the browser */
    i64 id = next_id++;
    ff_root_add(deliver); /* JavaScript unpins it after the call */
    ffjs_fetch_start((int32_t)id, (int32_t)deliver, (int32_t)method, (int32_t)url, (int32_t)headers, (int32_t)body);
    return id;
}

/* [id, status, error, body, name1, value1, ...] of the next finished request, or []. The
 * record from JavaScript is the same fields separated by NUL bytes, preceded by the field
 * count and the body length as decimal text: "n\0bodylen\0id\0status\0error\0k\0v...\0body". */
i64 firefly_fetch_next(void) {
    ff_gc_poll();
    i64 l = ff_list_new(1);
    int32_t n = ffjs_fetch_next_len();
    if (n < 0) return l;
    char *buf = ff_malloc((size_t)n + 1);
    ffjs_fetch_take(buf);
    buf[n] = 0;
    size_t pos = 0;
    long fields = strtol(buf, 0, 10);
    pos += strlen(buf + pos) + 1;
    long bodylen = strtol(buf + pos, 0, 10);
    pos += strlen(buf + pos) + 1;
    /* fields before the body: id, status, error, then header pairs */
    i64 body = 0;
    for (long i = 0; i < fields - 1; i++) {
        size_t k = strlen(buf + pos);
        i64 s = ff_mk_str(buf + pos, k);
        ff_list_push(l, s);
        pos += k + 1;
        if (i == 2) {
            /* the body goes 4th: reserve its slot now, fill it below */
            body = ff_mk_str(buf + (size_t)n - (size_t)bodylen, (size_t)bodylen);
            ff_list_push(l, body);
        }
    }
    free(buf);
    return l;
}

/* Requests run in JavaScript; frames need not poll for them (the deliver closure redraws). */
i64 firefly_fetch_inflight(void) { return 0; }

/* WebSocket client (`ws_connect`, src/std/websocket.ffx) on the wasm target: the browser's
 * WebSocket, driven from JavaScript (web/glue.js). Events are queued in JavaScript; for each one
 * it calls the program's deliver closure (pinned while the socket lives), which drains them with
 * firefly_net_wsc_next. A record is "id\0kind\0alen\0" followed by alen bytes of data and then
 * the close reason. */
IMPORT("firefly", "ws_open") void ffjs_ws_open(int32_t id, int32_t deliver, int32_t url);
IMPORT("firefly", "ws_send") int32_t ffjs_ws_send(int32_t id, int32_t data, int32_t binary);
IMPORT("firefly", "ws_close") void ffjs_ws_close(int32_t id, int32_t code, int32_t reason);
IMPORT("firefly", "ws_next_len") int32_t ffjs_ws_next_len(void);
IMPORT("firefly", "ws_take") void ffjs_ws_take(void *dst);
IMPORT("firefly", "ws_pending") int32_t ffjs_ws_pending(void);

static i64 next_ws = 1;

i64 firefly_net_wsc_open(i64 url, i64 deliver, i64 headers) {
    (void)headers; /* browsers do not let pages set handshake headers */
    i64 id = next_ws++;
    ff_root_add(deliver); /* JavaScript unpins it when the socket has closed */
    ffjs_ws_open((int32_t)id, (int32_t)deliver, (int32_t)url);
    return id;
}

i64 firefly_net_wsc_send(i64 id, i64 data, i64 binary) { return ffjs_ws_send((int32_t)id, (int32_t)data, (int32_t)binary); }

void firefly_net_wsc_close(i64 id, i64 code, i64 reason) { ffjs_ws_close((int32_t)id, (int32_t)code, (int32_t)reason); }

i64 firefly_net_wsc_next(void) {
    ff_gc_poll();
    i64 l = ff_list_new(1);
    int32_t n = ffjs_ws_next_len();
    if (n < 0) return l;
    char *buf = ff_malloc((size_t)n + 1);
    ffjs_ws_take(buf);
    buf[n] = 0;
    size_t pos = 0;
    for (int i = 0; i < 2; i++) { /* id, kind */
        size_t k = strlen(buf + pos);
        ff_list_push(l, ff_mk_str(buf + pos, k));
        pos += k + 1;
    }
    long alen = strtol(buf + pos, 0, 10);
    pos += strlen(buf + pos) + 1;
    ff_list_push(l, ff_mk_str(buf + pos, (size_t)alen));
    pos += (size_t)alen;
    ff_list_push(l, ff_mk_str(buf + pos, (size_t)n - pos));
    free(buf);
    return l;
}

/* The browser cannot block: report whether an event is waiting. */
i64 firefly_net_wsc_wait(i64 timeout_ms) { (void)timeout_ms; return ffjs_ws_pending() > 0; }

/* Events are delivered by JavaScript; frames need not poll for them. */
i64 firefly_net_wsc_pending(void) { return 0; }
