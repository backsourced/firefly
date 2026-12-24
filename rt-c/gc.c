/* Garbage collector for the C runtime (wasm and cross targets): non-moving, incremental
 * mark & sweep over a segregated-fit heap. Same design as the Rust runtime (rt/src/gc.rs),
 * single-threaded.
 *
 * Heap: 64 KiB blocks (one wasm page each) carved out of malloc'd chunks. A small-object
 * block holds objects of one size class; an object larger than MAX_SMALL gets its own
 * block-aligned span. A flat table maps every 64 KiB page of the 4 GiB address space to its
 * block descriptor, so "does this word point into a live object?" is O(1) and interior
 * pointers (and one-past-the-end pointers, as natively: every object has 8 spare bytes)
 * keep objects alive.
 *
 * Roots (WebAssembly locals cannot be inspected, so nothing lives only there):
 *   - the C shadow stack in linear memory, [current sp, __stack_high), scanned
 *     conservatively. Generated code (see src/wasm.rs) copies every pointer-holding local
 *     and temporary into a `volatile` per-frame slot array that clang must keep there;
 *   - program globals registered with firefly_gc_add_root;
 *   - values pinned from JavaScript (ff_root_add).
 * Collector work only happens at ff_gc_poll(), which runtime entry points call before they
 * allocate, so the runtime's own C temporaries never need rooting.
 *
 * Incremental marking (default): a cycle starts at a poll by shading the roots (stack,
 * globals, pins) and turning on the write barrier; marking then proceeds in slices at later
 * polls, paced by allocation. Snapshot-at-the-beginning barrier: before a pointer slot of a
 * heap object or a global is overwritten while marking, its old value is shaded
 * (firefly_gc_wb / ff_wb); objects allocated while marking are born marked. So the stack is
 * scanned once per cycle and never rescanned. When no gray object is left marking is
 * complete (single thread: no barrier buffers to collect).
 * Lazy sweeping: blocks are swept one at a time, on demand when a size class needs a block
 * and a few per poll, so no step sweeps the whole heap.
 * gc_set_mode("stw") / FIREFLY_GC_MODE=stw collects in one step instead. */
#include "firefly_rt.h"
#include <stdlib.h>
#include <time.h>
#include <stdio.h>

#define BLOCK 65536u
#define NPAGES 65536u /* 4 GiB / 64 KiB */
#define MAX_SMALL 16384u
#define CHUNK_BLOCKS 16u

enum { F_ALLOC = 1, F_MARK = 2, F_SCAN = 4 };
enum { IDLE = 0, MARKING = 1, SWEEPING = 2 };

typedef struct Block {
    u8 kind; /* 1 = small-object block, 2 = large object, 0 = released (awaiting compaction) */
    u8 cls;
    u8 lflags; /* large object: F_* */
    u8 listed; /* small: on an avail / unswept list */
    u32 objsize;
    u32 nobj;
    u32 nfree;
    u32 freehead; /* index + 1 of the first free object, 0 = none */
    char *start;
    size_t size;  /* large: object size */
    void *raw;    /* large: malloc'd pointer */
    u8 *flags;    /* small: per-object F_* */
    struct Block *next; /* small: next block on the same avail / unswept list */
} Block;

#ifdef __wasm__
static Block *page_tab[NPAGES];
#define PAGE_GET(pg) page_tab[pg]
#define PAGE_SET(pg, b) (page_tab[pg] = (b))
#define ADDR_LIMIT ((u64)1 << 32)
#else
/* 64-bit native targets (rt-c/native.c): two-level page table over a 48-bit address space */
static Block **page_dir[1u << 16];
static inline Block *PAGE_GET(uintptr_t pg) {
    Block **t = page_dir[(pg >> 16) & 0xFFFF];
    return t ? t[pg & 0xFFFF] : 0;
}
static void PAGE_SET(uintptr_t pg, Block *b) {
    Block ***t = &page_dir[(pg >> 16) & 0xFFFF];
    if (!*t) {
        if (!b) return;
        *t = calloc(NPAGES, sizeof(Block *));
        if (!*t) ff_rt_error(0, "out of memory");
    }
    (*t)[pg & 0xFFFF] = b;
}
#define ADDR_LIMIT ((u64)1 << 48)
#endif
static Block *avail[64];   /* per size class: swept blocks with free objects */
static Block *unswept[64]; /* per size class: blocks still to sweep (SWEEPING) */
static Block **blocks;     /* every small block */
static size_t nblocks, capblocks;
static Block **larges;     /* large objects (swept, or allocated since) */
static size_t nlarges, caplarges;
static Block **lold;       /* large objects still to sweep */
static size_t nlold, caplold;
static char *spare_blocks[1024];
static size_t nspare;

