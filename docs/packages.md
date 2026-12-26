# Packages

A package is a Firefly project that others can use. `firefly add` finds it in the public package
list, `firefly.toml` says which versions you accept, and `firefly.lock` records exactly what was
chosen.

```
firefly search money          # find one
firefly add money             # use it: `import money`
firefly add money@~1.4        # a certain version
firefly add tools ../tools    # a folder on this computer
firefly add tools git:https://github.com/me/tools#v2     # a branch, tag or commit of a repository
firefly remove money
```

```toml
[package]
name = "shop"
version = "0.1.0"
firefly = "2.0"               # the oldest Firefly it works with (may be left out)

[dependencies]
money = "^1.4"
tools = "../tools"

[dev-dependencies]            # only for tests and benchmarks; users of this package don't get it
fake_data = "^0.3"
```

`firefly run`, `build`, `check` and `test` fetch what is missing by themselves. Packages need git
to be installed.

## What a package can reach

Before `firefly add` installs a package, it shows what the package and everything it brings along can do:

```
$ firefly add weather
weather 1.0.0 can reach
  files on this computer: write_file (src/lib.ffx:5)
  the network: http_get (src/lib.ffx:3)
  environment variables: env (src/lib.ffx:2)
use it? [y/N]
```

A package that needs none of this "reaches nothing outside the program". In a script, where nobody can answer, it shows the list and goes on; `--yes` does the same in a
terminal. `firefly update` asks only when a new version reaches more than the one you have.
`firefly inspect weather` shows the list without installing, also for a folder (`firefly inspect ../tools`).

Firefly finds this out from the code, not from what the author says. It looks for the parts of the library that reach outside,
and for `unsafe`, `extern`, `link` and `asm`, with which code can do everything. So the list may be too long: it names what the code mentions, used or not. It can't tell what
is done with it either. To be sure that a program stays inside, run it with [limits](security.md#limits-for-a-program).

## Versions

| written | accepts |
|---|---|
| `^1.4` or `1.4` | 1.4.0 and newer, but not 2.0.0 |
| `^0.4.2` | 0.4.2 and newer, but not 0.5.0 (before 1.0, the second number counts) |
| `~1.4.2` | 1.4.2 and newer, but not 1.5.0 |
| `=1.4.2` | only that one |
| `1.4.*`, `*` | any 1.4, any version |
| `>=1.2, <3` | everything in between |

A version like `2.0.0-beta.1` is chosen only when the text names one.

A project has one version of each package: the newest that everyone who needs it accepts. When there
is none, `firefly` says who asks for what.

`firefly.lock` keeps the choice, with the commit and a checksum of the files. Commit it. Others then
get the same files, even if the package list is out of reach. `firefly update` moves to newer
versions, `firefly update money` only that one. `firefly install --locked` stops with an error
instead of changing the file, which is what a build server should use.

## Who made it

Every version in the public list is signed by its author, with a key that only they have. The first
time your project uses a package, `firefly.lock` remembers that key in a line of its own:

```toml
money = "1.4.2 https://github.com/me/money 0123... sha256:4567..."
money.key = "ed25519:PYDgRT9r7cU8rpTTXbCi7/xTpvt214HO/mhxkox/Q3E="
```

From then on, a version by anybody else is refused, also when it is in the list and in the right
repository. So somebody who takes over the author's GitHub account, or the list, can't bring
anything new into your project. `firefly` stops then, installs nothing, and shows both keys:

```
error: money 1.4.3 is signed with another key than 1.4.2, which this project uses. Nothing was installed.
```

It can be harmless: the author may have lost the key. Ask them in a way that doesn't lead through the
repository. If the new key is right, `firefly update money --accept-key` uses it from then on.

What this can't do: the first time, there is nothing to compare with, so look at the package before
you add it. And a signature says who made something, not that it is good.

Packages from folders and git repositories have no signature; `firefly.lock` holds the commit and
checksum of a repository. A lock file written by Firefly before 1.3 has no keys, and they are added when the package
is next updated. Everyone who works on a project should use Firefly 1.3 or newer: an older one passes over the keys, and
drops them when it changes the file.

`firefly outdated` lists newer versions, `firefly tree` what needs what.

## Known security holes

`firefly audit` compares what the project uses with the advisories in the package list, and ends with
an error when it finds something. `firefly add` and `firefly update` warn about them too. Packages
from folders and git repositories are not in the list and can't be checked.

`firefly sbom -o sbom.json` writes a bill of materials in the CycloneDX format: every package with
version, licence, repository, commit and checksum, and the Rust libraries inside Firefly's own
runtime.

## Publishing

The files stay in your own public git repository. The list only says where they are and what their
checksum is, signed by you.

1. Fill in `name`, `version`, `description` and `license` under `[package]`. The name is made of small
   letters, digits and `_`. What others import is `src/lib.ffx`.
2. Commit and push.
3. `firefly publish`. It checks the package, runs its tests, signs the version, and prints a link that opens the finished
   entry on GitHub. Choose "Propose new file" there ("Commit changes" if the list is your own).

`firefly publish --dry-run` only checks. A published version never changes; to fix something, raise
the version and publish again. `firefly publish --yank 1.4.2 "why"` takes a version back: it is then no
longer chosen, but projects that have it in `firefly.lock` still work.

The first repository to publish a name keeps it.

### Your key

The first `firefly publish` makes your key, in `~/.firefly/keys/publish.key`. **Keep a copy of that file in
a safe place,** such as a password manager. It has no password of its own, so whoever has the file can publish in
your name; never put it into a repository.

| | |
|---|---|
| `firefly key` | shows your public key and where the file is |
| `firefly key new` | makes a new key, signed by the old one. Projects accept it by themselves with your next version. Do this when somebody may have seen the file, and then publish soon |
| `FIREFLY_PUBLISH_KEY=file` | another place for the file, for example on a build server |

Without your key, `firefly publish` refuses to publish a new version of your package. If it is lost for
good, `firefly publish --lost-key` publishes with a new one. The automatic check of the list then stops, a
person has to look at it, and everybody who uses the package is asked whether the new key is right.

## A list of your own

The list is a git repository, or a branch of one, with a file `packages/NAME/VERSION.json` for each
version and `advisories/ID.json` for each known hole. Point Firefly at another one with
`FIREFLY_REGISTRY=https://git.example.com/packages.git` (add `#branch` for a branch) or a line
`registry = "..."` in `~/.firefly/config`. `firefly publish --push` writes to it directly.

Entries in a list of your own may be without a signature, as those made by Firefly before 1.3 are. A line
`signed = true` in `~/.firefly/config` refuses them. Once a project has a package with a key, a version
without one is refused either way.

An advisory:

```json
{
  "id": "FF-2027-001",
  "package": "money",
  "affected": [">=1.1, <1.4.3"],
  "fixed": "1.4.3",
  "severity": "high",
  "title": "Rounding can be steered from outside",
  "url": "https://github.com/me/money/security/advisories/1"
}
```

## What is not there

There is no server that keeps copies: when an author deletes a repository, projects that have no copy
in `~/.firefly/cache` can't fetch its packages any more. Whoever controls the list can't change a version,
but can keep a new one, or an advisory, from you. Advisories are not signed. A project can't use two versions of the same
package. Git submodules and links inside a package are left out.
