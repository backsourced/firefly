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
        matches: &["expects&argument"],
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
        text: "`private` items can only be used inside their own file (or class).\n\nMake the item public (remove `private`) if other files should use it, or call a public\nfunction that uses it.",
    },
    Explain {
        code: "E0013",
        matches: &["cannot be instantiated|abstract"],
        title: "an interface or abstract class is created directly",
        text: "Interfaces and abstract classes describe what objects can do; create one of the classes\nthat implement them instead.\n\n  Shape s = Shape()            // wrong\n  Shape s = Circle(2.0)        // right: Circle implements Shape",
    },
    Explain {
        code: "E0014",
        matches: &["defined twice"],
        title: "the same name is defined twice",
        text: "Two declarations in the same scope have the same name. Rename one, or remove the\nduplicate. (Functions may share a name when their parameter types differ: overloading.)",
    },
    Explain {
        code: "E0015",
        matches: &["no overload"],
        title: "no version of an overloaded function fits the call",
        text: "The function has several versions (overloads) and none takes these argument types.\nThe error lists the candidates; convert an argument or pick the right version.",
    },
    Explain {
        code: "E0016",
        matches: &["unknown module|cannot find module|no module"],
        title: "an import names a module that is not found",
        text: "`import game.physics` looks for `game/physics.ffx` next to the file, in the project's\n`src/`, and in dependencies (`firefly.toml`). Check the path and spelling; dependencies are\nadded with `firefly add`.",
    },
    Explain {
        code: "E0017",
        matches: &["defined in both"],
        title: "a name comes from two imports",
        text: "Two `import x.*` bring in the same name. Import the one you mean explicitly\n(`import game.physics.{Body}`) or write the module name (`physics.Body`).",
    },
    Explain {
        code: "E0018",
        matches: &["cannot assign"],
        title: "something is assigned that cannot be changed",
        text: "The target is a constant, a value-class `self` (methods of a value class get a copy:\nreturn a new value instead), or a temporary (`list[i].x = 1` changes a copy).",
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
        text: "A method that replaces a parent class or interface method must take the same parameters\nand return the same type.",
    },
    Explain {
        code: "E0021",
        matches: &["unit"],
        title: "units of measure do not match",
        text: "Quantities with units can only be added or compared when the units agree.\n\n  float<m> d = 3.0 m + 2.0 s      // wrong: metres + seconds\n  float<m> d = 3.0 m + 200.0 cm   // right: converted automatically\n\nUse `.to(unit)` to convert explicitly.",
    },
    Explain {
        code: "E0022",
        matches: &["expected an expression|expected a type|expected '|unexpected end of file|expected `"],
        title: "the code cannot be read (syntax)",
        text: "The parser found something it did not expect here. Common causes: a missing `}` or `)`\nearlier, a missing operator, or a keyword used as a name. The caret shows where reading\nfailed; the real mistake is often just before it.",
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

/// The closest of `candidates` to `name`, if close enough to be a likely typo.
pub fn suggest<'a>(name: &str, candidates: impl Iterator<Item = &'a str>) -> Option<String> {
    let limit = match name.chars().count() {
        0..=2 => 1,
        3..=5 => 2,
        _ => 3,
    };
    let mut best: Option<(usize, &str)> = None;
    for c in candidates {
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
        assert_eq!(code_for("something unrelated"), None);
        assert_eq!(code_for("expected a type, found ')'"), Some("E0022"));
        assert_eq!(suggest("totl", ["total", "tot", "x"].into_iter()), Some("tot".into()));
        assert_eq!(suggest("pritn", ["print", "println"].into_iter()), Some("print".into()));
        assert_eq!(suggest("zzzz", ["print"].into_iter()), None);
    }
}