static u32 class_size[64];
static int nclasses;
static u8 class_of_gran[MAX_SMALL / 16 + 1];

static int phase;
static int incremental = -1; /* -1: not decided yet (FIREFLY_GC_MODE) */
static size_t since;         /* bytes allocated since the last cycle ended */
static size_t credit;        /* bytes allocated since the last marking slice */
static size_t threshold, live, marked;
static double ratio = 2.0;   /* bytes to scan per byte allocated while marking */
static size_t mark_alloc;    /* bytes allocated since marking started */
static i64 pause_target_ns = 1000000;
int ff_gc_inhibit;
volatile i64 firefly_gc_marking;

static i64 *roots; /* addresses of global slots */
static size_t nroots, caproots;
static i64 *pins; /* values pinned from JS */
static size_t npins, cappins;

/* statistics (gc_stats / FIREFLY_GC_STATS) */
static i64 st_cycles, st_full, st_pauses, st_total, st_max, st_step;
static u32 st_hist[8193]; /* 1 us buckets up to 8 ms, last bucket: longer */

#ifdef __wasm__
extern char __stack_high;
#else
extern char *ff_stack_base; /* rt-c/native.c: top of the program thread's stack */
#endif

static i64 now_ns(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (i64)ts.tv_sec * 1000000000 + ts.tv_nsec;
}

static void record(i64 ns) {
    st_pauses++;
    st_total += ns;
    if (ns > st_max) st_max = ns;
    i64 us = ns / 1000;
    st_hist[us < 8192 ? us : 8192]++;
}

static i64 quantile(double p) {
    if (!st_pauses) return 0;
    i64 want = (i64)(p * (double)st_pauses + 0.999999);
    if (want < 1) want = 1;
    i64 seen = 0;
    for (int i = 0; i <= 8192; i++) {
        seen += st_hist[i];
        if (seen >= want) {
            i64 v = (i64)(i + 1) * 1000;
            return v < st_max ? v : st_max;
        }
    }
    return st_max;
}

static size_t env_size(const char *name, size_t dflt) {
    const char *e = getenv(name);
    if (e && *e) {
        unsigned long long x = strtoull(e, 0, 10);
        return (size_t)x;
    }
    return dflt;
}

static size_t min_threshold(void) {
    static size_t cache;
    if (cache) return cache;
    size_t v = env_size("FIREFLY_GC_THRESHOLD", 16u << 20);
    cache = v ? v : 1;
    return cache;
}

static int is_incremental(void) {
    if (incremental < 0) {
        const char *e = getenv("FIREFLY_GC_MODE");
        incremental = !(e && strcmp(e, "stw") == 0);
    }
    return incremental;
}

static size_t fixed_slice(void) {
    static long cache = -1;
    if (cache < 0) cache = (long)env_size("FIREFLY_GC_SLICE_BYTES", 0);
    return (size_t)cache;
}

static void init_classes(void) {
    if (nclasses) return;
    u32 s = 16;
    while (s <= MAX_SMALL) {
        class_size[nclasses++] = s;
        if (s < 128) s += 16;
        else {
            u32 p = 1;
            while (p * 2 <= s) p *= 2;
            s += p / 4; /* 4 classes per doubling */
        }
    }
    int c = 0;
    for (u32 g = 0; g <= MAX_SMALL / 16; g++) {
        u32 bytes = g * 16;
        while (class_size[c] < bytes) c++;
        class_of_gran[g] = (u8)c;
    }
}

