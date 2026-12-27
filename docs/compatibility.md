# Compatibility promise

## What a version number means

Firefly versions are `major.minor.patch`.

| Change | Before 1.0 | Since 1.0 |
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

**New names in the library** don't get in your way: your own functions, classes and methods win over those of the library with the same name.

## What the promise covers

* The language as defined in [language.md](language.md).
* The standard library as listed by `firefly doc`. Names that start with `__` are internal.
* The commands and options of `firefly` that `firefly --help` shows.
* The `.ffb` format: a newer Firefly runs files made by an older one.

It does not cover the generated C, the `.ffir` form ([ir.md](ir.md)), the layout of objects in memory, the speed of a particular
program, or code in `unsafe` and `asm` blocks that depends on those.

## Platforms

A platform is **supported** only after the full test suite has run on a real machine of that kind.

| Platform | Status in 2.2 |
| --- | --- |
| Linux, x86-64 | **Supported.** Needs glibc 2.28 (2018) or newer. |
| Linux, ARM64 | **Supported.** Needs glibc 2.28 or newer. |
| Windows, x86-64 | **Supported,** on Windows 10 and later. Tested on Windows Server 2025, which shares its core with Windows 11. |
| Windows, ARM64 | **Runs through Windows' own x86-64 translation.** The download was installed there and `firefly run` works. `firefly build` and the full test suite have not been tried. |
| macOS, Apple processors | **Supported,** on macOS 11 and later. |
| macOS, Intel | **Supported,** on macOS 11 and later. |
| Web browsers and Node (WebAssembly) | **Tested in Chrome and Node.** Firefox and Safari are untested. |

Other processors, such as 32-bit PCs and RISC-V, have no download and are untested.

**The full test suite** covers the language, `firefly run` and `firefly build`, bundles, servers with TLS and
PostgreSQL, full-stack sites in a browser, components, WebAssembly, browser games, windows and
`firefly upgrade`. On each supported system the published download was also installed and used on a clean
machine.

**Not tested anywhere:** the oldest system versions named above (the tests run on current ones), and
Windows and macOS with a physical graphics card.
