/* Component UI host protocol (std/app.ffx, docs/ui.md) on the wasm target: forwarded to the
 * browser host (web/app.js, embedded in the generated glue) as imports from module
 * "firefly_app". Strings are pointers into linear memory; JS returns new strings made with the
 * ff_str_new export. The deliver closure stays pinned while the app is mounted. */
#include "firefly_rt.h"

IMPORT("firefly_app", "run") void ffapp_run(int32_t title, int32_t w, int32_t h, int32_t deliver);
void firefly_app_run(i64 title, i64 w, i64 h, i64 deliver) {
    ff_root_add(deliver);
    ffapp_run((int32_t)title, (int32_t)w, (int32_t)h, (int32_t)deliver);
}
IMPORT("firefly_app", "commit") void ffapp_commit(int32_t ops);
void firefly_app_commit(i64 ops) {
    ffapp_commit((int32_t)ops);
}
IMPORT("firefly_app", "poll") int32_t ffapp_poll(void);
i64 firefly_app_poll(void) {
    return (i64)(uint32_t)ffapp_poll();
}
IMPORT("firefly_app", "call") int32_t ffapp_call(int32_t cmd, int32_t arg);
i64 firefly_app_call(i64 cmd, i64 arg) {
    return (i64)(uint32_t)ffapp_call((int32_t)cmd, (int32_t)arg);
}
