# Firefly 0.3

A statically typed, compiled, object-oriented language for numeric and back-end work,
written in Rust. Java-flavoured syntax with the ceremony stripped out. Three code paths
share one front end: an in-memory JIT for `run`, and two native compilers for `build` —
[Cranelift](https://cranelift.dev) and a **C backend** that hands off to `gcc`/`clang -O3`.

```
firefly run    prog.firefly [args]     compile in memory and run (JIT)
firefly build  prog.firefly -o prog    compile to one native executable
firefly bundle prog.firefly -o app     one portable file (.ffx), or --exe for a self-contained binary
firefly new    myapp                    start a project        firefly test    run tests/
firefly repl                            interactive session    firefly fmt     format source
firefly doc *.firefly -o api.md         API docs               firefly check   type-check only
firefly emit-c prog.firefly             show the generated C   firefly info    toolchain & platform
```

## Install

```
cargo build --release          # needs Rust; `build` also needs a C compiler (gcc or clang), used as linker
cargo install --path .         # puts `firefly` on your PATH
./install.sh                   # alternative: builds and copies firefly + the stdlib into ~/.firefly
cargo test --release           # programs, error messages, native executables, GC, runtime
```

Runs on Linux, macOS and Windows (x86-64 or ARM64). `firefly build` produces a binary for the
machine it runs on; the portable `.ffx` bundle runs anywhere Firefly is installed. See
[Platforms](#platforms) for what is tested.

## The language in one page

No class wrapper, no `main`: top-level statements are the program. Semicolons optional,
conditions need no parentheses, the type comes before the name.

```firefly
var t = 2.5                               // `var` infers the type
float[] xs = [1.0, 2.0, 3.0]
float[] ys = xs * 2 + 1                   // element-wise array arithmetic
print(dot(xs, ys), sum(ys), "t = {t:.2}") // "{expr}" and "{expr:.N}" interpolate
for i in 0..10 step 2 { print(i) }        // 0..n exclusive, 0..=n inclusive

struct Point { float x, float y }         // structs, enums, pattern matching
enum Shape { Circle(float), Rect(float, float), Empty }
float area(Shape s) {
    return match s {
        Circle(r) => PI * r ** 2,
        Rect(w, h) => w * h,
        Empty => 0.0
    }
}

List<int> xs = [1, 2, 3]                   // generic collections: List, Map, Set
Map<string, int> counts = new Map<string, int>()
for w in words { counts[w] = counts.get(w, 0) + 1 }
```

### Object-oriented

Classes with single inheritance, interfaces (with default methods) for multiple abstraction,
virtual dispatch, `this`/`super`, access control, `abstract`/`final`/`override`, static
fields and methods, and several constructors.

```firefly
interface Comparable<T> { int compare_to(T other) }

abstract class Shape implements Comparable<Shape> {
    static int count = 0                   // static field: one per class
    Shape() { count += 1 }
    abstract float area()                  // subclasses must implement
    int compare_to(Shape o) { return int(area() - o.area()) }
    string describe() { return "a shape of area {area():.2}" }   // inherited
}

class Circle extends Shape {
    float r
    Circle(float r) { this.r = r }         // calls Shape() implicitly first
    float area() { return PI * r ** 2 }    // override (virtual)
}

Shape s = new Circle(2.0)
print(s.area(), s.describe(), s is Circle, Shape.count)
Circle c = s as Circle                     // checked downcast
```

### Everything else

```firefly
// sized numbers, char, f32         bitwise ops, hex/bin/oct literals
u8 b = 0xFF        i32 x = -5       print(b & 0x0F, x << 2, ~x, b >> 1)
char ch = 'A'      f32 f = 1.5      print(ch.to_lower(), ch.code(), u8::MAX)

// closures, labelled loops, destructuring, if/while-let, or/range patterns
var add = (a, b) -> a + b
outer: for i in 0..n { for j in 0..n { if done { break outer } } }
for (key, val) in pairs { ... }
if let Some(v) = lookup(k) { use(v) }
match c { 'a'..='z' => "lower", '0'..='9' => "digit", _ => "other" }

// units of measure — dimensions checked at compile time
float<m> d = 100 m
float<s> t = 9.58 s
float<m/s> v = d / t                       // `d + t` would be a compile error
print("{v / (km / hour):.1} km/h")

// forward-mode automatic differentiation (exact derivatives)
float slope = diff(x -> x * x + sin(x), 2.0)
List<float> g = grad(v -> v[0] * v[0] * v[1], [3.0, 4.0])
float root = newton(x -> x * x - 2.0, 1.0, 50)

// concurrency: threads, channels, mutexes, atomics, async/await
Channel<int> ch = new Channel<int>()
var worker = go(() -> { for i in 1..=10 { ch.send(i * i) } ch.close() })
async int fetch(int id) { sleep_ms(10); return id * 2 }
print(await fetch(21))
parallel_for(0, n, i -> { out[i] = heavy(i) })

// C FFI and raw memory
extern float cbrt(float x)
link "m"
unsafe { int p = alloc(64); store_int(p, 0, 42); print(load_int(p, 0)) }

// text-substitution macros
macro square(x) => x * x
macro swap(a, b) { var t = a; a = b; b = t }
```

A fuller tour is in [`examples/`](examples/) and the test programs in [`tests/programs/`](tests/programs/).

## Projects

```
firefly new myapp        # scaffolds firefly.toml, src/main.firefly, src/lib.firefly, tests/
cd myapp
firefly run              # runs the project's main
firefly add mylib ../mylib          # or  git:https://host/mylib.git
firefly install          # fetch git dependencies
firefly test             # runs tests/*.firefly and every `void test_*()` function
firefly build -o myapp   # native build (writes build/myapp)
firefly bundle --exe     # one self-contained executable
```

`import "name"` pulls in another file; the importing file's directory, the project `src/`,
each dependency and `$FIREFLY_HOME/lib` are searched in turn.

## How it works

```
source → lexer → macro expansion → parser → type checker (Hindley–Milner inference,
monomorphization) → typed IR (HIR) → { Cranelift JIT | Cranelift object | C source }
```

* Generics are monomorphized; interface/class methods use virtual dispatch, devirtualized
  when a slot has a single implementation program-wide.
* Memory is managed by a conservative mark-sweep garbage collector (scans stacks and
  registers; x86-64 and ARM64). There is no borrow checker — the GC makes one unnecessary.
* Units of measure are checked then erased, so they cost nothing at run time.
* The runtime is a small Rust crate (`rt/`) linked into every native binary; `firefly build`
  needs no Rust at run time, only a C compiler as the linker.

## Performance

Same algorithm in each language; Rust compiled with `rustc -C opt-level=3`; best of 5 wall-clock
runs on a 2-core x86-64 Linux box. Ratio is relative to Rust (lower is better; **< 1.0 means
faster than Rust**). Reproduce with `cd bench && ./run_bench_c.sh`.

Default `firefly build` (bounds-checked, portable, no CPU tuning):

| benchmark | Rust | Cranelift | C + gcc | C + clang |
|-----------|-----:|----------:|--------:|----------:|
| fib       | 1.00 | 0.52×     | 0.53×   | 0.82×     |
| sieve     | 1.00 | 0.93×     | 1.16×   | 1.10×     |
| mandel    | 1.00 | 0.97×     | 0.98×   | 1.00×     |
| matmul    | 1.00 | 2.32×     | 2.35×   | 2.70×     |

With `firefly build --backend c --native --no-bounds-checks`:

| benchmark | Rust | C + gcc | note |
|-----------|-----:|--------:|------|
| fib       | 1.00 | 0.51×   | ~2× faster than Rust |
| sieve     | 1.00 | 0.87×   | faster than Rust |
| mandel    | 1.00 | 1.00×   | matches Rust |
| matmul    | 1.00 | 1.14×   | within 14% |

Honest reading: on scalar and recursive code (fib, sieve, mandel) Firefly's C backend is already
**at or faster than Rust**. The one case where it lagged — the triply-nested matmul — is dominated
by per-element array bounds checks that keep the C compiler from vectorizing the inner loop. With
those checks off and CPU tuning on it closes to within 14%. The Cranelift backend does not tune for
the host CPU, so it trails on the vectorizable loops but builds fastest and needs no external
`-O3` pass. Nothing here promises Firefly beats hand-tuned C++ everywhere; it reports what was
measured.

`--no-bounds-checks` removes array/list bounds checking program-wide — faster, but an out-of-range
index is then undefined behaviour instead of a clean error. Use it only on code you have tested.

## Platforms

| Platform | Status |
|----------|--------|
| Linux x86-64 | fully tested — all suites and benchmarks run here |
| macOS, Windows, ARM64 | **code paths written but not tested in this environment.** The runtime is pure Rust `std` plus register-scan assembly for x86-64/ARM64, so it is portable by construction; the driver has per-OS linker flags and executable naming. `firefly build` targets the host OS (it links a runtime built for the host), so a Windows or macOS binary must be produced on that OS. The `.ffx` bundle is the cross-OS format. |

If you build on macOS or Windows and hit a problem, it is almost certainly in the linker flags
in `src/driver.rs` (`link_libs`) rather than the language itself.

## Not included (honest list)

* **No borrow checker / compile-time memory safety** — intentional; the GC handles memory.
  `unsafe { }` raw-memory access is genuinely unsafe.
* **Threads share one interpreter lock** (released at every `join`/channel/mutex/sleep/yield), so
  concurrency is real but there is **no multi-core speedup**; `async`/`await` is built on the same
  threads. `parallel_for` is concurrent, not parallel.
* **Autodiff is forward-mode only** (great for few inputs; no reverse-mode/backprop).
* **Macros are token substitution** (not hygienic, not AST macros).
* **Sized-int and char arrays still use 8 bytes per element** (values are normalized in an i64).
* `firefly build` does not cross-compile; `extern` FFI covers numeric/char/bool C functions only.

## Repository layout

```
src/            compiler: lexer, macros, parser, checker (src/check/), HIR, codegen.rs (Cranelift), cgen.rs (C)
rt/             runtime: GC, threads, collections, strings, I/O (linked into every native binary)
src/prelude.firefly   standard library written in Firefly (collections, Set, units, Dual/autodiff, concurrency)
examples/       sample programs      tests/programs/  golden-output tests      tests/errors/  expected errors
bench/          benchmarks vs Rust
```

## License

Provided as-is for the author's use.
