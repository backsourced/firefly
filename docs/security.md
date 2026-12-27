# Writing secure programs

What Firefly takes care of, what is up to you, and what it does not protect against. To report a problem in Firefly itself, see
[SECURITY.md](../SECURITY.md).

## What you can rely on

| Firefly keeps | How |
| --- | --- |
| Memory | Every index, size and cast is checked, also `Box<int>` against `Box<string>`. Integers that grow too large stop the program instead of wrapping. |
| `null` | A value that may be `null` has a type with `?`, and the compiler asks for a check. |
| SQL | The values of a query travel apart from its text: `db.query("... WHERE name = ?", [name])`. |
| Pages | `Html` and components write text as text. Use `raw` only for what you wrote yourself. |
| Links | `link(label, address)` turns `javascript:` addresses into `#`. `attr` does what you say. |
| Requests and answers | A line break in a header, cookie, address or method can't start another one. The server cleans it, the client refuses it. |
| Files of a server | `static_dir` serves nothing outside its folder. |
| Commands | `run_program("git", ["log", name])` starts a program without a shell, so `name` is always one argument. |
| Packages | A package can't run code while it is installed. `firefly.lock` holds a checksum of each one and the key of its author: new versions by somebody else are refused. [packages.md](packages.md#who-made-it) |
| Firefly itself | `firefly upgrade` installs only what has Firefly's signature, and never an older version. |

The rules for memory end where you write one of these words, so they are the lines to look at first in code of somebody else:

* `unsafe`: raw memory, and the inner functions of the library, whose names begin with `__`;
* `extern` and `link`: functions of a C library, which get what you give them;
* `asm`: machine code.

```sh
grep -rnE '\b(unsafe|extern|link|asm)\b' .firefly/deps src
```

