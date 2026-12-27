/* Native operating-system layer of the C runtime, used by cross-compiled executables
 * (`firefly build --target linux-arm64|windows-x64|macos-...`, see src/cross.rs). It replaces
 * the WASI/JavaScript parts of sys.c (which are compiled only for __wasm__): the C `main`,
 * command-line arguments, environment variables and files, through libc on POSIX systems and
 * the Win32 API on Windows (UTF-8 everywhere, as the Rust runtime does).
 *
 * The program runs on a thread with a 1 GiB stack (reserved, committed on demand), like the
 * Rust runtime, so deep recursion behaves the same. That thread's stack top is recorded in
 * ff_stack_base; the collector (gc.c) scans [sp, ff_stack_base) conservatively. */
#ifndef __wasm__
#include "firefly_rt.h"
#include <stdio.h>
#include <stdlib.h>
#include <errno.h>
#ifdef _WIN32
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <shellapi.h>
#include <io.h>
#include <fcntl.h>
#else
#include <pthread.h>
#include <sys/stat.h>
#include <unistd.h>
#include <time.h>
#endif

char *ff_stack_base;
/* generated code declares it; polls are compiled out on these single-threaded targets */
volatile i64 firefly_safepoint_flag;

static char **argv_;
static size_t argc_;

/* ------------------------------------------------------------ UTF-8 helpers */

#ifdef _WIN32
static char *utf8_of(const wchar_t *w) {
    int n = WideCharToMultiByte(CP_UTF8, 0, w, -1, 0, 0, 0, 0);
    char *s = ff_malloc(n > 0 ? (size_t)n : 1);
    if (n <= 0) {
        s[0] = 0;
        return s;
    }
    WideCharToMultiByte(CP_UTF8, 0, w, -1, s, n, 0, 0);
    return s;
}
/* a Firefly string -> malloc'd NUL-terminated UTF-16 */
static wchar_t *wide_of(const u8 *p, size_t n) {
    int k = MultiByteToWideChar(CP_UTF8, 0, (const char *)p, (int)n, 0, 0);
    wchar_t *w = ff_malloc(((size_t)(k > 0 ? k : 0) + 1) * sizeof(wchar_t));
    if (k > 0) MultiByteToWideChar(CP_UTF8, 0, (const char *)p, (int)n, w, k);
    w[k > 0 ? k : 0] = 0;
    return w;
}
void ff_win_sleep(i64 ms) { Sleep((DWORD)(ms > 0xFFFFFFF0ll ? 0xFFFFFFF0ll : ms)); }
#endif

static char *cstr_of(const u8 *p, size_t n) {
    char *z = ff_malloc(n + 1);
    memcpy(z, p, n);
    z[n] = 0;
    return z;
}

/* ------------------------------------------------------------ args / env */

i64 firefly_args_count(void) { return (i64)argc_; }
i64 firefly_arg(i64 i) {
    if (i < 0 || (u64)i >= argc_) return 0;
    ff_gc_poll();
    return ff_mk_str(argv_[i], strlen(argv_[i]));
}
i64 firefly_args(void) {
    ff_gc_poll();
    i64 l = ff_list_new(1);
    for (size_t k = 0; k < argc_; k++) ff_list_push(l, ff_mk_str(argv_[k], strlen(argv_[k])));
    return l;
}
i64 firefly_env_var(i64 name) {
    size_t n;
    const u8 *p = ff_bytes(name, &n);
    if (n == 0 || memchr(p, '=', n) || memchr(p, 0, n)) return 0;
#ifdef _WIN32
    wchar_t *w = wide_of(p, n);
    const wchar_t *v = _wgetenv(w);
    free(w);
    if (!v) return 0;
    char *u = utf8_of(v);
    ff_gc_poll();
    i64 r = ff_mk_str(u, strlen(u));
    free(u);
    return r;
#else
    char *z = cstr_of(p, n);
    const char *v = getenv(z);
    free(z);
    if (!v) return 0;
    ff_gc_poll();
    return ff_mk_str(v, strlen(v));
#endif
}

