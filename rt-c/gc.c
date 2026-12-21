/* Garbage collector for the wasm runtime: non-moving mark & sweep over a segregated-fit heap.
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
 * Collections only start at ff_gc_poll(), which runtime entry points call before they
 * allocate, so the runtime's own C temporaries never need rooting. */
#include "firefly_rt.h"
#include <stdlib.h>

#define BLOCK 65536u
#define NPAGES 65536u /* 4 GiB / 64 KiB */
#define MAX_SMALL 16384u
#define CHUNK_BLOCKS 16u

enum { F_ALLOC = 1, F_MARK = 2, F_SCAN = 4 };

typedef struct Block {
    u8 kind; /* 1 = small-object block, 2 = large object */
    u8 cls;
    u8 lflags; /* large object: F_* */
    u32 objsize;
    u32 nobj;
    u32 nfree;
    u32 freehead; /* index + 1 of the first free object, 0 = none */
    char *start;
    size_t size;  /* large: object size */
    void *raw;    /* large: malloc'd pointer */
    u8 *flags;    /* small: per-object F_* */
    struct Block *next; /* small: next block of the same class with free slots / free pool */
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
static Block *avail[64];   /* per size class: blocks that may have free objects */
static Block **blocks;     /* every small block */
static size_t nblocks, capblocks;
static Block **larges;
static size_t nlarges, caplarges;
static char *spare_blocks[1024];
static size_t nspare;

static u32 class_size[64];
static int nclasses;
static u8 class_of_gran[MAX_SMALL / 16 + 1];

static size_t since, threshold, live;
int ff_gc_inhibit;

static i64 *roots; /* addresses of global slots */
static size_t nroots, caproots;
static i64 *pins; /* values pinned from JS */
static size_t npins, cappins;

#ifdef __wasm__
extern char __stack_high;
#else
extern char *ff_stack_base; /* rt-c/native.c: top of the program thread's stack */
#endif

static size_t min_threshold(void) {
    static size_t cache;
    if (cache) return cache;
    size_t v = 16u << 20;
    const char *e = getenv("FIREFLY_GC_THRESHOLD");
    if (e && *e) {
        unsigned long long x = strtoull(e, 0, 10);
        if (x > 0) v = (size_t)x;
    }
    cache = v;
    return v;
}

static void init_classes(void) {
    if (nclasses) return;
    u32 s = 16;
    while (s <= MAX_SMALL) {
        class_size[nclasses++] = s;
        if (s < 128) s += 16;
        else {
            u32 step = s / 4; /* 4 classes per doubling */
            u32 p = 1;
            while (p * 2 <= s) p *= 2;
            step = p / 4;
            s += step;
        }
    }
    int c = 0;
    for (u32 g = 0; g <= MAX_SMALL / 16; g++) {
        u32 bytes = g * 16;
        while (class_size[c] < bytes) c++;
        class_of_gran[g] = (u8)c;
    }
}

static void *xmalloc(size_t n) {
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
    char *raw = xmalloc((CHUNK_BLOCKS + 1) * BLOCK);
    char *a = (char *)(((uintptr_t)raw + BLOCK - 1) & ~(uintptr_t)(BLOCK - 1));
    for (u32 i = 1; i < CHUNK_BLOCKS && nspare < 1024; i++) spare_blocks[nspare++] = a + i * BLOCK;
    return a;
}

static Block *new_small_block(int cls) {
    Block *b = xmalloc(sizeof(Block));
    memset(b, 0, sizeof *b);
    b->kind = 1;
    b->cls = (u8)cls;
    b->objsize = class_size[cls];
    b->nobj = BLOCK / b->objsize;
    b->start = get_block_mem();
    b->flags = xmalloc(b->nobj);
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

static void *alloc_small(size_t total, int scan) {
    int c = class_of_gran[total / 16];
    Block *b = avail[c];
    while (b && b->nfree == 0) {
        b = b->next;
        avail[c] = b;
    }
    if (!b) {
        b = new_small_block(c);
        b->next = avail[c];
        avail[c] = b;
    }
    u32 i = b->freehead - 1;
    char *p = b->start + (size_t)i * b->objsize;
    b->freehead = *(u32 *)p;
    b->nfree--;
    b->flags[i] = F_ALLOC | (scan ? F_SCAN : 0);
    memset(p, 0, b->objsize);
    since += b->objsize;
    return p;
}

static void *alloc_large(size_t total, int scan) {
    size_t need = total + BLOCK;
    void *raw = malloc(need);
    if (!raw) ff_rt_error(0, "out of memory");
    char *a = (char *)(((uintptr_t)raw + BLOCK - 1) & ~(uintptr_t)(BLOCK - 1));
    memset(a, 0, total);
    Block *b = xmalloc(sizeof(Block));
    memset(b, 0, sizeof *b);
    b->kind = 2;
    b->start = a;
    b->size = total;
    b->raw = raw;
    b->lflags = F_ALLOC | (scan ? F_SCAN : 0);
    for (uintptr_t pg = (uintptr_t)a >> 16; pg <= ((uintptr_t)a + total - 1) >> 16; pg++) PAGE_SET(pg, b);
    grow((void ***)&larges, &caplarges, nlarges + 1, sizeof(Block *));
    larges[nlarges++] = b;
    since += total;
    return a;
}

void *ff_alloc(size_t size, int scan) {
    if (!nclasses) init_classes();
    if (size > ((size_t)1 << 31)) ff_rt_error(0, "out of memory");
    size_t total = (size + 8 + 15) & ~(size_t)15; /* +8: one-past-the-end stays inside */
    return total <= MAX_SMALL ? alloc_small(total, scan) : alloc_large(total, scan);
}

/* ------------------------------------------------------------------ marking */

static uintptr_t *mstack;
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
        if (f & F_SCAN) {
            if (msp == mcap) grow((void ***)&mstack, &mcap, msp + 1, sizeof(uintptr_t) * 2);
            mstack[msp++] = (uintptr_t)(b->start + (size_t)i * b->objsize);
            mstack[msp++] = b->objsize;
        }
    } else {
        if (a < b->start || a >= b->start + b->size) return;
        if (!(b->lflags & F_ALLOC) || (b->lflags & F_MARK)) return;
        b->lflags |= F_MARK;
        if (b->lflags & F_SCAN) {
            if (msp == mcap) grow((void ***)&mstack, &mcap, msp + 1, sizeof(uintptr_t) * 2);
            mstack[msp++] = (uintptr_t)b->start;
            mstack[msp++] = b->size;
        }
    }
}

