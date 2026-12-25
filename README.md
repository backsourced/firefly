# Firefly

**One typed language for the server, the web page and the desktop window. Rename a field, and the compiler shows you
every place that still uses the old name, in the browser code too.**

**[Documentation](https://backsourced.github.io/firefly/)** · [Install](#install) · [First steps](docs/start.md) · [Examples](examples) · [Releases](https://github.com/backsourced/firefly/releases) · [Changelog](CHANGELOG.md)

```java
// shared/model.ffx: used by both sides
data class Task { int id, string title, int minutes = 0 }

// server/main.ffx: a native program with SQLite built in
import shared.model.*
Db db = Db.open("tasks.db")
db.migrate(["CREATE TABLE tasks (id INTEGER PRIMARY KEY, title TEXT, minutes INTEGER)",
            "INSERT INTO tasks (title, minutes) VALUES ('Learn Firefly', 30), ('Ship it', 10)"])

Server app = Server()
app.get("/api/tasks", req -> {
    List<Task> tasks = db.select("SELECT id, title, minutes FROM tasks")
    return Response.json(tasks.to_json())
})
app.static_dir("/", "public")
app.listen(8080)

// client/main.ffx: runs in the browser as WebAssembly
import shared.model.*
class TaskPage extends Component {
    State<List<Task>> tasks = state([])
    void mounted() { fetch_json("/api/tasks", r -> tasks.set(try from_json(r.body) ?? [])) }
    View render() {
        return column(tasks.get().map(t -> text("{t.title}: {t.minutes} min")))
    }
}
run_app(TaskPage(), title: "Tasks")
```

That is a whole web app: `firefly new --web tasks` makes the folders, `firefly dev` runs it and reloads the page when you save.
There is no JavaScript to write, no JSON code, and no framework to choose.

![A status page written in Firefly is built and runs in the browser. Then a field of the shared type is renamed, and the compiler reports the places in the page and in the server that still use the old name.](docs/images/demo.gif)

The demo is [examples/uptime](examples/uptime), shown without the waiting.

## Why not Go, Rust or Java?

They are good languages, with far more libraries and years of use behind them. Firefly is for when you want one language
and one tool for the whole program:

| | Usually | In Firefly |
|---|---|---|
| **Go** | the page is written in a second language, and the types are written twice | the page is Firefly too, and shares its types with the server |
| **Rust** | you prove to the compiler who owns each value, and pick a crate for JSON, HTTP, the database and the page | memory is cleaned up for you, and all of these come with the language |
| **Java** | a runtime, a build tool, a web framework and a front end in another language | one command to install, and one program file to deploy next to its page |

It also makes command-line tools, services and programs with windows, and it reads like Java without the ceremony:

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

## Install

**Linux and Mac,** in a terminal:

```
curl -fsSL https://backsourced.github.io/firefly/install.sh | sh
```

**Windows,** in PowerShell:

```
irm https://backsourced.github.io/firefly/install.ps1 | iex
```

Then open a new terminal:

```
firefly new hello
cd hello
firefly run
```

That is all: there is nothing else to install, also for executables and web pages. `firefly setup --vscode` adds Firefly to
VS Code, `firefly upgrade` installs the newest version, and `firefly uninstall` removes everything again.

If your computer has a C compiler (gcc or clang), `firefly build` uses it, and the program becomes smaller and often faster:
[with and without a C compiler](docs/tools.md#with-and-without-a-c-compiler).

<details><summary>Downloads by hand, and building from source</summary>

From the [latest release](https://github.com/backsourced/firefly/releases/latest):

| Your computer | File |
|---|---|
| Linux, x86-64 (glibc 2.28 from 2018, or newer) | `firefly-linux-x64.tar.gz` |
| Linux, ARM64 (glibc 2.28, or newer) | `firefly-linux-arm64.tar.gz` |
| Mac with an Apple processor (macOS 11 or newer) | `firefly-macos-arm64.tar.gz` |
| Mac with an Intel processor (macOS 11 or newer) | `firefly-macos-x64.tar.gz` |
| Windows 10 or 11 | `firefly-windows-x64.zip` |

Unpack the file. On Windows, double-click `install.cmd`; on Linux and Mac, run `./install.sh` in the folder.
The downloads carry [the maintainer's signature](docs/security.md#check-a-download-by-hand), but none of Apple or Microsoft:
macOS blocks such a program when it came through a browser, and Windows may show "Windows protected your
PC" (choose *More info*, then *Run anyway*). The one-line installers avoid both.

From source you need [Rust](https://rustup.rs), a C compiler, about 6 GB of free memory and 3 GB of disk:

```
git clone https://github.com/backsourced/firefly
cd firefly
./install.sh                   # builds, then installs into ~/.firefly
```

</details>

## Try a real program

With Firefly installed:

```
git clone https://github.com/backsourced/firefly
cd firefly/examples/uptime
firefly dev                    # http://localhost:8080
```

* **[uptime](examples/uptime)** watches your websites and shows a live status page: server, database and page in 200 lines.
* **[dupes](examples/dupes)** finds files that exist more than once on your disk, using all processor cores.
* **[links](examples/links)** makes short addresses, with accounts, a JSON API and files for Docker and systemd.
* **[logstat](examples/logstat)** answers questions about the log files of web servers.

[All examples](examples)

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

## Learn it

| | |
|---|---|
| [First steps](docs/start.md) | from nothing to a project with tests |
| [Coming from Java, C# or Python](docs/coming-from.md) | what is the same and what is not |
| [A web service from start to server](docs/web-service.md) | database, logins, tests, HTTPS, Docker |
| [The language](docs/language.md) and [the library](docs/library.md) | everything, with examples that are tested |
| [HTTP](docs/http.md), [databases](docs/databases.md), [full-stack](docs/fullstack.md), [pages and windows](docs/ui.md), [games](docs/games.md) | one area each |
| [Tools](docs/tools.md), [tests](docs/testing.md), [packages](docs/packages.md), [speed](docs/performance.md) | the `firefly` command, and what it achieves |

## Speed

Compiled programs run close to the speed of Rust. Of 14 measured programs, eight take about as long as in Rust or less (JSON,
maps, sorting, plain loops), and six take 1.2 to 1.9 times as long (`map` and `filter` over lists, building text, many
small objects, vector arithmetic). The web server answers about as many requests per second as one written in Go. All numbers, including the
losses: [Speed](docs/performance.md).

## What is missing

No phone apps, no HTTP/3, and no compile-time check for data races as in Rust; memory is cleaned up by a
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
