//! Error codes and `firefly explain <code>`.
//!
//! Every common compile error gets a code (`error[E0004]: expected int, found string`) and a
//! longer explanation with a wrong and a right example. Codes are assigned from the message
//! text (see `code_for`), so error sites need no changes; the explanations live here.

pub struct Explain {
    pub code: &'static str,
    /// `|` separates alternatives; within one, `&` joins phrases that must all appear
    pub matches: &'static [&'static str],
    pub title: &'static str,
    pub text: &'static str,
}

pub const CODES: &[Explain] = &[
    Explain {
        code: "E0001",
        matches: &["undefined variable"],
        title: "a name is used that is not declared",
        text: "The name is not a local variable, parameter, field, global or constant in scope.\n\n  print(totl)          // wrong: typo\n  int total = 3\n  print(total)         // right\n\nCheck the spelling (the error suggests close names), that the variable is declared before\nthis line, and that it is declared in an enclosing block (a variable declared inside `if` or\na loop is gone after it). Names from another file need `import`.",
    },
    Explain {
        code: "E0002",
        matches: &["undefined function"],
        title: "a function is called that does not exist",
        text: "No function, method or constructor has this name here.\n\n  pritn(\"hi\")          // wrong\n  print(\"hi\")          // right\n\nFor a function in another file add `import file` (then `file.f()`) or `import file.*`.\nA method of an object is called on the object: `list.push(x)`, not `push(list, x)`.",
    },
    Explain {
        code: "E0003",
        matches: &["unknown type"],
        title: "a type name is not known",
        text: "The type is not built in and no class, data class, enum or interface of that name is\nvisible.\n\n  Strng s = \"a\"        // wrong\n  string s = \"a\"       // right\n\nBuilt-in types are lower case (`int float bool string char`, sized `i32 u8 ...`);\nclasses are usually capitalised. Types from another file need `import`.",
    },
    Explain {
        code: "E0004",
        matches: &["expected&found"],
        title: "a value has the wrong type",
        text: "A value of one type is used where another type is required.\n\n  int n = \"5\"            // wrong: a string is not an int\n  int n = parse_int(\"5\").unwrap_or(0)   // right\n  float f = 3            // fine: ints widen to float\n  int i = int(2.7)       // explicit conversion the other way\n\nConvert explicitly: `int(x)`, `float(x)`, `\"{x}\"` (to string), `parse_int(s)`, `parse_float(s)`.",
    },
    Explain {
        code: "E0005",
        matches: &["expects&argument|expects&value(s)|takes&argument(s)"],
        title: "a call has the wrong number of arguments",
        text: "The function takes a different number of arguments than the call passes.\n\n  int add(int a, int b) { return a + b }\n  add(1)               // wrong\n  add(1, 2)            // right\n\nParameters with a default value (`int b = 0`) may be left out.",
    },
    Explain {
        code: "E0006",
        matches: &["has no field"],
        title: "an object has no field of that name",
        text: "The type does not declare this field.\n\n  data class Point { int x, int y }\n  Point p = Point(1, 2)\n  print(p.z)           // wrong\n  print(p.y)           // right\n\nThe error suggests close names. Fields declared in a parent class are visible in subclasses.",
    },
    Explain {
        code: "E0007",
        matches: &["has no method|has no function|no method"],
        title: "a type has no method of that name",
        text: "The type (or its parent classes and interfaces) does not define this method.\n\n  string s = \"abc\"\n  s.size()             // wrong\n  s.len()              // right\n\n`firefly doc` lists the methods of the standard library; the editor completes them after `.`.",
    },
    Explain {
        code: "E0008",
        matches: &["may reach its end without returning"],
        title: "a function may finish without returning a value",
        text: "Some path through the function ends without `return`.\n\n  int sign(int x) {\n      if x > 0 { return 1 }\n      if x < 0 { return -1 }\n  }                    // wrong: x == 0 returns nothing\n\n  int sign(int x) {\n      if x > 0 { return 1 }\n      if x < 0 { return -1 }\n      return 0         // right\n  }",
    },
    Explain {
        code: "E0009",
        matches: &["is not a function"],
        title: "something that is not a function is called",
        text: "Parentheses after a value call it, but the value is not a function.\n\n  int n = 5\n  n(3)                 // wrong\n\nA variable named like a function hides it inside its scope; rename one of them.",
    },
    Explain {
        code: "E0010",
        matches: &["may be null"],
        title: "a value that may be null is used without a check",
        text: "A type ending in `?` (`Player?`) may hold `null`; using it directly could crash.\n\n  Player? p = find(\"ada\")\n  print(p.name)                  // wrong\n  print(p?.name ?? \"nobody\")     // right: safe access with a default\n  if p != null { print(p.name) } // right: checked first\n  print(p!!.name)                // right when you are sure: stops with an error if null",
    },
    Explain {
        code: "E0011",
        matches: &["must be inside `try"],
        title: "an exception is not handled",
        text: "The call can throw an exception, so it must be caught or passed on.\n\n  void load() { read_config() }            // wrong: read_config() throws\n  void load() { try { read_config() } catch e { print(e) } }   // right: handle it\n  void load() throws { read_config() }     // right: let the caller handle it",
    },
    Explain {
        code: "E0012",
        matches: &["is private"],
        title: "a private item is used from outside",
        text: "`private` items can only be used inside their own file (or class).\n\nMake the item public (remove `private`) if other files should use it, or call a public\nfunction that uses it.\n\n  import bank.*\n  print(secret())       // wrong: `private int secret()` in bank.ffx\n  print(balance())      // right: a function that is not private",
    },
    Explain {
        code: "E0013",
        matches: &["cannot be instantiated|is abstract"],
        title: "an interface or abstract class is created directly",
        text: "Interfaces and abstract classes describe what objects can do; create one of the classes\nthat implement them instead.\n\n  Shape s = Shape()            // wrong\n  Shape s = Circle(2.0)        // right: Circle implements Shape",
    },
    Explain {
        code: "E0014",
        matches: &["defined twice"],
        title: "the same name is defined twice",
        text: "Two declarations in the same scope have the same name. Rename one, or remove the\nduplicate. (Functions may share a name when their parameter types differ: overloading.)\n\n  int size = 3\n  int size = 4          // wrong\n  size = 4              // right, if the same variable was meant",
    },
    Explain {
        code: "E0015",
        matches: &["no overload"],
        title: "no version of an overloaded function fits the call",
        text: "The function has several versions (overloads) and none takes these argument types.\nThe error lists the candidates; convert an argument or pick the right version.\n\n  void show(int n) { }\n  void show(string s) { }\n  show([1, 2])          // wrong: neither takes a list\n  show(\"{[1, 2]}\")      // right",
    },
    Explain {
        code: "E0016",
        matches: &["unknown module|cannot find module|no module"],
        title: "an import names a module that is not found",
        text: "`import game.physics` looks for `game/physics.ffx` next to the file, in the project's\n`src/`, and in dependencies (`firefly.toml`). Check the path and spelling; dependencies are\nadded with `firefly add`.\n\n  import game.fysics.*  // wrong: there is no game/fysics.ffx\n  import game.physics.* // right",
    },
    Explain {
        code: "E0017",
        matches: &["defined in both"],
        title: "a name comes from two imports",
        text: "Two `import x.*` bring in the same name. Import the one you mean explicitly\n(`import game.physics.{Body}`) or write the module name (`physics.Body`).\n\n  import cards.*\n  import maps.*\n  Deck d = Deck()       // wrong if both have a Deck\n  import cards.{Deck}   // right: this one is meant",
    },
    Explain {
        code: "E0018",
        matches: &["cannot assign"],
        title: "something is assigned that cannot be changed",
        text: "The target is a constant, a value-class `self` (methods of a value class get a copy:\nreturn a new value instead), or a temporary (`list[i].x = 1` changes a copy).\n\n  const int LIMIT = 10\n  LIMIT = 20            // wrong\n\n  spots[0].x = 1.0      // wrong for a List of a value class\n  var p = spots[0]\n  p.x = 1.0\n  spots[0] = p          // right",
    },
    Explain {
        code: "E0019",
        matches: &["does not satisfy the bound"],
        title: "a type does not meet a generic constraint",
        text: "The generic function requires its type parameter to be of a certain kind.\n\n  T sum<T extends Number>(List<T> xs) { ... }\n  sum([\"a\", \"b\"])        // wrong: string is not a Number\n  sum([1, 2])            // right",
    },
    Explain {
        code: "E0020",
        matches: &["overrides"],
        title: "an overriding method does not match the parent's",
        text: "A method that replaces a parent class or interface method must take the same parameters\nand return the same type.\n\n  class Animal { string sound(int times) { return \"\" } }\n  class Dog extends Animal {\n      override string sound() { ... }            // wrong: no parameter\n      override string sound(int times) { ... }   // right\n  }",
    },
    Explain {
        code: "E0021",
        matches: &["unit|cannot express"],
        title: "units of measure do not match",
        text: "Quantities with units can only be added or compared when the units agree.\n\n  float<m> d = 3.0 m + 2.0 s      // wrong: metres + seconds\n  float<m> d = 3.0 m + 200.0 cm   // right: converted automatically\n\nUse `.to(unit)` to convert explicitly.",
    },
    Explain {
        code: "E0022",
        matches: &["expected an expression|expected a type|expected '|unexpected end of file|expected `"],
        title: "the code cannot be read (syntax)",
        text: "The parser found something it did not expect here. Common causes: a missing `}` or `)`\nearlier, a missing operator, or a keyword used as a name. The caret shows where reading\nfailed; the real mistake is often just before it.",
    },
    Explain {
        code: "E0023",
        matches: &["not exhaustive"],
        title: "a match does not cover every case",
        text: "Every possible value must have an arm, so a new enum variant cannot be forgotten.\n\n  enum Light { Red, Green }\n  match light {\n      Light::Red => print(\"stop\")\n  }                    // wrong: Green is missing\n\n  match light {\n      Light::Red => print(\"stop\")\n      _ => print(\"go\")  // right: everything else\n  }",
    },
    Explain {
        code: "E0024",
        matches: &["cannot infer a type"],
        title: "the compiler cannot work out a type",
        text: "Nothing here says what the type is. Write it out.\n\n  var xs = []          // wrong: a list of what?\n  List<int> xs = []    // right",
    },
    Explain {
        code: "E0025",
        matches: &["already declared in this scope"],
        title: "a variable is declared twice",
        text: "The same block already has a variable of this name.\n\n  int total = 1\n  int total = 2        // wrong\n  total = 2            // right: assign to the existing variable\n\nUse another name if you need both values.",
    },
    Explain {
        code: "E0026",
        matches: &["needs an initial value"],
        title: "a variable has no starting value",
        text: "Only `int`, `float`, `bool` and `string` have an automatic starting value (0, 0.0, false, \"\").\n\n  Player p             // wrong\n  Player p = Player()  // right\n  Player? p = null     // right: may be empty until later",
    },
    Explain {
        code: "E0027",
        matches: &["cannot be null:"],
        title: "null is given to a type that is never null",
        text: "Only types written with `?` can hold `null`. That works for every type: `int?`, `string?`,\n`Player?`.\n\n  int age = null              // wrong\n  int? age = null             // right\n  print(age ?? 0)             // a default when it is null\n  if age != null { print(age + 1) }\n\nAn `Option` has its own empty value: `Option<int> x = None`.",
    },
    Explain {
        code: "E0028",
        matches: &["cannot mix"],
        title: "two number types are mixed",
        text: "Sized numbers are not converted silently, because that could lose digits.\n\n  i32 a = 5\n  int b = 7\n  print(a + b)          // wrong\n  print(a as int + b)   // right",
    },
    Explain {
        code: "E0029",
        matches: &["does not fit in"],
        title: "a number is too large for its type",
        text: "The literal is outside the range of the type: `u8` holds 0 to 255, `i8` -128 to 127,\n`i32` about -2.1 to 2.1 billion.\n\n  u8 level = 300       // wrong\n  int level = 300      // right",
    },
    Explain {
        code: "E0030",
        matches: &["can only be used inside a loop"],
        title: "`break` or `continue` outside a loop",
        text: "`break` leaves a loop and `continue` starts its next round, so they only make sense inside\n`for` or `while`. To leave a function use `return`.\n\n  if done { break }                  // wrong outside a loop\n  while true { if done { break } }   // right",
    },
    Explain {
        code: "E0031",
        matches: &["cannot index"],
        title: "`[ ]` is used on something that has no elements",
        text: "Lists, arrays, strings and maps can be indexed with `[ ]`; other types cannot.\n\n  int n = 5\n  print(n[0])          // wrong\n  List<int> xs = [5]\n  print(xs[0])         // right",
    },
    Explain {
        code: "E0032",
        matches: &["void value"],
        title: "the result of a function that returns nothing is used",
        text: "A `void` function does its work and gives nothing back, so there is no value to store.\n\n  int n = print(\"hi\")  // wrong\n  print(\"hi\")          // right\n\nIf the function should give a result, change its return type from `void`.",
    },
    Explain {
        code: "E0033",
        matches: &["has no constructor"],
        title: "no constructor takes these arguments",
        text: "The class can be created, but not with this number of arguments.\n\n  class Player {\n      string name\n      Player(string name) { this.name = name }\n  }\n  Player p = Player()        // wrong\n  Player p = Player(\"Ada\")   // right",
    },
    Explain {
        code: "E0034",
        matches: &["is final"],
        title: "something marked `final` is extended or replaced",
        text: "`final` on a class means no other class may extend it; on a method, that subclasses may not\nreplace it. Remove `final` if that was not intended, or hold the object in a field instead\nof extending its class.\n\n  final class Money { }\n  class Euro extends Money { }       // wrong\n  class Euro { Money amount }        // right",
    },
    Explain {
        code: "E0035",
        matches: &["is protected"],
        title: "a protected member is used from outside",
        text: "`protected` members can be used by the class itself and by classes that extend it, not by\nother code. Call a public method of the class instead.\n\n  class Account { protected int balance = 0 }\n  Account().balance     // wrong\n  // right: a public method in Account, such as `int show() { return balance }`",
    },
    Explain {
        code: "E0036",
        matches: &["there is nothing to override"],
        title: "`override` has no matching parent method",
        text: "No parent class has a method of this name, so nothing is replaced. Check the spelling and the\n`extends` part of the class, or remove `override`.\n\n  class Dog extends Animal {\n      override string sond() { ... }   // wrong: the parent has `sound`\n      override string sound() { ... }  // right\n  }",
    },
    Explain {
        code: "E0037",
        matches: &["is missing method|does not implement|must implement"],
        title: "a required method is missing",
        text: "A class that says `implements Shape` must have every method `Shape` lists.\n\n  interface Shape { float area() }\n  class Dot implements Shape { }            // wrong\n  class Dot implements Shape {\n      float area() { return 0.0 }           // right\n  }",
    },
    Explain {
        code: "E0038",
        matches: &["is not an interface"],
        title: "`implements` names something that is not an interface",
        text: "Use `extends` for a class and `implements` for interfaces.\n\n  class Dog implements Animal { }   // wrong if Animal is a class\n  class Dog extends Animal { }      // right",
    },
    Explain {
        code: "E0039",
        matches: &["only exception objects can be thrown|is not an exception class"],
        title: "something other than an exception is thrown or caught",
        text: "`throw` and `catch` work with `Exception` and classes that extend it.\n\n  throw \"no file\"                // wrong\n  throw Exception(\"no file\")     // right",
    },
    Explain {
        code: "E0040",
        matches: &["ambiguous call"],
        title: "several overloads fit equally well",
        text: "No version of the function is a better match than the others. Convert an argument so that one\nfits exactly.\n\n  void f(int a, float b) { }\n  void f(float a, int b) { }\n  f(1, 2)              // wrong: both fit\n  f(1, 2.0)            // right",
    },
    Explain {
        code: "E0041",
        matches: &["is overloaded; give"],
        title: "an overloaded function is used as a value",
        text: "The name stands for several functions. Say which one by giving the variable a type:\n\n  fn(int) -> int g = f",
    },
    Explain {
        code: "E0042",
        matches: &["unknown bound"],
        title: "a generic constraint names something unknown",
        text: "After `T extends` write a class, an interface, or one of the built-in groups\n`Number`, `Integer` and `Ordered`.\n\n  T total<T extends Numeric>(List<T> xs) { ... }   // wrong\n  T total<T extends Number>(List<T> xs) { ... }    // right",
    },
    Explain {
        code: "E0043",
        matches: &["has no item named"],
        title: "a module does not contain that name",
        text: "The module was found, but nothing in it has this name. Check the spelling, and that the item\nis not `private` in its file.\n\n  import shop.{Cart, Prize}   // wrong: shop.ffx has `Price`\n  import shop.{Cart, Price}   // right",
    },
    Explain {
        code: "E0044",
        matches: &["unsafe { }"],
        title: "a raw-memory operation outside `unsafe`",
        text: "Raw memory is not checked by Firefly, so it must be marked. Put the code in an\n`unsafe { }` block, or use an array or list, which are checked.\n\n  store_byte(p, 65)             // wrong\n  unsafe { store_byte(p, 65) }  // right",
    },
    Explain {
        code: "E0045",
        matches: &["`?` on"],
        title: "`?` is used in a function that cannot pass the failure on",
        text: "`?` returns early with the `None` or `Err`, so the function itself must return an `Option` or\n`Result`. Otherwise handle it here, for example with `.unwrap_or(default)` or `match`.\n\n  int first(List<int> xs) { return xs.first()? }            // wrong\n  int first(List<int> xs) { return xs.first().unwrap_or(0) }  // right",
    },
    Explain {
        code: "E0046",
        matches: &["`?.` gives"],
        title: "`?.` needs a default here",
        text: "With `?.` the result may be missing, and this type has no null. Give a value to use then.\n\n  int score = p?.score          // wrong\n  int score = p?.score ?? 0     // right",
    },
    Explain {
        code: "E0047",
        matches: &["can't be the type of map keys", "can't be a map key", "it also needs `int hash()`", "used as a map key"],
        title: "this type cannot be a map key",
        text: "Keys are found by comparing them, so equal keys must stay equal. Text, whole numbers, tuples, data\nclasses, enums and lists of these can be keys. `float` can't: rounding makes equal-looking numbers\ndiffer. A class with its own `equals` also needs `int hash()`.\n\n  Map<float, string> m = {}     // wrong\n  Map<int, string> m = {}       // right: for example the number in cents",
    },
    Explain {
        code: "E0048",
        matches: &["contains itself"],
        title: "a value class contains itself",
        text: "A value class is stored in place, so one inside itself would need endless room. Use a `class`\nor `data class`, which are stored by reference:\n\n  class Node {\n      int value\n      Node? next = null\n  }",
    },
    Explain {
        code: "E0049",
        matches: &["a for loop has no parentheses", "there is no `a ? b", "there is no `switch", "there is no `do`", "there is no `++", "there is no `--", "there is no `foreach", "there is no `x in", "there is no `el", "there is no `&` for variables", "a `for` goes over a range", "a function starts with the type it returns"],
        title: "syntax from another language",
        text: "A few forms from Java, C# or JavaScript are written differently.\n\n  for (x in items) { }          // wrong\n  for x in items { }            // right\n  int m = a > b ? a : b         // wrong\n  int m = if a > b { a } else { b }   // right\n  i++                           // wrong\n  i += 1                        // right\n  switch (n) { case 1: a(); }   // wrong\n  match n { 1 => a(), _ => b() }      // right\n  let n = 3                     // wrong\n  int n = 3                     // right",
    },
    Explain {
        code: "E0050",
        matches: &["is changed here while"],
        title: "two threads use the same data and one of them changes it",
        text: "Threads run at the same time. When one changes a list, map, object or variable while another one
looks at it, the other may see half of a change, or a change may be lost. So the compiler refuses it:

    int visits = 0
    app.get(\"/\", req -> { visits += 1; return Response.text(\"hello\") })      // many visitors at once

Ways out, the simplest first:

    Atomic visits = Atomic(0)                                  // a number: visits.add(1), visits.get()

    Mutex lock = Mutex()                                       // anything else: one at a time
    with_lock(lock, () -> { names.push(name) })                // everywhere where `names` is used

    Thread<int> t = spawn(() -> count(part))                   // each thread has its own data and
    total += t.join()                                          // hands back a result

    Channel<string> found = Channel<string>()                  // or sends what it has found

After `join()`, `join_all` or `WaitGroup.wait()` the other threads are done, and no lock is needed. Threads may
write different places of one array or list (`out[i] = ...` with an `i` of their own).

If you know that it can't happen, for a reason that the compiler does not see, put the line into
`unsafe { }`.",
    },
];

/// The code for an error message, if it is one of the explained kinds. Syntax errors (E0022)
/// are recognised first, so "expected a type, found ')'" is not taken for a type mismatch.
pub fn code_for(msg: &str) -> Option<&'static str> {
    let m = msg.to_ascii_lowercase();
    let hit = |e: &Explain| e.matches.iter().any(|p| p.split('|').any(|alt| alt.split('&').all(|w| m.contains(&w.to_ascii_lowercase()))));
    if let Some(e) = CODES.iter().find(|e| e.code == "E0022") {
        if hit(e) {
            return Some(e.code);
        }
    }
    CODES.iter().find(|e| hit(e)).map(|e| e.code)
}

