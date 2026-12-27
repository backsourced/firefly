# Speed

Measured on December 27, 2026, with Firefly 2.1, on one machine: Linux on an Intel Xeon with 2.1 GHz
and 4 processor cores, Rust 1.100 with `-C opt-level=3`, gcc 13. The fastest of 10 runs counts. Every pair of
programs does the same work and prints the same. The machine is shared, and the same program can take 15% more or less from one
measurement to the next: smaller differences say nothing.

| Program | What it does | Rust | Firefly | Firefly needs |
|---|---|---:|---:|---:|
| `matmul` | multiplies two matrices | 99 ms | 52 ms | 0.53 × |
| `json` | reads and writes 200,000 records | 1197 ms | 733 ms | 0.61 × |
| `fib` | calls a function millions of times | 309 ms | 212 ms | 0.69 × |
| `intmap` | ten million lookups with number keys | 598 ms | 444 ms | 0.74 × |
| `shapes` | 50 million calls through an interface | 204 ms | 176 ms | 0.86 × |
| `sorts` | sorts numbers and objects | 171 ms | 150 ms | 0.88 × |
| `sieve` | finds primes in a big array | 851 ms | 757 ms | 0.89 × |
| `mandel` | decimal arithmetic in loops | 266 ms | 271 ms | 1.02 × |
| `trees` | makes and drops millions of small objects | 144 ms | 157 ms | 1.09 × |
| `words` | counts three million words | 400 ms | 440 ms | 1.10 × |
| `objects` | changes the fields of 10,000 objects | 77 ms | 88 ms | 1.14 × |
| `text` | makes, joins and splits a million texts | 224 ms | 319 ms | 1.42 × |
| `nbody` | planets under gravity | 202 ms | 294 ms | 1.46 × |
| `closures` | `map`, `filter` and `sum` over lists | 56 ms | 109 ms | 1.95 × |

The programs are in [`bench/`](https://github.com/backsourced/firefly/tree/main/bench). Measure them yourself
with `python3 bench/compare.py`.

## Where Firefly is slower, and why

* **`closures`:** Firefly checks every sum and product for overflow; Rust does not in an optimised program. A
  list also keeps its length in memory, where Rust keeps it in a register.
* **`text`:** Rust frees memory at a place that is known when compiling. Firefly's collector has to find
  out what is still used. In return you write no lifetimes. For small objects (`trees`) this costs little since 2.1.
* **`nbody`:** Rust knows the number of planets in advance and writes out the loops one round after the other. It also knows that two
  arrays never share memory.

## Where it is faster

`json` reads into its own compact form, while the Rust program uses `serde_json` with its general value type; with a type
for each record, Rust would be faster. `fib` and `matmul` are a matter of how gcc and LLVM arrange calls and loops. `matmul` took Rust only 46 ms with version 1.97,
measured on December 23, so don't read an advantage of the language into it.

## Compared with Firefly 2.0

Both versions took turns on the same machine.

| | 2.0 | 2.1 | Faster by |
|---|---:|---:|---:|
| `trees`: millions of small objects | 202 ms | 157 ms | 1.3 × |
| `text` | 363 ms | 319 ms | 1.1 × |
| `firefly check` on a program of 29,400 lines | 4.05 s | 0.8 s | 5 × |
| `firefly build` of the same program, with a C compiler | 49 s | 16 s | 3 × |
| ... again after a small change | 49 s | 2.7 s | 18 × |

The other programs of the table above are as fast as before, except `closures`, which takes about 5% longer (106 ms before).

## A compiler in Firefly

The first two steps of Firefly's compiler exist in Rust and in Firefly ([`selfhost/`](https://github.com/backsourced/firefly/tree/main/selfhost)). For a file of 9,900 lines:

| Step | Rust | Firefly | Firefly needs |
|---|---:|---:|---:|
| Splitting the text into words and signs | 3.6 ms | 4.9 ms | 1.4 × |
| Making a syntax tree of them | 12.8 ms | 11.9 ms | 0.93 × |

Measure it with `firefly time-syntax 50 file.ffx`, and `selfhost/main.ffx` built and started with `time 50 file.ffx`.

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
