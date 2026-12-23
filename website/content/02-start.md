=== install | Start | Install | From nothing to a running program, one step at a time.
This takes about five minutes on Linux, Windows and Mac. Choose your computer, and the steps change to fit. You type the commands below in a terminal.

@@route@@

## Step: Check your computer

```sh route="Linux,Build it yourself"
uname -sm
ldd --version | head -1
```

```out route="Linux,Build it yourself"
Linux x86_64
ldd (GNU libc) 2.39
```

<p data-route="Linux">The first line must end in <code>x86_64</code> (a normal PC) or <code>aarch64</code> (ARM, such as a Raspberry Pi with a 64-bit system). The number at the end of the second must be 2.28 or higher, which nearly every Linux from 2019 or later has.</p>

<p data-route="Build it yourself">Use this if there is no download for your system, or if you want to change Firefly itself. The download gives the same result in less time. On a Mac the second command does not exist, which is fine.</p>

<p data-route="Windows">Press the Windows key and R, type <code>winver</code>, and press Enter. You need Windows 10 or 11. Then open <strong>PowerShell</strong> from the Start menu.</p>

<p data-route="Mac">Open the Apple menu and choose <strong>About This Mac</strong>. You need macOS 11 or newer. Apple and Intel processors both work. Then open the <strong>Terminal</strong> app.</p>

## Step: Install Firefly

```sh route="Linux,Mac"
curl -fsSL https://raw.githubusercontent.com/backsourced/firefly/main/packaging/install.sh | sh
```

```sh route="Windows"
irm https://raw.githubusercontent.com/backsourced/firefly/main/packaging/install.ps1 | iex
```

```out route="Linux"
Firefly installed in /home/you/.firefly/bin/firefly
Add it to your PATH, e.g. in ~/.bashrc or ~/.zshrc:
    export PATH="/home/you/.firefly/bin:$PATH"
```

```out route="Mac"
Firefly installed in /Users/you/.firefly/bin/firefly
Add it to your PATH, e.g. in ~/.bashrc or ~/.zshrc:
    export PATH="/Users/you/.firefly/bin:$PATH"
```

```out route="Windows"
Added C:\Users\you\.firefly\bin to your PATH: open a new terminal to use it.
Installed firefly 0.9.0 in C:\Users\you\.firefly\bin\firefly.exe
```

<p data-route="Linux,Mac,Windows">This downloads about 30 MB and checks it before installing it. It needs no administrator rights, and everything goes into the folder <code>.firefly</code> in your home folder.</p>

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

```sh route="Build it yourself" tab="Mac"
xcode-select --install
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
Installed firefly 0.9.0 in /home/you/.firefly/bin/firefly
Add this line to ~/.bashrc (or ~/.zshrc), then open a new terminal:
    export PATH="/home/you/.firefly/bin:$PATH"
```

## Step: Let your terminal find it

```sh route="Linux,Build it yourself" tab="bash (most Linux systems)"
echo 'export PATH="$HOME/.firefly/bin:$PATH"' >> ~/.bashrc
source ~/.bashrc
```

```sh route="Linux,Build it yourself" tab="zsh"
echo 'export PATH="$HOME/.firefly/bin:$PATH"' >> ~/.zshrc
source ~/.zshrc
```

```sh route="Linux,Build it yourself" tab="fish"
fish_add_path ~/.firefly/bin
```

```sh route="Mac"
echo 'export PATH="$HOME/.firefly/bin:$PATH"' >> ~/.zshrc
source ~/.zshrc
```

<p data-route="Linux,Build it yourself">Not sure which one you have? <code>echo $SHELL</code> tells you. Then check that it works:</p>

<p data-route="Mac">Then check that it works:</p>

<p data-route="Windows">The installer has already done this. Close PowerShell, open it again, and check that it works:</p>

```sh
firefly --version
```

