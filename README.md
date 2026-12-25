# The Firefly package list

Each file `packages/NAME/VERSION.json` is one published version of a package: where its repository is,
which commit, and the checksum of its files, signed by the author. `advisories/` holds known security holes. The `firefly`
command reads this branch; there is no other server.

To publish a package, run `firefly publish` in it and follow the link. How packages work:
[docs/packages.md](https://github.com/backsourced/firefly/blob/main/docs/packages.md)

Rules, which the automatic check enforces where it can:

- every version is signed by its author (`firefly publish` of Firefly 1.3 or newer does it), and new versions
  of a package by the same key, or by one that this key has signed
- a published version never changes; its author can only take it back, with `firefly publish --yank`. A
  maintainer looks at that by hand
- a name belongs to the repository that published it first
- the repository is public and has a licence
