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

## What counts as a security problem

* A web server made with Firefly can be crashed, blocked or made to use endless memory by what it receives, within the default
  limits, or answers with something it should not.
* Sessions, CSRF tokens, password hashes, encryption, HTTPS or the rate limit can be got around.
* `Db` lets a value become part of a query, or `Html` lets text become part of a page.
* Reading data (JSON, YAML, XML, CSV, gzip, uploads...) breaks memory or hangs.
* `firefly add` or `firefly upgrade` installs something other than what was published, or runs code while installing.
* A program without `unsafe`, `extern` or `asm` breaks memory.

Not a security problem: a program you run can do what you can do. `firefly run`, `test` and `.ffb` files are programs like
any other, so only run what you trust.

## What is done about it

* The code that reads what comes from outside is tested with random and damaged input (`tests/fuzz.sh`), and HTTP/2 with
  [h2spec](https://github.com/summerwind/h2spec).
* The runtime uses rustls and ring for encryption, argon2id for passwords, and Mozilla's list of certificate authorities.
* `firefly audit` checks the packages of a project against the list of known holes, and `firefly.lock` holds a checksum of each.
* Downloads come with SHA-256 checksums, which the installer and `firefly upgrade` check. They are not signed.