/* ------------------------------------------------------------------ files */

static char last_err[512];
static size_t last_err_len;

/* Rust's io::Error display: "<OS message> (os error N)" */
static void set_os_error(int code) {
#ifdef _WIN32
    wchar_t wbuf[400];
    DWORD k = FormatMessageW(FORMAT_MESSAGE_FROM_SYSTEM | FORMAT_MESSAGE_IGNORE_INSERTS, 0, (DWORD)code, 0, wbuf, 400, 0);
    while (k && (wbuf[k - 1] == L'\n' || wbuf[k - 1] == L'\r')) k--;
    wbuf[k] = 0;
    char *m = utf8_of(wbuf);
    last_err_len = (size_t)snprintf(last_err, sizeof last_err, "%s (os error %d)", m, code);
    free(m);
#else
    last_err_len = (size_t)snprintf(last_err, sizeof last_err, "%s (os error %d)", strerror(code), code);
#endif
    if (last_err_len >= sizeof last_err) last_err_len = sizeof last_err - 1;
}

/* The system's functions see the end of a text at a zero byte: "a.txt\0.png" would open a.txt. */
static int bad_path(const u8 *p, size_t n) {
    if (!memchr(p, 0, n)) return 0;
    last_err_len = (size_t)snprintf(last_err, sizeof last_err, "file name contained an unexpected NUL byte");
    return 1;
}

i64 firefly_read_file(i64 path) {
    size_t pn;
    const u8 *pp = ff_bytes(path, &pn);
    if (bad_path(pp, pn)) return 0;
    Buf b = {0};
#ifdef _WIN32
    wchar_t *w = wide_of(pp, pn);
    HANDLE h = CreateFileW(w, GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE, 0, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, 0);
    free(w);
    if (h == INVALID_HANDLE_VALUE) {
        set_os_error((int)GetLastError());
        return 0;
    }
    char t[65536];
    for (;;) {
        DWORD got = 0;
        if (!ReadFile(h, t, sizeof t, &got, 0)) {
            set_os_error((int)GetLastError());
            CloseHandle(h);
            buf_free(&b);
            return 0;
        }
        if (got == 0) break;
        buf_put(&b, t, got);
    }
    CloseHandle(h);
#else
    char *z = cstr_of(pp, pn);
    FILE *f = fopen(z, "rb");
    free(z);
    if (!f) {
        set_os_error(errno);
        return 0;
    }
    struct stat st;
    if (fstat(fileno(f), &st) == 0 && S_ISDIR(st.st_mode)) {
        fclose(f);
        set_os_error(EISDIR);
        return 0;
    }
    char t[65536];
    size_t got;
    while ((got = fread(t, 1, sizeof t, f)) > 0) buf_put(&b, t, got);
    if (ferror(f)) {
        set_os_error(errno);
        fclose(f);
        buf_free(&b);
        return 0;
    }
    fclose(f);
#endif
    ff_gc_poll();
    i64 r = ff_mk_str(b.p ? b.p : "", b.n);
    buf_free(&b);
    return r;
}

i64 firefly_write_file(i64 path, i64 content, i64 append) {
    size_t pn, cn;
    const u8 *pp = ff_bytes(path, &pn), *cp = ff_bytes(content, &cn);
    if (bad_path(pp, pn)) return 0;
#ifdef _WIN32
    wchar_t *w = wide_of(pp, pn);
    HANDLE h = CreateFileW(w, append ? FILE_APPEND_DATA : GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE, 0,
                           append ? OPEN_ALWAYS : CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, 0);
    free(w);
    if (h == INVALID_HANDLE_VALUE) {
        set_os_error((int)GetLastError());
        return 0;
    }
    while (cn) {
        DWORD put = 0, chunk = cn > (1u << 30) ? (1u << 30) : (DWORD)cn;
        if (!WriteFile(h, cp, chunk, &put, 0)) {
            set_os_error((int)GetLastError());
            CloseHandle(h);
            return 0;
        }
        cp += put;
        cn -= put;
    }
    CloseHandle(h);
    return 1;
#else
    char *z = cstr_of(pp, pn);
    FILE *f = fopen(z, append ? "ab" : "wb");
    free(z);
    if (!f) {
        set_os_error(errno);
        return 0;
    }
    if (cn && fwrite(cp, 1, cn, f) != cn) {
        set_os_error(errno);
        fclose(f);
        return 0;
    }
    if (fclose(f) != 0) {
        set_os_error(errno);
        return 0;
    }
    return 1;
#endif
}