/// `firefly explain [code]`
pub fn run(args: &[String]) -> bool {
    match args.first() {
        None => {
            println!("Error codes (firefly explain <code> for details):\n");
            for e in CODES {
                println!("  {}  {}", e.code, e.title);
            }
            true
        }
        Some(c) => {
            let c = c.to_ascii_uppercase();
            let c = if c.starts_with('E') { c } else { format!("E{c:0>4}") };
            match CODES.iter().find(|e| e.code == c) {
                Some(e) => {
                    println!("{}: {}\n\n{}", e.code, e.title, e.text);
                    true
                }
                None => {
                    eprintln!("unknown error code '{c}' (run `firefly explain` for the list)");
                    false
                }
            }
        }
    }
}

/// Edit distance, for "did you mean" suggestions.
pub fn distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    // optimal string alignment: an adjacent swap ("pritn" / "print") counts as one edit
    let (n, m) = (a.len(), b.len());
    let mut d = vec![vec![0usize; m + 1]; n + 1];
    for (i, row) in d.iter_mut().enumerate() {
        row[0] = i;
    }
    for j in 0..=m {
        d[0][j] = j;
    }
    for i in 1..=n {
        for j in 1..=m {
            let cost = if a[i - 1].eq_ignore_ascii_case(&b[j - 1]) { 0 } else { 1 };
            d[i][j] = (d[i - 1][j] + 1).min(d[i][j - 1] + 1).min(d[i - 1][j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1].eq_ignore_ascii_case(&b[j - 2]) && a[i - 2].eq_ignore_ascii_case(&b[j - 1]) {
                d[i][j] = d[i][j].min(d[i - 2][j - 2] + 1);
            }
        }
    }
    d[n][m]
}

