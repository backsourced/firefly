=== install | Start | Install | From nothing to a running program, one step at a time.
This takes about five minutes on **Linux** with a normal 64-bit PC (x86-64). Windows and Mac [are not supported yet](#install--windows-and-mac). You type every command below in a terminal.

@@route@@

## Step: Check your computer

```sh
uname -sm
ldd --version | head -1
```

```out
Linux x86_64
ldd (GNU libc) 2.39
```

The first line must say `Linux x86_64`. The number at the end of the second must be 2.28 or higher, which nearly every Linux from 2019 or later has.

## Step: Install Firefly

```sh route="Download"
curl -fsSL https://raw.githubusercontent.com/backsourced/firefly/main/packaging/install.sh | sh
```

```out route="Download"
Firefly installed in /home/you/.firefly/bin/firefly
Add it to your PATH, e.g. in ~/.bashrc or ~/.zshrc:
    export PATH="/home/you/.firefly/bin:$PATH"
```

<p data-route="Download">This downloads 35 MB. It needs no administrator rights, and everything goes into the folder <code>.firefly</code> in your home folder.</p>

<p data-route="Build it yourself">Install git and a C compiler first. Choose your system:</p>

```sh route="Build it yourself" tab="Ubuntu, Debian, Mint"
sudo apt install git curl build-essential
```

```sh route="Build it yourself" tab="Fedora"
sudo dnf install git curl gcc
```

```sh route="Build it yourself" tab="Arch, Manjaro"
sudo pacman -S --needed git curl base-devel
```

<p data-route="Build it yourself">Then install Rust, the language Firefly is written in. Press Enter when it asks:</p>

```sh route="Build it yourself"
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
. "$HOME/.cargo/env"
```

<p data-route="Build it yourself">Now get Firefly and build it. This takes 5 to 15 minutes and about 6 GB of memory and 3 GB of disk space:</p>

```sh route="Build it yourself"
git clone https://github.com/backsourced/firefly
cd firefly
./install.sh
```

```out route="Build it yourself"
Installed firefly 0.8.1 in /home/you/.firefly/bin/firefly
Add this line to ~/.bashrc (or ~/.zshrc), then open a new terminal:
    export PATH="/home/you/.firefly/bin:$PATH"
```

## Step: Let your terminal find it

```sh tab="bash (most systems)"
echo 'export PATH="$HOME/.firefly/bin:$PATH"' >> ~/.bashrc
source ~/.bashrc
```

```sh tab="zsh"
echo 'export PATH="$HOME/.firefly/bin:$PATH"' >> ~/.zshrc
source ~/.zshrc
```

```sh tab="fish"
fish_add_path ~/.firefly/bin
```

Not sure which one you have? `echo $SHELL` tells you. Then check that it works:

```sh
firefly --version
```

```out
firefly 0.8.1
```

## Step: Run your first program

```sh
firefly new hello
cd hello
firefly run
```

```out
created project 'hello'
  cd hello && firefly run
Hello, world!
```

The program is in `src/main.ffx`. Open it in any text editor, change something, and run it again.

## Step: Make a program you can share

This turns your project into one file that runs on other Linux computers without Firefly. It needs a C compiler. If you downloaded Firefly and have none, install one first (`sudo apt install gcc`, or the same with `dnf` or `pacman -S`).

```sh
firefly build -o hello
./hello
```

```out
built hello
Hello, world!
```

## Step: Set up your editor

In VS Code, open Extensions, choose "Install from VSIX" in the "…" menu, and pick the file `firefly-lang-0.8.1.vsix` from the [releases](https://github.com/backsourced/firefly/releases). You get colours, errors while you type, completion, rename, formatting and a debugger (F5).

Any other editor that supports language servers can use `firefly lsp`.

That is everything. Next: [your first program](#first-program), or [the language](#syntax).

## When something goes wrong

| You see | Do this |
|---|---|
| `firefly: command not found` | Do step 3 again, then open a new terminal. |
| `download failed` | The download may not be online yet. Choose "Build it yourself" at the top. |
| `does not start on this system` or `GLIBC_2.28 not found` | Your Linux is older than the download supports. Choose "Build it yourself". |
| `cargo not found` | Run `. "$HOME/.cargo/env"`, or open a new terminal. |
| `signal: 9, SIGKILL` while building | The computer ran out of memory. Get the newest version with `git pull`, since version 0.7.0 needed over 13 GB. Close other programs, or build with fewer jobs: `CARGO_BUILD_JOBS=2 ./install.sh`. |
| `firefly build` cannot find a C compiler | Install gcc or clang. |
| `cannot check for a new version` | `firefly upgrade` could not reach GitHub. Check your connection and try again. |
| the version is still the old one | `which -a firefly` shows every copy. Remove the one that is not in `.firefly`. |

`firefly info` shows what Firefly found on your computer.

## Update or remove

```sh
firefly upgrade
```

This installs the newest Firefly. It checks the download, and that the new program starts, before it replaces the old one. `firefly upgrade --check` only tells you if there is a newer version. Your projects are not touched.

**On 0.7.1 or older?** Those versions cannot update themselves. Do step 2 once more to get the newest version. From then on, `firefly upgrade` is enough.

To convert a project written for an older Firefly, give its folder: `firefly upgrade .` See [Versions and upgrades](#versions).

To remove Firefly, delete its folders and the line you added in step 3:

```sh
rm -r ~/.firefly ~/.cache/firefly
```

## Windows and Mac

- **Windows and Macs with Apple silicon:** close. On real machines every language test program passes, with `firefly run` and `firefly build`. The server, database, full-stack and bundle tests have not run there, and nobody has opened a window.
- **Mac with Intel, and Linux on ARM:** nobody has tested them.

There is no ready-made download for these. Details are under [Platforms and limits](#platforms).

## Extra tools for some jobs

| To do this | You also need |
|---|---|
| run programs with `firefly run` | nothing |
| make executables with `firefly build` | gcc or clang |
| build for the browser or another system | zig: `pip install ziglang` |
| run browser builds in the terminal | Node.js 18 or newer |
| debug | gdb |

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

=== speed | Start | How fast it is | Race Firefly against Rust, and see where it wins and where it loses.
Firefly programs are compiled to machine code, like Rust programs. Here are five small programs, written the same way in both languages. Press **Race** to see them run.

@@race@@

## What was measured

@@measured@@

The programs are in the [bench folder](https://github.com/backsourced/firefly/tree/main/bench), so you can run the race on your own computer. Your times will be different. Differences below 10% are too small to mean anything.

## Where Firefly is slower

- **Very short loops over small values**, like the planets above. Firefly checks more often than Rust whether memory should be cleaned up, and that shows when a loop has almost nothing else to do.
- **Big tables of numbers**, by a smaller amount.
- **`sin`, `cos` and similar functions in the browser.** They give exactly the same result on every system, but there they are far slower than in a program on your computer. Work them out once per frame instead of once per object where you can.

## In the browser

A Firefly program in a web page runs as WebAssembly, which is not the same as the machine code raced above. The Game, Blocks and Swarm programs on the [front page](#home) have a speed test under them. Hold **Add more**, or press **Find the limit**, and it adds things until the picture stops being smooth.

The milliseconds shown there are measured in your browser. They are the time the program needs for one frame: moving everything and sending the drawing commands. The graphics card's own work is not included. A picture is smooth at 60 frames a second, which leaves 16.7 ms for each.

=== contribute | Start | Contribute | Firefly is open source, and help is welcome.
The code, the documentation and every earlier version are [on GitHub](https://github.com/backsourced/firefly).

- **Found a bug?** [Open an issue](https://github.com/backsourced/firefly/issues/new/choose) with the smallest program that shows it, and the output of `firefly info`.
- **Have an idea?** Open an issue before you write code, and show how the new code would look.
- **Want to fix something?** The [contributing guide](https://github.com/backsourced/firefly/blob/main/CONTRIBUTING.md) explains how to build and test Firefly and send your change.
- **Have a Windows, Mac or ARM computer?** Firefly does not fully work there yet. The [platform table](#platforms) says what fails, and fixes are welcome.