void *ff_malloc(size_t n) {
    void *p = malloc(n);
    if (!p) ff_rt_error(0, "out of memory");
    return p;
}

static void grow(void ***arr, size_t *cap, size_t need, size_t elem) {
    if (need <= *cap) return;
    size_t nc = *cap ? *cap * 2 : 64;
    while (nc < need) nc *= 2;
    void *p = realloc(*arr, nc * elem);
    if (!p) ff_rt_error(0, "out of memory");
    *arr = p;
    *cap = nc;
}

static char *get_block_mem(void) {
    if (nspare) return spare_blocks[--nspare];
    char *raw = ff_malloc((CHUNK_BLOCKS + 1) * BLOCK);
    char *a = (char *)(((uintptr_t)raw + BLOCK - 1) & ~(uintptr_t)(BLOCK - 1));
    for (u32 i = 1; i < CHUNK_BLOCKS && nspare < 1024; i++) spare_blocks[nspare++] = a + i * BLOCK;
    return a;
}

static Block *new_small_block(int cls) {
    Block *b = ff_malloc(sizeof(Block));
    memset(b, 0, sizeof *b);
    b->kind = 1;
    b->cls = (u8)cls;
    b->objsize = class_size[cls];
    b->nobj = BLOCK / b->objsize;
    b->start = get_block_mem();
    b->flags = ff_malloc(b->nobj);
    memset(b->flags, 0, b->nobj);
    /* free list in index order */
    for (u32 i = 0; i < b->nobj; i++) *(u32 *)(b->start + (size_t)i * b->objsize) = (i + 1 < b->nobj) ? i + 2 : 0;
    b->freehead = 1;
    b->nfree = b->nobj;
    PAGE_SET((uintptr_t)b->start >> 16, b);
    grow((void ***)&blocks, &capblocks, nblocks + 1, sizeof(Block *));
    blocks[nblocks++] = b;
    return b;
}

/* FIREFLY_GC_POISON=1: overwrite freed objects so a missing root shows up as garbage */
static int poison = -1;

/* Free the dead objects of one small block and rebuild its free list. */
static void sweep_block(Block *b) {
    if (poison < 0) {
        const char *e = getenv("FIREFLY_GC_POISON");
        poison = e && *e && *e != '0';
    }
    u32 nfree = 0, head = 0;
    u32 sz = b->objsize;
    for (u32 i = b->nobj; i-- > 0;) {
        u8 f = b->flags[i];
        if ((f & F_ALLOC) && (f & F_MARK)) {
            b->flags[i] = f & ~F_MARK;
        } else {
            if (poison && (f & F_ALLOC)) memset(b->start + (size_t)i * sz, 0xA5, sz);
            b->flags[i] = 0;
            *(u32 *)(b->start + (size_t)i * sz) = head;
            head = i + 1;
            nfree++;
        }
    }
    b->freehead = head;
    b->nfree = nfree;
}

static void release_block(Block *b) {
    PAGE_SET((uintptr_t)b->start >> 16, 0);
    if (nspare < 1024) spare_blocks[nspare++] = b->start; /* else: leaked chunk piece */
    free(b->flags);
    b->flags = 0;
    b->kind = 0; /* removed from `blocks` when sweeping ends */
}

static void sweep_large(Block *b) {
    if (b->lflags & F_MARK) {
        b->lflags &= ~F_MARK;
        grow((void ***)&larges, &caplarges, nlarges + 1, sizeof(Block *));
        larges[nlarges++] = b;
        return;
    }
    for (uintptr_t pg = (uintptr_t)b->start >> 16; pg <= ((uintptr_t)b->start + b->size - 1) >> 16; pg++)
        if (PAGE_GET(pg) == b) PAGE_SET(pg, 0);
    if (poison > 0) memset(b->start, 0xA5, b->size);
    free(b->raw);
    free(b);
}

