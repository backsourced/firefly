# What is missing

Everything here is left out on purpose or not done yet. Each page of the documentation also names its own
gaps.

## The language

* There is no `a ? b : c`, `switch`, `do ... while` or `i++`; the compiler says what to write instead.
* Arrays (`int[]`) have a fixed size and lists (`List<int>`) grow; they are two types. `to_list()` and
  `to_array()` convert.
* `is null` checks narrow variables and parameters, not fields: copy a field into a variable first.
* Code can be nested about 250 levels deep, and one expression can have 2000 parts.
* A `value class` has at most 31 simple fields, its methods can't change it, and in a map each value takes a
  small object of its own. In arrays and lists it doesn't.
* A list uses 8 bytes for each element, or for each field of a `value class`, whatever the type. An array of bytes uses one, and so does `Bytes`.
* The limits of a generic type (`T extends Number`) are checked where it is used, not where it is written.
* A generic function that nobody calls is only checked for mistakes that don't depend on its types.
* What an enum value holds can be read by name, not changed.
* Macros work on words of code, not on its meaning.
* The check for data that threads share ([language.md](language.md#12-threads)) is not a proof, as Rust's is. It does not notice two threads that use the same
  index of a list by mistake, a sender that changes what it has sent through a `Channel` in a roundabout way, and code in `unsafe`, `extern` or the REPL.
  It also refuses some programs that would be fine, because it can't see why.

## Memory

* The collector marks in small steps of about 1 ms, on one thread at a time. That is a goal, not a guarantee: Firefly is not made
  for hard real-time work.
* A number that happens to look like an address can keep an object alive.
* Memory of freed objects is used again by the program, but not given back to the system.

## Programs and systems

* The compiler is written in Rust. Its first two steps also exist in Firefly and give the same results, but are not used yet: [bootstrap.md](bootstrap.md).
* WebAssembly and cross-compiled programs have no threads, sockets, databases, regular expressions or
  compression; the compiler says so. [wasm.md](wasm.md), [cross.md](cross.md)
* There are no phone apps, no code for the graphics card other than drawing, and no 32-bit systems.
* The downloads carry the signature of Firefly's maintainer ([security.md](security.md#check-a-download-by-hand)), but none of Apple or Microsoft. The one-line installers avoid the warnings of Windows and macOS.
* Stepping through a program needs a C compiler; in VS Code also gdb 14 or newer, or lldb-dap on macOS.
* Executables built without a C compiler are at least 17 MB, and slower where a program only calculates.
* `firefly package` builds for other systems only what cross-compiling allows; build the rest on each system.

## Servers and databases

* HTTP/3 is not there. The client speaks HTTP/1.1 only. WebSockets are not compressed.
* Certificates come from files: no automatic certificates, one per server, no client certificates.
* Sessions are signed, not encrypted, and can't be ended from the server except by changing the secret.
* The rate limit counts in each copy of the program for itself.
* Query results are read whole. There is no LISTEN/NOTIFY and no COPY.

## Windows and pages

* No grid layout, no native menus, no screen reader support in desktop windows (web pages have it).
* File dialogs need zenity or kdialog on Linux and are missing on Windows.
* Text input on the desktop doesn't show half-typed Chinese, Japanese or Korean characters in place.

## Games

* Gamepads work on Linux and in the browser only.
* No joints or continuous collision detection, no cube-map skies, no point-light shadows, no morph targets, no audio
  effects.
* Not tried on Windows and macOS with a real graphics card.

## C libraries

* No structs by value and none inside others; no lambdas as callbacks, only functions.
* Functions like `printf`, with any number of arguments, need a C compiler.
