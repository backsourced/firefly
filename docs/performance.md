# Speed

Measured on December 23, 2026, with Firefly 1.0, on one machine: Linux on an Intel Xeon with 2.1 GHz
and 4 processor cores, Rust 1.97 with `-C opt-level=3`, gcc 13. The fastest of 6 runs counts. Every pair of
programs does the same work and prints the same. Differences below 10% say nothing.

| Program | What it does | Rust | Firefly | Firefly needs |
|---|---|---:|---:|---:|
| `json` | reads and writes 200,000 records | 1204 ms | 805 ms | 0.67 × |
| `fib` | calls a function millions of times | 312 ms | 228 ms | 0.73 × |
| `intmap` | ten million lookups with number keys | 671 ms | 564 ms | 0.84 × |
| `sieve` | finds primes in a big array | 888 ms | 858 ms | 0.97 × |
| `shapes` | 50 million calls through an interface | 262 ms | 260 ms | 0.99 × |
| `mandel` | decimal arithmetic in loops | 277 ms | 275 ms | 1.00 × |
| `sorts` | sorts numbers and objects | 178 ms | 187 ms | 1.05 × |
| `words` | counts three million words | 457 ms | 485 ms | 1.06 × |
| `objects` | changes the fields of 10,000 objects | 76 ms | 89 ms | 1.17 × |
| `matmul` | multiplies two matrices | 46 ms | 59 ms | 1.30 × |
| `trees` | makes and drops millions of small objects | 157 ms | 244 ms | 1.55 × |
| `nbody` | planets under gravity | 200 ms | 319 ms | 1.60 × |
| `text` | makes, joins and splits a million texts | 238 ms | 394 ms | 1.66 × |
| `closures` | `map`, `filter` and `sum` over lists | 68 ms | 130 ms | 1.93 × |

The programs are in [`bench/`](https://github.com/backsourced/firefly/tree/main/bench). Measure them yourself
with `python3 bench/compare.py`.

## Where Firefly is slower, and why

* **`closures`:** Firefly checks every sum and product for overflow; Rust does not in an optimised program. A
  list also keeps its length in memory, where Rust keeps it in a register.
* **`text` and `trees`:** Rust frees memory at a place that is known when compiling. Firefly's collector has to find
  out what is still used. In return you write no lifetimes.
* **`nbody` and `matmul`:** Rust knows that two arrays never share memory and can work on several numbers at once.
  In `nbody` it also knows the number of planets in advance.

## Where it is faster

`json` reads into its own compact form, while the Rust program uses `serde_json` with its general value type; with a type
for each record, Rust would be faster. `fib` is a matter of how gcc and LLVM arrange calls.

## Compared with Firefly 0.9.0

Measured in the same minutes on the same machine.

| Program | 0.9.0 | 1.0 | Faster by |
|---|---:|---:|---:|
| `json` | over 30 s | 805 ms | more than 37 × |
| `text` | over 30 s | 394 ms | more than 76 × |
| `sorts` | 640 ms | 187 ms | 3.4 × |
| `closures` | 377 ms | 130 ms | 2.9 × |
| `words` | 1039 ms | 485 ms | 2.1 × |
| `intmap` | 1064 ms | 564 ms | 1.9 × |
| `trees` | 367 ms | 244 ms | 1.5 × |
| `shapes` | 312 ms | 260 ms | 1.2 × |
| `nbody` | 345 ms | 319 ms | 1.1 × |
| `mandel` | 277 ms | 275 ms | the same |
| `sieve` | 872 ms | 858 ms | the same |
| `objects` | 88 ms | 89 ms | the same |
| `matmul` | 58 ms | 59 ms | the same |
| `fib` | 152 ms | 228 ms | **slower:** 0.67 × |

`json` and `text` were that slow because of a fault in `join`, which 0.9.1 fixed. `fib` does almost nothing but add
whole numbers, and since 1.0 every addition is checked for overflow. With `+%` and `-%`, which wrap around,
it is nearly as fast as before.

**The goals for 1.0** were at most 1.3 × Rust's time for `closures` and `text`, 1.1 × for `nbody`, `matmul` and `sorts`, 1.2 × for `words`,
1.5 × for `trees`, and no more than Rust's for `json`. `sorts`, `words` and `json` reached theirs. `closures`, `text`, `nbody`, `matmul` and, by a little, `trees`
did not.

## Web server

A server that answers "Hello, World!", with the program that asks on the same machine, three rounds of 3 seconds
each. Go is version 1.27 with `net/http`.

| Connections | Firefly, requests per second | Go | Slowest 1%, Firefly | Go |
|---:|---:|---:|---:|---:|
| 16 | 116,000 to 121,000 | 118,000 to 129,000 | 1.1 ms | 0.8 ms |
| 64 | 131,000 to 148,000 | 124,000 to 130,000 | 2.3 ms | 2.8 ms |
| 256 | 125,000 to 145,000 | 122,000 to 132,000 | 5.2 ms | 8.8 ms |

Ten thousand open connections with nothing to do add about 7 MB of memory.

## Building

A program of one line builds in less than half a second, after the first build has prepared the library.
`firefly run` starts without building an executable, and its code runs slower than a built program: use
`firefly build` when speed counts.

## Making a program faster

* Look first: `firefly profile app.ffx` shows which lines take the time.
* Build text with a `List<string>` and `join`, not with `+=` in a loop.
* Make small types without identity, such as a point or a colour, a `value class`. They are stored in place and need
  no memory of their own.
* Where whole numbers are meant to wrap around, as in a hash, write `+%` and `*%`: no check is needed.
* `firefly build --native` uses everything your processor can do. The program then needs a processor like yours.