static void sweep_done(void) {
    size_t keep = 0;
    for (size_t k = 0; k < nblocks; k++) {
        if (blocks[k]->kind == 0) free(blocks[k]);
        else blocks[keep++] = blocks[k];
    }
    nblocks = keep;
    phase = IDLE;
}

/* Sweep up to n blocks (and large objects); 1 when sweeping is complete. */
static int sweep_some(size_t n) {
    for (int c = 0; c < nclasses && n; c++) {
        while (unswept[c] && n) {
            Block *b = unswept[c];
            unswept[c] = b->next;
            b->listed = 0;
            n--;
            sweep_block(b);
            if (b->nfree == b->nobj) release_block(b);
            else if (b->nfree) {
                b->next = avail[c];
                avail[c] = b;
                b->listed = 1;
            }
        }
    }
    size_t m = n > 16 ? n : 16;
    while (nlold && m--) sweep_large(lold[--nlold]);
    for (int c = 0; c < nclasses; c++)
        if (unswept[c]) return 0;
    if (nlold) return 0;
    if (phase == SWEEPING) sweep_done();
    return 1;
}

static void finish_sweep(void) {
    while (!sweep_some((size_t)1 << 30)) {}
}

static Block *get_block(int c) {
    for (;;) {
        Block *b = avail[c];
        while (b && b->nfree == 0) {
            b->listed = 0;
            b = b->next;
            avail[c] = b;
        }
        if (b) return b;
        if (!unswept[c]) break;
        b = unswept[c];
        unswept[c] = b->next;
        b->listed = 0;
        sweep_block(b);
        if (b->nfree) {
            b->next = avail[c];
            avail[c] = b;
            b->listed = 1;
        }
    }
    Block *b = new_small_block(c);
    b->next = avail[c];
    avail[c] = b;
    b->listed = 1;
    return b;
}

static void *alloc_small(size_t total, int scan) {
    int c = class_of_gran[total / 16];
    Block *b = get_block(c);
    u32 i = b->freehead - 1;
    char *p = b->start + (size_t)i * b->objsize;
    b->freehead = *(u32 *)p;
    b->nfree--;
    /* born marked while marking (snapshot at the beginning) */
    b->flags[i] = F_ALLOC | (scan ? F_SCAN : 0) | (phase == MARKING ? F_MARK : 0);
    memset(p, 0, b->objsize);
    since += b->objsize;
    credit += b->objsize;
    if (phase == MARKING) marked += b->objsize;
    return p;
}

static void *alloc_large(size_t total, int scan) {
    size_t need = total + BLOCK;
    void *raw = malloc(need);
    if (!raw) ff_rt_error(0, "out of memory");
    char *a = (char *)(((uintptr_t)raw + BLOCK - 1) & ~(uintptr_t)(BLOCK - 1));
    memset(a, 0, total);
    Block *b = ff_malloc(sizeof(Block));
    memset(b, 0, sizeof *b);
    b->kind = 2;
    b->start = a;
    b->size = total;
    b->raw = raw;
    b->lflags = F_ALLOC | (scan ? F_SCAN : 0) | (phase == MARKING ? F_MARK : 0);
    for (uintptr_t pg = (uintptr_t)a >> 16; pg <= ((uintptr_t)a + total - 1) >> 16; pg++) PAGE_SET(pg, b);
    grow((void ***)&larges, &caplarges, nlarges + 1, sizeof(Block *));
    larges[nlarges++] = b;
    since += total;
    credit += total;
    if (phase == MARKING) marked += total;
    return a;
}

void *ff_alloc(u64 size, int scan) {
    if (!nclasses) init_classes();
    if (size > ((u64)1 << 31)) ff_rt_error(0, "out of memory");
    size_t total = ((size_t)size + 8 + 15) & ~(size_t)15; /* +8: one-past-the-end stays inside */
    return total <= MAX_SMALL ? alloc_small(total, scan) : alloc_large(total, scan);
}

/* ------------------------------------------------------------------ marking */

