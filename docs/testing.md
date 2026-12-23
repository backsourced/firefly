# Tests, benchmarks and profiles

Tests live in `tests/`, or in the file they test, next to the code. `firefly run` and
`firefly build` leave them out; `firefly check` checks them too.

```
import cart.*

Cart cart = Cart()
before { cart = Cart() }          // before every test of this file; `after { }` runs behind each

test "adds up" {
    cart.add(3)
    cart.add(4)
    assert(cart.total() == 7)
}

test "refuses negative prices" {
    Exception e = assert_throws(() -> cart.add(-1), "negative")
    assert(e is ValueError)
}
```

`firefly test` runs all tests of the project, `firefly test tests/cart.ffx` those of one file:

```
tests/cart.ffx
  ok    adds up                  6.50 us
  FAIL  refuses negative prices  34.7 us
        assertion failed: nothing was thrown
        at tests/cart.ffx:13
          13 | Exception e = assert_throws(() -> cart.add(-1), "negative")

1 passed, 1 failed in 31.4 ms
```

A test fails when an `assert` does, when it throws, or when it hits any other error, and the other
tests go on. That is also so when a test ends the whole program or never comes back (after 60
seconds, or what `--timeout` says). What a failing test printed is shown with it.

## What can be checked

| | |
|---|---|
| `assert(a == b)` | any condition; for a comparison, a failure shows both sides |
| `assert(ok, "message")` | with a message of your own |
| `assert_eq(a, b)`, `assert_ne(a, b)` | the same as functions |
| `assert_near(a, b, within)` | two floats differ by at most `within` (`1e-9` if you leave it out) |
| `assert_contains(text, part)` | also for a list and an element |
| `assert_throws(() -> f(), "part")` | the call throws, and the message contains that text; gives you the exception |
| `skip_test("why")` | ends the test; it is listed as skipped |

A test may call functions marked `throws` without a `try`.

## How files are run

Each file is a program of its own, compiled once, and several files run at the same time. The tests
of one file run one after the other in the order they are written, and share its variables. So two
files must not use the same port or the same temporary file; two tests of one file may.

In a `tests/` folder, the file's own statements (`db.exec("create table ...")`) run once, before its
tests. In any other file only its variables are set, because the rest is the program itself.

Functions named `void test_something()` are tests too. A file in `tests/` that has statements but no
tests is run as a program: it passes when it ends without an error and, if there is a file
`NAME.expected`, when it prints exactly that.

## Options

| | |
|---|---|
| `--filter TEXT` | only tests with this text in their name; may be given more than once |
| `--list` | show the names, run nothing |
| `--fail-fast` | stop after the first failure |
| `--timeout SECS`, `--jobs N` | the limit for one test; how many files at the same time |
| `--show-output` | show what passing tests print, too |
| `--coverage` | which lines of the program no test runs |
| `--lcov FILE`, `--junit FILE` | coverage and results in the formats that build servers and editors read |

The exit code is 0 only if nothing failed. `firefly watch test` runs the tests again whenever a file
changes.

```
coverage
  src/cart.ffx    73%  not run: 16, 20-27
  src/main.ffx      -  no test uses this file
  11 of 15 lines ran (73%)
```

Coverage counts lines with statements, in functions that nothing calls too. A generic function
counts only if something in the program uses it.

## Benchmarks

A `bench` block is measured by `firefly bench`, compiled the way `firefly build` does it. Benchmarks
live in `benches/`, or next to the code or the tests.

```
bench "sum of 1000" { keep(sum(1000)) }

bench "sorting 10000 numbers" {
    List<int> xs = numbers(10000)
    measure {                     // only this part is timed and repeated
        var ys = xs.copy()
        ys.sort()
        keep(ys)
    }
}
```

`keep(x)` tells the compiler that the result is needed. Without it, it may leave the work out, and
the benchmark measures nothing.

```
benches/sort.ffx
  sorting 10000 numbers     112 us  ±7%   best 103 us
```

The first number is the median of up to 50 measurements of about 20 ms each, after a warm-up. `±` is
how far they typically lie from it. `firefly bench --save before.txt`, then a change, then
`firefly bench --compare before.txt` says what became faster or slower. A difference no bigger than
the spread is called "about the same".

## Where the time goes

`firefly profile` builds the program as usual, runs it, and looks some hundred times per second where
it is. The program keeps its normal speed.

```
$ firefly profile orders.ffx
The program took 0.887 s. 190 samples:

 itself  in all  function
  42.6%   42.6%  simulate
  13.7%   13.7%  (runtime: map find)
  10.5%   10.5%  (getting memory)
   0.0%   51.7%  count

        line
  25.2%  orders.ffx:5  b.v += (0.5 - b.x) * 0.01
  18.9%  orders.ffx:13  string key = "key{i % 5000}"
```

"Itself" leaves out the functions it calls, "in all" includes them. Names in brackets are parts of
Firefly's runtime and of the system: `(getting memory)` is the cost of making objects.

- A server or another program that runs forever: press Ctrl+C, or give `--seconds 10`.
- `--flame time.html` also writes a page that shows which function called which.
- Arguments for the program go behind `--`.
- `--exact` counts every call and times it. That slows the program down, small functions most of all,
  so compare its numbers only with each other.

The numbers are samples: a few hundred are enough to find what matters, and shares below one percent
say little. Only processor time counts, not waiting for a file, a database or a network.
