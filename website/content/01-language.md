=== syntax | Language | Syntax basics | How a Firefly program is laid out.
The examples on these pages are real programs that run in your browser. Drag an underlined number, or click an underlined value to type a new one, and the output follows. Click a word in the code to see what it means.

A Firefly program is a text file ending in `.ffx`. The code at the top level runs from top to bottom. There is no `main` function and no wrapper class. A file with only a `main` that nothing calls is an error that says so.

```firefly
// a comment runs to the end of the line
/* a block comment
   can span several lines */
string name = "Ada"
print("Hello, {name}")
```

- **The type comes before the name:** `int age = 20`.
- **Semicolons are optional.** End a line to end a statement. Use `;` to put two statements on one line.
- **Conditions need no parentheses,** but every block needs braces: `if x > 3 { ... }`.
- **Functions, classes and other definitions can go anywhere in the file,** also after the code that uses them.
- **To continue a long expression on the next line,** end the first line with an operator, or start the next one with an operator or a `.`. A line that starts with `(` or `[` begins a new statement.
- **Names** use letters, digits and `_`. By convention types start with a capital letter, and functions and variables start with a small one.

## Doc comments

A comment that starts with `///` documents the item below it. The editor shows it, and `firefly doc` collects it.

```firefly
/// The area of a circle.
float area(float radius) { return PI * radius ** 2 }

print(area(2.0))
```

## All the syntax at a glance