i64 firefly_os_name(void) {
#if defined(_WIN32)
    return ff_mk_str("windows", 7);
#elif defined(__APPLE__)
    return ff_mk_str("macos", 5);
#else
    return ff_mk_str("linux", 5);
#endif
}
i64 firefly_cpu_arch(void) {
#if defined(__x86_64__) || defined(_M_X64)
    return ff_mk_str("x64", 3);
#elif defined(__aarch64__) || defined(_M_ARM64)
    return ff_mk_str("arm64", 5);
#elif defined(__riscv) && __riscv_xlen == 64
    return ff_mk_str("riscv64", 7);
#else
    return ff_mk_str("other", 5);
#endif
}
i64 firefly_file_exists(i64 path) {
    size_t pn;
    const u8 *pp = ff_bytes(path, &pn);
    if (bad_path(pp, pn)) return 0;
#ifdef _WIN32
    wchar_t *w = wide_of(pp, pn);
    DWORD a = GetFileAttributesW(w);
    free(w);
    return a != INVALID_FILE_ATTRIBUTES;
#else
    char *z = cstr_of(pp, pn);
    struct stat st;
    int ok = stat(z, &st) == 0;
    free(z);
    return ok;
#endif
}

i64 firefly_last_error(void) {
    ff_gc_poll();
    return ff_mk_str(last_err, last_err_len);
}

/* ------------------------------------------------------------------ entry */

extern void firefly_user_main(void);
extern void ff_run_exit_hook(void);
extern i64 firefly_now_ms(void);

static void program_thread_body(void) {
    volatile char top = 0;
    ff_stack_base = (char *)&top + 64;
    firefly_user_main();
    ff_run_exit_hook();
    ff_flush();
    ff_gc_report();
}

#define BIG_STACK ((size_t)1 << 30)

#ifdef _WIN32
static DWORD WINAPI program_thread(LPVOID arg) {
    (void)arg;
    program_thread_body();
    return 0;
}
#else
static void *program_thread(void *arg) {
    (void)arg;
    program_thread_body();
    return 0;
}
#endif

int main(int argc, char **argv) {
    firefly_now_ms(); /* start of the monotonic clock */
#ifdef _WIN32
    _setmode(1, _O_BINARY); /* bytes, not \n -> \r\n (the Rust runtime writes bytes) */
    _setmode(2, _O_BINARY);
    _setmode(0, _O_BINARY);
    SetConsoleOutputCP(CP_UTF8);
    int wn = 0;
    wchar_t **wv = CommandLineToArgvW(GetCommandLineW(), &wn);
    argc_ = wn > 1 ? (size_t)wn - 1 : 0;
    argv_ = calloc(argc_ + 1, sizeof(char *));
    for (size_t k = 0; k < argc_; k++) argv_[k] = utf8_of(wv[k + 1]);
    (void)argc;
    (void)argv;
    HANDLE t = CreateThread(0, BIG_STACK, program_thread, 0, STACK_SIZE_PARAM_IS_A_RESERVATION, 0);
    if (!t) {
        program_thread(0);
    } else {
        WaitForSingleObject(t, INFINITE);
        CloseHandle(t);
    }
#else
    argc_ = argc > 1 ? (size_t)argc - 1 : 0;
    argv_ = argv + 1;
    pthread_attr_t at;
    pthread_t t;
    pthread_attr_init(&at);
    pthread_attr_setstacksize(&at, BIG_STACK);
    if (pthread_create(&t, &at, program_thread, 0) != 0) {
        program_thread(0);
    } else {
        pthread_join(t, 0);
    }
#endif
    ff_flush();
    return 0;
}
#endif
