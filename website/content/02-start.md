=== install | Start | Install | Get the `firefly` command on your computer.
Firefly is built from its [source code on GitHub](https://github.com/backsourced/firefly). You need [Rust](https://rustup.rs) and a C compiler (gcc or clang).

```text
git clone https://github.com/backsourced/firefly
cd firefly
cargo build --release
cargo install --path .
firefly --version
```

The first build takes several minutes. `cargo install` puts `firefly` in `~/.cargo/bin`. If the shell says "command not found", add that folder to your `PATH`:

```text
echo 'export PATH="$HOME/.cargo/bin:$PATH"' >> ~/.bashrc
source ~/.bashrc
```

## What each part needs

| To do this | You also need |
|---|---|
| run programs with `firefly run` | nothing |
| make executables with `firefly build` | gcc or clang |
| build for the browser or another system | zig: `pip install ziglang` |
| run browser builds in the terminal | Node.js 18 or newer |
| debug | gdb, or lldb on a Mac |

`firefly info` shows what it found.

## Editor

Install the extension in VS Code: open Extensions, choose "Install from VSIX" in the "…" menu, and pick `firefly-lang-0.7.0.vsix` from the [releases](https://github.com/backsourced/firefly/releases). You get colours, errors while you type, completion, hover help, go to definition, find references, rename, quick fixes, formatting and a debugger (F5). `firefly lsp` is the language server behind it, for other editors.

## Where it runs

Firefly is tested on Linux x86-64. The code for Windows and macOS is written, but it has not been tested on a real Windows or Mac computer. See [Platforms and limits](#platforms).

=== first-program | Start | Your first program | From an empty file to a finished executable.
Make a file called `hello.ffx`:

```firefly
print("Hello, Firefly!")
```

Run it with `firefly run hello.ffx`. That is the whole program: the code at the top of the file just runs.

## Something bigger

This one counts words. It uses a function, a map and a loop.

```firefly
Map<string, int> count_words(string text) {
    Map<string, int> counts = Map<string, int>()
    for word in text.lower().split(" ") {
        counts[word] = counts.get_or(word, 0) + 1
    }
    return counts
}

for word, n in count_words("the cat saw the other cat") {
    print("{word.pad_right(6, " ")} {n}")
}
```

## Give it to someone

| Command | Makes |
|---|---|
| `firefly build hello.ffx -o hello` | a fast executable for this computer |
| `firefly bundle hello.ffx -o hello.ffb` | one portable file that runs wherever Firefly is installed |
| `firefly build --target wasm hello.ffx -o web/hello` | a web page |
| `firefly package hello.ffx` | ready-to-ship files for your system |

## Start a real project

| Command | Starts |
|---|---|
| `firefly new myapp` | a program or library |
| `firefly new --app notes` | a desktop and web app |
| `firefly new --game coins` | a 2D game |
| `firefly new --web shop` | a website with a server |

Next: [Syntax basics](#syntax), then [Variables and types](#types).

=== contribute | Start | Contribute | Firefly is open source, and help is welcome.
The code, the documentation and every earlier version are [on GitHub](https://github.com/backsourced/firefly).

- **Found a bug?** [Open an issue](https://github.com/backsourced/firefly/issues/new/choose) with the smallest program that shows it, and the output of `firefly info`.
- **Have an idea?** Open an issue before you write code, and show how the new code would look.
- **Want to fix something?** The [contributing guide](https://github.com/backsourced/firefly/blob/main/CONTRIBUTING.md) explains how to build and test Firefly and send your change.
- **Have a Windows, Mac or ARM computer?** Firefly has not been tested on real ones yet. Tell us what works and what does not.
