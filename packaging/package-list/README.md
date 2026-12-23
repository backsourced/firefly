# The Firefly package list

Each file `packages/NAME/VERSION.json` is one published version of a package: where its repository is,
which commit, and the checksum of its files. `advisories/` holds known security holes. The `firefly`
command reads this branch; there is no other server.

To publish a package, run `firefly publish` in it and follow the link. How packages work:
[docs/packages.md](https://github.com/backsourced/firefly/blob/main/docs/packages.md)

Rules, which the automatic check enforces where it can:

- a published version never changes; only `"yanked": "reason"` may be added later
- a name belongs to the repository that published it first
- the repository is public and has a licence