/// What other languages call something that has a different name in Firefly.
const OTHER_NAMES: &[(&str, &str)] = &[
    ("size", "len"),
    ("length", "len"),
    ("count", "len"),
    ("append", "push"),
    ("add", "push"),
    ("push_back", "push"),
    ("substring", "substr"),
    ("reverse", "reversed"),
    ("toUpperCase", "to_upper"),
    ("toLowerCase", "to_lower"),
    ("startsWith", "starts_with"),
    ("endsWith", "ends_with"),
    ("containsKey", "has"),
    ("println", "print"),
    ("printf", "print"),
    ("String", "string"),
    ("str", "string"),
    ("boolean", "bool"),
    ("double", "float"),
    ("long", "int"),
    ("indexOf", "index_of"),
    ("indexOf", "find"),
    ("lastIndexOf", "find_last"),
    ("charAt", "char_at"),
    ("codePointAt", "char_at"),
    ("isEmpty", "is_empty"),
    ("strip", "trim"),
    ("rstrip", "trim_end"),
    ("lstrip", "trim_start"),
    ("padStart", "pad_left"),
    ("padEnd", "pad_right"),
    ("zfill", "pad_left"),
    ("entries", "items"),
    ("entrySet", "items"),
    ("keySet", "keys"),
    ("containsValue", "contains"),
    ("contains_key", "has"),
    ("includes", "contains"),
    ("getOrDefault", "get_or"),
    ("computeIfAbsent", "get_or_put"),
    ("putAll", "merge"),
    ("put", "set"),
    ("addAll", "extend"),
    ("iter", "iterator"),
    ("select", "map"),
    ("where", "filter"),
    ("fold", "reduce"),
    ("inject", "reduce"),
    ("forEach", "for_each"),
    ("OrderBy", "sort_by_key"),
    ("orderBy", "sort_by_key"),
    ("every", "all"),
    ("some", "any"),
    ("toString", "to_string"),
    ("tostring", "to_string"),
    ("getMessage", "message"),
    ("parseInt", "parse_int"),
    ("currentTimeMillis", "unix_time_ms"),
    ("sleep", "sleep_ms"),
    ("puts", "print"),
    ("echo", "print"),
    ("input", "read_line"),
    ("total_ms", "total_millis"),
];

