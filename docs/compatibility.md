# Compatibility promise

## What a version number means

Firefly versions are `major.minor.patch`.

| Change | Before 1.0 | From 1.0 |
| --- | --- | --- |
| **Patch** (0.7.0 to 0.7.1) | Fixes only. Every program that compiled still compiles and behaves the same, unless it relied on the bug. | the same |
| **Minor** (0.7 to 0.8) | May change the language. Every such change is listed under "Changed" or "Removed" in the [changelog](../CHANGELOG.md) with what to do. | Adds things only. |
| **Major** (1 to 2) | | May change the language, with the same rules as a minor version before 1.0. |

## When something does change

1. **`firefly upgrade <folder>` converts your code** wherever the old meaning can be recognised in the text.
   Running it twice does no harm, and `firefly upgrade --check <folder>` only reports.
2. What cannot be converted is listed in the changelog with an example of the old and new form.
3. Where possible, the old form keeps working for at least one minor version, and `firefly lint`
   points it out.
4. An error message or its wording may change in any version. Error codes (`E0004`) keep their
   meaning.

## What the promise covers

* The language as defined in [language.md](language.md).
* The standard library as listed by `firefly doc`. Names that start with `__` are internal.
* The commands and options of `firefly` that `firefly --help` shows.
* The `.ffb` format: a newer Firefly runs files made by an older one.

It does not cover the generated C, the layout of objects in memory, the speed of a particular
program, or code in `unsafe` and `asm` blocks that depends on those.

## Platforms

A platform is **supported** only after the full test suite has run on a real machine of that kind.

| Platform | Status in 0.8 |
| --- | --- |
| Linux, x86-64 | **Supported.** The full test suite was run for this release. The ready-to-run download needs glibc 2.28 or newer. |
| Web browsers and Node (WebAssembly) | **Tested in Chrome and Node** on Linux. Firefox and Safari are untested. |
| Linux, ARM64 | Untested in 0.8. Earlier versions were run only in an emulator. |
| Windows, x86-64 | **Not supported yet, but close.** On a real machine the runtime tests and all language test programs pass, with `firefly run` and `firefly build`. The server, database, full-stack and bundle test suites have not run there, no window has been opened, and there is no ready-to-run download. Needs clang (LLVM) and the Visual Studio build tools. |
| macOS, ARM64 | **Not supported yet, but close.** On a real Mac the runtime tests and all language test programs pass, with `firefly run` and `firefly build`. The server, database, full-stack and bundle test suites have not run there, no window has been opened, and there is no ready-to-run download. |
| macOS, Intel | Untested. |