static uintptr_t *mstack; /* gray objects: (address, bytes still to scan) pairs */
static size_t msp, mcap;

static inline void mark_word(u64 w) {
    if (w < 0x10000 || w >= ADDR_LIMIT) return;
    Block *b = PAGE_GET((uintptr_t)(w >> 16));
    if (!b) return;
    char *a = (char *)(uintptr_t)w;
    if (b->kind == 1) {
        size_t off = (size_t)(a - b->start);
        u32 i = (u32)(off / b->objsize);
        if (i >= b->nobj) return;
        u8 f = b->flags[i];
        if (!(f & F_ALLOC) || (f & F_MARK)) return;
        b->flags[i] = f | F_MARK;
        marked += b->objsize;
        if (f & F_SCAN) {
            if (msp + 2 > mcap) grow((void ***)&mstack, &mcap, msp + 2, sizeof(uintptr_t));
            mstack[msp++] = (uintptr_t)(b->start + (size_t)i * b->objsize);
            mstack[msp++] = b->objsize;
        }
    } else if (b->kind == 2) {
        if (a < b->start || a >= b->start + b->size) return;
        if (!(b->lflags & F_ALLOC) || (b->lflags & F_MARK)) return;
        b->lflags |= F_MARK;
        marked += b->size;
        if (b->lflags & F_SCAN) {
            if (msp + 2 > mcap) grow((void ***)&mstack, &mcap, msp + 2, sizeof(uintptr_t));
            mstack[msp++] = (uintptr_t)b->start;
            mstack[msp++] = b->size;
        }
    }
}

void ff_gc_shade(i64 w) {
    if (phase == MARKING) mark_word((u64)w);
}

#define PIECE 16384u
static i64 mark_deadline; /* 0 = none */
/* Scan gray objects until `budget` bytes are done (or mark_deadline passes); 1 when none is left. */
static int drain_budget(size_t budget) {
    size_t done = 0, since_check = 0;
    while (msp) {
        /* a scanned word costs up to a cache miss or two: look at the clock every ~2 KiB */
        if (mark_deadline && since_check >= 2048) {
            since_check = 0;
            if (now_ns() >= mark_deadline) break;
        }
        size_t size = mstack[--msp];
        const char *p = (const char *)mstack[--msp];
        size_t piece = size < PIECE ? size : PIECE;
        if (size > piece) { /* big objects are scanned in pieces */
            mstack[msp++] = (uintptr_t)(p + piece);
            mstack[msp++] = size - piece;
        }
        for (size_t o = 0; o + 8 <= piece; o += 8) {
            u64 w;
            memcpy(&w, p + o, 8);
            mark_word(w);
        }
        done += piece;
        since_check += piece + 256;
        if (done >= budget) break;
    }
    return msp == 0;
}
static void drain(void) {
    mark_deadline = 0;
    drain_budget((size_t)-1);
}

#ifdef __wasm__
__attribute__((noinline)) static void scan_stack(void) {
    volatile u32 marker = 0;
    uintptr_t lo = (uintptr_t)&marker & ~(uintptr_t)3;
    uintptr_t hi = (uintptr_t)&__stack_high;
    for (uintptr_t a = lo; a + 4 <= hi; a += 4) mark_word(*(u32 *)a);
}
#else
/* Native targets: no root slots; scan the machine stack conservatively (as the Rust runtime
 * does), after spilling callee-saved registers into this frame. */
__attribute__((noinline)) static void scan_below(void) {
    volatile u64 marker = 0;
    uintptr_t lo = (uintptr_t)&marker & ~(uintptr_t)7;
    uintptr_t hi = (uintptr_t)ff_stack_base;
    for (uintptr_t a = lo; a + 8 <= hi; a += 8) mark_word(*(volatile u64 *)a);
}
__attribute__((noinline)) static void scan_stack(void) {
    __builtin_unwind_init(); /* callee-saved registers go to this frame, above scan_below's */
    scan_below();
    __asm__ __volatile__("" ::: "memory"); /* no tail call */
}
#endif