/// Library functions with another name before 1.0 (`firefly upgrade` converts them).
const RENAMED: &[(&str, &str)] = &[
    ("json_parse", "parse_json"),
    ("json_stringify", "str"),
    ("csv_parse", "parse_csv"),
    ("csv_records", "parse_csv_records"),
    ("csv_write", "to_csv"),
    ("toml_parse", "parse_toml"),
    ("yaml_parse", "parse_yaml"),
    ("yaml_parse_all", "parse_yaml_all"),
    ("xml_parse", "parse_xml"),
    ("rand", "random_float"),
    ("seed", "random_seed"),
];

/// The same for methods: type, old name, new name.
const RENAMED_METHODS: &[(&str, &str, &str)] = &[
    ("string", "upper", "to_upper"),
    ("string", "lower", "to_lower"),
    ("Json", "as_str", "as_string"),
    ("Json", "is_str", "is_string"),
    ("Json", "str_or", "string_or"),
    ("Json", "from_str", "from_string"),
    ("Row", "get_str", "get_string"),
];

pub fn renamed(name: &str) -> Option<&'static str> {
    RENAMED.iter().find(|r| r.0 == name).map(|r| r.1)
}

pub fn renamed_method(ty: &str, name: &str) -> Option<&'static str> {
    RENAMED_METHODS.iter().find(|r| r.0 == ty && r.1 == name).map(|r| r.2)
}

