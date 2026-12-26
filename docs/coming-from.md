# Coming from Java, C# or Python

The same things side by side, and what will surprise you.

## In one table

| | Java | C# | Python | Firefly |
| --- | --- | --- | --- | --- |
| Print | `System.out.println(x);` | `Console.WriteLine(x);` | `print(x)` | `print(x)` |
| Variable | `var n = 1;` | `var n = 1;` | `n = 1` | `int n = 1` or `var n = 1` |
| Value in a text | `"n = " + n` | `$"n = {n}"` | `f"n = {n}"` | `"n = {n}"` |
| List | `new ArrayList<>(List.of(1, 2))` | `new List<int> {1, 2}` | `[1, 2]` | `[1, 2]` |
| Map | `new HashMap<String, Integer>()` | `new Dictionary<string, int>()` | `{"a": 1}` | `{"a": 1}` |
| New object | `new Dog("Rex")` | `new Dog("Rex")` | `Dog("Rex")` | `Dog("Rex")` |
| Data | `record P(int x) {}` | `record P(int X);` | `@dataclass` | `data class P { int x }` |
| Function value | `x -> x * 2` | `x => x * 2` | `lambda x: x * 2` | `x -> x * 2` |
| Filter, map | `xs.stream().filter(...).toList()` | `xs.Where(...).Select(...)` | `[f(x) for x in xs if ...]` | `xs.filter(...).map(...)` |
| Loop | `for (int i = 0; i < n; i++)` | the same | `for i in range(n):` | `for i in 0..n { }` |
| Choice | `c ? a : b` | `c ? a : b` | `a if c else b` | `if c { a } else { b }` |
| No value | `null` (anything) | `string?` | `None` | `string?`, checked |
| Default | `x != null ? x : d` | `x ?? d` | `x or d` | `x ?? d` |
| Close at the end | `try (var f = ...)` | `using var f = ...` | `with ... as f:` | `using File f = ...` |
| Generator | none | `yield return x` | `yield x` | `yield x` |
| Many tasks | virtual threads | `async`/`await` | `asyncio` | `go_light(() -> ...)` |
| Dependencies | Maven, Gradle | NuGet | pip | `firefly add name` |
| Tests | JUnit | xUnit | pytest | `test "name" { }`, `firefly test` |

## What will surprise you

**Coming from any of them**

* Conditions have no round brackets, blocks always have curly ones, and semicolons are optional.
* `if` and `match` give a value: `string s = if n > 0 { "yes" } else { "no" }`.
* Text is counted in characters, not in bytes or UTF-16 units: `"😀".len()` is 1.
* A whole number that gets too large stops the program with an error instead of turning negative. Where
  that is wanted, write `+%`, `-%` or `*%`.
* There is no `++`. Write `i += 1`.

**From Java**

* `==` compares text and data by content. There is no `.equals` to remember.
* `null` is only possible where the type says so (`string?`), and the compiler wants to see a check.
* Exceptions are declared with a bare `throws`, without a list of classes. Bad indexes, division by zero
  and the like need no `throws`.
* Everything is `public` unless marked. A file may hold any number of classes, and functions of its own.
* Generic types keep their types at run time, and `List<int>` holds numbers, not objects.

**From C#**

* There are no properties: use a field, or a method.
* Extension methods, `ref`, `out`, events and LINQ's query form don't exist. Return a tuple or a data class
  instead of `out`; lists have LINQ's usual methods.
* `value class` is C#'s `struct`. `async` functions run on threads; for thousands of waiting tasks use
  light tasks, which need no `await`.

**From Python**

* Types are written and checked before the program runs. A list holds one type of thing.
* Compiled code runs at the speed of C or Rust, so a plain loop over ten million numbers is fine.
* Threads really run at the same time. What they share needs a `Mutex` or an `Atomic`, and the compiler says where one is missing.
* `/` between whole numbers drops the fraction: `7 / 2` is 3. `7 / 2.0` is 3.5.
* Slices look like `xs[1..3]`, and `xs[-1..]` starts at the last one.

## The same program

Count the words of a text and print the most common ones.

```firefly
string text = "the cat and the dog and the bird"
Map<string, int> counts = {}
for word in text.split(" ") { counts.update(word, 0, n -> n + 1) }
var top = counts.items()
top.sort_by_key(pair -> -pair.1)
for (word, n) in top.take(2) { print("{word:<5} {n}") }
// prints:
// the   3
// and   2
```

In Java:

```java
var counts = new HashMap<String, Integer>();
for (var word : text.split(" ")) counts.merge(word, 1, Integer::sum);
counts.entrySet().stream()
    .sorted(Map.Entry.<String, Integer>comparingByValue().reversed())
    .limit(2)
    .forEach(e -> System.out.printf("%-5s %d%n", e.getKey(), e.getValue()));
```

In Python:

```python
from collections import Counter
for word, n in Counter(text.split()).most_common(2):
    print(f"{word:<5} {n}")
```
