# The Firefly language

This is the definition of Firefly 1.0: what programs mean, and what the compiler must accept or
reject. When the compiler and this document disagree, that is a bug in one of them; please report
it. Every example here is compiled and run by the test suite (`cargo test`), and the lines after
`// prints:` are its exact output.

For an introduction, see [First steps](start.md). For what may change between versions, see
[compatibility.md](compatibility.md).

## 1. Programs and files

A program is one main file plus the files it imports. Source is UTF-8 text in `.ffx` files.
Statements at the top level of the main file run from first to last; there is no `main` function
(a file with only a `main` that nothing calls is an error).
A program ends when the main file's statements have run, also when other threads are still busy.
Its exit code is 0, 1 after an uncaught error, or the argument of `exit(code)`.

Types, functions, constants and macros are declared at the top level and can be used before
their declaration. Variables cannot.

A statement ends at the end of its line or at `;`. A line continues the previous one if it starts
with `.`, or if the previous line ends in an open bracket or an operator that needs another
operand.

| Form | Meaning |
| --- | --- |
| `// text` | comment to the end of the line |
| `/* text */` | comment over several lines |
| `/// text` | documentation of the declaration below it (`firefly doc`) |
| `import a.b` | the file `a/b.ffx`, used as `b.name` |
| `import a.b as c` | the same, used as `c.name` |
| `import a.b.{X, Y as Z}` | only these names |
| `import a.b.*` | every public name |
| `private` before a declaration | not visible to other files |

[modules.md](modules.md) defines how files are found.

`embed("logo.svg")` is the contents of a file as a text, read while compiling, so the program needs no such file when it runs. The path
is a plain text, relative to the folder of the source file, and can't lead out of the project. `Bytes.from_text(embed("photo.png"))` gives the
bytes of a file that holds no text.

## 2. Names and scope

A name is a letter or `_` followed by letters, digits and `_`. These words are reserved:
`bool break const continue else enum false float fn for if impl import in int match new return
struct trait true var void while`. Other words with a meaning, such as `class`, `data`, `throws`
and `async`, are special only where that meaning is possible.

A block `{ }` is a scope. A variable is visible from its declaration to the end of its block. An
inner scope may reuse an outer name; one scope may not declare a name twice.

```firefly
int x = 1
if true {
    int x = 2
    print(x)
}
print(x)
// prints:
// 2
// 1
```

## 3. Types

| Type | Values |
| --- | --- |
| `int` (`i64`) | whole numbers from -2⁶³ to 2⁶³ - 1 |
| `float` (`f64`) | IEEE 754 binary64 |
| `i8 i16 i32`, `u8 (byte) u16 u32 u64` | whole numbers of that many bits, signed or unsigned |
| `f32` | IEEE 754 binary32 |
| `bool` | `true` and `false` |
| `char` | one Unicode code point |
| `string` | a sequence of Unicode code points; never changes |
| `(A, B, ...)` | a tuple, read with `.0`, `.1`, ... |
| `T[]` | an array: fixed length, elements stored in place |
| `List<T>`, `Map<K, V>`, `Set<T>` | growing collections |
| `fn(A, B) -> R` | a function |
| `T?` | a `T` or `null` |
| `Option<T>` | `Some(value)` or `None` |
| `Result<T, E>` | `Ok(value)` or `Err(error)` |
| `float<m/s>` | a `float` with a unit of measurement |
| `void` | no value; only as a result type |

Your own types are declared with `class`, `data class`, `value class`, `interface` and `enum`
(section 8).

**Short names.** `type` gives a type another name. It is the same type, so both can be used for each other, and messages show the long one:

```firefly
type NodeId = int
type Table<T> = Map<string, List<T>>
type Test = fn(NodeId) -> bool
Table<NodeId> uses = {"x": [1, 5]}
Test large = id -> id > 3
print(uses["x"].filter(large))
// prints:
// [5]
```

It stands at the top level of a file and can be imported and `private` like a class. A short name for a class or an enum also works in front of a dot, as a
constructor and after `extends`.

**Literals.** `[1, 2]` is a list, `{1, 2}` a set and `{"a": 1}` a map; where a `Json` is expected,
`{"name": "Ada", "tags": [1, true, null]}` is a JSON value. `1_000_000`, `0xFF` and `0b1010` are whole
numbers and `'a'` is a character. In text, `\n` is a new line, `\{` a brace and `\u{e9}` an é;
`r"..."` and `r#"..."#` are taken as written, over several lines too.

