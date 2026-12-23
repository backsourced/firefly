# Firefly

**[Documentation](https://backsourced.github.io/firefly/)** · [First steps](docs/start.md) · [Releases](https://github.com/backsourced/firefly/releases) · [Changelog](CHANGELOG.md) · [Contributing](CONTRIBUTING.md)

Firefly is a programming language for any project: services and websites, command-line tools, programs with
windows, data and numbers, games. It is object-oriented, checks types before the program runs, and
compiles to one fast executable with nothing to install beside it.

```firefly
data class Task { string title, int minutes, bool done = false }

List<Task> tasks = [Task("write", 90), Task("test", 45, done: true), Task("ship", 10)]
var open = tasks.filter(t -> !t.done)
print("{open.len()} open, {open.sum_by(t -> t.minutes)} minutes")
for t in open.sorted_by_key(t -> t.minutes) { print("- {t.title:<8}{t.minutes:>4}") }
// prints:
// 2 open, 100 minutes
// - ship      10
// - write     90
```

A web service with a database:

```firefly
// skip: runs until stopped
data class Note { int id, string text }

Db db = Db.open("notes.db")                    // or postgres://..., mysql://...
db.migrate(["CREATE TABLE notes (id INTEGER PRIMARY KEY, text TEXT NOT NULL)"])

Server app = Server()
app.get("/notes", req -> {
    List<Note> notes = db.select("SELECT id, text FROM notes ORDER BY id")
    return Response.json(notes.to_json())
})
app.post("/notes", req -> {
    db.exec("INSERT INTO notes (text) VALUES (?)", [req.body])
    return Response.text("saved").with_status(201)
})
app.listen(8080)
```

## What is in it

* **The language:** classes, interfaces, data classes, enums with values, generics, lambdas, pattern matching,
  exceptions, `null` only where a type allows it, iterators, light tasks and channels.
* **The library:** text, lists, maps, dates and time zones, exact decimal numbers, files, other programs, regular
  expressions, JSON, YAML, TOML, XML, CSV, compression, encryption, sockets.
* **Services:** HTTP/1.1 and HTTP/2, WebSockets, HTTPS, logins, uploads, streaming, SQLite, PostgreSQL,
  MySQL.
* **Pages and windows:** components that run in the browser (as WebAssembly), on the desktop, and as HTML from
  the server.
* **Tools:** tests with coverage, benchmarks, a profiler, a formatter, a linter, a debugger, packages with versions and a check for
  known security holes, and support for VS Code and other editors.

## Install

**Linux and Mac,** in a terminal:

```
curl -fsSL https://raw.githubusercontent.com/backsourced/firefly/main/packaging/install.sh | sh
```

**Windows,** in PowerShell:

```
irm https://raw.githubusercontent.com/backsourced/firefly/main/packaging/install.ps1 | iex
```

Then open a new terminal:

```
firefly new hello
cd hello
firefly run
```

`firefly upgrade` installs the newest version. To remove Firefly, delete the `.firefly` folder in your home folder,
and `~/.cache/firefly`.

`firefly run` needs nothing else. `firefly build`, which makes an executable, needs a C compiler: gcc or clang on Linux, the command
line tools on a Mac (`xcode-select --install`), and on Windows [LLVM](https://releases.llvm.org) with the Visual Studio build tools.

<details><summary>Downloads by hand, and building from source</summary>

From the [latest release](https://github.com/backsourced/firefly/releases/latest):

| Your computer | File |
|---|---|
| Linux, x86-64 (glibc 2.28 from 2018, or newer) | `firefly-linux-x64.tar.gz` |
| Linux, ARM64 (glibc 2.28, or newer) | `firefly-linux-arm64.tar.gz` |
| Mac with an Apple processor (macOS 11 or newer) | `firefly-macos-arm64.tar.gz` |
| Mac with an Intel processor (macOS 11 or newer) | `firefly-macos-x64.tar.gz` |
| Windows 10 or 11 | `firefly-windows-x64.zip` |

Unpack the file. On Windows, double-click `install.cmd`; on Linux and Mac, run `./install.sh` in the folder. The downloads are not signed:
macOS blocks an unsigned program that came through a browser, and Windows may show "Windows protected your
PC" (choose *More info*, then *Run anyway*). The one-line installers avoid both.

From source you need [Rust](https://rustup.rs), a C compiler, about 6 GB of free memory and 3 GB of disk:

```
git clone https://github.com/backsourced/firefly
cd firefly
./install.sh                   # builds, then installs into ~/.firefly
```

</details>

## Learn it

| | |
|---|---|
| [First steps](docs/start.md) | from nothing to a project with tests |
| [Coming from Java, C# or Python](docs/coming-from.md) | what is the same and what is not |
| [A web service from start to server](docs/web-service.md) | database, logins, tests, HTTPS, Docker |
| [The language](docs/language.md) and [the library](docs/library.md) | everything, with examples that are tested |
| [HTTP](docs/http.md), [databases](docs/databases.md), [full-stack](docs/fullstack.md), [pages and windows](docs/ui.md), [games](docs/games.md) | one area each |
| [Tools](docs/tools.md), [tests](docs/testing.md), [packages](docs/packages.md), [speed](docs/performance.md) | the `firefly` command, and what it achieves |

The [examples](examples) hold whole programs, among them a [web service with logins](examples/links) and a
[log analysis tool](examples/logstat).

## Speed

Compiled programs run close to the speed of Rust. Of 14 measured programs, eight take about as long as in Rust or less (JSON,
maps, sorting, plain loops), and six take 1.2 to 1.9 times as long (`map` and `filter` over lists, building text, many
small objects, vector arithmetic). The web server answers about as many requests per second as one written in Go. All numbers, including the
losses: [Speed](docs/performance.md).

## What is missing

No phone apps, no HTTP/3, no signed downloads, and no compile-time check for data races as in Rust; memory is cleaned up by a
collector. The [full list](docs/limits.md) is kept honest.

What works on which system, and what a new version may change, is in the
[compatibility promise](docs/compatibility.md).

## Contributing

Bug reports, fixes and ideas are welcome: see [CONTRIBUTING.md](CONTRIBUTING.md). Report security problems
[privately](SECURITY.md).

## License

Either [MIT](LICENSE-MIT) or [Apache 2.0](LICENSE-APACHE), whichever you prefer. This also covers
the earlier versions in this repository's history. The DejaVu fonts
in `rt/assets` have [their own licence](rt/assets/DejaVuSans-LICENSE.txt).
