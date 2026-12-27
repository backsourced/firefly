# The standard library

Everything here can be used without an import, on every system unless it says otherwise.
`firefly doc` lists every function and method; the editor shows them as you type. Web servers, databases,
windows and packages have pages of their own: [http.md](http.md), [databases.md](databases.md),
[ui.md](ui.md).

A function that can fail throws an exception and is marked `throws`. `try f() ?? other` gives another
value instead, and `attempt(() -> f())` a `Result`; see [language.md](language.md#11-errors).

## Text

```firefly
string s = "  Hello, World  "
print(s.trim().to_upper(), s.contains("World"), s.trim().split(", "))
print("a-b-c".replace("-", "+"), "ab".repeat(3), "7".pad_left(3, "0"), "one two".words())
print("x=42".find("="), "x=42"[2..], ["a", "b"].join(" and "))
print("12".to_int() + 1, parse_int("12x"), parse_float("2.5") ?? 0.0)
print("caf\u{e9}".len(), "café".byte_len())
// prints:
// HELLO, WORLD true ["Hello", "World"]
// a+b+c ababab 007 ["one", "two"]
// 1 42 a and b
// 13 None 2.5
// 4 5
```

More: `starts_with ends_with find find_last count split_once lines remove_prefix remove_suffix trim_start
trim_end pad_right reversed equals_ignore_case chars`.

A value in text can have a format after a colon: `{value:format}`.

```firefly
float price = 1234.5
int n = 42
print("{price:.2} {price:,.2} {price:>12.1}|")
print("{n:05} {n:x} {n:b} {n:+} {0.256:.1%} {1234567:,}")
print("[{"left":<8}] [{"right":>8}] [{"mid":^8}] [{"fill":*^10}]")
// prints:
// 1234.50 1,234.50       1234.5|
// 00042 2a 101010 +42 25.6% 1,234,567
// [left    ] [   right] [  mid   ] [***fill***]
```

| Format | Meaning |
| --- | --- |
| `.2` | two digits after the point |
| `,` | commas between thousands |
| `+` | a sign in front of positive numbers too |
| `<8` `>8` `^8` | at least 8 wide: left, right, in the middle; a character in front of the arrow fills |
| `05` | zeros in front, 5 wide |
| `x` `X` `b` `o` | base 16, 2 or 8 |
| `%` | as a percentage |
| `e` | as in `1.5e3` |

**Patterns:** `Regex` finds, replaces and splits (native programs only).

```firefly
Regex date = Regex(r"(\d{4})-(\d{2})-(\d{2})")
print(date.matches("due 2026-12-22"), date.replace_all("2026-12-22", "$3.$2.$1"))
if let Some(g) = date.captures("due 2026-12-22") { print(g[1], g[2]) }
print(Regex(r"\d+").find_all("a1 b22"), Regex(r",\s*").split("a, b,c"))
// prints:
// true 22.12.2026
// 2026 12
// ["1", "22"] ["a", "b", "c"]
```

## Lists, maps and sets

```firefly
data class Sale { string city, int amount }
List<Sale> sales = [Sale("Oslo", 3), Sale("Rome", 1), Sale("Oslo", 2)]
print(sales.filter(s -> s.amount > 1).map(s -> s.city), sales.sum_by(s -> s.amount))
print(sales.group_by(s -> s.city)["Oslo"].len(), sales.max_by(s -> s.amount).unwrap().city)
sales.sort_by_key(s -> s.amount)
print(sales.join_by(" ", s -> "{s.city}{s.amount}"))

Map<string, int> stock = {"nut": 5}
stock["bolt"] = 7
stock.update("nut", 0, n -> n + 1)
print(stock, stock.get_or("screw", 0), stock.has("bolt"))
for name, n in stock { print(name, n) }
Set<int> seen = {1, 2, 2}
print(seen, seen.union({3}))
// prints:
// ["Oslo", "Oslo"] 6
// 2 Oslo
// Rome1 Oslo2 Oslo3
// {"nut": 6, "bolt": 7} 0 true
// nut 6
// bolt 7
// {1, 2} {1, 2, 3}
```

* `List`: `push pop insert remove remove_where contains index_of find any all count sort sort_by
  sort_by_key sorted sorted_by_key reversed concat take skip distinct chunks windows zip enumerate
  flat_map partition group_by count_by index_by fold sum min max min_by max_by random shuffle`. `a + b` joins
  two lists. Sorting by several things takes a tuple: `sort_by_key(p -> (p.city, p.name))`, and
  `descending: true` turns the order around. Slices are `xs[1..3]` and
  `xs[-2..]`. Arrays (`int[]`) have the methods that don't change the length.
* `Map` keeps the order in which keys were added. A key can be anything that `==` compares: text,
  whole numbers, tuples, data classes, enums, lists, and objects with `equals` and `hash`. `m[k]` for a
  missing key is a `KeyError`. To count things: `counts.add(word)` for a `Map<string, int>`.
* `Deque<T>` is quick at both ends (`push push_front pop pop_front`), `PriorityQueue<T>` gives the
  smallest first (`PriorityQueue.ordered((a, b) -> ...)` for another order), and `SortedMap<K, V>`
  keeps its keys sorted (`first last at_or_above at_or_below range`).
* `Iterator<T>` has `map filter take skip take_while fold any all count find to_list`; see
  [Functions](language.md#9-functions).

## Numbers

```firefly
print(2 ** 10, 7 / 2, 7 % 3, 7 / 2.0, sqrt(2.0), round(2.5), max(3, 8), clamp(15, 0, 10))
print(BigInt(2) ** 100, BigInt("123456789012345678901234567890") % 97)
Decimal price = Decimal("19.99")
print(price * 3, (price * Decimal("0.19")).round(2), 0.1 + 0.2, Decimal("0.1") + Decimal("0.2"))
int most = int.MAX
print(most +% 1, try_result(() -> most + 1).is_err())
// prints:
// 1024 3 1 3.5 1.4142135623730951 3.0 8 10
// 1267650600228229401496703205376 52
// 59.97 3.80 0.30000000000000004 0.3
// -9223372036854775808 true
```

* `int` has 64 bits. A result that does not fit is an error; `+%`, `-%` and `*%` wrap around.
* `BigInt` has no limit. `Decimal` counts exactly in tenths and hundredths: use it for money.
  `divide(other, places, HalfEven)` and `round(places, HalfUp)` say how to round.
* `random_float()` is from 0 up to 1, `random_int(1, 7)` a die, and `random_seed(5)` makes both repeatable.
  For passwords and tokens use `random_token()` or `secure_random_int(a, b)`.

## Dates and times

```firefly
DateTime t = DateTime.of(2026, 12, 24, 18, 30)
print(t, t.format("dddd, D MMMM YYYY, HH:mm"), t.plus_days(8).format("YYYY-MM-DD"))
TimeZone berlin = TimeZone.of("Europe/Berlin")
print(t.in_zone(berlin).format("HH:mm z"), berlin.at(2026, 7, 1, 12).to_utc())
print(Date(2024, 1, 31).plus_months(1), Date(2026, 1, 1).days_until(Date(2026, 12, 25)))
print(DateTime.parse("2026-12-24T19:30:00+01:00") == t, DateTime.parse_as("24.12.2026 18:30", "DD.MM.YYYY HH:mm"))
print(Duration.minutes(150), Duration.parse("1h 30m") + Duration.seconds(5))
// prints:
// 2026-12-24T18:30:00.000Z Thursday, 24 December 2026, 18:30 2027-01-01
// 19:30 CET 2026-07-01T10:00:00.000Z
// 2024-02-29 358
// true 2026-12-24T18:30:00.000Z
// 2h 30m 1h 30m 5s
```

`DateTime.now()` has the computer's time zone, `DateTime.utc_now()` none. `Stopwatch` and `now_ms()`
measure how long something takes. Time zones and their history are built in.

## Files and folders

```firefly
string dir = create_temp_dir()
defer { delete_dir(dir, contents: true) }
string path = join_path(dir, "notes.txt")
write_file(path, "one\ntwo\n")
append_file(path, "three\n")
print(read_file(path).lines(), file_info(path).size, file_extension(path))
for line in read_lines(path) { if line.starts_with("t") { print(line) } }

using File f = File.update(path)
f.seek_end()
f.write_line("four")
f.flush(to_disk: true)
print(list_dir(dir), find_files(dir + "/**/*.txt").len())
try { read_file(dir + "/none") } catch (IOError e) { print(e.message.contains("none")) }
// prints:
// ["one", "two", "three"] 14 txt
// two
// three
// ["notes.txt"] 1
// true
```

* **Whole files:** `read_file`, `write_file`, `append_file`, and `replace_file`, which never leaves a
  half-written file behind. **Large files:** `read_lines`, `read_pieces`, or a `File`, opened with
  `File.open`, `create`, `create_new`, `append` or `update`.
* **Folders:** `list_dir`, `walk_dir`, `find_files`, `create_dir`, `delete_dir`, `copy_dir`,
  `current_dir`, `home_dir`, `create_temp_dir`.
* `program_path()` is the file of the running program, and `embed("file")` the contents of a file that was read
  [while compiling](language.md#1-programs-and-files).
* **Names:** `join_path`, `file_name`, `file_stem`, `file_extension`, `parent_dir`, `absolute_path`.
* `copy_file`, `move_file`, `delete_file`, `file_exists`, `dir_exists`, `file_info`, `create_link`,
  `set_file_mode`.

## Bytes

`Bytes` is a row of bytes that grows: for file formats, network protocols, or anything else that is no text.

```firefly
Bytes b = Bytes()
b.append_text("FFX1")
b.put_u16(300)
b.put_u32(0xCAFE, big: true)
b.put_f64(1.5)
print(b.len(), b[0], b.slice(4, 10))
print(b.get_u16(4), b.get_u32(6, big: true), b.get_f64(10), b.to_text(0, 4))
b.set_u16(4, 7)
b.align(8)
print(b.len(), b.get_u16(4), Bytes.of([1, 2]) == Bytes.of([1, 2]), b.find(Bytes.from_text("X1")))
// prints:
// 18 70 [2c 01 00 00 ca fe]
// 300 51966 1.5 FFX1
// 24 7 true 2
```

* `read_bytes(path)`, `write_bytes(path, b)` and `append_bytes(path, b)` read and write files.
* `put_...` adds a number at the end, `get_...(at)` reads one and `set_...(at, v)` writes over one: `u8 i8 u16 i16 u32 i32 u64 i64 f32 f64`.
  The lowest byte comes first, with `big: true` the highest.
* `push append append_text append_fill align reserve truncate clear slice copy set_bytes to_text to_list find`
* A byte is an `int` from 0 to 255. A number that does not fit, or a position outside of the bytes, is an error.
* `x.to_bits()` is the bit pattern of a `float` as an `int`, and `float.from_bits(n)` the way back; `f32` has the same with 32 bits.

## JSON, TOML, YAML, XML and CSV

Data classes, lists, maps and enums become JSON and come back, checked, without extra code.

```firefly
data class User { string name, int age = 0, List<string> tags = [] }
User u = User("Ada", 36, ["math"])
print(u.to_json())
User back = User.from_json(r#"{"name": "Bob", "tags": []}"#)
print(back)
try { User.from_json(r#"{"name": "Eve", "age": "old"}"#) } catch (ParseError e) { print(e.message) }

Json j = parse_json(r#"{"items": [{"id": 1}, {"id": 2}]}"#)
print(j["items"][1]["id"].as_int(), j["items"].len(), j.has("total"))
Json made = {"ok": true, "ids": [1, 2]}
print(made, made.pretty().lines().len())
// prints:
// {"name":"Ada","age":36,"tags":["math"]}
// User { name: "Bob", age: 0, tags: [] }
// $.age: expected an integer, found string
// 2 2 false
// {"ok":true,"ids":[1,2]} 7
```

`@json("e-mail") string mail` gives a field another name, `@json(skip)` leaves it out, and `@json(camel)`
before the class changes all of them (also `kebab`, `pascal`, `snake`).

| Format | Read | Write |
| --- | --- | --- |
| JSON | `parse_json(text)`, `T.from_json(text)` | `x.to_json()`, `.pretty()` |
| TOML | `parse_toml(text)` | `to_toml(json)` |
| YAML | `parse_yaml(text)`, `parse_yaml_all(text)` | `to_yaml(json)` |
| CSV | `parse_csv(text)`, `parse_csv_records(text)` | `to_csv(rows)` |
| XML | `parse_xml(text)` | `Xml("note").add("to", "Ada").to_string()` |

TOML and YAML give a `Json`, so settings can go straight into a class:

```firefly
data class Settings { string name, int port = 8080, Duration timeout }
Settings s = from_json(parse_toml("name = \"shop\"\ntimeout = \"30s\""))
print(s.name, s.port, s.timeout)
Xml order = parse_xml("<order id='7'><item>nut</item><item>bolt</item></order>")
print(order.attr("id"), order.all("item").map(i -> i.text()))
print(parse_csv_records("name,age\nAda,36")[0]["age"], to_csv([["a", "b,c"]]).trim())
// prints:
// shop 8080 30s
// 7 ["nut", "bolt"]
// 36 a,"b,c"
```

YAML's anchors and `<<` work. `yes` and `no` are text, not true and false.

## Programs that run in a terminal

```firefly
ArgParser p = ArgParser("notes", "Keep notes")
p.option("file", "f", "notes.db", "where the notes are")
p.command("add", "write a note").positional("text", "the note")
p.command("list", "show notes").option("max", "n", "10", "how many")

Args a = p.parse(["list", "-n", "5"])        // normally p.parse(args())
match a.command {
    "add" => print("adding", a.get("text")),
    _ => print("at most", a.get_int("max"), "from", a.get("file"))
}
// prints:
// at most 5 from notes.db
```

`--help` is made from this. A wrong option, a missing argument or a number that is none ends the program
with a message and exit code 2.

* `read_line()` reads what the user types, `for line in stdin_lines()` all of it, `eprint` writes to the error output, `env("HOME")` reads the
  environment, and `exit(1)` ends the program after running what `at_exit(() -> ...)` left.
* `Log.info("started")` and `debug`, `warn`, `error` write a time and a level to the error output;
  `Log.to_file("app.log")` keeps them. `FIREFLY_LOG=debug` shows everything.

## Other programs

```firefly
// posix-only
ProcessResult r = run_program("sh", ["-c", "echo hello; exit 3"])
print(r.output.trim(), r.code, r.ok())
print(Command("cat").input("from me").timeout_ms(5000).run().output)
using Process cat = Command("cat").start()
cat.write_line("one")
print(cat.read_line())
// prints:
// hello 3 false
// from me
// one
```

Arguments are passed as they are; no shell takes them apart. `or_throw()` turns an exit code other than
0 into a `ProcessError`. `show()` lets the program use the terminal itself.

## Threads and channels

`go`, `spawn`, `go_light`, `spawn_light`, `Channel` and `select` are part of the
[language definition](language.md#12-threads). The compiler refuses data that one thread changes while another one uses it, so
a list, a map or an object that threads share needs a `Mutex`.

```firefly
List<int> squares = parallel_map([1, 2, 3], n -> n * n)
Atomic hits = Atomic(0)
Mutex lock = Mutex()
List<int> shared = []
parallel_for(0, 100, i -> {
    hits.add(1)
    with_lock(lock, () -> { shared.push(i) })
})
print(squares, hits.get(), shared.len())
// prints:
// [1, 4, 9] 100 100
```

`WaitGroup` waits for several, `Condition` for something to become true, and `RwLock` lets many read or
one write.

## Network

```firefly
TcpServer server = TcpServer.listen(0, host: "127.0.0.1")
go_light(() -> try server.serve(c -> { for line in c.lines() { c.write_line(line.to_upper()) } }))
using TcpConnection c = TcpConnection.connect("127.0.0.1", server.port())
c.write_line("hello")
print(c.read_line())
server.close()
// prints:
// HELLO
```

`TcpConnection.connect_tls` and `TcpServer.listen_tls` encrypt. `UdpSocket` sends and receives packets.
For HTTP and WebSockets see [http.md](http.md).

## Compression and secrets

```firefly
string text = "hello ".repeat(100)
print(gzip(text).byte_len() < 60, gunzip(gzip(text)) == text)
print(sha256("abc")[..16], base64_encode("Firefly"), hex_encode("ab"))
string stored = hash_password("correct horse")
print(verify_password("correct horse", stored), verify_password("wrong", stored))
print(uuid().len(), random_token() != random_token())
string secret = random_token()
print(decrypt(encrypt("my diary", secret), secret), try decrypt("nonsense", secret))
// prints:
// true true
// ba7816bf8f01cfea RmlyZWZseQ== 6162
// true false
// 36 true
// my diary null
```

`encrypt` uses AES-256-GCM: nobody without the secret can read the text or change it unnoticed.
`hash_password` uses argon2id with a new salt each time. `hmac_sha256(key, text)` signs,
`constant_time_eq` compares secrets.

## What is missing in the browser

Programs for the browser and cross-compiled ones have no threads, sockets, databases, other programs,
regular expressions or compression; the compiler says so. In the browser `fetch` replaces the HTTP client:
see [fullstack.md](fullstack.md).
