# Modules

Every `.ffx` file is a module. Existing programs keep working: the original
`import "path"` form still means "bring every public item of that file into scope".

## Module names

A module's name is its file path, relative to a *source root*, with `/` replaced by `.` and
without `.ffx`:

| file | module |
|---|---|
| `src/game/physics.ffx` (in a project) | `game.physics` |
| `mods/geometry.ffx` next to the entry file | `mods.geometry` |
| `src/lib.ffx` of dependency `mathx` | `mathx` |
| `src/vectors.ffx` of dependency `mathx` | `mathx.vectors` |

Source roots, in order: the importing file's directory, the entry file's directory, the
project's `src/` and root directory, each dependency (`<dep>/src`, `<dep>`), and
`$FIREFLY_HOME/lib`. The entry file is a module named after its file (`main`).

## Imports

```firefly
import game.physics                      // physics.step(w), physics.Body, game.physics.Body
import game.physics as phys              // phys.step(w)
import game.physics.{World, Body as PBody}   // World, PBody unqualified
import game.physics.Body                 // one item (same as .{Body})
import game.physics.*                    // every public item unqualified
import "game/physics"                    // original form: like .*
```

Qualified names work everywhere a name does: expressions (`physics.step(w)`,
`physics.GRAVITY`), types (`physics.Body b`, `List<phys.Body>`, `new phys.Body(...)`), enum
paths and patterns (`render.Shape::Circle(r)`).

A local variable, parameter or class member with the same name as a module alias wins
(`var physics = 3; physics + 1` is the variable).

## Visibility

Top-level items are **public by default** — the same rule as class members, and the
simplest one for small programs and scripts. Mark an item `private` to keep it inside its
file:

```firefly
private float sq(float x) { return x * x }
private class Cache { ... }
```

Using a private item from another module, by any import form or qualified, is an error:
`` `sq` is private to module game.physics ``. Class members keep their own
`public`/`protected`/`private`.

Why opt-out (`private`) rather than opt-in (`pub`)? Firefly's target is applications and games
where most files are written by the same team, and where Java/C# habits apply: members are
already public by default, and existing code (which has no markers) stays valid.

## Name resolution

Inside a module, an unqualified name is looked up in this order:

1. locals, parameters, and (inside methods) members of the class;
2. the module's own top-level items;
3. names imported explicitly (`import m.{X}`, `import m.X`);
4. names of wildcard imports (`import m.*`, `import "file"`);
5. the standard library (prelude).

If two wildcard-imported modules define the name and the code uses it, that is an error:
`` `Body` is defined in both game.physics and ui.layout; import one explicitly
(`import game.physics.{Body}`) or use a qualified name ``. Merely importing both is fine.

Same names in different modules coexist: `geometry.Vec2` and `render.Vec2`, or three
`update()` functions, are different items.

## Standard library

The standard library stays available everywhere without imports. User definitions shadow
std names in their own file (and wherever they are imported) without affecting std code: a
user `class Server` does not change the `Server` that `http` code uses. A main-file function
with the *same name and parameter types* as a std function replaces it in that file; one with
different parameter types adds an overload (as before modules). std is not yet split into
namespaces (`std.json.parse` is not available).

## Cyclic imports

Allowed. All modules form one program, so modules can refer to each other's types and
functions in any direction (`physics` imports `render` and `render` imports `physics`).
Imported files may only contain definitions, so there is no initialisation order to get
wrong.

## Packages

A dependency named in `firefly.toml` is importable by its name: `import mathx` loads its
`src/lib.ffx` (or `src/mathx.ffx`), `import mathx.vectors` its `src/vectors.ffx`. Bundles
(`.ffb`) record the packages, so module imports work from a bundle too.

## Implementation

`driver::load_raw` parses each file separately (`modules::ModFile`); `modules::link` resolves
every name and renames each top-level item to one program-wide *internal name* before the
items are merged, so the checker and back ends still see one flat namespace:

* items of imported modules: `<module>.<item>` (`game.physics.Body`) — what `type_name`,
  `is_instance`, stack traces (`at game.physics.step (physics.ffx:12)`) and debuggers show;
  C symbols become `fn_game_physics_step`;
* items of the entry file keep their plain names, except those that collide with std names
  (internally `__main.Server`, shown to users as plain `Server`);
* the standard library is not renamed.

Qualified references (`physics.step`) are rewritten to the internal name, so methods and
fields are unaffected (class members keep their names; vtables, JSON field names and
reflection of fields are unchanged).

## Tools

* `firefly lsp`: completion after `module.` lists the module's public items; go to definition
  works on `module.item`.
* `firefly doc` groups output by module name.
* `firefly new` uses `import lib` / `lib.greet(...)`; `new --web` uses `import shared.model.*`.

## Limitations

* Enum variant names used unqualified (`Circle(1.0)`, pattern `Square(w)`) are still looked up
  program-wide; two modules defining a variant of the same name should use `Enum::Variant`.
* `is_instance(x, "Body")` needs the internal name for an imported class
  (`"game.physics.Body"`).
* `unit` declarations and macros are global, as before.
* The standard library is not split into `std.*` namespaces.