/// The closest of `candidates` to `name`, if close enough to be a likely typo.
pub fn suggest<'a>(name: &str, candidates: impl Iterator<Item = &'a str>) -> Option<String> {
    let limit = match name.chars().count() {
        0..=4 => 1,
        5..=7 => 2,
        _ => 3,
    };
    let mut best: Option<(usize, &str)> = None;
    for c in candidates {
        if OTHER_NAMES.contains(&(name, c)) {
            return Some(c.to_string());
        }
        if c == name || c.starts_with("__") || c.contains('.') || c.contains('<') {
            continue;
        }
        let d = distance(name, c);
        let same_case = |x: &str| x.chars().next().map(|ch| ch.is_uppercase()) == name.chars().next().map(|ch| ch.is_uppercase());
        if d <= limit && best.map(|(bd, bc)| d < bd || (d == bd && (same_case(c) && !same_case(bc) || (same_case(c) == same_case(bc) && c < bc)))).unwrap_or(true) {
            best = Some((d, c));
        }
    }
    best.map(|(_, c)| c.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_and_suggestions() {
        assert_eq!(code_for("undefined variable 'x'"), Some("E0001"));
        assert_eq!(code_for("expected int, found string"), Some("E0004"));
        assert_eq!(code_for("'f' expects 2 argument(s), but 1 were given"), Some("E0005"));
        assert_eq!(code_for("'xs' is changed here while another thread reads it in line 3; expected"), Some("E0050"));
        assert_eq!(code_for("something unrelated"), None);
        assert_eq!(code_for("expected a type, found ')'"), Some("E0022"));
        assert_eq!(suggest("totl", ["total", "tot", "x"].into_iter()), Some("tot".into()));
        assert_eq!(suggest("pritn", ["print", "println"].into_iter()), Some("print".into()));
        assert_eq!(suggest("zed", ["el", "red2"].into_iter()), None);
        assert_eq!(suggest("size", ["side", "len"].into_iter()), Some("len".into()));
        for (i, e) in CODES.iter().enumerate() {
            assert_eq!(e.code, format!("E{:04}", i + 1), "codes are numbered in order");
        }
        assert_eq!(suggest("zzzz", ["print"].into_iter()), None);
    }
}