**Sharing.** Numbers, `bool`, `char` and value classes are copied when assigned, passed and
returned. A `string` cannot change, so it makes no difference whether it is shared. Everything
else is a reference: two variables can refer to the same object, and a change through one is seen
through the other.

```firefly
data class P { int x }
value class V { int x }
P p = P(1)
P q = p
q.x = 5
V v = V(1)
V w = v
w.x = 5
print(p.x, v.x)
// prints:
// 5 1
```

**Conversions.** These happen by themselves:

* `int` to `float`, every sized whole number except `u64` to `int`, and `f32` to `float`;
* a number literal to any number type it fits in;
* a class to its base class, and a class or data class to an interface it implements;
* `T` to `T?`, and `Option<T>` to `T?`.

Every other conversion is written: `x as T`, `int(x)`, `float(x)`, `str(x)`. Text becomes a number
only through `parse_int` and `parse_float`, which return an `Option`.

`as` between numbers never fails. To a narrower whole number it keeps the low bits; from a `float`
it drops the fraction, stops at the largest or smallest `int`, and turns NaN into 0.

```firefly
print(300 as u8, -1 as u8, -3.9 as int, 1e30 as int, 65 as char)
print(parse_int("42"), parse_int("4x"))
// prints:
// 44 255 -3 9223372036854775807 A
// Some(42) None
```

`x as C` for a class or interface `C` is a runtime error when the object is not a `C`; `x is C`
tests it.

## 4. Variables and constants

```firefly
int a = 1          // written type
var b = a + 1      // the type of the value
const LIMIT = 10   // top level only; its value is a constant expression
var (x, y) = (3, 4)
print(a, b, LIMIT, x + y)
// prints:
// 1 2 10 7
```

`int`, `float`, `bool` and `string` variables without a value start as `0`, `0.0`, `false` and
`""`. Every other variable needs a value. Fields of numbers and text start the same way and `T?`
fields start as `null`; every other field needs a value in its declaration or in every
constructor.

`var xs = [1, 2, 3]` is a `List<int>`. To get an array, write its type: `int[] xs = [1, 2, 3]`.

## 5. Expressions

Operands are evaluated from left to right, and all arguments of a call before the call. `&&`, `||`
and `??` evaluate the right side only when it is needed.

From strongest to weakest binding:

| Operators | Notes |
| --- | --- |
| `x.f` `x?.f` `x()` `x[i]` `x!!` `x?` | |
| `**` | power; groups to the right: `2 ** 3 ** 2` is 512 |
| `-x` `!x` `~x` `await x` | `-2 ** 2` is -4 |
| `x as T` | |
| `*` `/` `%` `*%` | |
| `+` `-` `+%` `-%` | |
| `<<` `>>` | |
| `&` | |
| `^` | |
| `\|` | |
| `<` `<=` `>` `>=` `is` | |
| `==` `!=` | |
| `&&` | |
| `\|\|` | |
| `??` | |
| `a..b` `a..=b` | only in `for`, patterns and slices |

**Whole numbers.** A result that does not fit its type stops the program with an error you can
catch (`RuntimeError`): `int most = int.MAX  print(most + 1)` says `integer overflow:
9223372036854775807 + 1 does not fit in int`. This holds for `+ - * **`, `-x`, `sum` and
arrays, in every whole-number type (`u8` stops at 255). Where wrapping around is wanted, as in a
hash or a random number generator, write `+%`, `-%` or `*%` (also `+%=`, `-%=`, `*%=`);
`as` cuts a number down to a smaller type. `/` drops the fraction
(`-7 / 2` is -3), and `%` has the sign of its left operand. Dividing by zero is a runtime error,
and so is a negative exponent. The count of a shift is taken modulo 64; `>>` keeps the sign.

**Decimal numbers** follow IEEE 754: dividing by zero gives an infinity or NaN. Mixing `int` and
`float` gives `float`.

```firefly
int big = 9223372036854775807
print(big +% 1, -7 / 2, -7 % 2, 1 << 65, -16 >> 2)
print(7 / 2.0, 1.0 / 0.0, 0.1 + 0.2)
// prints:
// -9223372036854775808 -3 -1 2 -4
// 3.5 inf 0.30000000000000004
```