| Write | To |
|---|---|
| `int n = 5` | declare a variable |
| `var n = 5` | declare it and let Firefly work out the type |
| `const int MAX = 10` | declare a constant |
| `int add(int a, int b) { return a + b }` | define a function |
| `x -> x * 2` | write a small function in place |
| `if a { } else if b { } else { }` | choose |
| `for i in 0..10 { }` | count from 0 to 9 |
| `for x in list { }` | visit every element |
| `while ok { }` | repeat while something is true |
| `match v { 1 => "one", _ => "other" }` | choose by value or shape |
| `class Dog extends Animal { }` | define a class |
| `data class Point { int x, int y }` | define plain data |
| `value class Vec2 { float x, float y }` | define a small, fast value |
| `interface Shape { float area() }` | say what a class can do |
| `enum Light { Red, Green }` | define a fixed set of choices |
| `type NodeId = int` | give a type another name |
| `try { } catch e { } finally { }` | handle errors |
| `using File f = File.open(p)` | close it at the end of the block |
| `defer print("bye")` | run a line at the end of the block |
| `yield x` | give the next value of an [iterator](#functions--iterators) |
| `select { ... }` | wait for several [channels](#concurrency) |
| `test "adds up" { }` | define a [test](#testing) |
| `import shop.cart` | use another file |

## Keywords

@@keywords@@

=== types | Language | Variables and types | Every kind of value a variable can hold.
## Declaring variables

```firefly
int age = 20               // type, name, value
float speed = 3.5
string name = "Ada"
bool alive = true
var score = age * 2        // the type is worked out: int
const int LIVES = 3        // can never change
age = 21                   // change a variable
print(age, speed, name, alive, score, LIVES)
```

| Declared | It is |
|---|---|
| at the top level | a global: every function in the file can read and change it |
| inside `{ }` | local: it exists only in that block |
| inside a class | a field: one per object |
| inside a class with `static` | a static field: one for the whole class |
| in a function's parentheses | a parameter |

`int`, `float`, `bool` and `string` may be declared without a value and start as `0`, `0.0`, `false` and `""`. Every other type needs a value straight away. `const` works at the top level only.

A variable lives until the end of the block it is declared in.

## Basic types

| Type | Holds | Example |
|---|---|---|
| `int` (also `i64`) | a whole number, 64 bits | `42`, `1_000_000`, `0xFF`, `0b1010`, `0o17` |
| `float` (also `f64`) | a decimal number, 64 bits | `3.14`, `1.5e-3` |
| `bool` | true or false | `true` |
| `string` | text | `"hello"` |
| `char` | one character | `'A'` |
| `void` | nothing; only for functions that return no value | |

An `int` turns into a `float` by itself where one is needed. The other direction needs `int(x)`, which cuts off the decimals.

## Numbers of an exact size

Use these for files, networks, graphics and C libraries.

| Type | Size | Range |
|---|---|---|
| `i8` | 1 byte | -128 to 127 |
| `i16` | 2 bytes | -32,768 to 32,767 |
| `i32` | 4 bytes | about ±2.1 billion |
| `u8` (also `byte`) | 1 byte | 0 to 255 |
| `u16` | 2 bytes | 0 to 65,535 |
| `u32` | 4 bytes | 0 to about 4.3 billion |
| `u64` | 8 bytes | 0 to about 18 quintillion |
| `f32` | 4 bytes | decimal number with about 7 digits |
| `ptr` | 8 bytes | a raw memory address, for [C libraries](#c-interop) |

```firefly
u8 b = 0xFF
i32 x = -5
f32 f = 1.5
char c = 'A'
print(b, x, f, c, c.code(), u8.MAX, i32.MIN)
print(300 as u8, 65 as char, x as int)
```

A result that does not fit is an [error](#operators--numbers-that-grow-too-large). `u8.MAX`, `u8.MIN` and `u8.BITS` give the limits. `x as u8` cuts a number down to the low bits.

## Numbers without rounding or limits

`float` cannot hold 0.1 exactly, and `int` ends at about 9 quintillion. Two types from the library go further.

```firefly
Decimal price = Decimal("19.99")
print(price * 3, (price * Decimal("0.19")).round(2))
print(0.1 + 0.2, Decimal("0.1") + Decimal("0.2"))
print(BigInt(2) ** 100)
```

Use `Decimal` for money. Both are listed under [Exact numbers](#lib-numbers).

## Collections

| Type | Holds | Create it |
|---|---|---|
| `List<T>` | elements in order; grows and shrinks | `[1, 2, 3]`, `List<int>()` |
| `T[]` | a fixed number of elements, packed tightly | `new int[100]` |
| `T[][]` | a table | `matrix(3, 4)` for `float[][]` |
| `Map<K, V>` | values looked up by key | `{"Ada": 36}`, or `{}` for an empty one |
| `Set<T>` | elements without duplicates | `{1, 2, 3}`, `Set<int>()` |
| `Deque<T>`, `PriorityQueue<T>`, `SortedMap<K, V>` | see [More collections](#lib-collections) | `Deque<int>()` |
| `Bytes` | a row of bytes that grows, for files and networks; see [Bytes](#collections--bytes) | `Bytes()`, `Bytes.of([1, 2])` |
| `(A, B)` | a tuple: a few values together | `("Ada", 36)` |

```firefly
List<int> nums = [1, 2, 3]
nums.push(4)
int[] fixed = [10, 20, 30]
float[][] grid = matrix(2, 3)
Map<string, int> ages = {"Ada": 36}
ages["Bob"] = 41
Set<int> seen = {5, 5, 7}
seen.add(9)
(string, int) pair = ("Ada", 36)
print(nums, fixed, grid, ages, seen.len(), pair.0, pair.1)
```

`var xs = [1, 2]` makes a `List<int>`. For an array, write its type: `int[] xs = [1, 2]`. More in [Collections](#collections).

## Types that may be empty

| Type | Meaning |
|---|---|
| `int?`, `string?`, `Player?`, … | a value or `null`. Works with every type. See [Null safety](#null-safety). |
| `Option<T>` | `Some(x)` or `None`. It turns into a `T?` by itself where one is needed. |
| `Result<T, E>` | `Ok(x)` or `Err(e)`. See [Errors](#errors). |

## Function types

`fn(int, int) -> int` is the type of a function that takes two `int`s and returns one. `fn() -> void` takes and returns nothing.

```firefly
fn(int, int) -> int combine = (a, b) -> a * b
print(combine(6, 7))
```

## Json

Where a `Json` is expected, braces and brackets write JSON directly.

```firefly
Json user = {"name": "Ada", "tags": ["maths", 1, true, null]}
print(user, user["tags"][0].as_string())
```

More under [JSON](#lib-json).

## Types with a unit

`float<m>` is a length and `float<m/s>` a speed. See [Units of measure](#units).

## Your own types

`class`, `data class`, `value class`, `interface` and `enum`. See [Classes](#classes).

## Short names for types

`type` gives a type another name. It is the same type, so both can be used for each other, and messages show the long one.

```firefly
type NodeId = int
type Table<T> = Map<string, List<T>>
type Test = fn(NodeId) -> bool

Table<NodeId> uses = {"x": [1, 5]}
Test large = id -> id > 3
print(uses["x"].filter(large))
```

It stands at the top level of a file and can be imported and `private`, like a class. A short name for a class or an enum also works in front of a dot, as a constructor and after `extends`.

## Constants that are always there

| Name | Value |
|---|---|
| `PI`, `TAU`, `E` | 3.14159…, 6.28318…, 2.71828… |
| `INF`, `NAN` | infinity, "not a number" |
| `int.MAX`, `int.MIN` | the largest and smallest `int` |
| `u8.MAX`, `i32.MIN`, … | the limits of each sized type |

## Converting

| From | To | Write |
|---|---|---|
| number | `int` / `float` | `int(x)` / `float(x)` |
| number | a sized type or `char` | `x as u8`, `65 as char` |
| anything | `string` | `"{x}"` or `str(x)` |
| `string` | `int` | `s.to_int()`, which throws, or `parse_int(s)`, an `Option<int>` |
| `string` | `float` | `s.to_float()`, or `parse_float(s)`, an `Option<float>` |
| `float`, `f32` | its bits as an `int`, and back | `x.to_bits()`, `float.from_bits(n)` |
| object | a more specific class | `shape as Circle` |

=== operators | Language | Operators | Everything you can put between two values.
| Operator | Meaning |
|---|---|
| `+` `-` `*` `/` `%` | add, subtract, multiply, divide, remainder |
| `**` | power |
| `+%` `-%` `*%` | add, subtract, multiply and wrap around when the number gets too large |
| `==` `!=` `<` `<=` `>` `>=` | compare |
| `&&` `\|\|` `!` | and, or, not |
| `&` `\|` `^` `~` `<<` `>>` | bitwise and, or, xor, not, shift |
| `=` | assign |
| `+=` `-=` `*=` `/=` `%=` `&=` `\|=` `^=` `<<=` `>>=` | change by an amount |
| `a..b`, `a..=b` | range without and with the end |
| `x[i]`, `x[a..b]` | element, slice |
| `x is Circle` | is it this class? |
| `x as int` | convert or cast |
| `x?.f`, `x ?? y`, `x!!` | safe access, default, "surely not null" |
| `x?` | unwrap an `Option` or `Result`, or return early |
| `try f() ?? y` | `y` when `f` throws |

```firefly
print(7 / 2, 7.0 / 2, 7 % 3, 2 ** 10)
print(5 & 3, 5 | 3, 5 ^ 3, ~5, 1 << 4, 16 >> 2)
int n = 10
n += 5
n *= 2
print(n, n > 20 && n < 40)
print("a" + 5, "ab" == "ab")
```

There is no `++`, `--` or `a ? b : c`: write `x += 1` and `if a { b } else { c }`. Dividing two `int`s gives an `int`. Dividing an `int` by zero is a [runtime error](#errors).

## Numbers that grow too large

A whole number that does not fit its type stops the program with an error you can catch. It never turns negative without a word. Where wrapping around is wanted, as in a hash, write `+%`, `-%` or `*%`.

```firefly
int most = int.MAX
try { print(most + 1) } catch (RuntimeError e) { print(e.message) }
print(most +% 1)

int hash = 17
for c in "firefly" { hash = hash *% 31 +% c.code(0) }
print(hash)
```

## Maths on whole arrays

Arithmetic works on `int[]` and `float[]` element by element.

```firefly
float[] xs = [1.0, 2.0, 3.0]
float[] ys = [10.0, 20.0, 30.0]
print(xs * 2 + ys, sum(xs), dot(xs, ys))
```

## Operators for your own types

Give a class a method with the right name, and the operator works.

| Method | Operator | Method | Operator |
|---|---|---|---|
| `add` | `a + b` | `neg` | `-a` |
| `sub` | `a - b` | `equals` | `a == b` for a `class` |
| `mul` | `a * b` | `cmp` | `<` `<=` `>` `>=` |
| `div` | `a / b` | `rem` | `a % b` |
| `pow` | `a ** b` | `index` | `a[i]` |
| `to_string` | what `print` shows | `to_list` | `for x in a` |

A plain `class` compares with `==` by identity unless it has `bool equals(T other)`. An operator can have several versions, one for each type on its right. `x[i] = v` calls `index_set`.

```firefly
data class Money {
    int cents
    Money add(Money o) { return Money(cents + o.cents) }
    Money mul(int times) { return Money(cents * times) }
    int cmp(Money o) { return cents - o.cents }
    string to_string() { return "${cents / 100}.{cents % 100:02}" }
}
print(Money(250) + Money(199), Money(250) * 3, Money(5) < Money(7))
```

=== strings | Language | Strings and text | Writing text, filling in values, and working with it.
```firefly
string name = "Ada"
float score = 97.456
print("Hello, {name}! Score: {score:.1}")     // {...} fills in a value, :.1 sets the decimals
print("1 + 2 = {1 + 2}")
print("tab\there, quote \" and braces \{ \}")
print(r"raw: C:\new\{folder}")                 // r"..." takes everything literally
```

| In a string | Gives |
|---|---|
| `{expression}` | the value |
| `{x:.2}` | a number with 2 decimals. See [Formats](#strings--formats). |
| `\n` `\t` `\r` | new line, tab, carriage return |
| `\"` `\\` | a quote, a backslash |
| `\{` `\}` | braces |
| `r"..."` | a raw string: no escapes and no `{...}` |
| `r#"..."#` | a raw string that may contain quotes |

## Formats

After a colon you say how a value looks.

```firefly
float price = 1234.5
int n = 42
print("{price:.2} {price:,.2} {price:>12.1}|")
print("{n:05} {n:x} {n:b} {n:+} {0.256:.1%}")
print("[{"left":<8}] [{"right":>8}] [{"mid":^8}] [{"fill":*^10}]")
```

| Format | Gives |
|---|---|
| `.2` | 2 digits after the point |
| `,` | commas between thousands |
| `+` | a sign in front of positive numbers too |
| `<8` `>8` `^8` | at least 8 wide: left, right or in the middle. A character in front of the arrow fills the space. |
| `05` | zeros in front, 5 wide |
| `x` `X` `b` `o` | base 16, 2 or 8 |
| `%` | a percentage |
| `e` | as in `1.5e3` |

## Working with text

```firefly
string s = "  Firefly is fast  "
string t = s.trim()
print(t.to_upper(), t.len(), t.contains("fast"), t.find("is"))
print(t.split(" "), t.replace("fast", "fun"))
print(t[0..7], t.starts_with("Fire"), "ab".repeat(3))
print(["a", "b", "c"].join("-"), "one two".words(), "x=42".split_once("="))
for c in "abc" { write(c, "") }
print()
```

Every string method is listed under [Text, lists and maps](#lib-core).

To build a long text in a loop, collect the parts in a `List<string>` and `join` them at the end. Adding with `+=` copies the whole text every time.

## Accented letters and emoji

Lengths, positions, slices and loops count characters, so `é`, `日` and `😀` are each one. For file formats and network protocols, three methods work on the bytes instead.

```firefly
string s = "naïve 日本 😀"
print(s.len(), s[2], s[6..8], s.reversed())
for c in "é😀" { write(c, "") }
print()
print("é".byte_len(), "é".byte_at(0), "naïve".byte_slice(0, 2))
```

A few emoji, such as flags and families, are made of several characters and count as more than one.

=== output | Language | Output and input | Printing, reading the keyboard, files and logs.
## Every way to output

| Call | What it does |
|---|---|
| `print(a, b, ...)` | writes the values with spaces between them, then a new line |
| `write(a, b, ...)` | the same without the new line |
| `eprint(s)` | writes a line to the error output |
| `flush()` | sends buffered output to the screen now |
| `fmt(x, 2)` | a number as text with 2 decimals |
| `str(x)`, `repr(x)` | any value as text; `repr` puts quotes around strings |
| `debug(x)` | an object with all its fields |
| `Log.info(s)` | a log line with time and level |
| `write_file(path, s)` | writes a file |
| `append_file(path, s)` | adds to the end of a file |
| `panic(s)` | a runtime error with your message; it ends the program unless it is caught |

```firefly
data class Point { int x, int y }
print("one", 2, 3.0, true)
write("no new line, ")
print("then the rest")
print(fmt(PI, 3), repr("text"), [1, 2], Point(3, 4))
print("aligned: {"7".pad_left(5, " ")}")
```

`print` can show every type, including lists, maps, enums and your own classes. Give a class a `to_string()` method to choose what it shows.

## Reading the keyboard

```firefly norun
write("Your name: ")
flush()
if let Some(name) = read_line() {
    print("Hello, {name}")
}
for line in stdin_lines() { print(line.len()) }    // everything that is typed or piped in
```

## Files

```firefly
string dir = create_temp_dir()
string path = join_path(dir, "notes.txt")
write_file(path, "first\n")
append_file(path, "second\n")
print(read_file(path).lines(), file_exists(dir + "/missing.txt"))

try { read_file(dir + "/missing.txt") } catch (IOError e) { print("could not read it") }
print(try read_file(dir + "/missing.txt") ?? "nothing there")

using File f = File.open(path)                 // closed at the end of the block
print(f.read_line())
```

Files that hold no text, such as pictures, are read with `read_bytes(path)` and written with `write_bytes(path, b)`. They work with [`Bytes`](#collections--bytes).

For a big file, `for line in read_lines(path)` keeps only one line in memory. Folders, file dates and everything else are under [Files and folders](#lib-files).

### Files inside the program

`embed("logo.svg")` is the contents of a file, read while compiling. The program needs no such file when it runs.

```firefly norun
string help = embed("help.txt")                          // next to this source file
Bytes logo = Bytes.from_text(embed("images/logo.png"))   // a file that holds no text
```

The path has to be a plain text in quotes. It starts at the folder of the source file and can't lead out of the project.

## Other programs

```firefly norun
ProcessResult r = run_program("git", ["status", "--short"])
if r.ok() { print(r.output) } else { print("git failed:", r.errors) }
```

No shell takes the arguments apart, so a space or a quote in them does no harm. More under [Other programs](#lib-process).

## Web pages and windows

These draw their own output instead of printing.

| Kind of program | Start it with | Show things with |
|---|---|---|
| Web server | `Server().listen(port)` | [`Response.html`, `Response.json`, `Response.file`](#guide-service) |
| App or website | `run_app(component)` | [text, buttons, images, tables](#guide-ui) |
| Simple window | `ui_app(title, width, height, view)` | [`ui.text`, `ui.button`, `ui.canvas`](#lib-ui) |
| Game | `run_game(game)` | [the `Renderer`](#guide-gfx): sprites, shapes, text, 3D |

## Command-line arguments

`args()` is the list of arguments. [ArgParser](#lib-cli) reads options such as `--width 640` and prints help for you.

```firefly
ArgParser p = ArgParser("notes", "Keep notes")
p.flag("verbose", "v", "say more")
p.command("add", "write a note").positional("text", "the note")
p.command("list", "show notes").option("max", "n", "10", "how many")

Args a = p.parse(["-v", "list", "-n", "5"])      // normally p.parse(args())
match a.command {
    "add" => print("adding", a.get("text")),
    _ => print("at most", a.get_int("max"), a.flag("verbose"))
}
```

A wrong option or a missing argument ends the program with a message.

=== control-flow | Language | Choices: if and match | Running code only when it should.
## if

```firefly
int age = 15
if age >= 18 {
    print("adult")
} else if age >= 13 {
    print("teenager")
} else {
    print("child")
}
string size = if age > 10 { "big" } else { "small" }   // if can give a value
print(size)
```

The condition must be a `bool`. Write `if n != 0`, not `if n`.

## match

`match` compares a value with patterns, from top to bottom, and gives the result of the first that fits. Firefly checks that every case is covered.

```firefly
enum Shape { Circle(float), Rect(float, float), Empty }

float area(Shape s) {
    return match s {
        Circle(r) => PI * r ** 2,
        Rect(w, h) => w * h,
        Empty => 0.0
    }
}
print(area(Rect(2.0, 3.0)))

int n = 7
print(match n {
    0 => "zero",
    1 | 2 | 3 => "a few",
    4..=9 => "several",
    x if x < 0 => "negative",
    _ => "many"
})
```

| Pattern | Fits |
|---|---|
| `5`, `"a"`, `'x'`, `true` | exactly this value |
| `1 \| 2` | either |
| `1..=9`, `'a'..='z'` | a range |
| `Circle(r)` | this enum case, and names what is inside |
| `Rect(height: h)` | this enum case, and picks what is inside [by name](#classes--names-for-what-a-case-holds) |
| `(a, b)` | a tuple, and names its parts |
| `x` | anything, and names it |
| `x if x > 3` | anything that also passes the test |
| `_` | anything |

## if let and while let

They run the block only when the pattern fits.

```firefly
Option<int> found = [3, 8, 12].find(x -> x > 5)
if let Some(x) = found { print("found {x}") } else { print("nothing") }

List<int> stack = [1, 2, 3]
while let Some(top) = stack.pop_opt() { write(top, "") }
print()
```

=== loops | Language | Loops | Every kind of loop.
```firefly
for i in 0..3 { write("{i} ") }               // 0 1 2: the end is left out
for i in 1..=3 { write("{i} ") }              // 1 2 3: the end is included
for i in 0..10 step 3 { write("{i} ") }       // 0 3 6 9
for i in 3..0 step -1 { write("{i} ") }       // 3 2 1: counting down
print()

for x in ["a", "b"] { write("{x} ") }         // every element
for i, x in ["a", "b"] { write("{i}={x} ") }  // position and element
print()

Map<string, int> ages = {"Ada": 36, "Bob": 41}
for name, age in ages { print(name, age) }    // key and value

for (left, right) in [(1, "one"), (2, "two")] { print(left, right) }   // unpack tuples

int n = 3
while n > 0 { n -= 1 }                        // as long as it is true
print(n)
```

| Loop | Use it for |
|---|---|
| `for i in a..b` | counting; `b` is left out |
| `for i in a..=b` | counting; `b` is included |
| `for i in a..b step n` | counting in steps; `n` must be a plain number, and may be negative |
| `for x in xs` | lists, arrays, strings and sets |
| `for i, x in xs` | the same, with the position |
| `for k, v in map` | the entries of a map, in the order they were added |
| `for (a, b) in pairs` | lists of tuples |
| `while cond` | repeating while something is true |
| `while let Some(x) = next()` | repeating until there is nothing left |
| `while true` | repeating until `break` |
| `xs.each(x -> ...)` | calling a function for every element |
| `parallel_for(a, b, i -> ...)` | counting on all processor cores at once |
| `for x in numbers()` | the values of an [iterator](#functions--iterators), one at a time |

Your own types work in a `for` loop when they have a method `iterator()` or `to_list()`. There is no `do ... while` and no `for (int i = 0; ...)`.

## Leaving a loop early

`break` ends the loop. `continue` skips to the next round. Give a loop a name to leave an outer loop from inside.

```firefly
outer: for i in 1..10 {
    for j in 1..10 {
        if j == i { continue outer }
        if i * j == 42 {
            print("{i} x {j}")
            break outer
        }
    }
}
```

=== functions | Language | Functions | Every way to write and call a function.
```firefly
int add(int a, int b) { return a + b }            // return type, name, parameters
void greet(string name) { print("Hi, {name}") }   // void: returns nothing
int power(int x, int n = 2) { return x ** n }     // n has a default
int total(int... xs) {                            // any number of values
    int sum = 0
    for x in xs { sum += x }
    return sum
}
(int, int) min_max(List<int> xs) {                // returns two values
    List<int> s = xs.sorted()
    return (s[0], s[s.len() - 1])
}

print(add(2, 3), power(5), power(2, n: 8), total(1, 2, 3))
greet("Ada")
var (lo, hi) = min_max([4, 9, 2])
print(lo, hi)
```

| Kind | Example |
|---|---|
| Named arguments | `power(2, n: 8)` |
| Default values | `int power(int x, int n = 2)` |
| Any number of arguments | `int total(int... xs)` |
| Several results | `(int, int) min_max(...)`, then `var (lo, hi) = ...` |
| Generic | `T first<T>(List<T> xs)`. See [Generics](#generics). |
| May throw | `int parse(string s) throws`. See [Errors](#errors). |
| Gives many values | `Iterator<int> evens()` with `yield`. See [Iterators](#functions--iterators). |
| Runs in the background | `async int load()`. See [Concurrency](#concurrency). |
| From a C library | `extern float cbrt(float x)`. See [C libraries](#c-interop). |
| Only for this file | `private int helper()` |
| Belongs to a class | [methods](#classes) and `static` methods |

## Small functions in place

`x -> x * 2` is a function without a name, also called a lambda. It can use the variables around it.

```firefly
List<int> nums = [1, 2, 3, 4, 5, 6]
print(nums.filter(n -> n % 2 == 0).map(n -> n * n))
print(nums.fold(0, (total, n) -> total + n))

int count = 0
fn() -> void tick = () -> { count += 1 }     // a block body for several statements
tick()
tick()
print(count)

fn(int) -> int adder(int by) { return x -> x + by }
print(adder(10)(5))
```

Give the parameters types when Firefly cannot work them out: `var join = (string a, string b) -> a + b`.

A function can also be passed by its name: `nums.map(double)`.

## Iterators

A function with `yield` gives its values one at a time. It runs only when the next value is asked for, so it can go on forever and needs no memory for the values.

```firefly
Iterator<int> evens(int from) {
    int n = from
    while true { yield n; n += 2 }
}
for n in evens(10) {
    if n > 14 { break }
    write(n, "")
}
print()
print(evens(0).map(n -> n * n).filter(n -> n > 10).take(3).to_list())
```

A class works in a `for` loop when it has a method `iterator()`, or implements `Iterator<T>` with `has_next()` and `next()`.

## Overloading

Functions may share a name when their parameters differ. Firefly picks the version that fits best.

```firefly
string describe(int x) { return "whole number {x}" }
string describe(float x, string unit = "") { return "decimal {x}{unit}" }
print(describe(3))
print(describe(2.5, unit: "m"))
```

=== classes | Language | Classes | Every kind of type you can define.
| Kind | Use it for | Compared by |
|---|---|---|
| `class` | things with identity and behaviour | being the same object |
| `abstract class` | a base that is never created itself | |
| `data class` | plain bundles of data | their contents |
| `value class` | small, very fast values such as vectors | their contents |
| `interface` | what a class promises to do | |
| `enum` | one of a fixed set of cases | the case and its contents |

Data classes and enums are shared, like classes: two variables can hold the same object. Only a value class is copied.

Create objects by calling the class: `Player("Ada")`. There is no `new`.

## class

```firefly
class Player {
    string name                     // fields
    int health = 100
    static int count = 0            // one for the whole class
    private int secret = 7          // only usable inside the class

    Player(string name) {           // constructor
        this.name = name
        count += 1
    }
    Player() { this("Guest") }      // another constructor, using the first

    void hit(int damage) {          // method
        health -= damage
        if health <= 0 { print("{name} is out") }
    }
    static Player pro() { return Player("Pro") }   // called on the class
}

Player p = Player("Ada")
p.hit(30)
print(p.name, p.health, Player().name, Player.pro().name, Player.count)
```

## Inheritance

```firefly
abstract class Animal {
    string name
    Animal(string name) { this.name = name }
    abstract string sound()                                  // every animal must have one
    string speak() { return "{name} says {sound()}" }
}
class Dog extends Animal {
    Dog(string name) { super(name) }                         // runs the parent's constructor
    override string sound() { return "woof" }
}
class Puppy extends Dog {
    Puppy(string name) { super(name) }
    override string sound() { return super.sound() + "!" }   // uses the parent's version
}

List<Animal> animals = [Dog("Rex"), Puppy("Bo")]
for a in animals { print(a.speak()) }
Animal first = animals[1]
print(first is Dog, first is Puppy)
Dog d = first as Dog                                         // a checked cast
print(d.name)
```

| Word | Meaning |
|---|---|
| `public` | usable everywhere (this is the default) |
| `protected` | usable in the class and its subclasses |
| `private` | usable only in the class |
| `static` | belongs to the class, not to one object |
| `abstract` | must be filled in by a subclass |
| `final` | a class that cannot be extended, or a method that cannot be overridden |
| `override` | replaces a method of the parent |
| `this`, `super` | the object itself, its parent class |

Inside a class, its static methods can be called by their bare name.

## interface

A class can extend one class and implement any number of interfaces. An interface can bring default methods.

```firefly
interface Shape {
    float area()
    string describe() { return "a shape of {area():.1}" }    // a default
}
interface Named { string name() }

class Square implements Shape, Named {
    float side
    Square(float side) { this.side = side }
    float area() { return side * side }
    string name() { return "square" }
}
Shape s = Square(3.0)
print(s.describe())
if s is Named { print((s as Named).name()) }
```

Data classes and value classes can implement interfaces too. They cannot extend a class or be extended.

```firefly
interface HasArea { float area() }
data class Rect implements HasArea {
    float w, float h
    float area() { return w * h }
}
value class Disc implements HasArea {
    float r
    float area() { return PI * r ** 2 }
}
List<HasArea> shapes = [Rect(2.0, 3.0), Disc(1.0)]
for s in shapes { print("{s.area():.2}") }
```

## data class

The fields are the constructor. Printing, `==` and copying to JSON work without extra code.

```firefly
data class Point {
    float x, float y
    float length() { return sqrt(x * x + y * y) }
}
Point p = Point(3.0, 4.0)
print(p, p.length(), p == Point(3.0, 4.0))
print(Point(x: 1.0, y: 2.0), p.with(y: 0.0))

data class Host { string name, int port = 8080 }     // a field with a default
print(Host("example.com"), Host("example.com", port: 443))
```

`p.with(y: 0.0)` is a copy with that field changed.

## value class

A value class is copied when it is assigned or passed on. It is stored inside arrays, lists and objects without a separate object, so maths with it is very fast.

```firefly
value class Pixel { u8 r, u8 g, u8 b }
Pixel a = Pixel(255, 0, 0)
Pixel b = a                         // a copy
b.g = 128
print(a, b)
Pixel[] row = new Pixel[4]
row[1].r = 9
print(row[1])
```

- A method gets a copy, so it cannot change the object: return a new value instead.
- `list[i].x = 1` would change a copy and is an error. Read the element, change it, and put it back.
- A value class can have at most 31 number fields and cannot contain itself.

[Vec2, Vec3, Quat, Mat4 and Color](#lib-math3d) are ready to use.

## enum

Each case can carry its own values.

```firefly
enum Message { Quit, Move(int, int), Say(string) }

string show(Message m) {
    return match m {
        Quit => "bye",
        Move(x, y) => "move to {x},{y}",
        Say(text) => "say {text}"
    }
}
print(show(Move(3, 4)), show(Message.Quit), Say("hi"))
```

Write `Message.Quit` when two enums share the name of a case. The name alone means the enum of the same file; when only imported files have it, and several do, it is an error that names them. An enum can have methods, static methods and interfaces, like a class:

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
print(s.area(), s is Shape.Rect)
```

### Names for what a case holds

What a case holds can have names: all of it, or nothing. Then you can give and match it by name, in any order. A pattern with names may leave some out.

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
```

A name that every case has, with the same type, can be read without a `match`, like `n.line` here. It can be read, but not changed. The names make no difference for `print`, JSON and comparing.

=== collections | Language | Collections | Lists, arrays, maps, sets and tuples in use.
## List

```firefly
List<int> xs = [5, 3, 8]
xs.push(1)                        // add at the end
xs.insert(0, 9)                   // add at a position
xs[1] = 50                        // change
int last = xs.pop()               // take the last one
print(xs, last, xs.len(), xs[0])
print(xs[1..3], xs[-1..])         // parts; negative counts from the end
xs.sort()
print(xs, xs.contains(8), xs.index_of(50))
print(xs.map(x -> x * 2), xs.filter(x -> x > 8), xs.sum())
```

Lists of objects can be sorted, grouped and added up in one line:

```firefly
data class Sale { string city, int amount }
List<Sale> sales = [Sale("Oslo", 3), Sale("Rome", 1), Sale("Oslo", 2)]
print(sales.sum_by(s -> s.amount), sales.count_by(s -> s.city))
print(sales.group_by(s -> s.city)["Oslo"].len())
print(sales.sorted_by_key(s -> (s.city, s.amount)).map(s -> s.amount))
print([1, 2, 3, 4, 5].windows(2), [1, 2, 3, 4, 5].chunks(2))
```

## Array

An array has a fixed length and stores small types compactly: a `u8[]` uses 1 byte per element, while a `List` uses 8 bytes for any type.

```firefly
int[] a = [3, 1, 2]
float[] zeros = new float[4]
a.sort()
print(a, a.len(), zeros)
print(a.to_list(), [1, 2].to_array())
print(a.filter(x -> x > 1), a.reversed(), a.first(), a.sum())
```

Arrays have the same methods as lists, except those that change the length, such as `push`.

## Map

```firefly
Map<string, int> stock = {"apple": 3, "pear": 5}
stock["fig"] = 1
stock.add("apple")                                  // count one more
stock.update("pear", 0, n -> n * 2)                 // 0 if it is missing
stock.remove("fig")
print(stock["apple"], stock.has("fig"), stock.get_or("fig", 0))
stock.remove("pear")
print(stock, stock.keys(), stock.values())
if let Some(n) = stock.find("apple") { print("have {n}") }
```

Reading a missing key with `stock["fig"]` is a `KeyError`. Use `has`, `find` or `get_or` when you are not sure. A map keeps the order in which keys were added. A key can be anything that `==` compares: text, whole numbers, tuples, data classes, enums, and objects with `equals` and `hash`.

## Set

```firefly
Set<string> a = {"red", "green", "red"}
print(a, a.len(), a.has("red"), a.union({"blue"}))
```

## Bytes

`Bytes` is a row of bytes that grows, for file formats, network protocols and anything else that is no text.

```firefly
Bytes b = Bytes()
b.append_text("FFX1")
b.put_u16(300)                        // two bytes, the lowest first
b.put_u32(0xCAFE, big: true)          // four bytes, the highest first
b.put_f64(1.5)
print(b.len(), b[0], b.slice(4, 10))
print(b.get_u16(4), b.get_u32(6, big: true), b.get_f64(10), b.to_text(0, 4))
b.set_u16(4, 7)                       // write over what is there
print(b.get_u16(4), b.find(Bytes.from_text("X1")))
```

`put_`, `get_` and `set_` exist for `u8 i8 u16 i16 u32 i32 u64 i64 f32 f64`. One byte is an `int` from 0 to 255. A number that does not fit and a position outside of the bytes are errors. All methods are under [Bytes](#lib-bytes).

## Tuple

```firefly
(string, int) person = ("Ada", 36)
print(person.0, person.1)
var (name, age) = person
print(name, age)
```

Every method is listed under [Text, lists and maps](#lib-core) and [More collections](#lib-collections), with the double-ended `Deque`, `PriorityQueue` and `SortedMap`.

=== generics | Language | Generics | Code that works for many types.
```firefly
T first_or<T>(List<T> xs, T fallback) {
    return if xs.is_empty() { fallback } else { xs[0] }
}
class Box<T> {
    T item
    Box(T item) { this.item = item }
    Box<U> map<U>(fn(T) -> U f) { return Box<U>(f(item)) }
}
print(first_or([4, 5], 0), first_or(List<string>(), "none"))
print(Box<int>(20).map(n -> "number {n}").item)
```

## Limits on the type

`T extends X` accepts only types that fit `X`. Join several with `&`.

```firefly
T total<T extends Number>(List<T> xs) {
    T sum = 0
    for x in xs { sum = sum + x }
    return sum
}
interface Named { string name() }
class City implements Named {
    string label
    City(string l) { label = l }
    string name() { return label }
}
string list_names<T extends Named>(List<T> xs) { return xs.map(x -> x.name()).join(", ") }
print(total([1, 2, 3]), total([0.5, 0.25]))
print(list_names([City("Oslo"), City("Lima")]))
```

| Limit | Accepts |
|---|---|
| `Number` | all number types, also with units |
| `Integer` | `int` and the sized whole numbers |
| `Ordered` | everything that can be compared with `<` |
| an interface or class | types that implement or extend it |

A static field whose type uses `T` exists once per version of the class: `Box<int>` and `Box<string>` each have their own.

## Functions that nothing calls

A generic function is compiled for the types that it is called with. `firefly check` and the editor also try one that nothing calls yet, and warn about what is wrong with it for every type. A mistake that depends on the type only shows once there is a call. The warnings will be errors in Firefly 3.0.

=== null-safety | Language | Null safety | Firefly makes you handle "nothing" before it can crash.
`Player` is always an object. `Player?` may also be `null`, and Firefly refuses to compile code that uses it without checking. The same goes for every other type: `int?`, `string?`, `Color?`.

```firefly
class Player {
    string name
    Player? rival
    Player(string n) { name = n }
}
Player ada = Player("Ada")
Player? nobody = null
ada.rival = Player("Bob")

print(ada.rival?.name ?? "no rival")      // safe access with a default
print(nobody?.name ?? "nobody")
if ada.rival != null { print("has a rival") }
Player? r = ada.rival
if r != null { print(r.name) }            // checked, so it can be used
if let x = ada.rival { print(x.name) }    // the same in one step
print(r!!.name)                           // "I am sure": a runtime error if it is null
```

| Write | Meaning |
|---|---|
| `T?` | may be `null` |
| `a?.b` | `b`, or `null` when `a` is null |
| `a ?? b` | `a`, or `b` when `a` is null or `None` |
| `a!!` | `a`; a runtime error when it is null |
| `if let x = a { }` | runs only when `a` is not null |

- After a check such as `if x != null`, a local variable counts as safe. Fields do not: copy them to a variable first.
- A field that may not be null must get a value in every constructor.
- For objects and lists, `T?` costs nothing. An `int?`, `string?` or value class that may be null takes a small extra piece of memory.

## Numbers and text that may be missing

```firefly
data class User { string name, int? age }
User ada = User("Ada", 36)
User bob = User("Bob", null)
print(ada.age ?? 0, bob.age ?? 0, bob.age == null)

int? n = parse_int("42")                  // an Option turns into an int?
if n != null { print(n + 1) }
print(parse_int("oops") ?? -1)

User? nobody = null
print(nobody?.age, nobody?.name ?? "nobody")
```

=== errors | Language | Errors | Exceptions, runtime errors, and values that may be missing.
Exceptions are the one way Firefly reports that something failed, in your code and in the library.

## Exceptions

```firefly
class TooYoung extends ValueError { TooYoung(string m) { super(m) } }

int check_age(string text) throws {              // `throws`: this function can fail
    int age = text.to_int()
    if age < 18 { throw TooYoung("{age} is too young") }
    return age
}

for text in ["20", "7", "abc"] {
    try {
        int age = check_age(text)
        print("ok", age)
    } catch (TooYoung e) {                       // one kind
        print("no:", e.message)
    } catch e {                                  // everything else
        print(e.name(), e.message)
    } finally {
        print("checked {text}")                  // always runs
    }
}
```

- A function that can throw is marked `throws`. Calling it needs a `try`, or a caller that is also marked `throws`. Code at the top level may call it directly.
- `catch (ValueError | IOError e)` takes either of two kinds.
- The built-in kinds are listed under [Exceptions](#lib-exceptions). Extend one to make your own.
- An exception that nothing catches ends the program and shows where it was thrown.

## In one line

```firefly
int size(string s) throws {
    if s == "" { throw ValueError("empty") }
    return s.len()
}
print(try size("") ?? -1, try size("abc") ?? -1)       // another value when it throws

match attempt(() -> size("")) {                        // the value or the error, to look at
    Ok(n) => print(n),
    Err(e) => print("failed:", e)
}

Map<string, int> ages = {"Ada": 36}
int age(string name) throws { return ages.find(name) ?? throw KeyError("nobody called {name}") }
try { age("Bob") } catch (KeyError e) { print(e.message) }
```

## Cleaning up

`using` calls `close()` at the end of the block, and `defer` runs a line there. Both also happen after an error or a `return`. The last one runs first.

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
```

## Option and Result

For answers that are missing as a normal part of the work, a value is handier than an exception.

```firefly
Option<int> a = parse_int("42")
print(a, parse_int("x"), a.unwrap_or(0))

Result<int, string> half(int n) {
    if n % 2 != 0 { return Err("{n} is odd") }
    return Ok(n / 2)
}
Result<int, string> quarter(int n) {
    int h = half(n)?                 // on Err, return it from here
    return half(h)
}
print(quarter(12), quarter(6))
```

## Runtime errors

Some mistakes only show while the program runs. They need no `throws`, and any `try` around them can catch them.

```firefly
List<int> xs = [1, 2, 3]
Map<string, int> ages = {}
int zero = 0
try { print(xs[5]) } catch (IndexError e) { print("index:", e.message) }
try { print(ages["Ada"]) } catch (KeyError e) { print("key:", e.message) }
try { print(1 / zero) } catch (RuntimeError e) { print("other:", e.message) }
try { panic("my own") } catch e { print(e.name(), e.message) }
```

| Mistake | Class |
|---|---|
| a position outside a list, array or string | `IndexError` |
| a missing map key | `KeyError` |
| dividing an `int` by zero, a whole number that grows too large, a wrong cast, `!!` on null, `unwrap()` on nothing, `panic(...)` | `RuntimeError` |

`catch e` takes these too. If you only expect one kind of error, name it: `catch (IOError e)`.

Running out of memory, endless recursion and a deadlock end the program and cannot be caught.

An error that nothing catches ends the program. The message shows the line and the calls that led there:

```text
runtime error (line 12): index 5 is out of bounds for length 3
  at boom (app.ffx:12)
  at middle (app.ffx:15)
  at main (app.ffx:19)
```

Messages from the compiler are explained under [Error codes](#error-codes).

=== concurrency | Language | Concurrency | Doing several things at the same time.
Threads run on all processor cores.

```firefly
var worker = spawn(() -> { return 6 * 7 })     // runs on another thread
print(worker.join())                           // wait for the result

async int slow_double(int n) {                 // an async function starts a thread
    sleep_ms(10)
    return n * 2
}
print(await slow_double(21))

print(parallel_map([1, 2, 3], x -> x * x))     // on all cores, order kept
```

## Light tasks

A thread costs the system something. A light task costs a few kilobytes, so there can be 100,000 of them. Use them for work that mostly waits: connections, timers, other programs.

```firefly
List<LightTask<int>> tasks = []
for i in 0..1000 { tasks.push(spawn_light(() -> { sleep_ms(5); return i })) }
print(tasks.map(t -> t.join()).sum())
```

## Passing values between threads

```firefly
Channel<int> ch = Channel.bounded(4)
go(() -> {
    for i in 1..=5 { ch.send(i * i) }
    ch.close()
})
while let Some(x) = ch.recv() { write(x, "") }
print()
```

`select` waits for several channels and takes whatever is ready first:

```firefly
Channel<int> numbers = Channel<int>()
Channel<string> names = Channel<string>()
go_light(() -> { numbers.send(42); names.send("Ada") })
int got = 0
while got < 2 {
    select {
        int n from numbers => { got += 1; numbers.close() }
        name from names => { got += 1; names.close() }
        after 5000 => throw StateError("nothing came")
    }
}
print("both arrived")
```

`after 5000` runs when nothing came for 5 seconds, `else` when nothing is ready now, and `closed` when every channel is closed.

## Sharing data

Data that several threads use, and that at least one of them changes, needs a lock. **The compiler checks this** and refuses the program otherwise. That goes for variables, fields, lists, maps and objects. A server answers many visitors at once, so it goes for the handlers of a server as well:

```firefly norun
List<string> names = []
Server app = Server()
app.get("/join", req -> {
    names.push(req.query["name"])      // wrong: two visitors may do this at the same time
    return Response.text("welcome")
})
app.listen(8080)
```

```text
error[E0050]: 'names' is changed here while several threads can run this line
at the same time; hold a Mutex, or give each thread its own data
 --> app.ffx:4:5
  |
4 |     names.push(req.query["name"])
  |     ^
```

Use an `Atomic` for a number and a `Mutex` for everything else:

```firefly
List<int> shared = List<int>()
Mutex lock = Mutex()
Atomic hits = Atomic(0)
List<Thread<bool>> jobs = List<Thread<bool>>()
for i in 0..4 {
    jobs.push(go(() -> {
        with_lock(lock, () -> { shared.push(i) })
        hits.add(1)
    }))
}
join_all(jobs)
print(shared.sorted(), hits.get())
```

After `join_all` the threads are done, so the last line needs no lock.

Often no lock is needed at all. Give each thread its own place in an array, or its own data, and let it hand back a result:

```firefly
int[] squares = new int[10]
parallel_for(0, 10, i -> { squares[i] = i * i })     // each has a place of its own
print(squares[9])

Thread<int> left = spawn(() -> [1, 2, 3].sum())      // each hands back a result
Thread<int> right = spawn(() -> [4, 5, 6].sum())
print(left.join() + right.join())
```

- Data that no thread changes any more can be read by all of them without a lock.
- What is sent through a `Channel` belongs to the receiver. The sender must not change it afterwards.
- When the compiler can't see that something is safe, it refuses. If you know better, put the line into `unsafe { }`.

Code that never runs is looked at too, such as a handler of a server that does not `listen` yet, or a function that nobody calls. What is wrong there is a warning for now, and will be an error in Firefly 3.0.

**The check is not a proof.** It takes two different indexes to be two different places, so `out[i]` and `out[j]` in two threads are accepted even if `i` and `j` are the same number by mistake. It does not look into `unsafe` and `extern` code, and the interactive session does not check at all. A running program still notices most cases where two threads change one list or map at once, and stops with an error.

| Tool | For |
|---|---|
| `spawn(f)` | running a function that returns something |
| `go(f)` | running a function that returns nothing |
| `spawn_light(f)`, `go_light(f)` | the same as light tasks, for thousands of them |
| `async` / `await` | writing the same as ordinary functions |
| `parallel_for`, `parallel_map` | splitting a loop over all cores |
| `Channel`, `select` | sending values from one thread to another |
| `Mutex`, `with_lock` | one thread at a time |
| `RwLock` | many readers or one writer |
| `Atomic` | a shared counter |
| `Condition`, `WaitGroup` | waiting for something to happen |

Each `async` call is one thread of the operating system. Threads and light tasks do not work in the browser or in [cross-compiled](#cross-compiling) programs. All of these are listed under [Text, lists and maps](#lib-core).

=== modules | Language | Modules and projects | Splitting a program over files and using packages.
Every `.ffx` file is a module, named after its path: `src/shop/cart.ffx` is `shop.cart`.

```firefly norun
import shop.cart                      // cart.total(c), cart.Item
import shop.cart as basket            // basket.Item
import shop.cart.{Cart, Item}         // these names directly
import shop.cart.{Item as Product}    // under another name
import shop.cart.*                    // everything, directly
import "lib/util"                     // by file path, everything directly

private float helper(float x) { return x }   // hidden from other files
```

- Everything in a file is public unless it is marked `private`.
- The standard library needs no import.
- Files may import each other in both directions.
- An imported file may contain only definitions, no loose statements.

If two `.*` imports bring in the same name and you use it, Firefly tells you which modules clash. Import the one you mean by name.

## Projects

```text
firefly new myapp           make a project
cd myapp
firefly run                 run it
firefly test                run the tests in tests/
firefly build -o myapp      make an executable
```

`firefly.toml` describes the project:

```toml
[package]
name = "myapp"
main = "src/main.ffx"
```

## Packages

```text
firefly add money                                     from the public package list
firefly add tools ../tools                            a folder on this computer
firefly add tools git:https://host/tools.git#v1.2     a git repository, at a tag, branch or commit
```

`firefly.toml` says which versions you accept, and `firefly.lock` records exactly what was chosen, so every computer gets the same code. Before a package is installed, `firefly add` shows [what it can reach](#packages--what-a-package-can-reach): files, the network, other programs. More in [Packages](#packages).

=== units | Language | Units of measure | Metres stay metres. Mistakes are found before the program runs.
```firefly
float<m> distance = 100 m
float<s> time = 9.58 s
float<m/s> speed = distance / time
print(speed.show(km/hour))
print(distance.to(km), 5 km + 300 m)
float<K> room = 20 degC
print(room.to(degF))
```

`distance + time` is a compile error. Values are stored in base units, so `5 km` prints as `5000.0 m`; use `.to(km)` for the number or `.show(km)` for text. Units cost nothing while the program runs.

## Your own units

```firefly
unit px                       // a new kind of quantity
unit em = 16 px               // in terms of another
float<px> width = 20 em
print(width)
```

## Units that are built in

@@units@@

=== autodiff | Language | Automatic differentiation | Exact derivatives of ordinary functions.
Firefly can work out how fast a function changes, exactly. That is the basis of physics simulation, optimisation and machine learning.

```firefly
print(diff(x -> x ** 3, 2.0))                                      // slope at 2
print(diff2(x -> x ** 3, 2.0))                                     // second derivative
print(gradient(v -> v[0] * v[1] + v[2] ** 2, [1.0, 2.0, 3.0]))      // one slope per input
print(hessian(v -> v[0] * v[0] * v[1], [1.0, 2.0]))
print(newton(x -> x * x - 2.0, 1.0, 50))                           // solves f(x) = 0
```

Use `diff` for one input and `gradient` for many. Run one `gradient` at a time, not from several threads. All functions are under [Automatic differentiation](#lib-autodiff).

=== reflection | Language | Reflection and macros | Looking at types while running, and writing code that writes code.
## Reflection

```firefly
class Circle {
    float r = 2.0
    float area() { return PI * r * r }
}
Circle c = Circle()
print(type_name(c), fields(c), methods(c), is_instance(c, "Circle"))
print(field_value(c, "r"), debug(c))
set_field(c, "r", 5.0)
float r = get_field(c, "r")
print(r, c.to_map())
```

| Function | Gives |
|---|---|
| `type_name(x)` | the name of its class |
| `fields(x)` | the names of its fields |
| `methods(x)` | the names of its methods |
| `field_value(x, "r")` | a field as text |
| `get_field(x, "r")` | a field with its real type |
| `set_field(x, "r", v)` | changes a field |
| `is_instance(x, "Circle")` | is it this class, by name? |
| `debug(x)` | all fields as text |
| `x.to_map()` | all fields as a map of text |

## Macros

A macro is replaced by its body before the program is compiled. Names declared inside it never clash with yours.

```firefly
macro square(x) => x * x
macro swap(a, b) { var t = a; a = b; b = t }
int p = 3
int q = 4
swap(p, q)
print(square(5), p, q)
```

`macro log(args...)` takes any number of arguments. `$line` and `$file` give the place where the macro is used. Parameters are not filled in inside `"{...}"`.

=== c-interop | Language | C libraries and raw memory | Calling C code, and working below the safety net.
## Calling C

```firefly
link "m"                                  // the C maths library
extern float cbrt(float x)
extern int strlen(string s)
extern i32 abs32(i32 x) = "abs"           // another name in C
print(cbrt(27.0), strlen("hello"), abs32(-4))
```

| Firefly | C |
|---|---|
| `int` / `i32` / `u64` | `int64_t` / `int` / `size_t` |
| `float` / `f32` | `double` / `float` |
| `bool`, `char` | `_Bool`, a character |
| `string` | a temporary `const char*`; copied when returned |
| `Option<string>` as a result | a `const char*` that may be NULL |
| `ptr` | `void*` |
| `extern struct` | a pointer to a C struct; fields are copied back afterwards |
| `fn(...)` as a parameter | a function pointer to a top-level function |
| `...` as the last parameter | a variadic function; needs a C compiler |

`link "name"` links a system library, and `link "lib/libfoo.a"` or `.so` links a file. Structs cannot be passed by value, and lambdas cannot be used as C callbacks.

## Raw memory

`unsafe` switches off the safety checks for a block. A mistake here can crash the program.

```firefly
unsafe {
    ptr p = alloc(64)
    store_int(p, 0, 42)
    print(load_int(p, 0))
}
```

All functions for raw memory are under [Built-in functions](#lib-builtins).

## Machine code made while the program runs

For a compiler of your own, an emulator or a pattern matcher: fill a [`Bytes`](#collections--bytes) with machine code, and call it. The code below is for x86-64 processors, on Linux and macOS.

```firefly
Bytes code = Bytes()
for b in [0x48, 0x8D, 0x04, 0x37, 0xC3] { code.push(b) }    // lea rax, [rdi + rsi]; ret
unsafe {
    ptr add = make_code(code)
    print(call_code(add, 40, 2))
    free_code(add)
}
```

- `make_code` copies the code into memory of its own, which can then run but no longer be written. `free_code` gives it back.
- `call_code(p, ...)` takes up to eight whole numbers, `bool`, `char` or `ptr`, and gives the `int` that the code returns. For a `float`, pass `x.to_bits()`.
- `cpu_arch()` and `os_name()` say what to generate. A mistake in the code can crash the program.
- It does not work in the browser, and a program with [limits](#security--limits-for-a-program) needs `--allow-unsafe`.

## Assembly

`asm`, `asm_int` and `asm_float` put machine instructions in the program. They need a C compiler and only work on the processor they are written for.

```firefly
int r = asm_int("lea (%1,%2), %0", 40, 2, out: "=r", inputs: "r,r")
print(r)
```

=== old-syntax | Language | Older syntax | What earlier versions wrote, and what it is now.
`firefly upgrade .` rewrites the code in the current folder for you, also inside Markdown files, and `firefly upgrade --check .` only lists what would change. What it cannot convert is a compile error that says what to write.

## Before 2.0

`firefly upgrade` can't convert these, because only you know which data belongs together. The compiler shows both places. More under [Sharing data](#concurrency--sharing-data).

| Before | Now |
|---|---|
| `int visits = 0`, and `visits += 1` in a thread | `Atomic visits = Atomic(0)`, and `visits.add(1)` |
| `go(() -> { names.push(name) })` | `go(() -> { with_lock(lock, () -> { names.push(name) }) })`, and the same lock wherever `names` is used |
| `go(() -> { total += count(part) })` | `Thread<int> t = spawn(() -> count(part))`, then `total += t.join()` |

## Before 1.0

| Before | Now |
|---|---|
| `trait Named { ... }` | `interface Named { ... }` |
| `Color::Red`, `u8::MAX`, `Channel::bounded(4)` | `Color.Red`, `u8.MAX`, `Channel.bounded(4)` |
| `s.upper()`, `s.lower()` | `s.to_upper()`, `s.to_lower()` |
| `json_parse(s)`, `csv_parse(s)` | `parse_json(s)`, `parse_csv(s)` |
| `json.as_str()` | `json.as_string()` |
| `rand()`, `seed(n)` | `random_float()`, `random_seed(n)` |
| `read_file(p).unwrap()` | `read_file(p)`, which throws |
| `Pg` | `Db` |

## Before 0.6

| Before | Now |
|---|---|
| `new Point(1, 2)` | `Point(1, 2)` |
| `struct Point { ... }` | `data class Point { ... }` |
| `value struct Vec { ... }` | `value class Vec { ... }` |
| `impl Point { float len(self) { ... } }` | the method inside the class body, without `self` |
| `Point::origin()` declared without `self` | a `static` method |
| `T: Shape` as a limit | `T extends Shape` |
| files ending in `.firefly` (before 0.4.1) | files ending in `.ffx` |
| bundles ending in `.ffx` (before 0.4.1) | bundles ending in `.ffb` |

`new` is still the way to create an empty array: `new int[100]`.
