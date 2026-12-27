# C libraries, raw memory and assembly

## C FFI

```
link "m"                                   // -lm; also link "lib/libfoo.a" or "lib/libfoo.so"
extern int strlen(string s)                // string -> temporary NUL-terminated copy (freed after the call)
extern string getenv(string name)          // const char* -> copied string; NULL -> ""
extern Option<string> getenv_opt(string name) = "getenv"   //   ... or NULL -> None; `= "sym"` renames
extern ptr malloc(int n)                   // ptr = void* (64-bit, compares with 0, widens to int)
extern i32 abs32(i32 x) = "abs"            // i8..u64, f32, float (double), bool (C _Bool), char
extern struct Tm { i32 sec; i32 min; i32 hour; i32 mday; i32 mon; i32 year; i32 wday; i32 yday; i32 isdst; int gmtoff; ptr zone }
extern ptr gmtime_r(ptr t, Tm out)         // struct -> pointer to a C-layout copy, copied back after the call
extern void qsort(ptr base, int n, int size, fn(ptr, ptr) -> i32 cmp)
i32 by_value(ptr a, ptr b) { unsafe { return (load_int(a, 0) - load_int(b, 0)) as i32 } }
qsort(buf, n, 8, by_value)                 // a top-level function becomes a C function pointer
extern i32 snprintf(ptr buf, int n, string fmt, ...)       // variadic: C backend only (see below)
```

* **Types.** `int` is C `int64_t`/`long`; use `i32` for C `int`, `u64` for `size_t`, `f32` for
  `float`, `float` for `double`. Narrow integer results are sign/zero-extended correctly.
* **Strings** are copied into a `malloc`'d NUL-terminated buffer that lives exactly for the call
  (a C function must not keep the pointer; a string containing NUL bytes is cut there). Returned
  `const char*` are copied (never freed — declare the result `ptr` and free it yourself when C
  hands you ownership, e.g. `strdup`).
* **`ptr`** is an untyped pointer: `ptr p = 0` is NULL, `p == 0` tests it, it widens to `int`
  implicitly, `x as ptr` converts back. Raw memory (inside `unsafe { }`): `alloc(n)` (GC-managed),
  `c_alloc(n)`/`c_free(p)` (C heap), `load_int/store_int`, `load_i32/store_i32`,
  `load_float/store_float`, `load_f32/store_f32`, `load_ptr/store_ptr`, `load_byte/store_byte`,
  `from_cstr(p)` → string, `to_cstr(s)` → `ptr` (free with `c_free`).
* **`extern struct`** gives a struct C layout (natural alignment) for fields of type `int`,
  `i8`..`u64`, `ptr`, `float`, `f32`, `bool`, `char` (no nested structs/arrays/strings). Passing
  one to an extern passes a pointer to a temporary C copy; after the call every field is copied
  back, so out-parameters and in/out structs work. Structs are not returned by value.
* **Callbacks**: a parameter of type `fn(...) -> R` takes the *name* of a top-level function
  (closures and lambdas are rejected: C has no slot for their captures — pass state through the
  C function's `void*` user-data argument instead). Parameters may be integers, `ptr`, `float`,
  `bool`, `char` (not `f32` or `string`). The callback runs on the calling thread, as ordinary
  Firefly code (safepoints and the GC work as usual). Works on the JIT, Cranelift AOT and C.
* **Variadic** functions (`...`) are called with C's default promotions (`i32` → `int`, `int` →
  `int64_t` (print it with `%lld`: `long` is only 32 bits on Windows), `float` → `double`,
  `string` → `char*`). Only the C backend can make variadic calls:
  `firefly run` switches to it automatically; `--backend cranelift` reports an error.
* **Linking.** `link "name"` passes `-lname`; `link "path/libfoo.a"` / `"path/libfoo.so"` (relative
  to the file that says it) passes the file (plus an rpath for shared libraries). `firefly run`
  loads shared libraries into the JIT with `dlopen`; a static library makes it run the program
  through the C backend instead.
* **WebAssembly**: only numeric externs (JS imports or libm); pointer-carrying or variadic externs
  are refused with a clear error. The raw-memory helpers work.

## Machine code made while the program runs

For a compiler of your own, an emulator or a pattern matcher: fill a `Bytes` with machine code, and call it.

```java
Bytes code = Bytes()
for b in [0x48, 0x8D, 0x04, 0x37, 0xC3] { code.push(b) }    // x86-64, Linux and macOS: lea rax, [rdi + rsi]; ret
unsafe {
    ptr add = make_code(code)
    print(call_code(add, 40, 2))                             // 42
    free_code(add)
}
```

* `make_code(bytes)` copies the code into memory of its own, which is then executable and can no longer be written. `free_code(p)` gives it back.
* `call_code(p, ...)` calls it as a C function, with up to eight whole numbers, `bool`, `char` or `ptr`, and gives the `int` it returns. `p` may
  point into the code, so one `make_code` can hold many functions. No `float` can be passed: pass `x.to_bits()`.
* An address that is not inside code made by `make_code` is an error. What the code itself does is up to you: a mistake in it can crash the program.
* It needs `unsafe { }`, and `--allow-unsafe` in a program run with limits. `cpu_arch()` and `os_name()` say what to generate.
* Not in WebAssembly, which can't do this.

## Inline assembly (C backend, x86-64 examples)

```firefly
asm("nop")
int tsc = asm_int("rdtsc; shl $32, %%rdx; or %%rdx, %%rax", out: "=a", clobbers: "rdx")
float r = asm_float("sqrtsd %1, %0", 2.0)        // operands: output %0, then inputs %1, %2, ...
int s = asm_int("lea (%1,%2), %0", a, b, out: "=r", inputs: "r,r")
```

GCC extended-asm syntax, passed through to the C compiler: `out:` output constraint (default
`=&r`, or `=&x` for floats — early-clobber, so the output never shares a register with an input), `inputs:` constraints per input (default `r` for int/bool, `x` for
float), `clobbers:` comma-separated. A bare `asm("...")` is basic asm; with operands write
registers as `%%rax`. The template must be a string literal. Assembly is architecture specific:
the code above is x86-64 only. `firefly run` compiles such programs through the C backend into
a temporary executable (arguments and exit code are passed through); `--backend cranelift`
reports an error.