**Equality.** `==` compares numbers, text, tuples, lists, arrays, data classes, value classes and
enums by content. Two class objects are equal when they are the same object, unless the class has
`bool equals(T other)`. `null` equals only `null`. Maps and functions cannot be compared.

**Text.** `+` joins two strings, and turns the other operand into text if only one is a string.
`"{expression}"` inserts a value and `"{x:.2}"` a number with two decimals. `r"..."` is taken as
written.

**Assignment** is a statement, not an expression. `x += y` means `x = x + y` with `x` evaluated
once. There is no `++`.

## 6. Text

A `string` is a sequence of characters, that is, Unicode code points. Lengths, positions, slices
and loops count characters. Memory is UTF-8; `byte_len`, `byte_at` and `byte_slice` work on those
bytes, for file formats and network protocols. A string can hold bytes that are not valid UTF-8,
such as the contents of an image; each such byte counts as one character and is printed as `�`.

```firefly
string s = "naïve 日本"
print(s.len(), s.byte_len(), s[2], s[6..], s.reversed())
for c in "é!" { print(c) }
// prints:
// 8 13 ï 日本 本日 evïan
// é
// !
```

Text is compared by code point, not by the rules of a language: `"Z" < "a"`.

## 7. Statements

```firefly
int n = 7
if n > 10 { print("big") } else if n > 5 { print("medium") } else { print("small") }

string kind = match n {
    0 => "zero",
    1 | 2 | 3 => "few",
    4..=9 => "some",
    k if k < 0 => "negative",
    _ => "many"
}
print(kind)

outer: for i in 0..3 {
    for j in 0..3 {
        if j == 1 { continue outer }
        if i == 2 { break outer }
        print(i, j)
    }
}
while n > 5 { n -= 1 }
print(n)
// prints:
// medium
// some
// 0 0
// 1 0
// 5
```

* Conditions are `bool`; a number or an object is not a condition.
* `if` and `match` are also expressions. The value of a block is its last expression, and all
  branches need one common type.
* A `match` must cover every case; the compiler names a missing one. Patterns are tried from top
  to bottom. They are literals, ranges, tuples, enum variants, names (which bind), `_`, and `|`
  for alternatives, each with an optional `if` guard.
* `if let P = x { }` and `while let P = x { }` run the block when the pattern matches. For an `x`
  of type `T?`, the pattern `v` matches when `x` is not null.
* `for i in a..b` leaves out `b`, `a..=b` includes it. Both ends are evaluated once. `step n` takes
  a whole number literal, which may be negative.
* `for x in xs` works on lists, arrays, sets, text, and every type with a method `to_list`. `for i,
  x in xs` also gives the position, and `for k, v in map` keys and values in the order in which
  the keys were added. The number of rounds is fixed when the loop starts:
  elements added during the loop are not visited, and removing some of them can make the loop stop
  with an `IndexError`.
* A label before a loop can be named by `break` and `continue`.

**Cleaning up.** `defer` runs a statement or block when the block it stands in is left, in whatever
way; the last one runs first. `using` declares a variable whose `close()` is called then.

```firefly
class Door {
    string name
    Door(string name) { this.name = name; print("open", name) }
    void close() { print("close", name) }
}
void visit() {
    using Door d = Door("front")
    defer print("goodbye")
    print("inside")
}
visit()
// prints:
// open front
// inside
// goodbye
// close front
```

## 8. Declaring types

### Classes

```firefly
interface Named {
    string label()
    string shout() { return label() + "!" }
}
abstract class Animal implements Named {
    protected string name
    static int count = 0
    Animal(string name) {
        this.name = name
        count += 1
    }
    abstract string sound()
    string label() { return "{name} says {sound()}" }
}
class Dog extends Animal {
    Dog(string name) { super(name) }
    override string sound() { return "woof" }
}
Named d = Dog("Rex")
print(d.shout(), Animal.count, d is Dog)
// prints:
// Rex says woof! 1 true
```

* A class extends at most one class and implements any number of interfaces.
* Methods are virtual: the method of the object's own class runs. `final` forbids overriding or
  extending, and `override` makes the compiler check that something is overridden.
* An override has the parameter and result types of the method it replaces.
* `public` is the default. `protected` is this class and its subclasses, `private` this class.
* A constructor has the name of the class. It can start with `super(...)` or with `this(...)`.
* Static fields belong to the class. In a generic class, a static field whose type uses a type
  parameter exists once per instantiation.

