/* Non-blocking HTTP client (`fetch`, src/std/web.firefly) on the wasm target.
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
    char *buf = malloc((size_t)n + 1);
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
