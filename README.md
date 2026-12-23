# Firefly 0.8

**[Documentation](https://backsourced.github.io/firefly/)** · [Releases](https://github.com/backsourced/firefly/releases) · [Changelog](CHANGELOG.md) · [Contributing](CONTRIBUTING.md)

A statically typed, compiled, object-oriented language written in Rust. It is meant to cover
every layer of an application in one language, primarily **games, websites and applications**:

* **Games:** 2D and 3D on a GPU engine, with sound, physics, models and animation. They run
  natively and in the browser.
* **Apps and websites:** reactive components that run as desktop windows, as browser pages, and
  as HTML rendered on the server.
* **Servers:** back-end services with WebSockets, logins and Postgres.
* **Also:** numeric and scientific code.
Types are written out and there is little boilerplate. One front end feeds an in-memory JIT
for `run`, two native compilers for `build` — a **C backend** (gcc/clang `-O3`, the default)
and [Cranelift](https://cranelift.dev) — a WebAssembly target, and cross-compilation to
Linux, Windows and macOS.

```
firefly run    prog.ffx [args]     compile in memory and run (JIT)
firefly build  prog.ffx -o prog    compile to one native executable
firefly bundle prog.ffx -o app     one portable source file (.ffb), or --exe for a native binary
firefly new    myapp                    start a project        firefly test    run tests/
firefly repl                            interactive session    firefly fmt     format source
firefly doc *.ffx -o api.md         API docs               firefly check   type-check only
firefly emit-c prog.ffx             show the generated C   firefly info    toolchain & platform
firefly debug  prog.ffx --break prog.ffx:12          debug build, opened in gdb (or lldb)
firefly build --target wasm prog.ffx -o web/app   WebAssembly: app.wasm + app.js + app.html
firefly new --web app                   full-stack project      firefly dev     client + server, rebuilt on change
firefly new --app notes                 desktop + web app       firefly new --game coins   2D game
firefly build --target windows-x64 app.ffx          cross-compile (also linux-arm64, macos-arm64, ...)
firefly lsp                             language server (VS Code extension in editors/vscode)
```

## New in 0.9

Firefly runs on Linux, Windows and Mac. Each has a ready-to-run download, a one-line
[install](#install), and `firefly upgrade`.

## New in 0.8

`firefly upgrade` fetches and installs the newest version from the
[repository](https://github.com/backsourced/firefly/releases).

## New in 0.7

0.7 is about reliability. The [changelog](CHANGELOG.md) has the full list and the upgrade steps.

* **Errors in the program can be caught:** `catch (IndexError e)` takes a bad list index, and
  `RuntimeError` division by zero, a failed cast and similar faults.
* **Text is counted in characters**, so `"é".len()` is 1. `byte_len`, `byte_at` and `byte_slice` work
  on bytes.
* **`int?`, `string?`** and every other type can be null when you say so.
* **Data classes implement interfaces**, and arrays have the methods of lists.
* **No silent crashes:** threads that change the same list or map without a lock, and endless
  recursion, stop with a message that says what happened and where.
* **A [language definition](docs/language.md)** with tested examples, and a
  [compatibility promise](docs/compatibility.md) that says what may change between versions.

## New in 0.6

* **Simpler syntax:**
  * no `new`;
  * `data class` (fields and methods in one body, a constructor for free) and `value class`
    replace `struct` + `impl`;
  * `[1, 2, 3]` is a `List`;
  * raw strings `r"..."`;
  * `firefly upgrade` installs the newest Firefly; `firefly upgrade <folder>` rewrites older code,
    including the code blocks in Markdown docs.
* **Clearer errors:** every common error has a code (`error[E0004]`) with `firefly explain`, and
  suggestions such as "did you mean `total`?" for names, types, fields and methods.
* **Tools:**
  * `firefly lint` warns about likely bugs and old style;
  * `firefly watch` re-runs on save;
  * `firefly profile` shows the time per function;
  * `firefly package` makes installable files for each OS and the web;
  * `firefly docs-site` and `firefly playground` produce the docs website and a code playground.
* **Builds:** unchanged programs rebuild about 15× faster thanks to a build cache.
* **Editor:**
  * find references, rename across the project;
  * quick fixes: apply a suggestion, add an import, fix lint warnings, upgrade the file;
  * parameter hints and lint warnings as you type;
  * a **debugger** in VS Code (breakpoints, stepping, variables in `.ffx` files).
* **Portable apps:** a `.ffb` file compiles itself to native code on its first run and starts at
  full speed afterwards.
* **Standard library:** `Regex`, gzip/deflate, `DateTime`/`Duration`, CSV, `ArgParser`, and `Log`.
* **Speed:** global arrays used inside functions are kept in registers and their bounds checks are
  removed (matmul: 2.4× → 1.2× Rust's time).
* **Install:** a ready-to-run Linux download, installers (`install.sh`, `install.ps1`), a `.deb`, a Homebrew formula
  template, and CI that tests on Linux, Windows and macOS and publishes release archives.

## New in 0.5

* **Games:**
  * a GPU engine (wgpu: Vulkan, Metal and DX12) for 2D and 3D: sprites, text, lit and
    shadowed meshes, cameras and input;
  * a game kit with sound, glTF models with skeletal animation, physics, tilemaps, particles,
    tweens and scenes;
  * browser export through WebGL2.
* **Apps and websites:**
  * a component UI with state, flexbox and CSS-like styles, and a full set of widgets;
  * the same code runs as a GPU-drawn desktop window, as browser DOM, or as server-rendered
    HTML that the browser then takes over;
  * multi-page routing, menus, dialogs and clipboard.
* **Servers:** an event-driven core that holds thousands of connections, WebSockets, password
  hashing, sessions, CSRF protection, rate limiting, HTTPS and PostgreSQL.
* **Language:**
  * real modules (`import game.physics as phys`, `private`);
  * value types (`value struct Vec3`) with a 3D maths library;
  * null safety (`Player?`, `?.`, `??`, `!!`) and generic bounds (`T extends Number`).
* **Memory:** an incremental garbage collector with ~1 ms slices, which can run during a
  frame's idle time (`gc_step`).
* **Tooling:** `firefly new --app` and `--game` templates, and CI for Linux, Windows and macOS.

## Install

No compiling and no Rust needed. One line downloads Firefly, checks it, and installs it for your user:

**Linux and Mac,** in a terminal:

```
curl -fsSL https://raw.githubusercontent.com/backsourced/firefly/main/packaging/install.sh | sh
```

**Windows,** in PowerShell:

```
irm https://raw.githubusercontent.com/backsourced/firefly/main/packaging/install.ps1 | iex
```

Then open a new terminal and run `firefly --version`.

**Or download it yourself** from the [latest release](https://github.com/backsourced/firefly/releases/latest):

| Your computer | File |
|---|---|
| Linux, x86-64 (glibc 2.28 from 2018, or newer) | `firefly-linux-x64.tar.gz` |
| Linux, ARM64 (glibc 2.28, or newer) | `firefly-linux-arm64.tar.gz` |
| Mac with an Apple processor (macOS 11 or newer) | `firefly-macos-arm64.tar.gz` |
| Mac with an Intel processor (macOS 11 or newer) | `firefly-macos-x64.tar.gz` |
| Windows 10 or 11 | `firefly-windows-x64.zip` |

On Windows, unpack the file and double-click `install.cmd`. On Linux and Mac:

```
tar xf firefly-linux-x64.tar.gz
cd firefly-linux-x64
./install.sh                   # into ~/.firefly; prints the PATH line to add, if needed
```

The downloads are not signed. macOS blocks an unsigned program that came through a browser, and
Windows may show "Windows protected your PC" (choose *More info*, then *Run anyway*). The one-line
installers avoid both.

**From source.** Needs [Rust](https://rustup.rs), a C compiler (gcc or clang), about 6 GB of free memory and 3 GB of disk.

```
git clone https://github.com/backsourced/firefly
cd firefly
./install.sh                   # builds, then installs into ~/.firefly
```

`cargo build --release` alone leaves the program in `target/release/firefly`; `cargo test --release`
runs the tests.

**To update,** run `firefly upgrade`. It replaces the program and the standard library in `~/.firefly`; your
projects are not touched. (Built from source: `git pull`, then `./install.sh`.) **To remove Firefly,** delete the
`.firefly` folder in your home folder, and `~/.cache/firefly`.

`firefly run` needs nothing else. `firefly build` also needs a C compiler:

* **Linux:** gcc or clang.
* **Mac:** the command line tools (`xcode-select --install`).
* **Windows:** clang ([LLVM](https://releases.llvm.org)) and the Visual Studio build tools with "Desktop
  development with C++".

`packaging/` also holds a `.deb` script and a Homebrew formula. `packaging/release.sh` makes the
ready-to-run download for the system it runs on.

What was tested on each system is in [compatibility.md](docs/compatibility.md#platforms). `firefly build`
produces a binary for the machine it runs on; the portable `.ffb` bundle runs anywhere Firefly is installed.

## The language in one page

No class wrapper, no `main`: top-level statements are the program. Semicolons optional,
conditions need no parentheses, the type comes before the name.

```firefly
var t = 2.5                                   // `var` infers the type
List<int> xs = [1, 2, 3]                      // `[...]` is a List; `int[]` is a fixed-size array
print(xs.map(n -> n * n), sum(xs), "t = {t:.2}")   // "{expr}" and "{expr:.N}" interpolate
for i in 0..10 step 2 { print(i) }            // 0..n exclusive, 0..=n inclusive

data class Point {                            // data: compared by value, constructor for free
    float x, float y
    float length() { return sqrt(x * x + y * y) }
}
Point p = Point(3.0, 4.0)                     // no `new`
print(p, p.length(), p == Point(3.0, 4.0))    // Point { x: 3.0, y: 4.0 } 5.0 true

enum Shape { Circle(float), Rect(float, float), Empty }
float area(Shape s) {
    return match s {
        Circle(r) => PI * r ** 2,
        Rect(w, h) => w * h,
        Empty => 0.0
    }
}

Map<string, int> counts = Map<string, int>()  // generic collections: List, Map, Set
for w in "a b a".split(" ") { counts[w] = counts.get_or(w, 0) + 1 }
Regex date = Regex(r"(\d{4})-(\d{2})")        // r"...": raw string (no escapes, no {...})
print(DateTime.now().format("YYYY-MM-DD HH:mm"), date.matches("2026-12"))
```

Kinds of types: `class` (objects with identity, inheritance), `data class` (plain data,
compared by value), `value class` (small types such as `Vec3`, copied and stored inline for
speed), `interface`, `enum`. Errors: throw and catch exceptions in your own code; library
functions that often fail return `Option`/`Result`, and `.unwrap_or_throw()` turns those into
exceptions when that is more convenient (`try_result(...)` goes the other way).

### Object-oriented

Classes with single inheritance, interfaces (with default methods) for multiple abstraction,
virtual dispatch, `this`/`super`, access control, `abstract`/`final`/`override`, static
fields and methods, and several constructors.

Static fields of a **generic** class: a static whose type mentions a type parameter
(`static List<T> all`) exists once per instantiation, like C# — `Box<int>.all` and
`Box<string>.all` are separate. A static whose type does not (`static int made`) is one variable
shared by every instantiation (`Box.made`). Inside the class both are plain names; outside, name
the instantiation: `Box<int>.all`, `Box<int>.count()` (also `Box<T>.x` inside generic code).
Per-instantiation statics are initialised at program start, before the other statics.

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

Shape s = Circle(2.0)
print(s.area(), s.describe(), s is Circle, Shape.count)
Circle c = s as Circle                     // checked downcast
```

### Everything else

```firefly
// sized numbers, char, f32         bitwise ops, hex/bin/oct literals
u8 b = 0xFF        i32 x = -5       print(b & 0x0F, x << 2, ~x, b >> 1)
char ch = 'A'      f32 f = 1.5      print(ch.to_lower(), ch.code(), u8::MAX)

// closures, labelled loops, destructuring, if/while-let, or/range patterns
var add = (int a, int b) -> a + b
outer: for i in 0..n { for j in 0..n { if done { break outer } } }
for (key, val) in pairs { ... }
if let Some(v) = lookup(k) { use(v) }
match c { 'a'..='z' => "lower", '0'..='9' => "digit", _ => "other" }

// units of measure — dimensions checked at compile time
float<m> d = 100 m
float<s> t = 9.58 s
float<m/s> v = d / t                       // `d + t` would be a compile error
print("{v / (km / hour):.1} km/h")

print(d.to(km), v.show(km/hour))              // conversions: 0.1  37.57... km/hour
float<K> room = 20 degC                         // offset units: stored as 293.15 K
print(room.to(degF))

// automatic differentiation: exact derivatives, no finite differences
float slope = diff(x -> x * x + sin(x), 2.0)               // forward mode (dual numbers)
List<float> g = gradient(v -> v[0] * v[1] + sin(v[2]), [1.0, 2.0, 3.0])   // reverse mode
float curv = diff2(x -> x ** 3 + sin(x), 1.0)              // exact second derivative
List<List<float>> h = hessian(v -> v[0] * v[0] * v[1], [1.0, 2.0])
float root = newton(x -> x * x - 2.0, 1.0, 50)

// concurrency: threads run in parallel on all cores
Channel<int> ch = Channel::bounded(16)        // or new Channel<int>() (unbounded)
var worker = go(() -> { for i in 1..=10 { ch.send(i * i) } ch.close() })
async int fetch(int id) { sleep_ms(10); return id * 2 }
print(await fetch(21))
parallel_for(0, n, i -> { out[i] = heavy(i) })   // also parallel_map(xs, f)
Mutex m = Mutex();  Atomic hits = Atomic(0);  WaitGroup wg = WaitGroup()
with_lock(m, () -> { shared.push(1) });  hits.add(1)    // + Condition, RwLock

// C FFI (strings, pointers, C structs, callbacks; see "C FFI" below) and raw memory
extern float cbrt(float x)
extern int strlen(string s)
link "m"
unsafe { ptr p = alloc(64); store_int(p, 0, 42); print(load_int(p, 0)) }

// hygienic token macros (names declared inside are renamed per use), variadic, $line/$file
macro square(x) => x * x
macro swap(a, b) { var t = a; a = b; b = t }
macro log(args...) { print("[{$file}:{$line}]", args) }
```

### Overloading

Free functions, methods (instance, static, interface) and constructors can share a name when
their parameter lists differ. A call picks by arity (defaults, variadics and named arguments
counted), then by argument types: an exact match beats a widening one (int→float, sized→int,
subclass→superclass), a non-generic candidate beats a generic one, and a remaining tie is a
compile error listing the candidates. Each method overload has its own virtual slot; an
`override` replaces the overload with the same parameter types. An overloaded function used as
a value needs an expected type: `fn(int) -> string f = describe`.

```firefly
string describe(int x) { return "int {x}" }
string describe(float x, string unit = "") { return "float {x}{unit}" }
print(describe(3), describe(2.5, unit: "m"))
```

### Value types (`value class`)

```firefly
value class Vec3 { float x, float y, float z }     // or use Vec3 from the standard library
var a = Vec3(1.0, 2.0, 3.0)
var b = a                    // a copy
b.x = 10.0                   // a is unchanged
Vec3[] ps = new Vec3[1000]   // one flat block of 3000 doubles, not 1000 objects
ps[7].y += 1.0               // array elements (and object fields) are updated in place
```

A plain `struct` keeps its reference semantics (every existing program behaves as before); a
`value struct` is copied on assignment, on passing and on returning. Locals, parameters and
results live in registers — Cranelift gets one SSA value per field (scalar replacement), the C
backend real C locals and small result structs — so vector maths allocates nothing. Value fields
of classes and structs and elements of arrays are stored **inline** (the collector does not scan
them unless a field is a reference; a value holding a `string` keeps it visible to the GC).
Operators (`add`, `sub`, `mul`, ...), `==`, printing, derived JSON, reflection, generics
(`List<Vec3>`, `Map<string, Vec2>`), closures, channels, exceptions and units in fields all work;
a reference-free value struct can be a **map key** (hashed bytewise).

* **`self` is passed by value**: a method gets a copy, so `self.x = ...` is a compile error —
  return a new value instead (`Vec2 with_x(self, float x) { return Vec2(x, self.y) }`).
* A field can be assigned through a *place* only — a variable, a field of an object, an array
  element (also nested: `body.pos.x += 1.0`, `rects[i].lo.y = 0.0`). `list[i].x = 1` would
  change a temporary copy and is rejected (`var t = list[i]; t.x = 1; list[i] = t`).
* In `List`/`Map` elements, `Option`/tuple/enum payloads and closure captures a value is held
  as an immutable boxed copy (one allocation when stored, none when read back into a local).
* At most 31 scalar fields (nested values counted); a value struct cannot contain itself.

**`std/math3d.ffx`** (always available) provides `Vec2 Vec3 Vec4 Quat Mat4 Color` as value
types with the usual operations: `+ - * /`, `dot cross length normalize lerp distance reflect
min max`, `Mat4::identity translation scaling rotation(_x/_y/_z) perspective orthographic
look_at`, `m * n`, `transpose inverse determinant transform transform_point transform_dir
to_array` (column-major, OpenGL conventions), `Quat::from_axis_angle from_euler`, `q * r`,
`rotate slerp to_mat4 conjugate inverse`, `Color::rgb rgba hex hex_alpha parse("#ff8800")`,
`lerp modulate to_hex to_rgb_int`. A program that defines its own type of one of these names
replaces the library's.

### Null safety

```firefly
class Player { string name; Player? rival; Player(string n) { name = n } }
Player? p = find("bob")              // `T?` may be null; `Player` may not
print(p?.name ?? "nobody")           // safe navigation and default
if p != null { print(p.name) }       // narrowed to Player inside
string name_of(Player? q) { if q == null { return "" } return q.name }   // ...and after an early exit
Player sure = p!!                    // assert: runtime error with the line if null
if let r = p { print(r.name) }       // binds only a non-null value
```

* `T` converts to `T?` implicitly; `T?` to `T` only through `!!`, `?? default` or narrowing.
  Using a `T?` where a `T` is needed (field, method, index, assignment) is a compile error that
  names the fixes.
* Narrowing applies to local variables and parameters: inside `if x != null` (and the `else` of
  `if x == null`), after `if x == null { return | throw | break | continue }`, on the right of
  `x != null && ...` / `x == null || ...`, and in `while x != null` bodies. Assigning to `x` ends
  it; variables assigned anywhere in a loop are not narrowed across iterations. Fields are not
  narrowed (copy them into a local, or use `if let`).
* `a?.f`, `a?.m()` give null when `a` is null, so `p?.score` is an `int?`. As a statement
  (`target?.hit(5)`) any result type is fine. `x?` on `Option`/`Result` keeps its meaning.
* Every type can be nullable. `string?` tells "no text" from the empty text `""`. An `Option<T>`
  converts to a `T?`, and `??` takes one: `parse_int(text) ?? 0`.
* **Migration rule**: a class field of a non-nullable reference type without an initializer
  must be assigned at the top level of every constructor (or by `this(...)`), else declare it
  `T?`. A null reference prints as `null`; derived JSON maps it to/from JSON `null`.
* For classes, data classes, lists and other references `T?` costs nothing (null is address 0). An
  `int?`, `string?` or nullable value class is stored in a small heap object when it is not null.

### Generic constraints

```firefly
T max_of<T extends Comparable<T>>(List<T> xs) { ... x.compare_to(best) ... }
string label<T extends Comparable<T> & Named>(List<T> xs) { return max_of(xs).name() }
T sum<T extends Number>(List<T> xs) { T acc = 0; for x in xs { acc = acc + x } return acc }
class Stats<T extends Number> { ... }
void talk<A: Speaker>(A a) { ... }          // the older form `T: A + B` is the same thing
```

Bounds are written `T extends A & B` (`implements` is accepted as a synonym). A bound is an
interface (generic arguments may mention the parameters), a class, a `trait`, or a built-in:
`Number` (int, float, sized ints, f32, quantities with units, and number-like types such as
`Dual`/`Var`), `Integer` (int and sized ints), `Ordered` (numbers, char, string, types with
`cmp`). They are checked at every instantiation of a function or type, and a violation is
reported at the call site: `type 'string' does not satisfy the bound `T extends Number` of
'sum': it is not a number type`. Generics are monomorphized, so inside the body the bound's
methods and operators are those of the concrete type. The literal `0` converts to any quantity,
so generic maths also works with units (`sum([1.5 m, 2.5 m])` is `4.0 m`).

### Exceptions

```firefly
class BadDigit extends ParseError { BadDigit(string m) { super(m) } }
int digit(string c) throws {                 // `throws` marks functions, methods, ctors, lambdas
    if !c.is_int() { throw BadDigit("bad digit '{c}'") }
    return parse_int(c).unwrap()
}
try {
    int a = digit("7")
    int b = digit("x")                      // throws: skips the rest of the block
} catch (BadDigit e) {                       // by class, in order; `catch e` catches everything
    print(e.message, e.line)
} finally {
    print("always runs")                     // also on return / break / continue / rethrow
}
var r = try_result(() -> digit("x"))         // Result<int, Exception>
fn(int) -> int throws f = x throws -> { if x < 0 { throw ValueError("neg") } return x }
```

* std classes: `Exception { string message; int line }` and `ValueError`, `ParseError`
  (a ValueError), `IOError`, `IndexError`, `KeyError`, `StateError`. Only `Exception`
  subclasses can be thrown or caught.
* A call of a throwing function **propagates automatically** (no `try` prefix): it is allowed
  inside a `try` block, inside a `throws` function/lambda, and in top-level code. Anywhere else
  it is a compile error. An exception that reaches the top level prints
  `uncaught ParseError: bad digit` with its line and the call stack **where it was thrown**,
  and exits with status 1.
* Throwing helpers: `parse_int_or_throw`, `parse_float_or_throw`, `read_file_or_throw`,
  `write_file_or_throw`, `list.at(i)`, `map.get_or_throw(k)`, `opt.unwrap_or_throw(msg)`,
  `result.unwrap_or_throw()`, and `try_result(() -> f())` to turn an exception into a `Result`.
* Implementation: purely in the front end (Swift-style typed error returns, no unwinding): a
  `throws` function returns an internal `__Throws<T>` (value or exception) that each call site
  unwraps; `try` blocks are one-shot loops left by `break`, and `finally` re-issues pending
  `return`/`break`/`continue` after running. Zero cost for code that does not throw.
* Runtime errors (index out of bounds, division by zero, failed `as` casts, `unwrap` of `None`,
  `panic`) need no `throws`. A `catch` that fits takes them: a bad index is an `IndexError`, a
  missing map key a `KeyError`, the others are a `RuntimeError`. A stack overflow, running out of
  memory and a deadlock always end the program.

### Reflection

```firefly
Shape s = Circle(2.0)
print(type_name(s), fields(s), field_value(s, "r"), methods(s), is_instance(s, "Circle"))
print(debug(Point(1.0, 2.0)), s.to_map())    // Point { x: 1.0, y: 2.0 }  {"label": "circle", "r": "2.0"}
```

`type_name` gives the dynamic class of objects; `get_field(x, "r")` (typed by the expected
type) and `set_field(x, "r", 5.0)` read and write by name. Everything is generated at compile time
from the static type (an `is` chain over the possible classes for class/interface values), so
programs that do not use reflection pay nothing. Printing an object without `to_string()` now
shows its fields like `debug`.

### Inline assembly (C backend, x86-64 examples)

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

A fuller tour is in [`examples/`](examples/) and the test programs in [`tests/programs/`](tests/programs/).

### Apps and websites: the component UI

```firefly
class Counter extends Component {
    State<int> count = state(0)                     // set() re-renders whoever read it
    View render() {
        return column([
            text("Count: {count.get()}").font_size(20).bold(),
            row([button("-", () -> count.set(count.get() - 1)),
                 primary_button("+", () -> count.set(count.get() + 1))]).gap(8)
        ]).gap(12).padding(24)                      // flexbox + CSS-like styling
    }
}
run_app(Counter(), title: "Counter")            // a window; --target wasm: a web page
```

This is a retained, reactive component framework:

* **Components** are classes with `State` fields and lifecycle hooks. Keyed lists, shared
  `Store`s and async data are built in.
* **Updates:** a diffing reconciler sends only the changes.
* **Styling:** flexbox layout and CSS-like styling with hover, pressed and focus states, light
  and dark themes, and animations.
* **Widgets:**
  * buttons, text fields, checkbox, toggle, radio, slider and select;
  * tabs, modal, toast, tooltip, menu bar and context menus, split panes;
  * a canvas for custom drawing, and virtual lists and tables for 10,000+ rows.
* **One program, three targets:**
  * the desktop draws a GPU window, with multiple windows, file dialogs, clipboard and settings;
  * the browser gets real DOM and CSS;
  * the server renders the same components to HTML, the browser hydrates it, and a router with
    History API navigation runs the multi-page site.
* **Start a project:** `firefly new --app` gives a desktop/web app and `firefly new --game` a
  game.
* **Examples:** `examples/notes-app/`, `examples/dashboard.ffx` and `examples/website/`.
* **Guide:** [`docs/ui.md`](docs/ui.md).

### Desktop GUI (immediate mode)

The original, simpler API (still supported):


```firefly
int count = 0
ui_app("Counter", 400, 300, ui -> {         // the view runs every frame
    ui.heading("Counter")
    ui.text("Clicked {count} times")
    ui.row(() -> {
        if ui.button("+1") { count += 1 }   // widgets return what the user did
        if ui.button("Reset") { count = 0 }
    })
    Canvas c = ui.canvas(300, 120)          // drawing surface: line, rect, circle, text, plot
    c.clear(rgb(255, 255, 255))
    c.fill_circle(60, 60, 20 + count, rgb(37, 99, 235))
})
```

Widgets: `heading text button checkbox slider text_input select radio progress separator
spacer canvas`, `row`/`column` groups, `dark_mode`, `request_redraw` (animation), `close`.
A real window (winit + softbuffer, X11/Wayland/Windows; software-rendered, own font) or
headless: `FIREFLY_UI_SNAPSHOT=out.png` renders offscreen to a PNG and `FIREFLY_UI_SCRIPT=
"click:+1;type:name=Ada"` drives the UI for tests. See `examples/gui_*.ffx` and
[`docs/ui-protocol.md`](docs/ui-protocol.md) (the runtime contract, also for a future web backend).
### Games: GPU engine for 2D and 3D

```firefly
class Dodge extends Game {
    Vec2 ball = Vec2(400.0, 400.0)
    Mesh cube = Mesh.cube()
    Material red = Material(Color::hex(0xD03030))
    Camera3D cam = Camera3D(Vec3(0.0, 3.0, 6.0)).look_at(Vec3::zero())
    Dodge() { title = "Dodge"; width = 800; height = 450 }
    void update(float dt) {                            // fixed timestep (1/60 s)
        ball.x += keys.axis("Left", "Right") * 300.0 * dt   // also mouse, gamepad(0), keys.text()
    }
    void draw(Renderer r) {                            // once per frame
        r.begin3d(cam)                                 // 3D: lit, shadowed, instanced
        r.sky(Color::hex(0x3070C0), Color::hex(0xC0D8F0), Color::hex(0x404850))
        r.directional_light(Vec3(0.5, -1.0, -0.3), Color::white(), 1.2, true)
        r.mesh(cube, red, Transform::at(Vec3(0.0, 0.5, 0.0)).rotated_y(time()))
        r.screen()                                     // then 2D on top: sprites, shapes, text
        r.circle(ball, 20.0, Color::hex(0xFDD835))
        r.text("fps {fps():.0}", Vec2(10.0, 10.0), 18.0, Color::white())
    }
}
run_game(Dodge())
```

On [wgpu](https://wgpu.rs) (Vulkan/Metal/DX12, loaded at run time — no new system libraries),
using the `Vec2/Vec3/Quat/Mat4/Color` value types of `std/math3d`.
**2D**: batched sprites (atlases/regions, rotation, scale, origin, tint, flip), rectangles,
anti-aliased circles, lines, polygons, TTF text, 2D cameras, layers, blend modes, render
targets, virtual resolution with pixel-perfect scaling. **3D**: meshes (cube, sphere, plane,
cylinder, your own), PBR-lite materials with textures, directional/point/ambient lights,
shadow mapping, perspective/orthographic cameras with orbit and fly helpers, MSAA, a scene
graph, automatic instancing, transparency, wireframes, debug lines, a gradient sky, custom
WGSL shaders. **Input**: keyboard (physical keys, edges per update, text), mouse (delta, wheel,
lock), gamepads (Linux). Headless for tests: `FIREFLY_GFX_SNAPSHOT=out.png` renders offscreen,
`FIREFLY_GFX_SCRIPT="hold:Right=30; key:Space; click:100,200"` drives input deterministically.
See `examples/game2d.ffx`, `examples/game3d.ffx` and [`docs/gfx.md`](docs/gfx.md).

On top of the engine comes a **game kit**:

* **Sound:** WAV, OGG and MP3, music streaming, mixer buses and 2D/3D positional sound.
* **Models:** glTF 2.0 and OBJ models, with skeletal animation and cross-fades.
* **Animation and timing:** tweens with about 20 easing curves, timers, and animated sprites.
* **Effects and structure:** particles in 2D and 3D, and scenes with fades.
* **Levels:** Tiled tilemaps and platformer tile collision.
* **Physics:** 2D and 3D rigid bodies, with contact events, sensors and raycasts.
* **Assets:** loaded once and cached, and packed into bundles and executables.

The same game runs **in the browser**: `firefly build --target wasm game.ffx` uses WebGL2 and
WebAudio.

See [`docs/games.md`](docs/games.md) and the examples `examples/platformer/` (a complete small
game) and `examples/character3d.ffx` (an animated glTF character with physics).

### Back-end services: HTTP, WebSockets, JSON, SQLite, PostgreSQL, auth

```firefly
Db db = Db.open("app.db").unwrap()                      // SQLite (bundled), always parameterized
db.exec("CREATE TABLE IF NOT EXISTS notes (id INTEGER PRIMARY KEY, text TEXT)").unwrap()

Server app = Server()                               // HTTP/1.1, event-driven, thousands of connections
app.log_requests(true)
app.get("/notes/:id", req -> {
    return match db.query_one("SELECT * FROM notes WHERE id = ?", [req.param("id")]).unwrap() {
        Some(row) => Response.json(row.to_json()),
        None => Response.not_found()
    }
})
app.post("/notes", req -> {
    Json body = req.json().unwrap()                     // a panicking handler answers 500
    db.exec("INSERT INTO notes (text) VALUES (?)", [body["text"].as_str()]).unwrap()
    return Response.json(Json.object().set("id", db.last_insert_id())).with_status(201)
})
app.get("/", req -> Response.html(Html.el("h1").text("<escaped> automatically").render()))
app.static_dir("/assets", "public")
app.listen(8080)                                        // or listen_tls(443, "cert.pem", "key.pem"); start(0)/stop()

Response r = http_get("http://localhost:8080/notes/1").unwrap()  // also http_post, http_request; https
Json j = json_parse(r.body).unwrap()                    // j["a"][0].as_int(), j.pretty(), Json.object().set(...)
```

`examples/todo_server.ffx` is a complete JSON + HTML to-do service. Middleware: `app.before`,
`app.after`; cookies, query/form parsing; `render_template(tpl, vars)` fills `{{name}}` (escaped) and
`{{{name}}}` (raw) placeholders (inside a string literal write them as `\{\{name\}\}`).

**At scale.** An event-driven core (epoll/kqueue through `mio`, `rt/src/backend/server.rs`) owns
every socket: it accepts, reads, does TLS (rustls), parses requests and WebSocket frames and
enforces limits, then hands complete requests to a pool of worker threads running your ordinary
synchronous handlers. Idle keep-alive and WebSocket connections cost about 1-2 KB and no thread.
The pool starts at `workers` (2 per CPU) and grows up to `max_workers` only while requests wait
*and* the busy workers are blocked (database, sleep), not when they compete for CPUs. Tunables:
`max_body`, `max_header` (413/431), `header_timeout_ms`/`body_timeout_ms` (408),
`keep_alive_ms`, `write_timeout_ms`, `max_connections`, `queue_size` (backpressure: reading
pauses), `ws_max_message`, `ws_ping_ms`, `shutdown_timeout_ms`. `stop()` is graceful: no new
connections, requests in progress finish, WebSockets get close code 1001.

```firefly
class Chat extends WebSocketHandler {                   // WebSockets: server, native client, browser
    override void on_open(WebSocket ws) { ws.join("lobby") }
    override void on_message(WebSocket ws, string m) { ws.broadcast("lobby", m) }
}
app.ws("/chat", Chat())
app.ws("/echo", ws -> { ws.on_message(m -> ws.send(m)) })
WebSocket c = ws_connect("ws://localhost:8080/echo", ws -> { ws.on_message(m -> print(m)) })

app.use_sessions(env("SESSION_SECRET"))                 // signed cookie: req.session.get/set/clear
app.use_csrf()                                          // csrf_field(req) in forms, X-CSRF-Token for fetch
app.use_rate_limit(100, 60000)                          // per IP, 429 + Retry-After
app.use_cors(["https://app.example.com"])
string h = hash_password("hunter2")                     // argon2id; verify_password(pw, h)
print(sha256("abc"), hmac_sha256(key, msg), base64_encode(s), random_token(), uuid())

Pg pg = Pg.connect("postgres://app:secret@localhost/app").unwrap()   // pooled, thread-safe
for row in pg.query("SELECT * FROM users WHERE age > ?", [30]).unwrap() { print(row.get_str("name")) }
pg.transaction(tx -> { tx.exec("UPDATE ...")?; return Ok(true) }).unwrap()
```

PostgreSQL speaks the wire protocol directly (SCRAM-SHA-256/MD5/cleartext auth, parameters always
sent separately, `?` or `$1` placeholders) and returns the same `Row` as SQLite, with ints,
floats, bools and NULL typed. Benchmarks and details: [docs/server.md](docs/server.md).

### C FFI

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

### REPL

`firefly repl` keeps one process and one heap for the whole session. Each input is compiled
to a new JIT module and runs **exactly once**: top-level variables live in session cells that
later inputs bind to (`int n = 0`, then `n += 1` really increments), definitions (functions,
classes, structs, enums, interfaces, traits, impls, consts, macros, externs) are kept and can
be redefined (variables of a redefined type are dropped with a note), and an expression prints
its value and static type and is stored in `it`. A runtime error is reported and the session
continues. Commands: `:type expr`, `:vars`, `:defs`, `:load file` (definitions kept,
statements run once), `:reset`, `:quit`.

```
» int counter = 0
» int bump() { counter += 10; return counter }
defined bump
» bump()
10 : int
» counter
10 : int
» List<string> names = ["a", "b"]
» names[5]
runtime error: index 5 is out of bounds for length 2 (line 1)
» :type names.len() > 1
bool
```

## Full-stack: one language for the browser and the server

```
firefly new --web todo   # shared/model.ffx, server/main.ffx, client/main.ffx, public/
cd todo && firefly dev   # client -> WebAssembly in public/, server on http://localhost:8080, rebuilt on change
firefly build            # dist/: native server executable + public/ with the client
```

```firefly
// shared/model.ffx — imported by both sides
data class Todo { int id, string title, bool done }

// server/main.ffx
import shared.model.*
app.get("/api/todos", req -> Response.json(to_json(todos)))
app.post("/api/todos", req -> match NewTodo::from_json(req.body) {
    Ok(n) => Response.json(to_json(create(n.title))).with_status(201),
    Err(e) => Response.bad_request(e)            // "$.title: expected a string, found null"
})

// client/main.ffx — runs in the browser
import shared.model.*
fetch_json("/api/todos", resp -> {               // non-blocking; the UI redraws after the callback
    Result<List<Todo>, string> r = from_json(resp.body)
    if let Ok(xs) = r { todos = xs }
})
post_json("/api/todos", to_json(NewTodo(draft)), resp -> reload())
```

* **Derived JSON**: `to_json(x)` / `x.to_json()` and `T::from_json(json_or_text)` (or
  `from_json(x)` with a known `Result<T, string>`) for structs, classes, enums, tuples, lists,
  arrays, maps and `Option`, generated at compile time; errors name the JSON path.
* **`fetch`**: `fetch`, `fetch_json`, `post_json`, `put_json`, `send_json`, `fetch_delete` with a
  callback getting `status`, `body`, `headers`, `json()`, `error`. Same API natively (background
  thread + delivery in the next UI frame, or synchronous without a UI), so client code runs and
  is tested on the desktop too.
* **WebSockets**: `ws_connect(url, handler)` in the browser uses the browser's WebSocket and
  redraws the `ui_app` after each event, like `fetch`; the server side is `app.ws(path, handler)`.
* `examples/fullstack-todo/`: SQLite-backed API + browser UI (add/toggle/delete), and
  `examples/chat/`: WebSocket chat (rooms, presence, history), both tested end to end in headless
  Chrome by `tests/fullstack.sh`. Details: [docs/fullstack.md](docs/fullstack.md).

## Projects

```
firefly new myapp        # scaffolds firefly.toml, src/main.ffx, src/lib.ffx, tests/
cd myapp
firefly run              # runs the project's main
firefly add mylib ../mylib          # or  git:https://host/mylib.git#v1.2  (tag, branch or commit)
firefly add mathx        # a name alone is looked up in the package registry
firefly search plot      # search the registry
firefly install          # fetch dependencies, pinned to the commits in firefly.lock
firefly update [name]    # move git dependencies to their newest commit and rewrite firefly.lock
firefly test             # runs tests/*.ffx and every `void test_*()` function
firefly build -o myapp   # native build (writes build/myapp)
firefly bundle --exe     # native executable from the C backend (no compiler inside)
firefly bundle --strip   # .ffb without comments / doc comments / indentation
```

A `.ffb` bundle **carries source code** (every file of the program, plus a SHA-256 checksum
that is verified before running, so a truncated or corrupted bundle is refused — integrity, not
secrecy or authenticity). It runs on any OS with Firefly installed. `--strip` removes comments,
doc comments and indentation but renames nothing and keeps line breaks (error line numbers stay
right); it is light minification, not obfuscation. `bundle --exe` compiles a native executable
with the default C backend (e.g. 6.3 MB for `examples/physics.ffx`, 0.45 MB after `strip`,
versus 77 MB for the old compiler-plus-source form). Without a C compiler it falls back to that
old form automatically and says so; `--embed-compiler` asks for it explicitly.

The **package registry** is any git repository holding an `index.txt` of
`name = git:<url>  # description` lines; point Firefly at it with `FIREFLY_REGISTRY=<url or path>`
or `registry = "<url>"` in `~/.firefly/config`. There is no central hosted registry.

**Editor support**: `firefly lsp` is a Language Server (live errors — every error, not just the
first —, hover with signatures and `///` docs, completion, go to definition including into the
standard library, document outline, formatting). `editors/vscode` is a VS Code extension using
it (syntax highlighting, commands to run/build the current file); install the packaged
`firefly-lang-0.9.0.vsix` with `code --install-extension`. `firefly fmt` fixes indentation,
blank lines and spacing inside lines (strings, chars and comments are left as written).

### Modules

Every `.ffx` file is a module, named by its path under the project's `src/` (or under the
entry file's directory): `src/game/physics.ffx` is `game.physics`. Full details:
[docs/modules.md](docs/modules.md).

```firefly
import game.physics                    // use qualified: physics.step(w), physics.Body
import game.physics as phys            // alias: phys.Body
import game.physics.{World, Body}      // these names, unqualified (also `{Body as PBody}`)
import game.physics.*                  // every public item, unqualified
import mathx                           // a dependency: its src/lib.ffx  (mathx.vectors: src/vectors.ffx)
import "lib/util"                      // the original file-path form: same as `.*`

private float clamp(float x) { ... }   // top-level items are public unless marked `private`
```

Two modules may both define `Vec2` or `update()`: use them qualified (`geometry.Vec2`,
`render.Vec2`). Lookup order is locals, the file's own items, imported names, then the
standard library, which stays available without imports — and a file may define its own
`Server`, `Row` or `Exception` without disturbing the std code that uses those names. Importing
the same name from two `.*` imports and using it is an error that names both modules. Cyclic
imports are allowed. Stack traces and `type_name` show qualified names (`game.physics.step`).

Imports are searched for in the importing file's directory, the project `src/` and root, each
dependency and `$FIREFLY_HOME/lib`.

## Tools

| command | what it does |
|---|---|
| `firefly new --app / --game / --web name` | start a desktop/web app, a game, or a full-stack site from a template |
| `firefly run`, `firefly build`, `firefly test` | run (JIT), build a native executable (cached when nothing changed), run `tests/` |
| `firefly watch [run\|test] [file]` | re-run whenever a source file is saved |
| `firefly lint [--deny]` | warnings: unused variables and imports, unreachable code, empty `catch`, self-comparison, naming, old syntax (`// lint: allow L002` silences one line) |
| `firefly explain E0004` | the long explanation of an error code, with a wrong and a right example |
| `firefly upgrade [--check]` | install the newest Firefly from its repository (`--check`: only say if there is one) |
| `firefly upgrade [--check] <paths>` | rewrite code (and Markdown code blocks) written for older Firefly versions |
| `firefly profile [file]` | run an instrumented build and print self time, total time and call counts per function |
| `firefly package [--targets host,web,ffb,windows-x64]` | ready-to-ship files: Linux `.tar.gz` + `.deb`, macOS `.app` (zipped), Windows zip, a web zip, the `.ffb` |
| `firefly bundle app.ffx -o app.ffb` | one portable file; the first run builds a native copy into the cache, later runs start it directly |
| `firefly docs-site -o site` | this documentation as a static website with search (for GitHub Pages or any host) |
| `firefly playground` | the docs plus a page that runs Firefly code, on `http://127.0.0.1:8090` (local only) |
| `firefly fmt`, `firefly doc`, `firefly repl`, `firefly lsp` | formatter, API docs, interactive session, language server |
| `firefly debug file.ffx` | a debug build in gdb/lldb; in VS Code, press F5 on a `.ffx` file (type "Firefly") |

The VS Code extension (`editors/vscode`, `firefly-lang-0.9.0.vsix`) provides:

* highlighting, completion, hover, go-to-definition, find references, rename;
* quick fixes, parameter hints, formatting;
* errors and lint warnings as you type;
* the debugger;
* run, test and watch commands.

## Errors and debugging

**Compile errors**: `check`, `run` and `build` report every independent error in one pass,
sorted by position (the first 20, then `... and N more errors`), and exit with status 1. The
parser resumes at the next statement or top-level item after a syntax error; the checker
resumes at the next statement, function and class. One mistake gives one error: a variable
whose declaration failed is still declared, and later statements that use it are not
reported again. The language server (`firefly lsp`) shows the same list.

```
error: expected int, found string
 --> app.ffx:2:13
...
error: undefined function 'mystery'
 --> app.ffx:9:9
...
2 errors found
```

**Stack traces**: a runtime error (bounds, division by zero, `panic`, unwrap of `None`, ...) or
an uncaught exception prints the Firefly call stack, innermost first, with `run` (JIT) and with
executables from both backends; each thread prints its own stack, recursion is folded, and
library frames show as `(std)`:

```
runtime error (line 12): index 5 is out of bounds for length 3
  at boom (app.ffx:12)
  at middle (app.ffx:15)
  at main.<lambda> (app.ffx:19)
  at List.map (std)
  at main (app.ffx:19)
```

Nothing is recorded while the program runs: the stack is walked only when the error ends the
process (or once per exception, at its first `throw`, so the trace shows the throw site). C
executables carry line tables (`-g1`, `#line` directives) read by the symbolizer; Cranelift
code keeps frame pointers and a table of call-site lines. The hot code is byte-identical with
and without traces (fib, sieve, mandel, matmul measured equal within noise); executables grow
by ~20 KB. `--no-trace` (for `build` and `run`) leaves the tables out; `FIREFLY_TRACE=0`
silences traces at run time. A runtime error caught by the HTTP server (turned into a 500)
prints nothing. The WebAssembly target prints the message only.

**Debuggers**: `firefly build --debug` (C backend) compiles with `-O0 -g3`; the debug info maps
to the `.ffx` sources, functions are named `fn_<name>` (`fn_Point_norm`, the entry point is
`firefly_user_main`) and locals keep their Firefly names. `firefly debug` builds that way and
starts gdb (lldb if there is no gdb, or with `--lldb`):

```
firefly debug app.ffx --break app.ffx:12 --break fib -- arg1 arg2
firefly debug app.ffx --break app.ffx:5 --batch   # stop, print bt + locals, continue
```

```
Thread 2 "app" hit Breakpoint 1, fn_fib (n=2) at app.ffx:5
5	    return a + b
#0  fn_fib (n=2) at app.ffx:5
#1  fn_fib (n=3) at app.ffx:3
#2  firefly_user_main () at app.ffx:10
(gdb) print a
$1 = 1
```

Values are raw 64-bit words: ints and floats print as themselves, strings and objects as
addresses. Cranelift executables (`--backend cranelift`) give gdb/lldb function names and
complete backtraces (frame pointers) but no line numbers or locals.

## How it works

```
source → lexer → macro expansion → parser → type checker (Hindley–Milner inference,
monomorphization) → typed IR (HIR) → { Cranelift JIT | Cranelift object | C source }
```

* Generics are monomorphized; interface/class methods use virtual dispatch, devirtualized
  when a slot has a single implementation program-wide.
* Memory is managed by a conservative, non-moving, incremental mark-sweep garbage collector
  (scans stacks and registers; x86-64 and ARM64); see "Memory and GC" below. There is no
  borrow checker — the GC makes one unnecessary.
* Threads are OS threads running in parallel. The collector's short stop-the-world steps use
  safepoints: compiled code polls a global flag at loop back-edges and at returns after calls
  (one load and a never-taken branch), and threads waiting in `join`, a lock, a channel,
  `sleep_ms` or a blocking OS call are in a *safe region* and need not stop. Each thread
  allocates from its own blocks, so allocation rarely touches the shared heap lock.
* `Mutex`, `Condition`, `Atomic` (sequentially consistent), `Channel`, `WaitGroup` and
  `RwLock` are thread-safe; **`List`, `Map`, `Set`, arrays and objects are not** — guard
  shared mutable collections with a `Mutex`. If every thread is blocked waiting on the others
  the program stops with `deadlock: all threads are blocked`. Closures copy captured locals they
  do not themselves assign, so share state between threads through objects, arrays or
  `Atomic`s rather than plain local variables.
* Units of measure are checked then erased, so they cost nothing at run time.
* The runtime is a small Rust crate (`rt/`) linked into every native binary; `firefly build`
  needs no Rust at run time, only a C compiler as the linker.

## Performance

Same algorithm in each language; Rust compiled with `rustc -C opt-level=3`. Wall-clock time,
best of 9 runs, on a shared 2-core x86-64 Linux box (load average ~1–1.6 during the runs) —
treat differences under ~10% as noise. Reproduce with `cd bench && ./run_bench_c.sh`.

| benchmark | Rust ms | Firefly, C backend (default) | ratio | Firefly, Cranelift | ratio |
|-----------|--------:|-----------------------------:|------:|-------------------:|------:|
| fib       | 434     | 224                          | **0.52×** | 718            | 1.65× |
| sieve     | 775     | 756                          | **0.98×** | 809            | 1.04× |
| mandel    | 369     | 367                          | **0.99×** | 439            | 1.19× |
| matmul    | 46      | 57                           | 1.22× | 133                | 2.9×  |
| nbody     | 267     | 542                          | 2.03× | 2206               | 8.3×  |

(0.6 measurements, best of 9, on a different and noisier 2-core machine than 0.5; compare the
ratios. Compared directly on the same machine, 0.6 is as fast as 0.5 on every benchmark, and
matmul with global arrays went from 2.4× to 1.2×. nbody's remaining gap is the per-loop
garbage-collector checks around its very short inner loops and the C aliasing rules the runtime
needs, not the vector maths, which is fully inlined.)

`nbody` (5 bodies, 5 M steps, `Vec3` from `std/math3d.ffx`; best of 3 on the loaded box) uses
**value types**: no allocation at all in the loop. `bench/nbody_ref.ffx` is the same program
with a reference `struct V3`: 60 allocations per step, 300 million in total, and **~110 s**
(C backend) instead of 0.58 s — value types are ~190× faster here. What remains versus Rust is
mostly bounds checks and reloads of the global arrays.

Ratio < 1.0 means **faster than Rust**. With the default build:

* Firefly beats Rust on fib (about 1.9×).
* It ties on sieve and mandel.
* It is about a fifth slower on matmul and about half as fast on nbody. `--native` (`-march=native`)
made no consistent difference on this machine (Rust with `target-cpu=native`: matmul 30 ms).

How matmul got here: array bounds checks are removed automatically where provable (below), and
counted loops are *strip-mined* — the safepoint poll that lets the garbage collector stop
parallel threads runs once per chunk of up to 4096 iterations instead of every iteration, so
gcc/clang can vectorize the inner loop (matmul went 104 → 72 → 48 ms across these two changes).
Cranelift does not auto-vectorize, so its matmul stays slow; it is the fast-compiling backend and
the JIT. Nothing here promises Firefly beats hand-tuned C++ everywhere; it reports what was
measured.

**Bounds-check elimination** (`src/bce.rs`, both back ends): in a counted `for` loop whose
variable is not assigned in the body, an index `x[i + k]` in `for i in c..x.len() - d` (also via
`int n = x.len()`, and for-each loops) is proven statically. Otherwise, accesses executed on every
iteration whose index is affine in the loop variable (`x[i]`, `x[i + c]`, `x[i * n + j]` with
loop-invariant `n`, `c`) get one combined test before the loop (null, range of the first and last
index, and overflow bounds); if it passes, a copy of the loop without those checks runs, else the
original checked loop runs — same results and same errors either way. The indexed value must be a
local not assigned in the loop; for a `List`, the loop may not call anything that could change its
length (Firefly functions, methods, closures, or runtime calls taking non-scalar arguments).
Accesses under `if`/`match`/`&&`/`||` are only eliminated when statically proven; `while` loops,
fields and globals are not analysed.

`--no-bounds-checks` still removes all remaining array/list bounds checks program-wide — an
out-of-range index is then undefined behaviour instead of a clean error. Use it only on tested code.

**Compact arrays**: `u8`/`i8`/`bool` arrays use 1 byte per element, `i16`/`u16` 2,
`i32`/`u32`/`f32`/`char` 4 (`f32` stored as real 32-bit floats); a 100-million-element `u8[]`
takes ~100 MB peak RSS instead of ~785 MB. Lists still use 8-byte slots.

## Memory and GC

Firefly has a **conservative, non-moving, incremental mark-and-sweep collector** built for
programs that must not stutter: games at 60–120 fps, interactive apps, servers.

* **Heap**: segregated size classes in 64 KiB blocks plus a page table, so the "is this word a
  pointer?" test of conservative scanning is O(1). Each thread allocates from its own blocks (a
  free-list pop, no lock). Objects never move, so C code and raw pointers stay valid.
* **Incremental marking** (default): a cycle starts with a stop-the-world step that only scans
  stacks, registers and globals (tens of µs) and turns on a **write barrier**. Marking then runs
  in short slices (pause target 1 ms) paid for by allocation, or in idle time via `gc_step`. The
  barrier is snapshot-at-the-beginning (Yuasa): before a pointer field, element or global is
  overwritten while marking runs, the old value is logged; new objects are born marked. Stacks
  are never rescanned, and a second short stop-the-world step at the end collects the
  threads' barrier buffers. Outside marking the barrier is one load and a never-taken branch.
  Compilers emit it at pointer stores into existing objects and globals (Cranelift, C, and the
  wasm/cross targets via the C runtime); the runtime's own collection code uses it too.
* **Lazy sweeping**: dead objects are freed block by block: on demand when a size class needs a
  block, and a few blocks per allocation slow path. No step sweeps the whole heap.
* **Pacing**: marking starts after the program has allocated half the live heap's size since the
  last cycle (`FIREFLY_GC_TRIGGER=<percent>`). It is timed to finish before the heap reaches about
  2× live. Work done in `gc_step` counts, so allocation only "assists" when marking falls behind.
* `gc_set_mode("stw")` (or `FIREFLY_GC_MODE=stw`) marks everything in one pause instead. This
  gives slightly higher throughput and long pauses.

```
gc_step(2000)                 // up to 2 ms of collector work now (end of a frame); true when idle
gc_collect()                  // full collection now (loading screens)
gc_set_mode("incremental")    // or "stw"
gc_set_pause_target_ms(0.5)   // longest collector slice the program should see
GcStats s = gc_stats()        // cycles, pauses (p50/p99/p99.9/max), stop-the-world steps, heap, live
gc_reset_stats()
```
`run_game` (std/gfx.ffx) calls `gc_step` with each frame's idle time automatically.
`FIREFLY_GC_STATS=1` prints a summary at exit.

**Measured** with `bench/gc_pause.ffx`, a game-like loop. It keeps a 100 MB long-lived scene
(374k nodes with vectors, names, child lists, arrays and an index map). Each frame spawns 1000
particles living 2–20 frames, re-allocates every particle position, re-positions 2000 random scene
nodes (pointer stores into the old heap) and builds HUD strings: about 1 MB of garbage per frame.
The program ran as a native executable (C backend) for 600 frames on a shared 2-core x86-64 box
(load average 2.7–4). A "pause" is any slice of collector work inside the program's thread;
wall-clock values include preemption by other processes, so the thread's CPU time is shown too.

| collector | 600 frames | GC pauses p50 / p99 / max (wall) | max (CPU time) | peak heap |
|-----------|-----------:|-----------------------------------|---------------:|----------:|
| before: stop-the-world, ordered-map heap | 14.0–16.1 s | 1705 / 2163 / 2163 ms | — | 192 MB |
| stop-the-world (`gc_set_mode("stw")`) | 1.8–2.2 s | 0.03 / 0.1 / **78–128 ms** | 78–121 ms | 199 MB |
| incremental (default), frames back to back | 2.2–2.8 s | 0.035 / 0.7–0.9 / 4–8 ms | **1.0–1.06 ms** | 141 MB |
| incremental, 60 fps with `gc_step` in idle time | — | 0.03 / 0.08 / **0.12–0.26 ms** | 0.26 ms | 162–171 MB |

* Stop-the-world steps of the incremental collector (root scan, end of marking): max 0.04–0.09 ms.
* The incremental collector's own work never exceeded ~1 ms of CPU per slice. The longer
  wall-clock outliers (4–8 ms, and up to 15 ms on runs at load ~5) were the OS running other
  processes on this shared machine.
* Throughput: incremental collection costs ~15–25% more time than stop-the-world on this
  GC-bound benchmark. Collector work is 30–40% of the run here: it runs 8 cycles instead of 6 and
  keeps the heap smaller. Programs that allocate less pay proportionally less.
* At 60 fps, about 1.6 s of the 10 s run was collector work moved into idle time; in-frame pauses
  stayed below 0.3 ms.
* WebAssembly (C runtime, single-threaded, same design): stop-the-world max pause 352 ms;
  incremental max 8–9.5 ms wall-clock under load 14, with p99 4.5 ms. The wasm build has no
  CPU-time clock; its sweeping slices landed on exact multiples of 4 ms, typical of preemption.

**Write-barrier cost** (best of 5–7, ms; "no barrier" = built with `FIREFLY_NO_WB=1`). fib,
sieve, mandel, matmul and nbody store no pointers in their loops and are unchanged within noise.
`bench/ptr_store.ffx` is a worst case: a tight loop of nothing but pointer stores (fields, list and
array elements) into old objects.

| benchmark | old runtime | new, no barrier | new, with barrier |
|-----------|------------:|----------------:|------------------:|
| ptr_store, C backend | 204 | 163 | 178–185 (+10%) |
| ptr_store, Cranelift | 182 | 168 | 222 (+32%) |
| sieve, C backend | 689 | 690 | 705 |
| fib / mandel / matmul / nbody (C) | 232 / 349 / 54 / 360 | 218 / 350 / 60 / 362 | 233 / 353 / 53 / 348 |

The Cranelift barrier calls a register-preserving stub (x86-64), so the never-taken call does not
force spills. On AArch64 it is an ordinary call.

**Testing.** `tests/gc_stress.sh` runs every test program on the JIT and as a C-backend
executable under four settings: a 4 KiB threshold, a 1-byte threshold (every allocation through
the collector), tiny marking slices (`FIREFLY_GC_SLICE_BYTES=64`, so marking is active almost
all the time), and stop-the-world mode, all with freed memory poisoned (`FIREFLY_GC_POISON=1`).
That is 448 runs. `tests/programs/gc_barrier.ffx` is a barrier torture test: four threads move
objects between array slots, fields, list elements, map values and globals while marking runs,
in exactly the pattern that loses objects without a barrier. It crashes with
`FIREFLY_GC_NO_BARRIER=1` and passes with the barrier. It is also part of `tests/parallel_stress.sh`.

## Platforms

| Platform | Status |
|----------|--------|
| Linux, Windows, macOS | supported: see [compatibility.md](docs/compatibility.md#platforms) for the processors and what was tested |
| Linux arm64, Windows, macOS (cross-compiled) | `firefly build --target <os-arch>` from any host, with the C runtime: see "Cross-compiling" below |

`.github/workflows/ci.yml` builds and tests on real Linux, Windows and macOS machines at every push
to `main`, and a release is published only when all of them pass.

## WebAssembly

`firefly build --target wasm prog.ffx -o out` writes `out.wasm`, `out.js` (an ES module
that runs it in browsers and Node.js) and `out.html` (a page with a console panel);
`firefly run --target wasm prog.ffx` runs it under Node. It needs zig as the C-to-Wasm
compiler (`zig` on PATH, `pip install ziglang`, or `FIREFLY_ZIG`). Output is byte-identical
to native builds for every test program that does not use threads, sockets or SQLite (those
are rejected with a clear error); JSON works, and GUI programs (`ui_app`) run in the page on
real DOM controls and canvases. `extern` functions become JavaScript imports and
`// @export` functions are callable from JavaScript (numbers, bools, strings). The garbage
collector finds roots through per-frame slots in linear memory. Details, interop API and
limitations: [docs/wasm.md](docs/wasm.md). Tests: `tests/wasm.sh`; benchmarks:
`bench/run_bench_wasm.sh`.

## Cross-compiling

```
firefly build --target windows-x64 app.ffx -o app      # app.exe
firefly build --target linux-arm64 app.ffx -o app-arm64
firefly build --target macos-arm64 app.ffx -o app-mac   # also macos-x64, windows-arm64
firefly build --target linux-x64-static app.ffx        # fully static, runs on any x86-64 Linux
```

zig (`zig` on PATH, `pip install ziglang`, or `FIREFLY_ZIG`) is the cross C compiler, linker
and libc for every target; no SDK is needed. Cross builds use the C runtime shared with the
wasm target (`rt-c/` + `rt-c/native.c`): Linux binaries are static (musl), Windows ones are
console `.exe`s, macOS ones need macOS 11+. They support everything the wasm target does —
the whole language, collections, strings, JSON, files, args/env, stdin, time, libc/libm
`extern`s, x86-64 `asm` on x86-64 targets — and output is byte-identical to host builds.
Threads, networking/HTTP, SQLite, the desktop GUI and `link`ed C libraries are rejected with
an error naming the feature (build on the target OS for those). Executables are small: hello
world is 63 KB (linux-x64), 71 KB (linux-arm64), 108 KB (windows-x64).

What was actually verified here (`tests/cross.sh`; each run repeated with a 4 KiB GC threshold):

| target | built | actually run | how |
|---|---|---|---|
| linux-x64 (static) | 45 programs | 45, output identical | natively |
| linux-arm64 | 44 | 44, output identical | qemu-aarch64 user-mode emulation |
| windows-x64 | 44 | 44, output identical | Wine 9.0 — not real Windows |
| macos-x64 / macos-arm64 | 36 / 35 | **not run** (no macOS here) | Mach-O header, architecture and signature checked |
| windows-arm64 | spot check | not run | PE header checked |

Details: [docs/cross.md](docs/cross.md).

## Not included (honest list)

* **Syntax**:
  * `trait` still exists for generic constraints; interfaces do the same job in new code.
  * Arrays (`int[]`) and `List` are two types with the same methods: arrays are fixed-size and
    compact, lists grow. An untyped `[...]` is a `List`; `.to_list()` and `.to_array()` convert.
  * There are no map literals, no `do ... while` and no `a ? b : c`.
  * `new` is still accepted; `firefly lint` flags it and `firefly upgrade <folder>` removes it.
* **Tools**:
  * Rename and find-references in the editor match names, not meanings: two different things
    with the same name in one project are renamed together.
  * `firefly profile` instruments every call, so tiny, very frequent functions look slower than
    they are.
  * The playground runs code on your own computer, not online.
  * `firefly package` cross-builds only programs that need no GPU, threads or networking; build
    those on each OS (the CI workflow does).
  * The VS Code debugger needs gdb 14+ (Linux/Windows) or lldb-dap (macOS).
* **Standard library**:
  * Regular expressions and gzip are native only (not in WebAssembly or cross-compiled
    builds).
  * `DateTime.now()` knows the local time zone on Linux, macOS and Windows; the browser uses UTC.
* **No borrow checker / compile-time memory safety** — intentional; the GC handles memory.
  `unsafe { }` raw-memory access is genuinely unsafe.
* **Collections are not thread-safe** (`List`/`Map`/objects need a `Mutex` when shared and
  mutated; most missing locks on a `List` or `Map` are reported). `async`/`await` is one OS thread per task (no green threads / event loop).
* **GC**: marking is incremental but runs on one thread at a time: there is no concurrent
  (background-thread) or parallel marking, and no generational collection. A program that
  allocates faster than its idle time can absorb pays for marking in its own frames, about 1 ms
  per slice. Throughput is ~15–25% below stop-the-world mode on GC-bound code. The pause target
  is a goal, not a hard real-time bound: a slice can only stop between objects (huge pointer
  arrays are scanned in 16 KiB pieces), and if marking falls far behind allocation (over 4× its
  budget) it is finished in one go. The collector is conservative: an integer that looks like a
  pointer can keep an object alive. Freed blocks are reused but never returned to the operating
  system. Wall-clock pauses on a loaded machine include preemption by other processes. While a
  thread holds the heap lock for a marking slice, other threads that need a new block wait for
  it; their wait is not counted in the pause statistics.
* **Autodiff**: reverse mode records one global tape, so run one `gradient` at a time (not from
  several threads at once); there is no GPU and no tensor library.
* **Macros are token macros** (hygienic for names they declare, but not AST macros; parameters
  are not substituted inside string interpolations).
* **Exceptions are checked by the compiler, not unwound**: a throwing call inside a non-throwing
  lambda is a compile error (mark the lambda `x throws -> ...`). Runtime errors can be caught, except a stack overflow,
  running out of memory and a deadlock.
* **Inline assembly** needs the C backend and a GCC-compatible compiler (gcc/clang).
* **Value types**: `self` is a copy (no mutating methods), at most 31 scalar fields, list/map
  elements and option/tuple/enum payloads hold boxed copies, and a value class is not passed
  by value to C (`extern struct` is still the FFI layout). **Null safety** narrows locals and
  parameters, not fields.
  **Generic bounds** are checked per instantiation (templates), not as separate type-checking
  of the generic body.
* **Lists use 8 bytes per element** whatever the element type (arrays are compact: `u8`/`i8`/`bool`
  1 byte, `i16`/`u16` 2, `i32`/`u32`/`f32`/`char` 4). Use an array for large byte/short data.
* **Games** (`run_game`):
  * Windows and macOS: the test machines have no real graphics card, so games were tried there only
    with the systems' software or virtual graphics.
  * Native gamepads work only on Linux; the browser supports gamepads everywhere.
  * Rendering: no cube-map skies, no point-light or cascaded shadows.
  * Physics: no joints and no continuous collision detection.
  * glTF: no morph targets.
  * Audio: no effects.
  * Speed: on a software rasteriser (llvmpipe), fill rate limits 2D to a few thousand sprites at
    60 fps.
  * See [docs/games.md](docs/games.md).
* **Component UI** (`run_app`):
  * Desktop text input has no inline IME composition display.
  * The desktop has no accessibility tree; the browser gets the semantic DOM.
  * Menus are drawn inside the window, not native OS menus.
  * File dialogs need zenity or kdialog on Linux; Windows has none yet.
  * Layout is flexbox only, with no CSS grid.
  * The older immediate-mode `ui_app` has a fixed (non-stretching) layout and one window.
* **HTTP**: no HTTP/2 or HTTP/3, no streaming request/response bodies (whole bodies in memory,
  bounded by `max_body`), no sendfile for static files, one event-loop thread per server (it does
  all socket I/O and TLS; plenty for thousands of connections, but one core at most), and a
  single keep-alive connection sees ~50 µs CPU per request vs ~30 µs with the old
  thread-per-connection design (the cross-thread hand-off). A handler panic is turned into a 500
  on x86-64 and AArch64. TLS: certificate files only (no
  ACME, SNI with several certificates, or client certificates).
* **WebSockets**: no permessage-deflate or subprotocols; the native client uses one OS thread per
  connection (fine for clients, not for thousands of outgoing sockets).
* **Auth/DB**: sessions are signed cookies (not encrypted: do not store secrets in them; no
  server-side revocation except changing the secret); the rate limiter is per process and in
  memory; PostgreSQL has no TLS to the database, no LISTEN/NOTIFY, COPY or binary format, and
  date/time/JSON/array columns arrive as text.
* **FFI**: no structs by value (returned or passed), no nested structs/arrays in `extern struct`,
  no capturing closures as C callbacks, variadic calls only through the C backend, pointer-carrying
  externs not on WebAssembly.
* **REPL**: redefining a struct/class drops variables of that type; overloads share a name, so
  redefining one replaces all of them; destructuring declarations (`var (a, b) = ...`) at top
  level are not kept between inputs; inline assembly and variadic externs are not available.
* **Units**: printing shows base units (`5 km` prints `5000.0 m`; use `.to(km)` / `.show(km)`);
  offset units such as `degC` cannot be combined with other units in one expression.
* **Diagnostics**: stack traces
  are not available on the wasm target; a debugger shows top-level
  variables as `ffglobal_N`, compiler temporaries as `tN`, and strings/objects as addresses;
  `--debug` and source-level stepping are C-backend only.
* **Cross-compiling** (`--target <os-arch>`): those executables have no threads, networking
  (server, WebSockets, PostgreSQL), crypto/auth helpers, SQLite, GUI or `link`ed libraries, and the macOS ones were never run here (Windows only under Wine).
* **Web**: `firefly dev` restarts the server on every change and does not live-reload the
  browser; derived JSON encodes class values by their static type.

## Repository layout

```
src/              compiler: lexer, macros, parser, modules.rs, checker (src/check/), HIR, bce.rs,
                  codegen.rs (Cranelift), cgen.rs (C), wasm.rs, cross.rs, lsp.rs, webproj.rs
src/std/*.ffx     standard library in Firefly: core, collections, units, autodiff, math3d, JSON,
                  HTTP/WebSockets/auth/SQL, gfx + game kit (game, physics2d/3d, model, audio,
                  assets), component UI (app, components, style), immediate-mode ui, gc
rt/               native runtime (Rust): GC, threads, collections, I/O; rt/src/backend (server
                  core, WebSockets, crypto, PostgreSQL), rt/src/gfx (wgpu engine), rt/src/audio,
                  rt/src/ui2 (component UI desktop host), rt/src/gui (immediate-mode GUI, main thread)
rt-c/             the runtime in C (WebAssembly and cross targets)
web/              JS glue, page template, browser hosts: ui.js (immediate GUI), app.js
                  (component UI), gfx.js (game engine on WebGL2 + WebAudio)
editors/vscode/   VS Code extension
docs/             modules, ui (component UI), ui-protocol, gfx, games, server, fullstack, wasm, cross
examples/         sample programs: game2d, game3d, platformer/, character3d, notes-app/,
                  dashboard, website/, chat/, fullstack-todo/, ...
tests/            programs/ (golden output), errors/, gfx/ (golden images), *.sh suites:
                  c_backend, wasm, cross, fullstack, server, web_game, ui, parallel_stress, gc_stress
bench/            benchmarks vs Rust; gc_pause, server_bench.sh + load/
.github/workflows CI for Linux, Windows and macOS
```

## License

Either [MIT](LICENSE-MIT) or [Apache 2.0](LICENSE-APACHE), whichever you prefer. This also covers
the earlier versions in this repository's history. The DejaVu fonts
in `rt/assets` have [their own licence](rt/assets/DejaVuSans-LICENSE.txt).
