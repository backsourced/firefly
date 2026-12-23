# More of the language

The rules are in [language.md](language.md). This page shows the parts you need less often.

## Overloading

Free functions, methods (instance, static, interface) and constructors can share a name when
their parameter lists differ. A call picks by arity (defaults, variadics and named arguments
counted), then by argument types: an exact match beats a widening one (int→float, sized→int,
subclass→superclass), a non-generic candidate beats a generic one, and a remaining tie is a
compile error listing the candidates. Each method overload has its own virtual slot; an
`override` replaces the overload with the same parameter types. An overloaded function used as
a value needs an expected type: `fn(int) -> string f = describe`.

```firefly
string describe(int x) { return "int {x}" }
string describe(float x, string unit = "") { return "float {x}{unit}" }
print(describe(3), describe(2.5, unit: "m"))
```

## Value types (`value class`)

```firefly
value class Vec3 { float x, float y, float z }     // or use Vec3 from the standard library
var a = Vec3(1.0, 2.0, 3.0)
var b = a                    // a copy
b.x = 10.0                   // a is unchanged
Vec3[] ps = new Vec3[1000]   // one flat block of 3000 doubles, not 1000 objects
ps[7].y += 1.0               // array elements (and object fields) are updated in place
```

An object of a `class` or `data class` is shared: two variables can mean the same one. A
`value class` is copied on assignment, on passing and on returning. Locals, parameters and
results live in registers — Cranelift gets one SSA value per field (scalar replacement), the C
backend real C locals and small result structs — so vector maths allocates nothing. Value fields
of classes and structs and elements of arrays are stored **inline** (the collector does not scan
them unless a field is a reference; a value holding a `string` keeps it visible to the GC).
Operators (`add`, `sub`, `mul`, ...), `==`, printing, derived JSON, reflection, generics
(`List<Vec3>`, `Map<string, Vec2>`), closures, channels, exceptions and units in fields all work;
a value class without references can be a **map key**.

* **A method gets a copy**, so `this.x = ...` is a compile error. Return a new value instead:
  `Vec2 with_x(float x) { return Vec2(x, y) }`.
* A field can be assigned through a *place* only — a variable, a field of an object, an array
  element (also nested: `body.pos.x += 1.0`, `rects[i].lo.y = 0.0`). `list[i].x = 1` would
  change a temporary copy and is rejected (`var t = list[i]; t.x = 1; list[i] = t`).
* In `List`/`Map` elements, `Option`/tuple/enum payloads and closure captures a value is held
  as an immutable boxed copy (one allocation when stored, none when read back into a local).
* At most 31 simple fields (nested values counted); a value class cannot contain itself.

**`std/math3d.ffx`** (always available) provides `Vec2 Vec3 Vec4 Quat Mat4 Color` as value
types with the usual operations: `+ - * /`, `dot cross length normalize lerp distance reflect
min max`, `Mat4.identity translation scaling rotation(_x/_y/_z) perspective orthographic
look_at`, `m * n`, `transpose inverse determinant transform transform_point transform_dir
to_array` (column-major, OpenGL conventions), `Quat.from_axis_angle from_euler`, `q * r`,
`rotate slerp to_mat4 conjugate inverse`, `Color.rgb rgba hex hex_alpha parse("#ff8800")`,
`lerp modulate to_hex to_rgb_int`. A program that defines its own type of one of these names
replaces the library's.

## Reflection

```firefly
Shape s = Circle(2.0)
print(type_name(s), fields(s), field_value(s, "r"), methods(s), is_instance(s, "Circle"))
print(debug(Point(1.0, 2.0)), s.to_map())    // Point { x: 1.0, y: 2.0 }  {"label": "circle", "r": "2.0"}
```

`type_name` gives the dynamic class of objects; `get_field(x, "r")` (typed by the expected
type) and `set_field(x, "r", 5.0)` read and write by name. Everything is generated at compile time
from the static type (an `is` chain over the possible classes for class/interface values), so
programs that do not use reflection pay nothing. Printing an object without `to_string()` shows its
fields like `debug`.

## Units

```firefly
float<km> way = 5.0 km
float<hour> time = 0.5 hour
print((way / time).show(km / hour))
// prints:
// 10.0 km/hour
```

`5.0 km + 1.0 s` doesn't compile. Your own units: `unit parsec = 3.0857e16 m`. The check happens while compiling,
so units cost nothing when the program runs.

## Derivatives

```firefly
// f(x, y) = x² y + sin(y), how it changes with x and with y at (2, 0)
print(gradient(v -> v[0] * v[0] * v[1] + sin(v[1]), [2.0, 0.0]))
// prints:
// [0.0, 5.0]
```

The result is exact, not an estimate from small steps. One calculation at a time: it is not for several threads at once.