/* Shade the roots: the start of every cycle. */
static void snapshot(void) {
    marked = 0;
    msp = 0;
    for (size_t k = 0; k < nroots; k++) mark_word(*(u64 *)(uintptr_t)roots[k]);
    for (size_t k = 0; k < npins; k++) mark_word((u64)pins[k]);
    scan_stack();
}

/* Marking is complete: every block goes to the sweeper. */
static void end_marking(void) {
    firefly_gc_marking = 0;
    for (int c = 0; c < nclasses; c++) {
        avail[c] = 0;
        unswept[c] = 0;
    }
    for (size_t k = 0; k < nblocks; k++) {
        Block *b = blocks[k];
        if (b->kind != 1) continue;
        b->next = unswept[b->cls];
        unswept[b->cls] = b;
        b->listed = 1;
    }
    /* large objects: the current list is swept, survivors are re-added */
    Block **t = lold;
    size_t tc = caplold;
    lold = larges;
    nlold = nlarges;
    caplold = caplarges;
    larges = t;
    caplarges = tc;
    nlarges = 0;
    live = marked;
    phase = SWEEPING;
    ff_text_forget();
    since = 0;
    st_cycles++;
    size_t mt = min_threshold();
    threshold = marked > mt ? marked : mt;
}

static void full_collect(void) {
    if (phase == MARKING) {
        drain();
        end_marking();
    }
    finish_sweep();
    snapshot();
    drain();
    end_marking();
    st_full++;
}

static size_t trigger(void);
static void start_incremental(void) {
    if (phase == SWEEPING) finish_sweep();
    snapshot();
    phase = MARKING;
    firefly_gc_marking = 1;
    mark_alloc = 0;
    credit = 0;
    size_t budget = trigger() > 65536 ? trigger() : 65536; /* finish within another trigger of allocation */
    ratio = (double)(live + (1u << 20)) * 1.25 / (double)budget;
    if (ratio < 0.5) ratio = 0.5;
}

static size_t trigger(void) {
    size_t mt = min_threshold();
    if (mt < (1u << 20) || !is_incremental()) return threshold;
    return threshold / 2 > mt ? threshold / 2 : mt;
}

void ff_gc_collect(void) {
    if (!nclasses) return;
    i64 t0 = now_ns();
    full_collect();
    finish_sweep();
    record(now_ns() - t0);
}

/* Collector work at an allocation poll. */
void ff_gc_poll(void) {
    if (threshold == 0) threshold = min_threshold();
    if (ff_gc_inhibit || !nclasses) return;
    if (phase == IDLE && since < trigger()) return;
    if (phase != IDLE && credit < 65536 && min_threshold() >= (1u << 20)) return; /* amortize */
    i64 t0 = now_ns();
    int ph = phase;
    if (phase == SWEEPING) {
        sweep_some(4);
        if (phase == SWEEPING && since >= trigger()) finish_sweep();
    }
    if (phase == MARKING) {
        if (!is_incremental()) full_collect();
        else {
            mark_alloc += credit;
            size_t fs = fixed_slice();
            size_t budget = fs ? fs : (size_t)((double)credit * ratio) + 4096;
            mark_deadline = t0 + pause_target_ns;
            if (mark_alloc > 4 * (threshold > 65536 ? threshold : 65536)) { /* fell behind: finish now */
                budget = (size_t)-1;
                mark_deadline = 0;
            }
            credit = 0;
            if (drain_budget(budget)) end_marking();
        }
    } else if (phase == IDLE && since >= trigger()) {
        if (is_incremental()) start_incremental();
        else full_collect();
    }
    credit = 0;
    i64 dt = now_ns() - t0;
    record(dt);
    if (dt > 1500000 && getenv("FIREFLY_GC_TRACE")) {
        char m[160];
        int n = snprintf(m, sizeof m, "[gc] slow slice %.2f ms phase %d -> %d gray %zu\n", dt / 1e6, ph, phase, msp / 2);
        ff_err(m, (size_t)n);
    }
}

