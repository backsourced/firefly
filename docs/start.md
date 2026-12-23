# First steps

This page takes you from nothing to a small program with tests. It takes about half an hour. If you
already know Java, C# or Python, [the comparison](coming-from.md) may be quicker.

## Install

Linux and Mac, in a terminal:

```
curl -fsSL https://raw.githubusercontent.com/backsourced/firefly/main/packaging/install.sh | sh
```

Windows, in PowerShell:

```
irm https://raw.githubusercontent.com/backsourced/firefly/main/packaging/install.ps1 | iex
```

Open a new terminal and type `firefly --version`. For VS Code, install the extension from the
[latest release](https://github.com/backsourced/firefly/releases/latest): it marks mistakes as you type,
completes names and renames things safely.

## The first program

Put this in a file `hello.ffx`:

```firefly
string name = "world"
print("Hello, {name}!")
for i in 1..=3 { print(i, i * i) }
// prints:
// Hello, world!
// 1 1
// 2 4
// 3 9
```

Run it with `firefly run hello.ffx`. There is no `main` and no class around it: the statements of the file
are the program. The type comes before the name, and `{...}` in a text puts a value in.

`firefly run` compiles in memory. `firefly build hello.ffx -o hello` makes a program file that runs without
Firefly.

## Values, lists and maps

```firefly
int apples = 3
float price = 0.5
var total = apples * price                  // `var`: the compiler works out the type
print("{total:.2}")

List<string> names = ["Ada", "Grace"]
names.push("Linus")
print(names.len(), names[0], names.map(n -> n.to_upper()))

Map<string, int> ages = {"Ada": 36}
ages["Grace"] = 45
for name, age in ages { print(name, "is", age) }
print(ages.get_or("Linus", 0))
// prints:
// 1.50
// 3 Ada ["ADA", "GRACE", "LINUS"]
// Ada is 36
// Grace is 45
// 0
```

A mistake in a type is found before the program runs:

```
error[E0004]: expected int, found string
 --> hello.ffx:1:14
```

`firefly explain E0004` shows a wrong and a right example for that error.

## Functions and decisions

```firefly
string grade(int points) {
    return match points {
        90..=100 => "very good",
        50..90 => "passed",
        _ => "try again"
    }
}
bool even(int n) { return n % 2 == 0 }

for p in [95, 60, 10] {
    if even(p) { print(p, "is even,", grade(p)) } else { print(p, "is odd,", grade(p)) }
}
// prints:
// 95 is odd, very good
// 60 is even, passed
// 10 is even, try again
```

## Your own types

A `data class` is a bundle of values. A `class` is an object with a life of its own.

```firefly
data class Task { string title, bool done = false }

class TaskList {
    private List<Task> tasks = []

    void add(string title) throws {
        if title.trim() == "" { throw ValueError("a task needs a title") }
        tasks.push(Task(title))
    }
    void finish(int number) throws {
        if number < 1 || number > tasks.len() { throw IndexError("there is no task {number}") }
        tasks[number - 1].done = true
    }
    List<Task> open() { return tasks.filter(t -> !t.done) }
}

TaskList list = TaskList()
list.add("write code")
list.add("test it")
list.finish(1)
print(list.open())
try { list.finish(9) } catch (IndexError e) { print("problem:", e.message) }
// prints:
// [Task { title: "test it", done: false }]
// problem: there is no task 9
```

A method that can fail says `throws`, and whoever calls it decides what to do. That can't be forgotten: the
compiler complains if a method neither catches nor says `throws`.

## A project with tests

```
firefly new tasks
cd tasks
firefly run
firefly test
```

`src/main.ffx` is the program, `src/lib.ffx` holds code that others can import, and `tests/` the tests.
Put `Task` and `TaskList` in `src/list.ffx`, and this in `tests/list.ffx`:

```
import list.*

test "finished tasks are not open" {
    TaskList l = TaskList()
    l.add("a")
    l.add("b")
    l.finish(1)
    assert_eq(l.open().len(), 1)
}

test "an empty title is refused" {
    assert_throws(() -> TaskList().add(" "), "needs a title")
}
```

`firefly watch test` runs them again each time you save. `firefly fmt src` puts the code in the usual
form, and `firefly lint` points out likely mistakes.

## Where to go next

| You want to make | Read |
| --- | --- |
| a website or a service with a database | [A web service from start to server](web-service.md) |
| a program with windows, or one that also runs in the browser | [ui.md](ui.md) |
| a command-line tool | [library.md](library.md#programs-that-run-in-a-terminal) |
| anything | [language.md](language.md), [library.md](library.md) |
