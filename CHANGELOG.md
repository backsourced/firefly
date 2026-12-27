# Changelog

All notable changes to Firefly. Versions follow the rules in
[docs/compatibility.md](docs/compatibility.md).

## 2.2.0 (2026-12-28): Ready to build itself

Everything that has to be in place before Firefly's compiler is written in Firefly: a way for a compiler in Firefly to make machine code, a written form of checked
programs, the same executable from every folder, and an archive to build this version from even if everything else is gone. Along with it come features that
large programs profit from. Programs written for 2.1 need no change, and run as fast as before.

### New

* **Names for what an enum value holds:** `enum Shape { Rect(float width, float height) }`. Give and match it by name, `Rect(height: h)`, and read a name that all values
  have without `match`: `node.line`. [language.md](docs/language.md#enums)
* **Short names for types:** `type NodeId = int`, `type Table<T> = Map<string, List<T>>`. [language.md](docs/language.md#3-types)
* **`firefly check` looks at generic functions that nobody calls,** and warns about what is wrong with them for every type. The warnings will be errors in 3.0.
* **The same executable from every folder.** Building a program twice gives the same file, byte for byte, and it no longer holds the folder it was built in. Before, it held that folder, and
  differed from build to build.
* **`firefly emit-ir`** writes a checked program to an `.ffir` file that `run`, `build` and `emit-c` accept. A program that runs with limits
  (`--sandbox`) can't come from one, unless `--allow-unsafe` is given. [ir.md](docs/ir.md)
* **`firefly build --with-backend`** for compilers written in Firefly: they can make executables and run programs themselves. [bootstrap.md](docs/bootstrap.md)
* **`firefly-source.tar.xz`** in every release: Firefly and all libraries it uses, to build it without the internet. [bootstrap.md](docs/bootstrap.md#the-way-back)

### Fixed

* A generic function or class with limits, such as `T extends Shape`, could not be used from another file when the limit was defined in a file that is not the main one: "unknown bound".
* Renaming an enum value in the editor missed the places where it is made without the name of its enum, or was refused.

### Changed

* In stack traces of executables, files are named from the folder of the project, no longer with the whole path of the computer they were built on.

### Upgrading from 2.1

Nothing to do. `firefly check` may show new warnings for generic functions that nobody calls.

## 2.1.0 (2026-12-27): What a compiler needs

Everything that was missing to write Firefly's own compiler in Firefly, and a good deal more speed. The first two steps of the compiler now exist in Firefly
too, and give the same result as those in Rust for every program that comes with Firefly. Programs written for 2.0 need no change,
unless they hold a mistake that 2.0 overlooked (see "Fixed").

**Please upgrade if your programs take elements out of long lists,** for example a list used as a queue: a serious fault in `list.remove` is fixed.

### New

* **`Bytes`**: a row of bytes for file formats and network protocols, with `read_bytes`, `write_bytes` and `append_bytes`. [library.md](docs/library.md#bytes)
* **`embed("logo.svg")`**: the contents of a file, read while compiling, as a part of the program. [language.md](docs/language.md#1-programs-and-files)
* **`program_path()`**: the file of the running program.
* **`x.to_bits()`** and **`float.from_bits(n)`**: the bits a decimal number is stored in, also for `f32`.
* **`make_code` and `call_code`**: machine code made while the program runs. [ffi.md](docs/ffi.md#machine-code-made-while-the-program-runs)
* **`firefly check` also looks at code that never runs,** for data that threads share without a lock: a handler of a server that does not `listen` yet, or a
  function that nobody calls. It is a warning for now and will be an error in 3.0.

### Faster

Compared with 2.0, on 4 processor cores:

* Programs that make many small objects are up to 1.3 times as fast, and those that work with text about 1.1 times: memory for a small object is taken without a call, and
  the garbage collector adapts to the program.
* A list of a `value class` holds the values themselves and no longer an object for each.
* Comparing with a text in the program, a `match` on texts and `byte_at` need no call.
* `firefly check` on a program of 29,400 lines: 0.8 seconds, before 4.1.
* `firefly build` with a C compiler on the same program: 16 seconds, before 49, and 2.7 seconds after a small change. Large programs are compiled in parts on all processors, and
  finished parts are used again.
* Slower: `map`, `filter` and `sum` over very long lists of numbers, by about 5%. [All measurements](docs/performance.md)

### Fixed

* `list.remove(i)` could make the program lose other elements of the same list. It happened with lists of more than about 2,000 texts, objects or other lists,
  while the garbage collector was at work: the elements move one place down, and the collector missed those that moved to a part of the list it had already looked at.
  Their memory was used for something else, so the list showed wrong texts, or the program crashed. Lists of numbers were never affected. Every version since 0.5.0 has
  this fault.
* Two imported files that each have an enum with a value of the same name: the name alone was "undefined", even in the file of the enum. Now it means the enum of the same
  file, and the message for an unclear one names the enums to choose from.
* A mistake in a block inside of a text, as in `"{xs.map(x -> { int y = ; y })}"`, was swallowed: the statement was left out, or a message about the library came up.
* `Set` and `List` methods of your own `impl` now win over later ones of the library with the same name.
* Numbers in messages look as they do in Firefly: `8.4e16` and not `84000000000000000`.

## 2.0.1-rc.1 (2026-12-27): Trial of automatic releases

To try out how releases are made. `firefly upgrade` does not install it.

* **Releases are signed and published by GitHub's machines** once all tests have passed on all systems. The key is a secret of the repository now, no longer only on the
  maintainer's computer. So the signature protects against exchanged files, but not against someone who takes over the repository.
  [SECURITY.md](SECURITY.md#who-can-publish-firefly)
* Fixed: `firefly upgrade` in a trial version like this one took every other version for a newer one, so it could go back to an older release.

## 2.0.0 (2026-12-26): Threads that can't get in each other's way

The compiler now refuses programs in which two threads use the same data and one of them changes it. Until now that was found while the program ran, or not
at all. A program can also be shut in, and you see what a package can do before you use it.

**Programs without threads need no change,** and neither do those that already use a `Mutex`, an `Atomic`, a `Channel` or `join()` for what they share. `firefly check` tells you
where something is missing.

### Changed: data that threads share needs a lock

`firefly upgrade <folder>` can't convert this, because only you know which data belongs together. The compiler shows both places (`E0050`, and `firefly explain E0050`). A server
answers its visitors in several threads, so this is about the handlers of a server as well.

| Before | Now |
|---|---|
| `int visits = 0`<br>`app.get("/", req -> { visits += 1; ... })` | `Atomic visits = Atomic(0)`<br>`app.get("/", req -> { visits.add(1); ... })` |
| `go(() -> { names.push(name) })` | `Mutex lock = Mutex()`<br>`go(() -> { with_lock(lock, () -> { names.push(name) }) })`, and the same lock wherever `names` is used |
| `go(() -> { total += count(part) })` | `Thread<int> t = spawn(() -> count(part))`<br>`total += t.join()` |

When you know that it can't happen, for a reason that the compiler does not see, put the line into `unsafe { }`. What the check does not notice is in
[docs/limits.md](docs/limits.md). The full-stack template of `firefly new --web` had such a fault itself: two visitors at once could spoil its list of messages. If you began a
project with it, the compiler now shows you the place.

### New: limits for a program

* **`firefly run --sandbox`** shuts a program in: no files, no network, no other programs, no environment variables. `--allow-read=data`, `--allow-write`, `--allow-net=example.com`,
  `--allow-listen=8080`, `--allow-env`, `--allow-run` and `--allow-unsafe` open single doors. The same goes for `firefly test`.
* What is refused is an exception that says which option would allow it.
* Programs made by `firefly build` run without limits. [What the limits don't cover](docs/security.md#limits-for-a-program)

### New: what a package can reach

* **`firefly add` shows what a package can do** before it installs it: files, network, other programs, environment variables, `unsafe` code, each with the line. In a terminal it asks;
  `--yes` answers. `firefly update` does so when a new version reaches more than the old one.
* `firefly inspect NAME` shows it without installing.

### Fixed

* **Rows of SQLite and MySQL can fill a `bool` field.** `db.select` into a data class stopped with "expected a boolean, found int".
* `firefly publish` now names the button that GitHub shows.

### Faster

* Loops inside loops check the bounds of their arrays once, before the outer loop. The program `nbody` takes about 8% less time. The other 13 programs that we measure are as
  fast as in 1.3: [Speed](docs/performance.md)

## 1.3.0 (2026-12-25): Signed downloads and packages

Until now, whoever took over the place that Firefly or a package comes from could change what you get. Now a signature shows who made it, and the keys are not
where the files are. Nothing to convert.

### Firefly itself

* **`firefly upgrade` installs only what Firefly's maintainer has signed,** and never an older version. When the signature is missing or wrong, or a file is not the
  one that was signed, it says so and changes nothing. `firefly setup --vscode` checks the extension in the same way.
* Each release has `release.txt`, a list of its files, and `release.txt.minisig`, its signature.
  [How to check a download by hand](docs/security.md#check-a-download-by-hand)
* This first step, from 1.2 or older to 1.3, is not protected yet, because those versions don't look for a signature.

### Packages

* **`firefly publish` signs each version** with your own key. It makes one the first time: keep a copy of the file.
* **`firefly.lock` remembers the key of each package's author.** A version by anybody else is refused, even if it is in the package list and the right repository.
* In the public package list, every version has to be signed. A list of your own may do without; `signed = true` in `~/.firefly/config` asks for it.
* `firefly key` shows your key, and `firefly key new` replaces it in a way that projects accept by themselves.
* `firefly publish --yank VERSION "why"` takes a version back, and is signed as well.
* `firefly update NAME --accept-key` accepts another key, for an author who lost theirs.
* A published version whose files have changed since your project began to use it is refused.

### For those who run a mirror

* `FIREFLY_UPGRADE_URL` now needs `release.txt` and its signature. A mirror of the official files works as it is. One with files of its own needs its own key, given in
  `FIREFLY_UPGRADE_KEY`.

## 1.2.0 (2026-12-24): Security

A security review of the whole of Firefly, from the compiler to the package manager. It found some 40 weaknesses in 1.1 and earlier, and this
version fixes them. **Please upgrade** (`firefly upgrade`) and build your programs again, first of all servers and what opens files or
answers from others. Nothing to convert.

### The most serious ones

* **One request could end a server** that uses `static_dir`: a range whose end is the largest number.
* **A package could delete and replace folders outside your project** through the name of a package that it uses, with `firefly add`, `install` or `run`.
* **Ordinary code could reach memory that is not its own,** without `unsafe`: a `Box<int>` cast to a `Box<string>`, also through an
  interface; a list that changed while a call in a loop was waiting; `reserve` with an enormous size; a map changed by the `equals` of its own key; an array of a value class with an
  enormous size, in WebAssembly.
* **A list or map that one thread cleared while another read it** could show that reader memory that was no longer part of it. The reader now finds an old
  element or an empty one. Such a program still needs a `Mutex`: see [docs/limits.md](docs/limits.md).
* **A program for the web could lose a value that it was still using:** what a function gave to one of its own parameters (`path = path + "/"`) was not protected while memory was
  cleaned up, and could turn into another value. Build programs for the web again.
* **Any website you had open could run programs on your computer** while `firefly playground` was running.
* **Lines could be smuggled into the answers of a server** (cookies, a whole page) through a header, a redirect or a cookie that holds text from a visitor, and into requests of the HTTP
  client through an address or a method.
* **One visitor could block a server or fill its memory:** with a form of very many parts, tiny WebSocket frames or chunks, or requests whose answers are not read. A component that failed while
  `render_to_html` made a page stopped all later pages.

### Also fixed

* PostgreSQL and MySQL servers that lie, or somebody between the two computers, could stop a program or make it calculate without end. A PostgreSQL server must now prove that it knows the
  password as well. A statement with a NUL character, or of more than 1 GB, is refused.
* The HTTP client sent `Proxy-Authorization` on to other servers after a redirect.
* `.ffb` files held the full folder names of the computer they were made on, often with a user name.
* Temporary folders had names that other users of the computer could guess and prepare. Private files stay private while they are being replaced.
* `link "-..."` and the C name of an `extern` function could pass options or code to the C compiler.
* `link(label, address)` accepted `javascript:` addresses.
* CSV and XML with very many quotes or comments took time in proportion to the square of their length.
* Every `Regex` stayed in memory for ever.
* A damaged WAV file could stop a program.
* SQLite is 3.54.1: older ones can show leftovers of memory when somebody prepared the database file ([RUSTSEC-2026-0459](https://rustsec.org/advisories/RUSTSEC-2026-0459)).
* An interface that extends a generic interface keeps its type arguments: `Lists<int>` that extends `Box<List<int>>` is a `Source<List<int>>`, and no longer a `Source<string>`.
* `with_lock` lets go of the lock when the code in it fails.

### Added

* [Writing secure programs](docs/security.md): what you can rely on, what is up to you, and what Firefly does not protect against.
* `gunzip(data, max)` and `inflate(data, max)` stop at a size that you choose.
* `tests/security.sh` attacks a server, a client, packages, bundles and the playground at every change. `firefly`'s own libraries are checked for known holes every week.

### Changed

Each of these only affects programs that did something unusual:

* `x is Box<string>`, `x as Box<string>` and `catch (Failure<string> e)` look at the type argument as well. They used to accept any `Box`.
* The inner functions of the library, whose names begin with `__`, need an `unsafe { }` block.
* Users are logged out once: sessions are now signed with a key of their own.
* The server replaces line breaks in headers, and writes `;` in a cookie's value as `%3B` (`url_decode` turns it back).
* The HTTP client refuses line breaks and other control characters in addresses, methods and headers.
* The name of a package has letters, digits, `_` and `-` only.
* The rate limit counts all addresses of one IPv6 network (/64) as one visitor.

## 1.1.0 (2026-12-24): One command installs everything

Nothing to convert.

### Installing

* **One short command,** and `firefly` works in every new terminal: the installer now adds it to the settings of bash, zsh
  or fish itself. (`FIREFLY_NO_PATH=1` leaves them alone.)

      curl -fsSL https://backsourced.github.io/firefly/install.sh | sh
      irm https://backsourced.github.io/firefly/install.ps1 | iex

* **`firefly build` needs no C compiler any more.** On Windows that saves several gigabytes of Visual Studio. With a
  C compiler the programs are still smaller and often faster, so Firefly uses one when it is there:
  [the comparison](docs/tools.md#with-and-without-a-c-compiler).
* **Web pages and programs for other systems** need no preparation either: Firefly fetches zig, the compiler for those, the first
  time it is needed (about 100 MB).
* **`firefly setup --vscode`** installs the extension for VS Code.
* **`firefly uninstall`** removes everything again, and leaves your projects alone.

### Changed

* `firefly bundle --exe` without a C compiler makes an executable of 17 MB instead of 80, which no longer compiles
  itself at every start.
* `CC=none` builds without a C compiler where there is one.
* The download grew from 37 MB to about 44.

## 1.0.0 (2026-12-24): One language for any project

The largest release so far, and the first with the
[compatibility promise](docs/compatibility.md): programs written for 1.0 keep working in every 1.x.
Because of that promise, everything that should have a better name or a clearer rule changed now.

### Upgrading

1. `firefly upgrade` installs 1.0.
2. `firefly upgrade <your project folder>` converts your code. `--check` only reports what it would change.
3. Compile. What cannot be converted is a compile error that says what to write.

These need your attention, because the compiler cannot see what you meant:

* **Whole numbers that grow too large stop the program** with an error you can catch, instead of turning
  negative. Where wrapping around is wanted, as in a hash, write `+%`, `-%` or `*%`.
* **Library functions throw exceptions** instead of returning a `Result`: `read_file(p)` gives the text. An error you do
  not catch ends the program. `try read_file(p) ?? ""` gives a value instead.
* **`"a\nb\n".lines()`** has two lines, not a third empty one.
* **`DateTime`s are equal** when they are the same moment, also in different time zones.
* **SQLite checks foreign keys.** `Db` replaces `Pg`.
* **The HTTP client follows redirects,** at most 10. `redirects: 0` gives you the redirect itself.
* **Web requests without a `Host` header, or with two lengths, are refused** with status 400.
* **A line that starts with an operator** such as `+` or `&&` continues the line before.

Converted for you: `trait` to `interface`, `Color::Red` to `Color.Red`, `json_parse` to `parse_json` (the same for CSV), `upper()` to `to_upper()`, `rand()` to `random_float()`, `as_str` to `as_string`, and calls that used
`unwrap` on a library result.

### The language

* **Exceptions** are the one way to report an error, in the library too: `try`, `catch (ValueError | IOError e)`, `throws`.
  `using` closes a file or connection at the end of the block, `defer` runs a line at the end.
* **Light tasks:** `spawn_light` starts one, 100,000 at a time are no problem, and `select` waits for several
  channels.
* **Iterators** with `yield`; ranges and iterators have `map`, `filter` and the rest, and only do the work that is asked for.
* **Enums** with fixed values and methods. Tuples compare in order.
* **Operators on your own types,** also for several types on the right; your own `[...] =`; map keys of any type.
* **Formats in text:** `"{price:>10.2}"`. Map, set and JSON literals.
* **Static methods** can be called by their bare name inside their class.

### The library

* **Files and folders, other programs,** TCP, UDP and TLS sockets.
* **`Decimal`** for money and **`BigInt`,** dates, durations and time zones.
* **TOML, YAML, XML,** JSON with other names and default values, records as CSV.
* **`encrypt` and `decrypt`,** compression, regular expressions without inputs that take forever.
* **Command-line programs** with commands and options like `git`, and their own `--help`.
* **Lists, maps and text** have many more functions, among them `sorted_by_key`, `windows`, `counts.add(word)`, `split_once` and
  `equals_ignore_case`.

### Services

* **HTTP/2,** bodies and answers in pieces, forms with files, events for the browser, compression, `Range` requests.
* **One `Db` class for SQLite, PostgreSQL and MySQL,** with encrypted connections, a pool, transactions and migrations.
* **Servers end cleanly** on Ctrl+C or `systemctl stop`: open requests finish first. `behind_proxy()` gives the visitor's
  real address behind nginx or Caddy.
* **A new HTTP client** that keeps connections and cookies.

### Tools

* **`firefly test`** with names, setup, files in parallel, coverage, and reports for CI. **`firefly bench`** compares runs.
* **Packages** with version requirements (`^1.2`), a public list, `firefly publish`, `firefly audit` for known security holes, and
  a bill of materials.
* **`firefly profile`** no longer slows the program down and draws a flame graph.
* **`firefly dev`** reloads the page when you save, and shows compile errors on it.
* **Rename and find references** in editors go by meaning, not by text.
* **`firefly fmt`** never changes what a program does; a test checks this on every program here.
* **`firefly run -e 'code'`.** A small program builds in under half a second.
* **Clear answers to habits** from Java, C#, Python, Go and Rust: `i++`, `switch`, `let`, `def`, `elif`, a `main` that
  nothing calls, and many library names.

### Faster

Compared with 0.9.0: sorting 3.4 times, `map` and `filter` 2.9 times, counting words 2.1 times, maps with number keys 1.9 times,
small objects 1.5 times. JSON and long texts took over 30 seconds because of a fault that 0.9.1 fixed, and now take less
than one. The web server answers about as many requests per second as one written in Go.

Not faster: plain loops and arrays, which already ran like Rust. **Slower:** code that does little but add whole
numbers, up to 1.5 times, because each addition is now checked. `+%` is not checked.

Five goals were not reached: `map` and `filter` over lists take 1.9 times as long as in Rust, building text 1.7, vector
arithmetic 1.6, small objects 1.55 and matrices 1.3. [Speed](docs/performance.md) has every number.

### Safer

Random and damaged input for the data formats, the web server, the HTTP client and the compiler is now part of the
tests. It found a short YAML text that used endless memory, a wrong exception for damaged XML, and requests that could hide a second one
behind a proxy. All are fixed. [SECURITY.md](SECURITY.md) says how to report a problem.

### Not in this version

Phone apps, HTTP/3, calculations on the graphics card, and signed downloads. The full list is in
[docs/limits.md](docs/limits.md).

## 0.9.1 (2026-12-23): Fast joining and printing of big lists

Fixes only. Nothing to convert.

### Fixed

* `join` on a long list copied all of the text so far for every element. Joining 80,000 pieces took
  55 seconds and now takes 0.01.
* Printing a big list, array, map or set, and turning one into text with `str` or `"{x}"`, had the
  same fault.

Adding to a text with `+=` in a long loop still copies it each time. Collect the parts in a
`List<string>` and `join` them.

## 0.9.0 (2026-12-23): Linux, Windows and Mac

Every system has a ready-to-run download, a one-line install and `firefly upgrade`. No change to the
language. Nothing to convert.

### Upgrading

On Linux, run `firefly upgrade`. On Windows and Mac, install 0.9.0 once with the line in the
[README](README.md#install); after that `firefly upgrade` works there too.

### Supported systems

* **Linux** on x86-64 and ARM64, **Windows** on x86-64, and **macOS** on Apple and Intel processors.
  [compatibility.md](docs/compatibility.md#platforms) says what was tested on each.
* **Windows on ARM** uses the x86-64 download. `firefly run` works there; `firefly build` is untested.
* **The downloads are not signed.** The one-line installers are not affected. A file downloaded in a browser
  is blocked by macOS, and Windows may warn before it runs `install.cmd`.

### New

* The download for each system is `firefly-<system>-<processor>`, with a folder of the same name inside and no
  version number, so the install steps stay the same for every version.
* The installers check the download against its checksum on every system.
* Programs made on Windows run on other PCs without the Visual C++ package.

### Faster

* **In the browser:** `sin`, `cos` and related functions. One million `sin` and `cos` took 3.15 s and now take
  0.10 s; a native program takes 0.02 s. The results are the same to the last digit.

### Fixed

* **An app window with nothing to do** kept most of a processor core busy. It now sleeps.
* **Timers** set with `after` or `every` before `run_app` never ran.
* **`quit_app()`** called from a timer could leave the window open until the next click or key.
* **App windows on macOS** froze as they opened.
* **ARM64 Linux:** programs that use a lot of memory could crash, and crash reports did not say where. Both
  affected Firefly built there from source.
* **`ui_app` on macOS** did not end when its window closed. On every system it opened a second window for a moment.
* **`ui_app`:** the answer to a `fetch` made as the window opened arrived only after the next click or key.
* **`DateTime.now()` on Windows** gave UTC. It now gives the local time.
* **On Linux, a missing `libxkbcommon-x11`** ended the program without a clear reason. The message now names the
  library.
* The hint to add Firefly to the PATH was wrong for folders with spaces in their name.
* `firefly info | head -1` and similar commands ended with an error message.

## 0.8.1 (2026-12-23): Windows and macOS fixes

No change to the language or the standard library. Nothing to convert: run `firefly upgrade`.

### Fixed

* **Windows:** programs that call `printf`-style C functions such as `snprintf` did not link.
* **macOS:** error reports from programs made with `firefly build` named the calling function instead
  of the one that failed, if the compiler had merged the two.
* The hints for old syntax (L001 and L007) said to run `firefly upgrade`, which since 0.8.0 updates
  Firefly itself. They now say `firefly upgrade .`, which converts the code.

### Windows and macOS: all language tests pass, not supported yet

With these fixes, the runtime tests and every language test program pass on a real Windows machine
and a real ARM64 Mac, both with `firefly run` and `firefly build`. The server, database, full-stack
and bundle test suites have not run there yet, and there is no ready-to-run download for either.

## 0.8.0 (2026-12-22): updates itself

No change to the language or the standard library. No code needs converting.

### Upgrading

0.7.1 and older cannot update themselves yet. Install 0.8.0 once by hand: unpack
`firefly-v0.8.0-linux-x64.tar.gz` and run `./install.sh`. From then on, `firefly upgrade` is enough.

### New

* **`firefly upgrade` installs the newest Firefly** from
  [its repository](https://github.com/backsourced/firefly/releases). It checks the download and that
  the new program starts before it replaces the old one. `firefly upgrade --check` only tells you if
  there is a newer version. In a project, it also says if your code needs converting, and does not
  change it.

### Changed

* **Converting code now needs a path:** `firefly upgrade .` instead of `firefly upgrade`. The rest of
  that command works as before.

### Fixed

* **`printf`-style C functions** (`extern ... (string fmt, ...)`) received wrong arguments on Macs with
  Apple processors.
* `firefly run` crashed with a Rust error when an `extern` C function did not exist. It now names the
  function.
* `firefly build -o folder/name` makes the folder if it is not there.

### Windows and macOS: better, but not supported yet

Tried on real machines, where 0.7.0 did not build on Windows and could not `firefly build` on a Mac:

* **macOS (ARM64):** `firefly run` and `firefly build` work. All but two of the test programs passed;
  those two and the source lines in error reports have fixes that have not been tried on a Mac yet.
* **Windows:** Firefly builds with the Microsoft toolchain, and `firefly run` works, now with
  catchable runtime errors and source lines in error reports. `firefly build` did not link programs in
  the last test; a fix has not been tried yet. It will need clang (LLVM) and the Visual Studio build tools.

There is no ready-to-run download for either yet.

## 0.7.1 (2026-12-22): easier to install

No change to the language or the standard library. Nothing to convert.

### New

* **A ready-to-run download for Linux x86-64**, `firefly-v0.7.1-linux-x64.tar.gz`. It needs no Rust
  and no compiling, and works on systems with glibc 2.28 (2018) or newer.

* Firefly is licensed under MIT or Apache 2.0, whichever you prefer.

### Fixed

* **Building from source ran out of memory.** The last step needed more than 13.5 GB, so it was
  killed (`signal: 9, SIGKILL`) on computers with 16 GB. It now needs 1.3 GB, and the whole build about
  6 GB with 16 compile jobs.
* The `firefly` program is 59 MB instead of 238 MB. It unpacks its runtime when it links, so
  `firefly build` takes about 0.15 s longer when the result is not already cached.
* **Sending on a secure WebSocket (`wss://`) could stall for seconds** in programs that connect to a
  server with `ws_connect`. Plain `ws://` and the server side were not affected.
* No more compiler warnings with Rust 1.100.
* `install.sh` can replace Firefly while it is running (for example in VS Code), says which version it
  replaced, and warns when another `firefly` comes first on your PATH.

### Known problems on Windows and macOS

0.7.0 was the first version run on real Windows and Mac machines. These are not fixed in 0.7.1:

* **Windows:** Firefly does not build with the Microsoft toolchain (`unresolved external symbol
  clock_gettime`).
* **macOS (ARM64):** Firefly builds, but `firefly build` fails to link programs (`_objc_release`), and
  the report of a stack overflow does not name the source line.

## 0.7.0 (2026-12-22): reliability

### Upgrading from 0.6

Run `firefly upgrade` in your project, then check these four points by hand:

1. **Text is counted in characters, not bytes.** `"é".len()` is 1; it was 2. Programs that use only
   ASCII text behave as before. If you need bytes (a file format, a network header), use
   `byte_len()`, `byte_at(i)` and `byte_slice(from, to)`.
2. **`catch e` now also catches runtime errors** such as a bad index or division by zero. If it
   should not, name the class you mean: `catch (IOError e)`.
3. **`var xs = [1, 2]` is a list**, as documented. In 0.6 it was an array in some places. Write
   `int[] xs = [1, 2]` for an array.
4. **Threads that change the same list or map without a `Mutex`** now stop with an error. In 0.6
   they could crash, or lose data without a word.

### New

* **Runtime errors can be caught.** `try { xs[9] } catch (IndexError e) { }` works, also in the
  browser and in cross-compiled programs. A bad index is an `IndexError`, a missing map key a
  `KeyError`, and everything else (division by zero, a failed `as`, `!!` on null, `panic`) the new
  class `RuntimeError`.
* **`int?`, `float?`, `bool?`, `char?`, `string?` and `?` on value classes.** All of `?.`, `??`, `!!`,
  `if x != null` and `if let` work on them. `p?.age` is an `int?` and no longer needs a `??`.
* **An `Option` works where a `T?` is expected, and with `??`**: `parse_int(text) ?? 0`.
* **Data classes and value classes can implement interfaces.**
* **`==` between a class value and a value of its base class or interface**, and between a `T?` and a
  `T`.
* **Arrays have the methods of lists**: `is_empty get first last copy sorted reversed sort_by swap
  filter any all find enumerate zip at`, `sum` for numbers and `join` for text. Lists have `to_list`,
  so the same call works on both.
* **Bytes of a string**: `byte_len`, `byte_at`, `byte_slice`.
* **Error codes E0023 to E0049**, with explanations in `firefly explain`. Every common error now has
  one.
* **Documents**: a [language definition](docs/language.md) whose examples are part of the test suite, a
  [compatibility promise](docs/compatibility.md), and this changelog.

### Changed

* `len`, `s[i]`, slices, `find`, `substr`, `for c in s`, `reversed`, `pad_left`, `pad_right` and the
  positions given by `Regex` count characters.
* `s.code(i)` gives the code point of a character; it gave a byte.
* `print` and `write` evaluate all their arguments before printing any of them.
* Error messages say "value class" and "data class" instead of "value struct" and "struct".
* The syntax error for a keyword or an operator shows it as written: `found 'in'`.

### Fixed

* Several threads changing one `List` or `Map` could crash the program without a message.
* Very deep recursion under `firefly run` ended without an explanation. It now says "stack overflow"
  and shows the calls that led to it.
* `reversed()`, `for c in s` and `s[i]` broke letters such as `é` into invalid pieces.
* `==` and `to_json` on a data class with a null field of a data class type crashed.
* `from_json` with `null` for such a field kept going until memory was full.
* After `if x == null { return }`, setting `x` to null in a nested block and then using it compiled
  and crashed. It is now a compile error.
* "Did you mean" suggestions no longer propose unrelated names, and know the names other languages
  use: `size` suggests `len`, `append` suggests `push`, `println` suggests `print`.
* A mistyped `for (x in xs)`, `a ? b : c` or `{"key": value}` gets a message that shows the Firefly
  form.

### Known limits

* A stack overflow, running out of memory and a deadlock end the program and cannot be caught.
* Windows, macOS and ARM64 are untested in this version; see
  [the platform table](docs/compatibility.md#platforms).

## 0.6.0

* No `new`; `data class` and `value class` replace `struct` and `impl`; `[1, 2, 3]` is a list; raw
  strings.
* `firefly upgrade`, `lint`, `watch`, `profile`, `package`, `docs-site` and `playground`.
* Error codes with `firefly explain`, and "did you mean" suggestions.
* A build cache; a debugger, rename and quick fixes in VS Code.
* `Regex`, gzip, `DateTime`, CSV, `ArgParser` and `Log`.

## 0.5.0

* A GPU game engine for 2D and 3D with sound, physics, models and browser export.
* A component UI for desktop windows, web pages and server-rendered HTML.
* An event-driven server core with WebSockets, sessions, password hashing and PostgreSQL.
* Modules, value types, null safety for classes and generic bounds.
* An incremental garbage collector.
