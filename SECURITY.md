# Security

## Report a problem

Please don't open a public issue. Use **Report a vulnerability** on the
[Security tab](https://github.com/backsourced/firefly/security): only the maintainers can read it.

Say which version (`firefly --version`) and system you use, and how to see the problem; a small program is best.
You get an answer within a week. When there is a fix, it is released first and described afterwards, with your name
if you like.

## Which versions get fixes

The newest version. Since 1.0, a new version with the same first number runs your programs unchanged (see the
[compatibility promise](docs/compatibility.md)), so `firefly upgrade` is the way to get a fix. Programs you built contain the
library: build them again.

## What Firefly promises

Something is a security problem in Firefly when one of these does not hold:

* **Memory.** A program without `unsafe`, `extern`, `link` or `asm`, whose threads don't change the same data without a lock, and that is not built with `--no-bounds-checks`, never reads or writes memory that is
  not its own. That includes casts, generic types, sizes and tasks that wait.
* **Servers.** What a stranger sends to a server made with Firefly can't crash it, block it or make it use endless memory, within the
  limits that are set, and can't add lines to an answer or reach files outside the folder of `static_dir`.
* **Clients.** A server, database or WebSocket partner that lies can cause an exception, never a crash or endless
  memory, and never sees a password that was meant for another server.
* **Logins.** Sessions, CSRF tokens, password hashes, encryption, HTTPS and the rate limit can't be got around.
* **Data stays data.** A value of a `Db` query never becomes part of the query, text in `Html` and components never becomes part of the page.
* **Readers.** Reading JSON, YAML, TOML, XML, CSV, gzip or an upload takes time in proportion to its size and never breaks memory.
* **Tools.** `firefly add`, `install`, `update`, `audit` and `upgrade` run no code of a package, write only to the project and to Firefly's own
  folder, and install only what was published. `firefly playground` and `dev` don't let other websites run programs.

Not a security problem: a program you run can do what you can do. `firefly run`, `test` and `.ffb` files are programs like
any other, so only run what you trust. [Writing secure programs](docs/security.md) lists what is up to the author of a program
and what Firefly does not protect against.

## How it is tested

| What | Where |
| --- | --- |
| Attacks that once worked, on memory and types | `tests/programs/security_*.ffx`, `tests/errors/security_*.ffx`: in every backend |
| Attacks on a server, a client, packages, bundles and the playground | `bash tests/security.sh` |
| Random and damaged input for every reader, the server, the client and the compiler | `bash tests/fuzz.sh`: another seed every day |
| Memory of the runtime | `bash tests/gc_stress.sh`, `tests/parallel_stress.sh` |
| Known holes in the libraries Firefly is built from | `bash tests/advisories.sh`: at every change and every week |
| HTTP/2 | [h2spec](https://github.com/summerwind/h2spec), in `tests/server.sh` |

The rules for code that reads what comes from outside are in [CONTRIBUTING.md](CONTRIBUTING.md#code-that-strangers-can-reach).

The runtime uses rustls and ring for encryption, argon2id for passwords, and Mozilla's list of certificate authorities. Downloads come with
SHA-256 checksums, which the installer and `firefly upgrade` check. They are not signed.