### Data classes and value classes

```firefly
interface Shape { float area() }
data class Rect implements Shape {
    float w, float h
    float area() { return w * h }
    static Rect square(float s) { return Rect(s, s) }
}
value class Vec {
    float x, float y
    Vec add(Vec o) { return Vec(x + o.x, y + o.y) }
}
List<Shape> shapes = [Rect(2.0, 3.0), Rect.square(1.0)]
print(shapes[0].area(), shapes[1], Vec(1.0, 2.0) + Vec(3.0, 4.0))
print(Rect(1.0, 1.0) == Rect.square(1.0))
// prints:
// 6.0 Rect { w: 1.0, h: 1.0 } Vec { x: 4.0, y: 6.0 }
// true
```

* The constructor takes the fields in order, or by name. A field may have a default value:
  `data class Server { string host, int port = 8080 }`. `s.with(port: 9)` is a copy with that field
  changed. `==`, printing and JSON work on the fields.
* A data class is shared like a class; a value class is copied. A method of a value class works on
  a copy and cannot change the fields.
* Both can implement interfaces and cannot extend a class or be extended. A value class held in an
  interface variable is a copy of the original.

### Enums

```firefly
enum Event { Key(char), Move(int, int), Quit }
string show(Event e) {
    return match e {
        Key(c) => "key {c}",
        Move(x, y) => "move {x},{y}",
        Quit => "quit"
    }
}
print(show(Move(3, 4)), show(Quit), Key('a'))
// prints:
// move 3,4 quit Key(a)
```

`Event.Quit` and `Event.Move(3, 4)` work too, in a `match` as well. Write the name of the enum
in front when two enums share a value name: a name alone means the enum of the same file, and is an error when only imported files have
one and there are several. `e is Event.Key` tests for one value without looking
inside it.

What a value holds can have names, all of it or nothing. Then it can be given and matched by name, in any order; a pattern with names may leave some out:

```firefly
enum Node { Number(int line, int value), Sum(int line, Node left, Node right) }
int result(Node n) {
    return match n {
        Number(value: v) => v,
        Sum(_, a, b) => result(a) + result(b)
    }
}
Node n = Sum(2, left: Number(line: 1, value: 3), right: Number(2, 4))
print(result(n), n.line)
// prints:
// 7 2
```

A name that every value of the enum has, with the same type, can be read without a `match`, like `n.line`. What a value holds never changes. The names make no difference
for `print`, JSON and comparing.

After its values an enum can have methods, static methods and `implements`, like a class:

```firefly
interface HasArea { float area() }
enum Shape implements HasArea {
    Circle(float), Rect(float, float)

    static Shape square(float side) { return Rect(side, side) }
    float area() {
        return match this {
            Circle(r) => PI * r ** 2,
            Rect(w, h) => w * h
        }
    }
}
Shape s = Shape.square(3.0)
List<HasArea> all = [s, Circle(1.0)]
print(s.area(), s is Shape.Rect, all[1].area())
// prints:
// 9.0 true 3.141592653589793
```

### Operators on your own types

| Method | Used by |
| --- | --- |
| `add sub mul div rem pow neg` | `+ - * / % **` and unary `-` |
| `cmp` (an `int` below, equal to or above 0) | `< <= > >=`, `sort` |
| `equals` on a class | `==` and `!=` |
| `index` | `x[i]` |
| `to_string` | printing, `str` and `"{x}"` |
| `to_list` | `for` |

## 9. Functions

```firefly
int area(int w, int h = 2) { return w * h }
int total(int first, int... rest) {
    var sum = first
    for r in rest { sum += r }
    return sum
}
T largest<T extends Number>(List<T> xs) {
    T best = xs[0]
    for x in xs { if x > best { best = x } }
    return best
}
print(area(3), area(3, h: 5), total(1, 2, 3), largest([2.5, 1.0]))

int count = 0
var add = (int by) -> { count += by }
add(2)
add(3)
print(count)
// prints:
// 6 15 6 2.5
// 5
```

* Arguments are given by position, then by name. A missing argument takes its default, which is
  evaluated at each call.
* Several functions may share a name when their parameter types differ. A call takes the one with
  the right number of arguments whose types match best; a tie is an error.
