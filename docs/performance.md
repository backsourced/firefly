# Speed

Measured on December 26, 2026, with Firefly 2.0, on one machine: Linux on an Intel Xeon with 2.1 GHz
and 4 processor cores, Rust 1.100 with `-C opt-level=3`, gcc 13. The fastest of 10 runs counts. Every pair of
programs does the same work and prints the same. The machine is shared, and the same program can take 15% more or less from one
measurement to the next: smaller differences say nothing.

| Program | What it does | Rust | Firefly | Firefly needs |
|---|---|---:|---:|---:|
| `matmul` | multiplies two matrices | 104 ms | 57 ms | 0.55 × |
| `json` | reads and writes 200,000 records | 1267 ms | 820 ms | 0.65 × |
| `fib` | calls a function millions of times | 292 ms | 199 ms | 0.68 × |
| `intmap` | ten million lookups with number keys | 607 ms | 430 ms | 0.71 × |
| `shapes` | 50 million calls through an interface | 190 ms | 175 ms | 0.92 × |
| `sieve` | finds primes in a big array | 834 ms | 764 ms | 0.92 × |
| `sorts` | sorts numbers and objects | 162 ms | 156 ms | 0.96 × |
| `mandel` | decimal arithmetic in loops | 265 ms | 268 ms | 1.01 × |
| `words` | counts three million words | 392 ms | 433 ms | 1.11 × |
| `objects` | changes the fields of 10,000 objects | 74 ms | 88 ms | 1.19 × |
| `trees` | makes and drops millions of small objects | 143 ms | 208 ms | 1.45 × |
| `nbody` | planets under gravity | 198 ms | 288 ms | 1.46 × |
| `text` | makes, joins and splits a million texts | 218 ms | 347 ms | 1.59 × |
| `closures` | `map`, `filter` and `sum` over lists | 57 ms | 96 ms | 1.69 × |

The programs are in [`bench/`](https://github.com/backsourced/firefly/tree/main/bench). Measure them yourself
with `python3 bench/compare.py`.

## Where Firefly is slower, and why

* **`closures`:** Firefly checks every sum and product for overflow; Rust does not in an optimised program. A
  list also keeps its length in memory, where Rust keeps it in a register.
* **`text` and `trees`:** Rust frees memory at a place that is known when compiling. Firefly's collector has to find
  out what is still used. In return you write no lifetimes.
* **`nbody`:** Rust knows the number of planets in advance and writes out the loops one round after the other. It also knows that two
  arrays never share memory.

## Where it is faster

`json` reads into its own compact form, while the Rust program uses `serde_json` with its general value type; with a type
for each record, Rust would be faster. `fib` and `matmul` are a matter of how gcc and LLVM arrange calls and loops. `matmul` took Rust only 46 ms with version 1.97,
measured on December 23, so don't read an advantage of the language into it.

## Compared with Firefly 1.3

`nbody` takes about 8% less time (312 ms before): loops inside loops check the bounds of their arrays once, before the outer loop. The other 13
programs are as fast as before; the differences lie within what the machine varies by itself.

## Firefly 1.0 compared with 0.9.0

Measured in December 2026, in the same minutes on the same machine.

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