static void drain(void) {
    while (msp) {
        size_t size = mstack[--msp];
        const char *p = (const char *)mstack[--msp];
        for (size_t o = 0; o + 8 <= size; o += 8) {
            u64 w;
            memcpy(&w, p + o, 8);
            mark_word(w);
        }
    }
}

#ifdef __wasm__
__attribute__((noinline)) static void scan_stack(void) {
    volatile u32 marker = 0;
    uintptr_t lo = (uintptr_t)&marker & ~(uintptr_t)3;
    uintptr_t hi = (uintptr_t)&__stack_high;
    for (uintptr_t a = lo; a + 4 <= hi; a += 4) {
        mark_word(*(u32 *)a);
        drain();
    }
}
#else
/* Native targets: no root slots; scan the machine stack conservatively (as the Rust runtime
 * does), after spilling callee-saved registers into this frame. */
__attribute__((noinline)) static void scan_below(void) {
    volatile u64 marker = 0;
    uintptr_t lo = (uintptr_t)&marker & ~(uintptr_t)7;
    uintptr_t hi = (uintptr_t)ff_stack_base;
    for (uintptr_t a = lo; a + 8 <= hi; a += 8) {
        mark_word(*(volatile u64 *)a);
        drain();
    }
}
__attribute__((noinline)) static void scan_stack(void) {
    __builtin_unwind_init(); /* callee-saved registers go to this frame, above scan_below's */
    scan_below();
    __asm__ __volatile__("" ::: "memory"); /* no tail call */
}
#endif

/* FIREFLY_GC_POISON=1: overwrite freed objects so a missing root shows up as garbage */
static int poison = -1;

