# Changelog

All notable changes to Firefly. Versions follow the rules in
[docs/compatibility.md](docs/compatibility.md).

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