/* gc_step: up to budget_ns of collector work now; 1 when the collector is idle. */
static int gc_step(i64 budget_ns) {
    if (!nclasses || ff_gc_inhibit) return phase == IDLE;
    if (threshold == 0) threshold = min_threshold();
    i64 t0 = now_ns(), deadline = t0 + budget_ns;
    if (budget_ns <= 0) return phase == IDLE;
    if (phase == IDLE) {
        if (!is_incremental() || since < trigger() / 2) return 1;
        start_incremental();
    }
    while (now_ns() < deadline) {
        if (phase == MARKING) {
            mark_deadline = deadline;
            if (drain_budget((size_t)-1)) end_marking();
        } else if (phase == SWEEPING) {
            if (sweep_some(8)) break;
        } else break;
    }
    st_step += now_ns() - t0; /* idle-time work, not a pause */
    return phase == IDLE;
}

i64 ff_heap_bytes(void) { return (i64)(live + since); }

void ff_root_add(i64 p) {
    grow((void ***)&pins, &cappins, npins + 1, sizeof(i64));
    pins[npins++] = p;
}
void ff_root_remove(i64 p) {
    for (size_t k = npins; k-- > 0;)
        if (pins[k] == p) {
            ff_gc_shade(p); /* a root disappears while marking: keep the snapshot */
            pins[k] = pins[--npins];
            return;
        }
}

/* ------------------------------------------------------------ GC API */

void firefly_gc_wb(i64 slot) {
    i64 old;
    memcpy(&old, P(slot), 8);
    ff_gc_shade(old);
}
i64 firefly_gc_step(i64 budget_us) { return gc_step(budget_us * 1000); }
void firefly_gc_reset_stats(void) {
    st_cycles = st_full = st_pauses = st_total = st_max = st_step = 0;
    memset(st_hist, 0, sizeof st_hist);
}
i64 firefly_gc_set_mode(i64 mode) {
    is_incremental();
    if (mode == 0 && phase == MARKING) full_collect();
    incremental = mode != 0;
    return 1;
}
void firefly_gc_set_pause_target_us(i64 us) { pause_target_ns = (us < 10 ? 10 : us) * 1000; }
/* [cycles, pauses, total_ns, max_ns, p50, p99, p99.9, stw_pauses, stw_max, full, step_ns, cpu_max, cpu_p99,
 *  heap, live, mode] (single-threaded: every pause stops the world; no separate CPU-time clock) */
i64 firefly_gc_stats(void) {
    i64 a[16] = {st_cycles, st_pauses, st_total, st_max, quantile(0.5), quantile(0.99), quantile(0.999), st_pauses, st_max, st_full,
                 st_step, st_max, quantile(0.99), (i64)(live + since), (i64)live, is_incremental()};
    i64 *o = (i64 *)ff_alloc(8 + sizeof a, 0);
    o[0] = 16;
    memcpy(o + 1, a, sizeof a);
    return W(o);
}
void ff_gc_report(void) {
    const char *e = getenv("FIREFLY_GC_STATS");
    if (!(e && *e && *e != '0')) return;
    char b[400];
    int n = snprintf(b, sizeof b,
                     "[gc] mode %s: %lld cycles (%lld full), %lld pauses: p50 %.3f ms, p99 %.3f ms, p99.9 %.3f ms, max %.3f ms, total %.1f ms; live after last cycle %.1f MB, heap %.1f MB\n",
                     is_incremental() ? "incremental" : "stw", (long long)st_cycles, (long long)st_full, (long long)st_pauses, quantile(0.5) / 1e6,
                     quantile(0.99) / 1e6, quantile(0.999) / 1e6, st_max / 1e6, st_total / 1e6, live / 1048576.0, (live + since) / 1048576.0);
    ff_err(b, (size_t)n);
}

/* ------------------------------------------------------------ runtime API */