static void sweep(void) {
    if (poison < 0) {
        const char *e = getenv("FIREFLY_GC_POISON");
        poison = e && *e && *e != '0';
    }
    live = 0;
    for (int c = 0; c < nclasses; c++) avail[c] = 0;
    size_t keep = 0;
    for (size_t k = 0; k < nblocks; k++) {
        Block *b = blocks[k];
        u32 nfree = 0, head = 0;
        u32 sz = b->objsize;
        for (u32 i = b->nobj; i-- > 0;) {
            u8 f = b->flags[i];
            if ((f & F_ALLOC) && (f & F_MARK)) {
                b->flags[i] = f & ~F_MARK;
                live += sz;
            } else {
                if (poison && (f & F_ALLOC)) memset(b->start + (size_t)i * sz, 0xA5, sz);
                b->flags[i] = 0;
                *(u32 *)(b->start + (size_t)i * sz) = head;
                head = i + 1;
                nfree++;
            }
        }
        if (nfree == b->nobj && nspare < 1024) {
            /* empty block: back to the pool */
            PAGE_SET((uintptr_t)b->start >> 16, 0);
            spare_blocks[nspare++] = b->start;
            free(b->flags);
            free(b);
            continue;
        }
        b->freehead = head;
        b->nfree = nfree;
        blocks[keep++] = b;
        if (nfree) {
            b->next = avail[b->cls];
            avail[b->cls] = b;
        }
    }
    nblocks = keep;
    keep = 0;
    for (size_t k = 0; k < nlarges; k++) {
        Block *b = larges[k];
        if (b->lflags & F_MARK) {
            b->lflags &= ~F_MARK;
            live += b->size;
            larges[keep++] = b;
        } else {
            for (uintptr_t pg = (uintptr_t)b->start >> 16; pg <= ((uintptr_t)b->start + b->size - 1) >> 16; pg++)
                if (PAGE_GET(pg) == b) PAGE_SET(pg, 0);
            if (poison) memset(b->start, 0xA5, b->size);
            free(b->raw);
            free(b);
        }
    }
    nlarges = keep;
}

void ff_gc_collect(void) {
    if (!nclasses) return;
    for (size_t k = 0; k < nroots; k++) {
        mark_word(*(u64 *)(uintptr_t)roots[k]);
        drain();
    }
    for (size_t k = 0; k < npins; k++) {
        mark_word((u64)pins[k]);
        drain();
    }
    scan_stack();
    sweep();
    since = 0;
    size_t mt = min_threshold();
    threshold = live > mt ? live : mt;
}

void ff_gc_poll(void) {
    if (threshold == 0) threshold = min_threshold();
    if (since >= threshold && !ff_gc_inhibit) ff_gc_collect();
}

i64 ff_heap_bytes(void) { return (i64)(live + since); }

void ff_root_add(i64 p) {
    grow((void ***)&pins, &cappins, npins + 1, sizeof(i64));
    pins[npins++] = p;
}
void ff_root_remove(i64 p) {
    for (size_t k = npins; k-- > 0;)
        if (pins[k] == p) {
            pins[k] = pins[--npins];
            return;
        }
}

/* ------------------------------------------------------------ runtime API */

i64 firefly_alloc(i64 size, i64 flags) {
    if (size < 0 || size > ((i64)1 << 40)) ff_rt_error(0, "invalid allocation size");
    ff_gc_poll();
    return W(ff_alloc((size_t)size, (int)(flags & 1)));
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
    return W(ff_alloc((size_t)bytes, scan != 0));
}
i64 firefly_load64(i64 p, i64 off) { i64 v; memcpy(&v, P(p + off), 8); return v; }
void firefly_store64(i64 p, i64 off, i64 v) { memcpy(P(p + off), &v, 8); }
i64 firefly_load8(i64 p, i64 off) { return *(u8 *)P(p + off); }
void firefly_store8(i64 p, i64 off, i64 v) { *(u8 *)P(p + off) = (u8)v; }
double firefly_loadf64(i64 p, i64 off) { double v; memcpy(&v, P(p + off), 8); return v; }
void firefly_storef64(i64 p, i64 off, double v) { memcpy(P(p + off), &v, 8); }

/* C FFI helpers (see rt/src/ffi.rs): temporary C strings, C-layout struct buffers, raw C scalars */
i64 firefly_ffi_cstr(i64 s) {
    size_t n;
    const u8 *b = ff_bytes(s, &n);
    char *p = malloc(n + 1);
    if (!p) ff_rt_error(0, "out of memory");
    memcpy(p, b, n);
    p[n] = 0;
    return W(p);
}
void firefly_ffi_free(i64 p) { if (p) free(P(p)); }
i64 firefly_ffi_calloc(i64 n) {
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
