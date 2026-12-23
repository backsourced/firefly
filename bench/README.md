# Speed tests

Each program exists in Firefly (`name.ffx`) and in Rust (`name.rs`), does the same work and prints the same
result.

| Program | What it does |
| --- | --- |
| `fib` | Works out a Fibonacci number by calling a function on itself millions of times. |
| `mandel` | Draws the Mandelbrot set: decimal arithmetic in loops. |
| `matmul` | Multiplies two big matrices. |
| `nbody` | Follows the planets of the solar system under gravity. |
| `sieve` | Finds prime numbers in a big array. |
| `closures` | Builds lists of a million numbers and runs `map`, `filter` and `sum` over them. |
| `sorts` | Sorts two million numbers, and half a million objects by a field. |
| `text` | Makes a million short texts, joins them into one, and splits and searches it line by line. |
| `json` | Reads a JSON text with 200,000 records and writes it again, three times. |
| `trees` | Builds and walks trees of small objects, most of which are thrown away at once. |
| `words` | Counts three million words in a map with text keys. |
| `intmap` | Fills a map with number keys and looks up ten million numbers in it. |
| `shapes` | Calls a method through an interface fifty million times on objects of two classes. |
| `objects` | Moves 10,000 objects through 5,000 steps, changing their fields. |

Run one with `firefly build name.ffx -o name && time ./name`, and all the Rust ones with
`cargo build --release` in this folder (`json.rs` needs the `serde_json` package, which `Cargo.toml` names).

The other files measure single parts: the collector's pauses (`gc_pause`), the web server
(`hello_server`, `load`, `server_bench.sh`), sprites (`gfx_sprites`) and threads (`parallel_sum`).
