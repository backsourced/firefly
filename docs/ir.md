# The written-down form of a program

Firefly's compiler has two halves. The first reads Firefly, checks it and finds the type of everything. The second makes machine code
or C of the result. What passes between them can be written to a file:

```
firefly emit-ir app.ffx -o app.ffir
firefly run app.ffir
firefly build app.ffir -o app
firefly emit-c app.ffir
```

A program from an `.ffir` file is the same as the one from its source, down to the last byte of the executable. So either half can be replaced by another program
that knows nothing but this format. The compiler written in Firefly uses it to hand its programs to the back end ([bootstrap.md](bootstrap.md)).

**This is for work on the compiler.** The format is no part of the [compatibility promise](compatibility.md): it belongs to one version of Firefly, and
can change with each. To pass programs on, use source or `firefly bundle`.

## The version

The first line is `firefly-ir 1`. The number goes up with every change that a reader or a writer has to know about, and a Firefly that expects
another number says so and stops. It stands in `VERSION` (`src/ir.rs`) and `IR_VERSION` (`selfhost/ir.ffx`), which are changed together.

## The form

After the first line come entries in round brackets, separated by spaces or line breaks. Inside are numbers, words, texts and more entries. A text stands in `"..."`; `\"`, `\\` and
`\n` are written like that, and other control characters as `\` and two hexadecimal digits. `_` stands for "none". `twice` from

```firefly
int twice(int a) { return a * 2 }
print(twice(4))
```

is written as

```
(func 12 "twice" "twice" 1 1 (0) ((1 "a")) (
  (return (mul 1 1 (var 1 1 0) (int 1 1 2)))))
```

The same program always gives the same text, whatever the folder and the computer.

### Entries

They come in this order. Things without a number of their own are counted from 0 in the order in which they stand.

| Entry | Meaning |
|---|---|
| `(type N form)` | type number `N`: a simple one such as `int`, `float`, `bool`, `string`, `void`, `never`, `char`, `u8`, `f32`, or `(array T)`, `(list T)`, `(map K V)`, `(tuple T...)`, `(fn result T...)`, `(nullable T)`, `(named "Name" T...)`, `(unit "m" 1 "s" -2)`. It refers only to earlier types. |
| `(file "name")` | a source file. The first two are the main file and the library. |
| `(main F)` | the function that runs first |
| `(struct T "Name" ("field" T)...)` | the fields of a class |
| `(enum T "Name" ("Value" T...)...)` | the values of an enum and what they hold |
| `(value "Name")` | this class is a `value class` |
| `(global T)` | a global variable |
| `(extern "symbol" result variadic named T...)` | a C function; `named`: how many arguments come before `...` |
| `(link "library")`, `(asm)` | libraries to link; the program contains `asm` |
| `(slots n F...)` | `n` methods are found through the object. For each one, the only function it can be, or `_` |
| `(vtable T (ids) F...)` | the methods of a class, and the numbers of the class and all it extends or implements |
| `(func N "name" "shown name" place result (parameters) ((T "name")...) (statements))` | function number `N`; the variables are numbered from 0, and the parameters are some of them |

A **place** is `file:line`, or only `line` for file 0.

### Statements

`(let v value)`, `(let v)`, `(set v value)`, `(set_global g value)`, `(set_index place op list index value)`, `(set_field n object value)`, `(do value)`, `(while condition (statements))`,
`(for v inclusive step from to (statements))`, `(break n)` and `(continue n)` for the `n`-th loop around it, `(return value)`, `(return)`. `op` is `_`, or `add` for `+=` and so on.

### Values

Each is `(word type place ...)`:

| Words | What follows |
|---|---|
| `int`, `bool`, `text`, `nothing` | the value; `bool` is 0 or 1 |
| `float` | the 16 hexadecimal digits of its 64 bits, so that nothing gets lost |
| `var`, `global` | a number |
| `add`, `sub`, `mul`, `div`, `lt`, `eq`, ... | two values |
| `neg`, `not`, `both`, `either` | one or two values; `both` and `either` are `&&` and `\|\|` |
| `call`, `call_virtual`, `call_closure`, `function`, `closure` | a function, a slot or a value, then the arguments |
| `rt`, `extern`, `print`, `to_text`, `equal`, ... | things that the runtime does |
| `index`, `field`, `array`, `new`, `tuple`, `variant`, `alloc` | taking values apart and making them |
| `if`, `match`, `block` | values with code inside. A `match` holds `(pattern guard value)` for each case |
| `to_float`, `to_int`, `convert`, `wrap`, `in_bounds` | conversions, `+%`, and an index known to be right |

`src/ir.rs` and `selfhost/ir.ffx` are the last word on the details: each holds a writer and a reader, and `tests/steps.py` compares them on every program of the repository.

## A damaged file

The reader takes nothing on trust. Every number of a type, variable, function or field has to exist, and a mistake is reported with its line. It doesn't check the
types again: a file that somebody made by hand can hold a program that crashes, just as machine code can. **Run only `.ffir` files that you or your own tools have made.**
`firefly run --sandbox` and the `--allow-` options refuse them, unless `--allow-unsafe` is one of the options.

## Looking at the other steps

Each step of the compiler can be written out, to compare one implementation with another:

| Command | After which step |
|---|---|
| `firefly emit-tokens FILES` | splitting the text into words and signs |
| `firefly emit-syntax FILES` | the syntax tree of single files |
| `firefly emit-linked FILE` | the syntax tree of the whole program, with every name resolved |
| `firefly emit-checked FILE` | types found, as an `.ffir` text, before anything is simplified |
| `firefly emit-messages FILES` | all errors and warnings, as `firefly check` shows them |
| `firefly emit-ir FILE` | the end of the first half |
| `firefly emit-c FILE` | the C that `firefly build` compiles |
