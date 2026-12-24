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
firefly = "1.0"               # the oldest Firefly it works with (may be left out)

[dependencies]
money = "^1.4"
tools = "../tools"

[dev-dependencies]            # only for tests and benchmarks; users of this package don't get it
fake_data = "^0.3"
```

`firefly run`, `build`, `check` and `test` fetch what is missing by themselves. Packages need git
to be installed.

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
checksum is.

1. Fill in `name`, `version`, `description` and `license` under `[package]`. The name is made of small
   letters, digits and `_`. What others import is `src/lib.ffx`.
2. Commit and push.
3. `firefly publish`. It checks the package, runs its tests, and prints a link that opens the finished
   entry on GitHub. Choose "Propose new file" there.

`firefly publish --dry-run` only checks. A published version never changes; to fix something, raise
the version and publish again. To take a version back, propose a line `"yanked": "why"` in its entry:
it is then no longer chosen, but projects that have it in `firefly.lock` still work.

The first repository to publish a name keeps it.

## A list of your own

The list is a git repository, or a branch of one, with a file `packages/NAME/VERSION.json` for each
version and `advisories/ID.json` for each known hole. Point Firefly at another one with
`FIREFLY_REGISTRY=https://git.example.com/packages.git` (add `#branch` for a branch) or a line
`registry = "..."` in `~/.firefly/config`. `firefly publish --push` writes to it directly.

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
in `~/.firefly/cache` can't fetch its packages any more. A project can't use two versions of the same
package. Git submodules and links inside a package are left out.
