=== cli | Reference | Command line | Every `firefly` command and option.
`firefly app.ffx` is short for `firefly run app.ffx`.

## Run

| Command | What it does |
|---|---|
| `firefly run [file] [args]` | compiles in memory and runs; without a file, runs the project |
| `firefly run -e 'print(1 + 2)'` | runs a line of code |
| `firefly run --sandbox [file]` | runs a program that reaches only what you allow: see the options below |
| `firefly run --target wasm file` | builds for the browser and runs it in Node.js |
| `firefly repl` | an interactive session |
| `firefly watch [run\|test\|build] [file]` | runs again whenever a source file is saved |
| `firefly check [file]` | checks types without running; reports up to 20 errors, and warns about [shared data](#concurrency--sharing-data) in code that never runs, and about mistakes in [generic functions](#generics--functions-that-nothing-calls) that nothing calls |
| `firefly test [files]` | runs the [tests](#testing); `--filter`, `--coverage`, `--junit` and more |
| `firefly bench [files]` | measures the `bench` blocks; `--save` and `--compare` show what became faster |

| Option of `run` and `test` | What it allows |
|---|---|
| `--sandbox` | nothing outside the program: no files, no network, no other programs, no environment variables |
| `--allow-read[=PATHS]` | reading files; with `=data,config.toml` only these files and folders |
| `--allow-write[=PATHS]` | changing, making and deleting files |
| `--allow-net[=HOSTS]` | connecting to other computers, such as `example.com`, `*.example.com` or `example.com:443` |
| `--allow-listen[=PORTS]` | waiting for connections, as a server does |
| `--allow-env[=NAMES]` | reading environment variables |
| `--allow-run` | starting other programs, which can then do everything |
| `--allow-unsafe` | `unsafe`, `extern`, `link`, `asm` and [`.ffir` files](#ir), which can get around the limits |

One `--allow-...` alone closes everything else. A program made by `firefly build` runs without limits. More under [Limits for a program](#security--limits-for-a-program).

## Build

| Command | What it does |
|---|---|
| `firefly build [file] [-o out]` | makes a native executable |
| `firefly bundle [file] [-o out]` | makes one portable `.ffb` file |
| `firefly package [file] [-o dist]` | makes ready-to-ship files; choose with `--targets host,web,ffb,windows-x64` |
| `firefly emit-c [file] [-o out.c]` | shows the generated C code |
| `firefly clean` | removes build output |

| Option of `build` | What it does |
|---|---|
| `--backend c` or `cranelift` | the code generator; C makes the fastest programs and is used when there is [a C compiler](#c-compiler) |
| `--target wasm` | a web page: `.wasm`, `.js` and `.html` |
| `--target windows-x64` | another system: also `linux-x64-static`, `linux-arm64`, `windows-arm64`, `macos-x64`, `macos-arm64` |
| `--with-backend` | for a compiler written in Firefly: the executable can make machine code itself. See [Building Firefly](#bootstrap) |
| `--native` | tunes for this computer's processor |
| `--debug` | keeps everything a debugger needs |
| `--no-trace` | leaves out call stacks for crashes |
| `--no-bounds-checks` | faster, but a bad position is no longer caught |
| `--export f,g` | makes functions callable from JavaScript |

| Option of `bundle` | What it does |
|---|---|
| `--strip` | leaves out comments and indentation |
| `--exe` | makes a native executable instead |
| `--embed-compiler` | makes an executable that contains the compiler and your source |

A `.ffb` file contains your source code.

Building a program twice gives the same executable, byte for byte, whatever folder it is in, with the same Firefly, options and C compiler on the same system. `--debug` is the exception: it names the folder of the source.

## Projects and packages

| Command | What it does |
|---|---|
| `firefly new <name>` | a new project; add `--app`, `--game` or `--web` for a template |
| `firefly init` | turns this folder into a project |
| `firefly dev [--port N]` | for websites: builds the browser part, runs the server, and reloads the page at each change; compile errors show on the page |
| `firefly add <name>[@version]` | uses a [package](#packages); also `add <name> <folder>` and `add <name> git:<url>#<tag>`. Shows [what it can reach](#packages--what-a-package-can-reach) and asks first; `--yes` does not ask |
| `firefly inspect <name>[@version]` | shows what a package can reach, without installing it; also for a `git:` address or a folder |
| `firefly remove <name>` | stops using it |
| `firefly install [--locked]` | fetches what `firefly.toml` lists; `--locked` never changes `firefly.lock` |
| `firefly update [name]` | moves packages to newer versions that you accept; `firefly update <name> --accept-key` also accepts that the author has another key. Asks when a new version reaches more than the old one |
| `firefly outdated`, `firefly tree` | newer versions; what needs what |
| `firefly search <word>` | searches the public package list |
| `firefly publish [--dry-run]` | signs a version of your package and announces it; `--yank <version> "<reason>"` takes one back |
| `firefly key [new]` | shows the key that you sign packages with; `new` replaces it. See [Packages](#packages) |
| `firefly audit` | known security holes in what the project uses |
| `firefly sbom [-o file]` | a bill of materials, in the CycloneDX format |

## Tools

| Command | What it does |
|---|---|
| `firefly fmt [--check] [paths]` | tidies the layout of files, folders or the whole project |
| `firefly lint [--deny] [paths]` | warns about likely bugs. See [Lint rules](#lint). |
| `firefly explain [code]` | explains an error. See [Error codes](#error-codes). |
| `firefly upgrade [--check]` | installs the newest Firefly, if it has Firefly's signature; `--check` only says if there is one |
| `firefly upgrade [--check] <paths>` | rewrites older code in these files or folders to the current syntax; `--check` only lists what would change |
| `firefly setup [--vscode]` | makes the command `firefly` work in every new terminal, which the installer does already; `--vscode` installs the extension for VS Code |
| `firefly uninstall [--yes]` | removes Firefly and what it keeps in its cache; your projects stay |
| `firefly profile [file] [-- args]` | shows which functions and lines take the time, at normal speed; `--flame page.html` draws it |
| `firefly debug <file> [--break file:line]` | opens the program in gdb or lldb |
| `firefly doc <paths> [-o out.md]` | makes documentation from `///` comments |
| `firefly docs-site [-o site]` | makes a website from the documentation in the release |
| `firefly playground [--port N]` | a local page for trying out code |
| `firefly lsp` | the language server for editors |
| `firefly info` | version, platform and the tools it found |
| `firefly --version`, `firefly --help` | version, list of commands |

## For work on compilers

These show what each step of the compiler makes of a program. More under [The form of a checked program](#ir).

| Command | What it does |
|---|---|
| `firefly emit-tokens <files>` | the text, split into words and signs |
| `firefly emit-syntax <files>` | the syntax tree of single files |
| `firefly emit-linked <file>` | the syntax tree of the whole program, with every name resolved |
| `firefly emit-checked <file>` | the program with all types found |
| `firefly emit-messages <files>` | all errors and warnings |
| `firefly emit-ir <file> [-o out.ffir]` | the checked program, in a form that `run`, `build` and `emit-c` accept |

=== error-codes | Reference | Error codes | What the compiler's messages mean and how to fix them.
`firefly explain E0004` prints the same text in the terminal. In the examples, "wrong" marks the line that causes the error.

@@errors@@

=== lint | Reference | Lint rules | Warnings from `firefly lint` about likely bugs and old style.
| Code | Warns about |
|---|---|
| L001 | `new` before a constructor; it is not needed |
| L002 | a local variable that is never used |
| L003 | an import that is never used |
| L004 | a value compared with itself, such as `x == x` |
| L005 | an empty `catch` block, which hides the error |
| L006 | names: types are `UpperCamelCase`, functions and variables start lower case |
| L007 | old type syntax: `struct`, and `impl` blocks next to their class |
| L008 | code after `return`, `break`, `continue` or `throw`, which never runs |

Silence one line with a comment `// lint: allow L002`, or the whole file with `// lint: allow-file L002`. `firefly lint --deny` makes warnings fail the command, for automatic checks. `firefly upgrade <folder>` fixes L001 and L007.

=== environment | Reference | Environment variables | Settings read from the environment.
| Variable | What it does |
|---|---|
| `FIREFLY_HOME` | where Firefly keeps its own files; also searched for imports in `lib/` |
| `FIREFLY_CACHE` | folder for the build cache |
| `FIREFLY_REGISTRY` | another package list: a git address, with `#branch` for a branch |
| `FIREFLY_LOG` | level for `Log`: `debug`, `info`, `warn`, `error` or `off` |
| `FIREFLY_TRACE` | `0` switches off call stacks in error messages |
| `CC` | the C compiler for `firefly build`; `none` builds without one |
| `FIREFLY_NO_DOWNLOAD` | `1`: never fetch zig, only say what to install |
| `FIREFLY_NO_PATH` | `1`: the installer leaves the settings of the terminal alone |
| `FIREFLY_ZIG` | the zig program to use for browser and cross builds |
| `FIREFLY_NODE` | the Node.js program for `run --target wasm` |
| `FIREFLY_KEEP_C` | `1` keeps the generated C code next to the output |
| `FIREFLY_CFLAGS`, `FIREFLY_CROSS_CFLAGS`, `FIREFLY_WASM_CFLAGS` | extra options for the C compiler |
| `FIREFLY_WASM_STACK` | stack size in the browser, 16 MiB by default |
| `FIREFLY_GC_MODE` | `incremental` or `stw` (stop everything while collecting) |
| `FIREFLY_GC_TRIGGER` | how much to allocate before collecting, in percent of live memory |
| `FIREFLY_GC_THRESHOLD` | heap size in bytes at which collection starts |
| `FIREFLY_GC_STATS` | `1` prints a memory summary at the end |
| `FIREFLY_UI_SNAPSHOT` | draws an app to a PNG file instead of a window |
| `FIREFLY_UI_SCRIPT` | clicks and types in an app from a script, for tests |
| `FIREFLY_UI_HEADLESS` | `1` runs an app without a window |
| `FIREFLY_GFX_SNAPSHOT` | draws a game to a PNG file |
| `FIREFLY_GFX_SCRIPT` | plays a game from a script |
| `FIREFLY_GFX_FRAMES`, `FIREFLY_GFX_SCALE` | number of frames and screen scale for snapshots |
| `FIREFLY_AUDIO_OUT` | records a game's sound to a WAV file |
| `FIREFLY_UPGRADE_URL` | another address for `firefly upgrade` to fetch new versions from |
| `FIREFLY_UPGRADE_KEY` | the public key of that address, if it signs with its own |
| `FIREFLY_PUBLISH_KEY` | another file for the key that `firefly publish` signs with |
| `FIREFLY_CA_FILE` | certificates to trust for HTTPS |
| `HTTPS_PROXY`, `http_proxy`, `ALL_PROXY`, `NO_PROXY` | the proxy that the HTTP client uses |

=== platforms | Reference | Platforms and limits | What has been tested, and what Firefly cannot do yet.
A system counts as supported only after every test has run on a real machine of that kind.

| System | Status in 2.2 |
|---|---|
| Linux, x86-64 and ARM64 | supported, with glibc 2.28 (2018) or newer |
| Windows 10 and 11, x86-64 | supported; tested on Windows Server 2025, which shares its core with Windows 11 |
| Windows on ARM | uses the x86-64 download through Windows' own translation. `firefly run` works; `firefly build` and the full tests have not been tried |
| macOS 11 or newer, Apple and Intel processors | supported |
| Browser and Node (WebAssembly) | tested in Chrome and Node |
| Firefox and Safari | untested |
| 32-bit PCs, RISC-V and others | no download, untested |
| Phones | not supported |

On each supported system the full tests ran on a real machine: the language, `firefly run` and `firefly build`, bundles, servers, databases, full-stack websites, browser programs, windows and `firefly upgrade`. The download was also installed and used on a clean machine.

**Not tested anywhere:** the oldest system versions in the table, and Windows and macOS with a real graphics card.

@@limits@@

=== versions | Reference | Versions and upgrades | What a version number promises, and how to move to a new one.
Since Firefly 1.0 there is a promise: a program keeps working in every version with the same first number. What was written for 2.0 works in every 2.x.

Firefly 2.0 changed one thing: the compiler refuses data that several threads change [without a lock](#concurrency--sharing-data). Programs without threads, and those that already use locks, need no change.

Versions are written `major.minor.patch`.

| Change | Before 1.0 | From 1.0 |
|---|---|---|
| **Patch**, 0.7.0 to 0.7.1 | fixes only; your programs keep working unless they relied on the bug | the same |
| **Minor**, 0.7 to 0.8 | may change the language; every change is in the [timeline](#timeline) with what to do | only adds things |
| **Major**, 1 to 2 | | may change the language |

## Getting the newest Firefly

```text
firefly upgrade --check     only say if there is a newer version
firefly upgrade             install it
```

The new version comes from [GitHub](https://github.com/backsourced/firefly/releases). Its checksum is checked, and it has to start, before it replaces the old one. If a step fails, nothing is changed. This works from 0.8.0 on Linux and from 0.9.0 on Windows and Mac; an older Firefly has to be [updated by hand](#install--update-or-remove) once.

## Converting older code

```text
firefly upgrade --check .   only list what would change in this folder
firefly upgrade .           rewrite the code in this folder
```

Before 0.8.0 this command took no path. Now it needs one: a file or a folder.

- `firefly upgrade <folder>` converts old code wherever its meaning is clear from the text. Running it twice does no harm.
- What it cannot convert is listed for that version in the [timeline](#timeline).
- Where possible, an old form keeps working for at least one more minor version, and `firefly lint` points it out.

## What the promise covers

- the language
- the library, except names that start with `__`
- the commands and options that `firefly --help` shows
- the meaning of error codes, though the wording of a message may change
- `.ffb` files: a newer Firefly runs files made by an older one

New names in the library don't get in your way: your own functions, classes and methods win over those of the library with the same name.

It does not cover the C code Firefly generates, the [`.ffir` form](#ir), how objects are laid out in memory, how fast a program runs, or `unsafe` and `asm` code that depends on those.