i64 firefly_alloc(i64 size, i64 flags) {
    if (size < 0 || size > ((i64)1 << 40)) ff_rt_error(0, "invalid allocation size");
    ff_gc_poll();
    return W(ff_alloc((u64)size, (int)(flags & 1)));
}
void firefly_gc_add_root(i64 addr) {
    grow((void ***)&roots, &caproots, nroots + 1, sizeof(i64));
    roots[nroots++] = addr;
}
void firefly_gc_collect(void) {
    if (!ff_gc_inhibit) ff_gc_collect();
}
i64 firefly_heap_bytes(void) { return ff_heap_bytes(); }
i64 firefly_identity(i64 v) { return v; }
i64 firefly_raw_alloc(i64 bytes, i64 scan) {
    if (bytes < 0 || bytes > ((i64)1 << 40)) ff_rt_error(0, "invalid allocation size");
    ff_gc_poll();
    return W(ff_alloc((u64)bytes, scan != 0));
}
i64 firefly_load64(i64 p, i64 off) { i64 v; memcpy(&v, P(p + off), 8); return v; }
void firefly_store64(i64 p, i64 off, i64 v) {
    ff_wb(P(p + off)); /* raw memory may hold pointers */
    memcpy(P(p + off), &v, 8);
}
i64 firefly_load8(i64 p, i64 off) { return *(u8 *)P(p + off); }
void firefly_store8(i64 p, i64 off, i64 v) { *(u8 *)P(p + off) = (u8)v; }
double firefly_loadf64(i64 p, i64 off) { double v; memcpy(&v, P(p + off), 8); return v; }
void firefly_storef64(i64 p, i64 off, double v) { memcpy(P(p + off), &v, 8); }

/* C FFI helpers (see rt/src/ffi.rs): temporary C strings, C-layout struct buffers, raw C scalars */
i64 firefly_ffi_cstr(i64 s) {
    size_t n;
    const u8 *b = ff_bytes(s, &n);
    char *p = ff_malloc(n + 1);
    memcpy(p, b, n);
    p[n] = 0;
    return W(p);
}
void firefly_ffi_free(i64 p) { if (p) free(P(p)); }
i64 firefly_ffi_calloc(i64 n) {
    if (n < 0 || (u64)n > (size_t)-1) ff_rt_error(0, "out of memory"); /* (32 bits: the size shall not wrap) */
    void *p = calloc(n > 0 ? (size_t)n : 1, 1);
    if (!p) ff_rt_error(0, "out of memory");
    return W(p);
}
i64 firefly_ffi_str(i64 p) { return p ? ff_mk_str(P(p), strlen(P(p))) : ff_mk_str("", 0); }
i64 firefly_ffi_load(i64 p, i64 off, i64 kind) {
    char *a = P(p + off);
    switch (kind) {
    case 1: return *(int8_t *)a;
    case 2: return *(uint8_t *)a;
    case 3: { int16_t v; memcpy(&v, a, 2); return v; }
    case 4: { uint16_t v; memcpy(&v, a, 2); return v; }
    case 5: { int32_t v; memcpy(&v, a, 4); return v; }
    case 6: { uint32_t v; memcpy(&v, a, 4); return v; }
    default: { i64 v; memcpy(&v, a, 8); return v; }
    }
}
void firefly_ffi_store(i64 p, i64 off, i64 kind, i64 v) {
    char *a = P(p + off);
    if (kind <= 2) *(uint8_t *)a = (uint8_t)v;
    else if (kind <= 4) { uint16_t x = (uint16_t)v; memcpy(a, &x, 2); }
    else if (kind <= 6) { uint32_t x = (uint32_t)v; memcpy(a, &x, 4); }
    else memcpy(a, &v, 8);
}
double firefly_ffi_loadf(i64 p, i64 off, i64 kind) {
    if (kind == 8) { float f; memcpy(&f, P(p + off), 4); return f; }
    double d; memcpy(&d, P(p + off), 8); return d;
}
void firefly_ffi_storef(i64 p, i64 off, i64 kind, double v) {
    if (kind == 8) { float f = (float)v; memcpy(P(p + off), &f, 4); }
    else memcpy(P(p + off), &v, 8);
}