```out
firefly 0.9.0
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

The program is in the file `main.ffx` in the folder `src`. Open it in any text editor, change something, and run it again.

## Step: Make a program you can share

This turns your project into one file that runs on other computers with the same system, without Firefly. It needs a C compiler. If you have none, install one first:

```sh route="Linux"
sudo apt install gcc
```

<p data-route="Linux">On Fedora that is <code>sudo dnf install gcc</code>, and on Arch <code>sudo pacman -S gcc</code>.</p>

```sh route="Mac"
xcode-select --install
```

```sh route="Windows"
winget install LLVM.LLVM
winget install Microsoft.VisualStudio.2022.BuildTools --override "--passive --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"
```

<p data-route="Windows">That is a big download, a few gigabytes. Open a new PowerShell in the folder <code>hello</code> afterwards.</p>

<p data-route="Linux,Mac,Windows">Then build and run it:</p>

```sh route="Linux,Mac,Build it yourself"
firefly build -o hello
./hello
```

```sh route="Windows"
firefly build -o hello.exe
.\hello.exe
```

```out route="Linux,Mac,Build it yourself"
built hello
Hello, world!
```

```out route="Windows"
built hello.exe
Hello, world!
```

## Step: Set up your editor

In VS Code, open Extensions, choose "Install from VSIX" in the "…" menu, and pick the file `firefly-lang-0.9.0.vsix` from the [releases](https://github.com/backsourced/firefly/releases). You get colours, errors while you type, completion, rename, formatting and a debugger (F5).

Any other editor that supports language servers can use `firefly lsp`.

That is everything. Next: [your first program](#first-program), or [the language](#syntax).

## Download it by hand

Get the file for your computer from the [latest release](https://github.com/backsourced/firefly/releases/latest):

| Your computer | File |
|---|---|
| Linux, normal PC (x86-64) | `firefly-linux-x64.tar.gz` |
| Linux, ARM64 | `firefly-linux-arm64.tar.gz` |
| Mac with an Apple processor | `firefly-macos-arm64.tar.gz` |
| Mac with an Intel processor | `firefly-macos-x64.tar.gz` |
| Windows 10 or 11 | `firefly-windows-x64.zip` |

On Windows, unpack the file and double-click `install.cmd`. On Linux and Mac, unpack it and run the installer inside. The folder has the same name as the file:

```sh
tar xf firefly-linux-x64.tar.gz
cd firefly-linux-x64
./install.sh
```

**The downloads are not signed.** macOS blocks an unsigned program that came through a browser. Windows may show "Windows protected your PC": choose *More info*, then *Run anyway*. The command in step 2 avoids both.

## When something goes wrong

| You see | Do this |
|---|---|
| `firefly: command not found`, or Windows does not recognize `firefly` | Do step 3 again, then open a new terminal. |
| `download failed` | Check your connection and try again. |
| `the download does not match its checksum` | The file arrived damaged. Nothing was installed. Try again. |
| `does not start on this system` or `GLIBC_2.28 not found` | Your Linux is older than the download supports. Choose "Build it yourself". |
| `cargo not found` | Run `. "$HOME/.cargo/env"`, or open a new terminal. |
| `signal: 9, SIGKILL` while building | The computer ran out of memory. Close other programs, or build with fewer jobs: `CARGO_BUILD_JOBS=2 ./install.sh`. |
| `firefly build` cannot find a C compiler | Install the one for your system, as in step 5. |
| `cannot check for a new version` | `firefly upgrade` could not reach GitHub. Check your connection and try again. |
| the version is still the old one | `which -a firefly` (on Windows `where.exe firefly`) shows every copy. Remove the one that is not in `.firefly`. |

`firefly info` shows what Firefly found on your computer.

## Update or remove

```sh
firefly upgrade
```

This installs the newest Firefly. It checks the download, and that the new program starts, before it replaces the old one. `firefly upgrade --check` only tells you if there is a newer version. Your projects are not touched.

**On 0.7.1 or older, or a Firefly you built on Windows or Mac before 0.9?** Do step 2 once more to get the newest version. From then on, `firefly upgrade` is enough.

To convert a project written for an older Firefly, give its folder: `firefly upgrade .` See [Versions and upgrades](#versions).

To remove Firefly, delete the folder `.firefly` in your home folder, and take its `bin` folder off your PATH. On Linux and Mac:

```sh
rm -r ~/.firefly ~/.cache/firefly
```

## Extra tools for some jobs

| To do this | You also need |
|---|---|
| run programs with `firefly run` | nothing |
| make executables with `firefly build` | a C compiler: see step 5 |
| build for the browser or another system | zig: `pip install ziglang` |
| run browser builds in the terminal | Node.js 18 or newer |
| debug | gdb on Linux and Windows, lldb on a Mac |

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

## In the browser

A Firefly program in a web page runs as WebAssembly, which is not the same as the machine code raced above. The Game, Blocks and Swarm programs on the [front page](#home) have a speed test under them. Hold **Add more**, or press **Find the limit**, and it adds things until the picture stops being smooth.

The milliseconds shown there are measured in your browser. They are the time the program needs for one frame: moving everything and sending the drawing commands. The graphics card's own work is not included. A picture is smooth at 60 frames a second, which leaves 16.7 ms for each.

=== contribute | Start | Contribute | Firefly is open source, and help is welcome.
The code, the documentation and every earlier version are [on GitHub](https://github.com/backsourced/firefly).

- **Found a bug?** [Open an issue](https://github.com/backsourced/firefly/issues/new/choose) with the smallest program that shows it, and the output of `firefly info`.
- **Have an idea?** Open an issue before you write code, and show how the new code would look.
- **Want to fix something?** The [contributing guide](https://github.com/backsourced/firefly/blob/main/CONTRIBUTING.md) explains how to build and test Firefly and send your change.
- **Have a computer we have not tried?** The [platform table](#platforms) says what was tested. Tell us what works and what does not on yours.