* A generic function is compiled once for each set of type arguments, which are worked out from
  the call. One that nobody calls is tried with some types by `firefly check` and the editor, and what is wrong with it for all of them is a warning. It will be an error in Firefly 3.0. `T extends A & B` limits them to types that fit all of the bounds.
* A lambda can use the variables around it. It shares variables declared with a type or `var`;
  parameters, loop variables and names from patterns are copied when the lambda is made.
* `async T f(...)` starts a thread and returns a `Thread<T>`; `await` waits for its value.

**Iterators.** A function that returns `Iterator<T>` and contains `yield` runs up to each `yield`
only when the next value is asked for, so it can go on forever and needs no memory for its values.

```firefly
Iterator<int> evens(int from) {
    int n = from
    while true { yield n; n += 2 }
}
for n in evens(10) {
    if n > 14 { break }
    print(n)
}
print(evens(0).map(n -> n * n).filter(n -> n > 10).take(3).to_list())
// prints:
// 10
// 12
// 14
// [16, 36, 64]
```

`for` also takes any object that has a method `iterator()` or that implements `Iterator<T>` (`bool
has_next()` and `T next()`).

## 10. Null

```firefly
int? parse(string s) {
    if s == "" { return null }
    return parse_int(s)
}
int? a = parse("12")
if a != null { print(a + 1) }
print(parse("") ?? 0, parse("7")!!, parse("") == null)

data class User { string name, int? age }
User? u = null
print(u?.age, u?.name ?? "nobody")
// prints:
// 13
// 0 7 true
// null nobody
```

* Only a `T?` can be null, for every type `T`. A `T?` cannot be used as a `T` until null has been
  dealt with.
* After a check, a local variable or parameter counts as a `T`: inside `if x != null`, after `if x
  == null { return }` (or `throw`, `break`, `continue`), to the right of `x != null &&` and `x ==
  null ||`, and in `while x != null`. An assignment decides it anew: after `x = 5` it counts as an
  `int`, after `x = null` it does not. A top-level variable that a function uses never counts as
  checked, because the function could change it. A field can change at any time, so
  it does not count as checked; copy it to a local variable or use `if let`.
* `x?.f` is null when `x` is null. `x ?? d` is `d` when `x` is null or `None`. `x!!` is a runtime
  error when `x` is null.

## 11. Errors

A function that can throw says `throws`. Calling it is allowed inside `try`, in another function
marked `throws`, and at the top level.

```firefly
class TooSmall extends Exception { TooSmall(string m) { super(m) } }
int check(int n) throws {
    if n < 10 { throw TooSmall("{n} is under 10") }
    return n
}
try {
    print(check(50))
    print(check(5))
} catch (TooSmall e) {
    print("problem:", e.message)
} finally {
    print("done")
}

List<int> xs = [1, 2]
try {
    print(xs[5])
} catch (IndexError e) {
    print(e.message)
}
try {
    print(1 / (xs.len() - 2))
} catch e {
    print(e.message)
}
// prints:
// 50
// problem: 5 is under 10
// done
// index 5 is out of bounds for length 2
// integer division by zero
```

* The first `catch` that fits runs. `catch (ValueError | IOError e)` takes either; `catch e` and `catch (Exception e)` take everything.
* `finally` always runs: after the block, after a `catch`, and before a `return`, `break` or error
  leaves the statement.
* **Runtime errors** are the errors of the language itself: an index outside a list, a missing map
  key, division by zero, a failed `as`, `!!` on null, `unwrap` of `None`, `panic`. They need no `throws`. A `catch` that
  fits takes them too: a bad index is an `IndexError`, a missing key a `KeyError`, and the others are
  a `RuntimeError`.
* These end the program and cannot be caught: running out of memory, a stack overflow, a deadlock
  and an invalid memory access in `unsafe` code.
* An uncaught error prints its message, its line and the calls that led to it, and the program ends
  with exit code 1.
* `try f() ?? other` gives `other` when `f` throws, and `try f()` as a statement goes on without
  a word. `attempt(() -> f())` gives a `Result` with the value or the error.
* `throw` can stand where a value is expected: `find(id) ?? throw KeyError("no user {id}")`.
* For errors that are part of normal work, `Result<T, E>` and `Option<T>` are values. `x?` in a
  function that returns one of them gives the value, or returns the error at once.

