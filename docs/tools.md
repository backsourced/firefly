# The tools

| command | what it does |
|---|---|
| `firefly new --app / --game / --web name` | start a desktop/web app, a game, or a full-stack site from a template |
| `firefly run`, `firefly build`, `firefly test` | run (JIT), build a native executable (cached when nothing changed), run `tests/` |
| `firefly run --sandbox`, `--allow-read=...`, ... | run or test a program that reaches only what you allow: see [security.md](security.md#limits-for-a-program) |
| `firefly watch [run\|test] [file]` | re-run whenever a source file is saved |
| `firefly lint [--deny]` | warnings: unused variables and imports, unreachable code, empty `catch`, self-comparison, naming, old syntax (`// lint: allow L002` silences one line) |
| `firefly explain E0004` | the long explanation of an error code, with a wrong and a right example |
| `firefly run -e 'print(1 + 2)'` | run a line of code |
| `firefly dev` | a full-stack project: build, run, and reload the page at each change |
| `firefly bench`, `firefly test --coverage` | see [testing.md](testing.md) |
| `firefly add`, `inspect`, `update`, `audit`, `publish`, `key`, ... | see [packages.md](packages.md) |
| `firefly upgrade [--check]` | install the newest Firefly from its repository, if its maintainer has signed it (`--check`: only say if there is one) |
| `firefly uninstall [--yes]` | remove Firefly, what it keeps in its cache, and its line in the settings of your shell; your projects stay |
| `firefly setup [--vscode]` | make the command `firefly` work in every new terminal (the installer does this); `--vscode`: install the extension for VS Code |
| `firefly upgrade [--check] <paths>` | rewrite code (and Markdown code blocks) written for older Firefly versions |
| `firefly profile [file]` | run at normal speed and show which functions and lines take the time; `--flame page.html` |
| `firefly emit-ir file.ffx -o file.ffir`, `emit-tokens`, `emit-syntax`, ... | what each step of the compiler makes of a program, for work on compilers: see [ir.md](ir.md) |
| `firefly build --with-backend file.ffx` | an executable that can make machine code itself, for a compiler written in Firefly: see [bootstrap.md](bootstrap.md) |
| `firefly package [--targets host,web,ffb,windows-x64]` | ready-to-ship files: Linux `.tar.gz` + `.deb`, macOS `.app` (zipped), Windows zip, a web zip, the `.ffb` |
| `firefly bundle app.ffx -o app.ffb` | one portable file; the first run builds a native copy into the cache, later runs start it directly |
| `firefly docs-site -o site` | this documentation as a static website with search (for GitHub Pages or any host) |
| `firefly playground` | the docs plus a page that runs Firefly code, on `http://127.0.0.1:8090` (local only) |
| `firefly fmt [--check] [paths]` | put the code of files, folders or the whole project in the usual form; `--check` only reports |
| `firefly doc`, `firefly repl`, `firefly lsp` | API docs, interactive session, language server |
| `firefly debug file.ffx` | a debug build in gdb/lldb; in VS Code, press F5 on a `.ffx` file (type "Firefly") |

The VS Code extension (`editors/vscode`, `firefly-lang.vsix`) provides:

* highlighting, completion, hover, go-to-definition; find references and rename by meaning, so a method and a
  variable of the same name don't mix;
* quick fixes, parameter hints, formatting;
* errors and lint warnings as you type;
* the debugger;
* run, test and watch commands.

## Errors and debugging

**Compile errors**: `check`, `run` and `build` report every independent error in one pass,
sorted by position (the first 20, then `... and N more errors`), and exit with status 1. The
parser resumes at the next statement or top-level item after a syntax error; the checker
resumes at the next statement, function and class. One mistake gives one error: a variable
whose declaration failed is still declared, and later statements that use it are not
reported again. The language server (`firefly lsp`) shows the same list.

```
error: expected int, found string
 --> app.ffx:2:13
...
error: undefined function 'mystery'
 --> app.ffx:9:9
...
2 errors found
```

**Stack traces**: a runtime error (bounds, division by zero, `panic`, unwrap of `None`, ...) or
an uncaught exception prints the Firefly call stack, innermost first, with `run` (JIT) and with
executables from both backends; each thread prints its own stack, recursion is folded, and
library frames show as `(std)`:

```
runtime error (line 12): index 5 is out of bounds for length 3
  at boom (app.ffx:12)
  at middle (app.ffx:15)
  at main.<lambda> (app.ffx:19)
  at List.map (std)
  at main (app.ffx:19)
```

Nothing is recorded while the program runs: the stack is walked only when the error ends the
process (or once per exception, at its first `throw`, so the trace shows the throw site). C
executables carry line tables (`-g1`, `#line` directives) read by the symbolizer; Cranelift
code keeps frame pointers and a table of call-site lines. The hot code is byte-identical with
and without traces (fib, sieve, mandel, matmul measured equal within noise); executables grow
by ~20 KB. `--no-trace` (for `build` and `run`) leaves the tables out; `FIREFLY_TRACE=0`
silences traces at run time. A runtime error caught by the HTTP server (turned into a 500)
prints nothing. The WebAssembly target prints the message only.

**Debuggers**: `firefly build --debug` (C backend) compiles with `-O0 -g3`; the debug info maps
to the `.ffx` sources, functions are named `fn_<name>` (`fn_Point_norm`, the entry point is
`firefly_user_main`) and locals keep their Firefly names. `firefly debug` builds that way and
starts gdb (lldb if there is no gdb, or with `--lldb`):

```
firefly debug app.ffx --break app.ffx:12 --break fib -- arg1 arg2
firefly debug app.ffx --break app.ffx:5 --batch   # stop, print bt + locals, continue
```

```
Thread 2 "app" hit Breakpoint 1, fn_fib (n=2) at app.ffx:5
5	    return a + b
#0  fn_fib (n=2) at app.ffx:5
#1  fn_fib (n=3) at app.ffx:3
#2  firefly_user_main () at app.ffx:10
(gdb) print a
$1 = 1
```

Values are raw 64-bit words: ints and floats print as themselves, strings and objects as
addresses. Cranelift executables (`--backend cranelift`) give gdb/lldb function names and
complete backtraces (frame pointers) but no line numbers or locals.

## REPL

`firefly repl` keeps one process and one heap for the whole session. Each input is compiled
to a new JIT module and runs **exactly once**: top-level variables live in session cells that
later inputs bind to (`int n = 0`, then `n += 1` really increments), definitions (functions,
classes, enums, interfaces, constants, macros, externs) are kept and can
be redefined (variables of a redefined type are dropped with a note), and an expression prints
its value and static type and is stored in `it`. A runtime error is reported and the session
continues. Commands: `:type expr`, `:vars`, `:defs`, `:load file` (definitions kept,
statements run once), `:reset`, `:quit`.

```
» int counter = 0
» int bump() { counter += 10; return counter }
defined bump
» bump()
10 : int
» counter
10 : int
» List<string> names = ["a", "b"]
» names[5]
runtime error: index 5 is out of bounds for length 2 (line 1)
» :type names.len() > 1
bool
```

## Bundles

A `.ffb` bundle **carries source code** (every file of the program, plus a SHA-256 checksum
that is verified before running, so a truncated or corrupted bundle is refused — integrity, not
secrecy or authenticity). It runs on any OS with Firefly installed. `--strip` removes comments,
doc comments and indentation but renames nothing and keeps line breaks (error line numbers stay
right); it is light minification, not obfuscation. `bundle --exe` compiles a native executable
like `firefly build`. With `--embed-compiler` the file holds the Firefly compiler and your source instead (about 85 MB).

## With and without a C compiler

`firefly build` needs nothing but Firefly. When it finds a C compiler (gcc or clang; on Windows clang with the
Visual Studio build tools), it uses that, because the result is better:

| | with | without |
|---|---|---|
| Size of a small program | 2 MB | 17 MB |
| Speed | the numbers in [performance.md](performance.md) | half of our 19 speed programs take less than 1.3 times as long; those that only calculate take 2 to 9 times as long |
| Time to build a small program | under half a second | a tenth of a second |
| Inline assembly, `printf`-like C functions, static C libraries, `--debug` | yes | no, and the compiler says so |

Both ways print the same: every test program runs both ways. `CC=clang` chooses a compiler, `CC=none` builds without one.

Web pages (`--target wasm`) and programs for other systems (`--target windows-x64`) are always built with
[zig](https://ziglang.org), a C compiler that brings what those need. If there is none, Firefly fetches it the first time:
about 100 MB from the Python package index, checked against a fixed checksum, 410 MB in `~/.firefly/cache/zig`. With
`FIREFLY_NO_DOWNLOAD=1` it never fetches anything and says what to install.
