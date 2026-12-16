# Firefly

A statically typed language for numeric and back-end work, written in Rust.
Java-flavoured syntax with the ceremony removed, compiled straight to native
machine code (JIT via [Cranelift](https://cranelift.dev)).

This is **phase 1**: core language + arrays. Units of measure and automatic
differentiation are phase 2.

## Build and run

    cargo build --release
    ./target/release/firefly run examples/physics.firefly
    ./target/release/firefly run --time examples/fib.firefly   # prints compile/run time to stderr
    ./target/release/firefly check file.firefly                # type-check only
    cargo test --release

## The language in one page

No class, no `main`: top-level code is the program. Semicolons are optional.
Conditions need no parentheses. Types come first, like Java.

```
int fib(int n) {
    if n < 2 { return n }
    return fib(n - 1) + fib(n - 2)
}

float[] xs = [1.0, 2.0, 3.0]          // literals adopt the declared element type
float[] ys = xs * 2 + 1               // element-wise + - * / with arrays or scalars
print(dot(xs, ys), sum(ys), len(xs))

int[] sq = new int[10]                // zero-initialised
for i in 0..10 { sq[i] = i ** 2 }     // 0..n exclusive, 0..=n inclusive
for i in 10..0 step -2 { print(i) }   // step is a non-zero integer literal

var t = 2.5                           // `var` infers the type
print(fmt(PI * t ** 2, 3))            // fmt(x, digits) works inside print
```

| Area | What exists |
|---|---|
| Types | `int` (64-bit, wraps on overflow), `float` (f64), `bool`, `int[]`, `float[]`, `void` |
| Numbers | int->float promotion is implicit; float->int needs `int(x)`; `**` power (right-assoc, `-2**2 == -4`) |
| Control | `if / else if / else`, `while`, `for i in a..b [step n]`, `break`, `continue`, `return` |
| Functions | typed, recursive, can take/return arrays (arrays are references) |
| Built-ins | `sqrt sin cos tan asin acos atan atan2 exp ln log10 pow floor ceil round abs min max` `len sum dot copy` `rand seed clock` `print fmt`, constants `PI E TAU` |
| Safety | array bounds checks, integer divide-by-zero check, errors with line and caret |

A newline ends a statement: an operator, `(` or `[` that *starts* a line begins a
new statement, so put a trailing operator at the end of the line to continue an
expression.

## Architecture

    lexer.rs -> parser.rs -> check.rs (types, promotions, typed tree) -> codegen.rs (Cranelift) -> run
                                                                          runtime.rs (print, arrays, math)

## Performance (measured, same algorithm in Rust `-C opt-level=3`, best of 5)

| benchmark | Firefly | Rust | Firefly / Rust |
|---|---|---|---|
| fib(40), recursive | 591 ms | 351 ms | 1.68x |
| 500x500 matmul (flat float[]) | 199 ms | 46 ms | 4.32x |
| sieve of Eratosthenes, 30M | 816 ms | 774 ms | 1.05x |
| mandelbrot 1200x1200, 300 iters | 426 ms | 370 ms | 1.15x |

Outputs are identical to the Rust versions. Scalar code lands within 0-70% of
Rust. The matmul gap is LLVM auto-vectorisation and bounds-check hoisting, which
Cranelift does not do. Matching Rust everywhere needs an LLVM backend (or
explicit SIMD / array kernels in the runtime), which is the natural next step.
Run `bench/run_bench.sh` to reproduce.

## Known limitations of phase 1

* Arrays are never freed (fine for scripts and batch jobs; a long simulation that
  allocates a new array every step will grow memory. Reuse arrays, or we add
  reference counting / an arena next).
* Functions cannot see top-level variables (no globals yet); pass values in.
* Only 1-D `int[]` and `float[]`; no strings beyond literals in `print`, no structs, no REPL.
* `int` division and `%` truncate toward zero; `int ** negative` is a runtime error.

## Roadmap

1. **Phase 2 (agreed):** units of measure in the type system (`m/s`, `kg`, ...) and
   built-in automatic differentiation (`grad(f)(x)`).
2. Global constants, structs, N-d arrays with shapes and broadcasting, `par for`.
3. Memory management for arrays, LLVM backend for peak speed, REPL, ahead-of-time `firefly build`.