```firefly
int size(string s) throws {
    if s == "" { throw ValueError("empty") }
    return s.len()
}
print(try size("") ?? -1, try size("abc") ?? -1)
match attempt(() -> size("")) {
    Ok(n) => print(n),
    Err(e) => print("failed:", e)
}
Map<string, int> ages = {"Ada": 36}
int age(string name) throws { return ages.find(name) ?? throw KeyError("nobody called {name}") }
try { age("Bob") } catch (KeyError e) { print(e.message) }
// prints:
// -1 3
// failed: empty
// nobody called Bob
```

## 12. Threads

`go(() -> ...)` starts a thread and `spawn(() -> value)` one with a result, which `join()` waits for.
`async` functions, `parallel_for` and `parallel_map` run on several processor cores too.

A **light task**, `go_light` or `spawn_light`, is like a thread but costs a few KB, so there can be
100,000 of them. Use them for work that mostly waits: connections, timers, other programs.
Calls of the library that wait let the other light tasks run. A `Channel<T>` passes values between
threads and tasks, and `select` takes whatever is ready first:

```firefly
Channel<int> numbers = Channel<int>()
Channel<string> names = Channel<string>.bounded(8)
go_light(() -> {
    numbers.send(6 * 7)
    names.send("Ada")
    names.close()
    numbers.close()
})
Set<string> seen = Set<string>()
while seen.len() < 2 {
    select {
        int n from numbers => seen.add("number {n}")
        name from names => seen.add("name {name}")
        after 5000 => throw StateError("nothing came")
    }
}
print(seen.has("number 42"), seen.has("name Ada"))
List<LightTask<int>> tasks = []
for i in 0..1000 { tasks.push(spawn_light(() -> { sleep_ms(5); return i })) }
print(tasks.map(t -> t.join()).sum())
// prints:
// true true
// 499500
```

`else =>` in a `select` runs when nothing is ready, and `closed =>` when every channel is closed.

Data that several threads use, and that at least one of them changes, needs a lock. **The compiler checks this** and refuses the
program otherwise (`E0050`). That goes for variables, fields, lists, maps and objects:

```java
List<string> names = []
app.get("/join", req -> {                   // a server answers many visitors at once
    names.push(req.query["name"])           // error[E0050]: 'names' is changed here while several threads ...
    return Response.text("welcome")
})
```

Any of these is right:

```firefly
Atomic visits = Atomic(0)                   // a number: no lock needed
Mutex lock = Mutex()                        // anything else: one thread at a time
List<int> found = []
parallel_for(0, 100, i -> {
    visits.add(1)
    if i % 10 == 0 { with_lock(lock, () -> { found.push(i) }) }
})
int[] squares = new int[100]
parallel_for(0, 100, i -> { squares[i] = i * i })       // each thread has places of its own
Thread<int> part = spawn(() -> [1, 2, 3].sum())      // or data of its own, and hands back a result
print(visits.get(), found.len(), squares[9], part.join())
// prints:
// 100 10 81 6
```

* Data that no thread changes any more can be read by all of them without a lock.
* After `join()`, `join_all` or `WaitGroup.wait()` the threads are done, and their data can be used without a lock.
* What is sent through a `Channel` belongs to the receiver: the sender must not change it afterwards.
* The compiler looks at the whole program, also through functions, methods and stored functions, and at the library. When it can't
  see that something is safe, it refuses. If you know better, put the line into `unsafe { }`.
* Code that never runs is looked at too, such as a handler of a server that does not `listen` yet, or a function that nobody calls. What is
  wrong there is a warning for now, and will be an error in Firefly 3.0.
* It takes two different indexes to be two different places: `out[i]` and `out[j]` in two threads are accepted. The REPL, which gets one line after
  the other, does not check. For these cases a running program still notices when two threads change one list or map at once, and stops with an error.
* A write is seen by another thread when it happens before unlocking a `Mutex`, sending on a `Channel` or ending
  the thread, and the other thread reads after locking, receiving or joining.
* `Atomic` is a number that can be changed from several threads without a lock.

## 13. Memory

Memory is managed by a garbage collector, which works in small steps. Objects have no destructor:
close files and connections yourself, for example in `finally`. `unsafe { }` allows raw memory
functions; mistakes there can crash the program.

## 14. Platforms

The language is the same everywhere, with these exceptions, which the compiler reports: programs
for the browser and cross-compiled programs have no threads, sockets, databases, regular
expressions or compression. Integer and `float` arithmetic gives the same results on every
platform. `sin`, `exp` and similar functions may differ in the last digit.
