# Firefly 0.2

A statically typed, compiled language for numeric and back-end work, written in Rust.
Java-flavoured syntax with the ceremony removed, compiled to native machine code with
[Cranelift](https://cranelift.dev).

    firefly run  prog.firefly [args]      compile in memory and run (JIT)
    firefly build prog.firefly -o prog    compile to a standalone native executable
    firefly check prog.firefly            type-check only

## Build

    cargo build --release                       # needs Rust; `firefly build` also needs gcc or clang (cc)
    ./target/release/firefly run examples/shapes.firefly
    cargo install --path .                      # puts `firefly` in ~/.cargo/bin
    cargo test --release                        # programs, error messages, native executables, GC

## The language in one page

No class, no `main`: top-level statements are the program. Semicolons are optional, conditions need
no parentheses, types come first.

```
// values and arrays
var t = 2.5                              // `var` infers the type
float[] xs = [1.0, 2.0, 3.0]
float[] ys = xs * 2 + 1                  // element-wise array arithmetic
print(dot(xs, ys), sum(ys), "t = {t:.2}") // "{expr}" and "{expr:.N}" interpolate
for i in 0..10 step 2 { print(i) }       // 0..n exclusive, 0..=n inclusive

// structs, enums, match
struct Point { float x, float y }
enum Shape { Circle(float), Rect(float, float), Empty }
float area(Shape s) {
    return match s {
        Circle(r) => PI * r ** 2,
        Rect(w, h) => w * h,
        Empty => 0.0
    }
}

// methods, operators, traits, generics
impl Point {
    Point add(self, Point o) { return Point(self.x + o.x, self.y + o.y) }   // enables  a + b
    float norm(self) { return sqrt(self.x ** 2 + self.y ** 2) }
}
trait Named { string name(self)  string hello(self) { return "hi " + self.name() } }
T largest<T>(List<T> xs) { T b = xs[0]  for x in xs { if x > b { b = x } }  return b }

// collections, closures, Option / Result
List<int> nums = [5, 3, 9]
nums.sort()
print(nums.map(x -> x * 2).filter(x -> x > 6), nums.sum())
Map<string, int> ages = new Map<string, int>()
ages["ann"] = 31
print(ages.find("bob"), ages.get_or("ann", 0))
Result<int, string> parse(string s) {
    int n = parse_int(s).ok_or("not a number")?     // `?` returns early on None / Err
    return Ok(n * 2)
}
```

| Area | What exists |
|---|---|
| Types | `int` (64-bit, wraps), `float` (f64), `bool`, `string`, `void`, arrays `T[]`, `List<T>`, `Map<K,V>`, tuples `(A,B)`, function types `fn(int) -> int`, your own structs and enums, generic structs/enums |
| Inference | `var x = ...`, lambdas get parameter types from context, generic arguments are inferred |
| Control | `if/else` (also as an expression), `while`, `for i in a..b [step n]`, `for x in list/array/string`, `for k, v in map`, `for i, x in list`, `break`, `continue`, `return`, `match` with patterns (literals, variants, tuples, bindings, `_`, guards) and an exhaustiveness check |
| Abstractions | functions, methods (`impl`), associated functions (`Type::new()`), traits with default methods and bounds (`<T: Trait>`), operator overloading via methods `add sub mul div rem neg cmp eq`, closures, function values, `to_string` / `eq` overrides |
| Errors | `Option<T>`, `Result<T,E>`, the `?` operator, `panic`, `assert`; runtime errors (bounds, divide by zero, missing key, `unwrap` on `None`) report the source line |
| Strings | interpolation, `len substr find contains starts_with ends_with upper lower trim replace split join repeat pad_left reversed chars lines`, `parse_int`, `parse_float`, `chr`, comparison with `< ==` |
| I/O | `print`, `write` (no newline), `read_line()` (Option), `read_file`, `write_file`, `append_file`, `file_exists`, `args()` |
| Math | `sqrt sin cos tan asin acos atan atan2 sinh cosh tanh exp ln log10 pow cbrt hypot floor ceil round abs min max clamp lerp gcd`, `rand seed clock`, constants `PI E TAU INF NAN INT_MAX INT_MIN` |
| Collections API | List: `push pop insert remove clear len get first last contains index_of reverse sort sort_by sorted map filter fold each any all find zip enumerate slice extend copy to_array sum join`; Map: `has get set remove find get_or keys values items len`; arrays: `map fold each contains sort to_list` |
| Memory | automatic: a conservative mark-and-sweep garbage collector (no manual free, cycles are fine) |
| Modules | `import "other.firefly"` (definitions only, relative to the importing file); `const NAME = expr` |

A newline ends a statement: an operator, `(` or `[` that *starts* a line begins a new statement, so put
a trailing operator at the end of the line to continue an expression. Variable names may not shadow a
variable from an enclosing scope.

## How it works

    lexer -> parser -> type checker (inference, monomorphization, traits) -> Cranelift IR -> machine code
                                                                              |-- JIT   (firefly run)
                                                                              `-- object file + runtime library, linked by cc (firefly build)

* `src/check/` is the type checker. Generics are checked and compiled per instantiation (like C++
  templates), so generic code runs at the speed of hand-written code.
* The standard library is `src/prelude.firefly`, written in Firefly and compiled with every program.
* `rt/` is the runtime (garbage collector, strings, lists, maps, I/O, math), a separate Rust crate that is
  linked statically into executables made by `firefly build`.

## Performance (same algorithm in Rust `-C opt-level=3`, ahead-of-time executables, best of 5)

| benchmark | Firefly | Rust | Firefly / Rust |
|---|---|---|---|
| fib(40), recursive | 458 ms | 270 ms | 1.70x |
| 500x500 matmul (flat float[]) | 164 ms | 46 ms | 3.60x |
| sieve of Eratosthenes, 30M | 890 ms | 908 ms | 0.98x |
| mandelbrot 1200x1200, 300 iters | 284 ms | 242 ms | 1.17x |

Outputs are identical to the Rust versions. Scalar code is within 0-70% of Rust; the matmul gap is LLVM
auto-vectorisation and bounds-check hoisting, which Cranelift does not do. Programs that allocate many small
objects pay for the garbage collector. Run `cd bench && ./run_bench.sh` to reproduce.

## Not in this version (honest list)

* **Units of measure and automatic differentiation** (the agreed phase 2) are not implemented yet.
* No trait objects / dynamic dispatch (traits are resolved at compile time), no borrow checker or
  lifetimes (values are garbage collected), no macros, async, threads / parallel loops, `unsafe` or inline
  assembly.
* Only `int` (i64) and `float` (f64): no sized integer types.
* Closures capture variables **by value**; assigning to a captured variable is a compile error (mutate a
  List or a struct field instead).
* Top-level variables are not visible inside functions; use `const` or pass values in.
* Generic functions are type-checked when they are used, not when they are declared.
* `new T[n]` works for int, float, bool and string elements; build other arrays with literals, `List`, or
  `matrix(rows, cols)`.
* Strings are byte strings (UTF-8): `len` and indexing count bytes.
* No `or`-patterns, range patterns, labelled breaks, or tuple destructuring inside `for` headers.
* Cranelift does not vectorise loops, so tight numeric kernels can be several times slower than Rust.