Since 2.0, the compiler also refuses data that one thread changes while another one uses it ([language.md](language.md#12-threads)). What it can't
see is listed in [limits.md](limits.md#the-language). A thread that reads a list while another one changes it may find old, new or empty elements, and the whole
program can end when it uses an object that is not there.

## Limits for a program

`firefly run` and `firefly test` can shut a program in. With `--sandbox` it reads and writes no files, opens no connections, starts no other
programs and sees no environment variables. Each `--allow-...` opens one door, and one of them alone closes all others:

```sh
firefly run --sandbox app.ffx                                  # nothing
firefly run --allow-read=data --allow-write=out app.ffx        # these folders
firefly run --allow-net=api.example.com,*.example.org app.ffx  # these computers
firefly run --allow-listen=8080 --allow-env=PORT server.ffx    # a server
```

| Option | What it allows |
|---|---|
| `--allow-read[=PATHS]` | reading files and folders |
| `--allow-write[=PATHS]` | changing, making and deleting them |
| `--allow-net[=HOSTS]` | connections to other computers: `example.com`, `*.example.com` (what is below it), `example.com:443` |
| `--allow-listen[=PORTS]` | waiting for connections |
| `--allow-env[=NAMES]` | reading environment variables |
| `--allow-run` | starting other programs. **These can do everything** |
| `--allow-unsafe` | `unsafe`, `extern`, `link` and `asm`, and programs from an `.ffir` file. **Such code can get around the limits** |

Without `=`, an option allows all of its kind. What is refused is an exception that says which option would allow it:

```
cannot read '/etc/hostname': not allowed; `firefly run --allow-read=/etc/hostname` would allow it
```

An [`.ffir` file](ir.md) holds a program that is checked already, so nothing in it can be looked at again: with limits it is refused as a whole, unless `--allow-unsafe` is given.

A link in an allowed folder that leads out of it is refused, too. A Firefly program that the program starts gets the same limits.

**What the limits don't cover:** a program made by `firefly build` runs without them; windows, sound, the clipboard, and files that a person picks in a dialog
stay open; and nothing limits processor time or memory. The limits are part of Firefly's own library, not of the operating system. For code that you
have reason to fear, use a container or a virtual machine as well.

## What a package can reach

`firefly add` shows what a package, and what it brings with it, can do, before anything is installed, and asks in a terminal. `firefly inspect NAME` only shows it:

```
weather 1.0.0
can reach
  files on this computer: write_file (src/lib.ffx:5)
  the network: http_get (src/lib.ffx:3)
  environment variables: env (src/lib.ffx:2)
```

Firefly reads the code of the package for this, not what the author says about it. It may name something that is never used. More in
[packages.md](packages.md#what-a-package-can-reach).

## A server for strangers

```java
Server app = Server()
app.max_body = 1 << 20                      // 1 MB; the default is 16
app.use_sessions(env("SESSION_SECRET"))     // from `firefly run` of: print(random_token())
app.use_rate_limit(100, 60000)              // 100 requests a minute from one address
```

* **Secrets** belong in environment variables, not in the source or a package.
* **Passwords:** `hash_password` and `verify_password` (argon2id). Never store them as they are.
* **Random numbers** that nobody may guess come from `random_token()` and `secure_random_int(a, b)`, not from `random_int`.
* **Who may do what** is yours to check in every handler: that somebody is logged in says nothing about whose order 17 is.
* **Uploads:** choose the file's name yourself. The name that comes with it is what the sender wrote.
* **Compressed data:** give `gunzip(data, max)` and `inflate(data, max)` the size you are ready for. A few kilobytes can unpack to gigabytes.
* **Regular expressions** take time in proportion to the text, whatever the pattern, so a stranger's pattern can't block the server. Its size
  is limited as well.
* **Your own recursion** is not limited: a function that calls itself once for each level of what a stranger sent can use up the
  stack, and that ends the whole server. The readers of the library (JSON, YAML, XML) stop at a fixed depth.
* **Asking other servers** with an address from a stranger: `http_get(address)` can also reach machines inside your own network. Compare the host with a
  list first.
* **Memory:** each connection may hold one request body. With `max_body` at 16 MB, a thousand slow senders can hold 16 GB. Set it to
  what you need, and give only the upload route more.
* **Files:** `static_dir` serves every file in the folder, including those that begin with a dot, and follows links that lead out
  of it. Give it a folder with nothing else in it.
* **`use_compression`** and secrets in one page: when a page holds a secret and text that a stranger chose, the compressed length gives parts of the secret away.
  Leave such pages uncompressed.
* **Sessions** are signed, not encrypted: users can read theirs, and a session can't be ended early except by changing the secret.

## Databases on another computer

A connection to PostgreSQL or MySQL is encrypted when the server offers it, but the certificate is only checked when you ask. Somebody
between the two computers could otherwise pretend to be the database:

```java
Db db = Db.open("postgres://me:{env("DB_PASSWORD")}@db.example.com/shop?sslmode=verify-full")
```

## What Firefly does not do

* **No limits by themselves.** Without `--sandbox` or an `--allow-...` option, a program can do everything that you can do on your computer, and so can every package that it
  uses. The limits are for the program as a whole; a package can't have fewer rights than the program.
* **The first download** can't be checked by a program that you don't have yet: the installer checks a checksum from the same place. See
  below how to check it by hand. The same goes for the first version of a package that you add.
* **A signature says who, not how good.** An author with bad intentions can sign, too, and Firefly itself is built
  and signed on GitHub's machines: who can change the branch `main` of its repository can also release a version.
* **No signatures of Apple or Microsoft.** The systems may warn about a download that came through a browser.
* **Building** a program from strangers is safer than running it, but not safe: `asm` can copy files of your computer into the result.
* **Files from strangers for games:** a damaged picture, sound or font can stop the program: the libraries that read them are made to keep out of
  other memory, not to go on after every mistake. Don't read them in a server.

## Check a download by hand

Each release since 1.3 has a list of its files with their checksums, `release.txt`, and the signature of that list, `release.txt.minisig`. The
key that signs is a secret of Firefly's repository and not among the files. `firefly upgrade` checks all this by itself. For the first
download, get both files and the download from the [releases page](https://github.com/backsourced/firefly/releases), install
[minisign](https://jedisct1.github.io/minisign/), and run

```
minisign -V -P KEY -m release.txt                          # does this list have Firefly's signature?
grep firefly-linux-x64.tar.gz release.txt | sha256sum -c   # is the file the one in the list?
```

On a Mac, write `shasum -a 256 -c` instead of `sha256sum -c`. KEY is one of the two public keys in [src/release-keys.txt](../src/release-keys.txt). Compare it with the one on
[the website](https://backsourced.github.io/firefly/#security).

A mirror can have a key of its own: `FIREFLY_UPGRADE_URL` is its address and `FIREFLY_UPGRADE_KEY` its public key. Without the second, only
releases with the maintainer's signature are accepted from there.
