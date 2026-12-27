//! Typed, monomorphic intermediate representation produced by the checker.

use crate::ast::BinOp;
use std::collections::HashMap;

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum Ty {
    Int,
    Float,
    /// Unicode scalar value (stored as an integer)
    Char,
    /// fixed-width integers narrower than `int` (and `u64`); stored as i64, wrapped after each operation
    Sized(Sk),
    /// 32-bit float (stored as f64, rounded to single precision after each operation)
    F32,
    /// float with a physical dimension, e.g. `float<m/s^2>`; erased to `Float` before code generation
    Unit(Vec<(String, i32)>),
    Bool,
    Str,
    Void,
    /// type of expressions that never produce a value (return, panic, ...)
    Never,
    Array(Box<Ty>),
    List(Box<Ty>),
    Map(Box<Ty>, Box<Ty>),
    Tuple(Vec<Ty>),
    Fn(Vec<Ty>, Box<Ty>),
    Adt(String, Vec<Ty>),
    /// inference variable (never present after checking finishes)
    Var(u32),
    /// `T?`: a reference that may be null; checker only, erased to `T` (see check/nulls.rs)
    Nullable(Box<Ty>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Sk {
    I8,
    I16,
    I32,
    U8,
    U16,
    U32,
    U64,
    /// `ptr`: an untyped C pointer (`void*`); 64-bit, unsigned, no implicit conversion from int
    Ptr,
}

impl Sk {
    pub fn bits(self) -> u32 {
        match self {
            Sk::I8 | Sk::U8 => 8,
            Sk::I16 | Sk::U16 => 16,
            Sk::I32 | Sk::U32 => 32,
            Sk::U64 | Sk::Ptr => 64,
        }
    }
    pub fn signed(self) -> bool {
        matches!(self, Sk::I8 | Sk::I16 | Sk::I32)
    }
    pub fn name(self) -> &'static str {
        match self {
            Sk::I8 => "i8",
            Sk::I16 => "i16",
            Sk::I32 => "i32",
            Sk::U8 => "u8",
            Sk::U16 => "u16",
            Sk::U32 => "u32",
            Sk::U64 => "u64",
            Sk::Ptr => "ptr",
        }
    }
    pub fn from_name(n: &str) -> Option<Sk> {
        Some(match n {
            "i8" => Sk::I8,
            "i16" => Sk::I16,
            "i32" => Sk::I32,
            "u8" | "byte" => Sk::U8,
            "u16" => Sk::U16,
            "u32" => Sk::U32,
            "u64" => Sk::U64,
            "ptr" => Sk::Ptr,
            _ => return None,
        })
    }
    pub fn min(self) -> i64 {
        if self.signed() { -(1i64 << (self.bits() - 1)) } else { 0 }
    }
    /// largest value (as i64 bits; for u64 this is -1 = all ones)
    pub fn max(self) -> i64 {
        match self {
            Sk::U64 | Sk::Ptr => -1,
            _ if self.signed() => (1i64 << (self.bits() - 1)) - 1,
            _ => (1i64 << self.bits()) - 1,
        }
    }
    pub fn wrap(self, v: i64) -> i64 {
        let b = self.bits();
        if b == 64 {
            v
        } else if self.signed() {
            (v << (64 - b)) >> (64 - b)
        } else {
            v & ((1i64 << b) - 1)
        }
    }
}

impl Ty {
    pub fn is_num(&self) -> bool {
        matches!(self, Ty::Int | Ty::Float)
    }
    /// any integer-like type (int, char, sized ints)
    pub fn is_intlike(&self) -> bool {
        matches!(self, Ty::Int | Ty::Char | Ty::Sized(_))
    }
    pub fn is_floatlike(&self) -> bool {
        matches!(self, Ty::Float | Ty::F32 | Ty::Unit(_))
    }
    pub fn is_numeric(&self) -> bool {
        self.is_intlike() || self.is_floatlike()
    }
    pub fn is_unsigned(&self) -> bool {
        matches!(self, Ty::Char) || matches!(self, Ty::Sized(k) if !k.signed())
    }
    /// The name shown to users: entry-file items renamed to avoid a clash with a std name
    /// (`__main.Vec2`) show their plain name.
    pub fn shown(&self) -> String {
        shown_name(&self.display())
    }
    pub fn display(&self) -> String {
        match self {
            Ty::Int => "int".into(),
            Ty::Float => "float".into(),
            Ty::Char => "char".into(),
            Ty::Sized(k) => k.name().into(),
            Ty::F32 => "f32".into(),
            Ty::Unit(d) => format!("float<{}>", unit_label(d)),
            Ty::Bool => "bool".into(),
            Ty::Str => "string".into(),
            Ty::Void => "void".into(),
            Ty::Never => "never".into(),
            Ty::Array(t) => format!("{}[]", t.display()),
            Ty::List(t) => format!("List<{}>", t.display()),
            Ty::Map(k, v) => format!("Map<{}, {}>", k.display(), v.display()),
            Ty::Tuple(ts) => format!("({})", ts.iter().map(|t| t.display()).collect::<Vec<_>>().join(", ")),
            Ty::Fn(ps, r) => {
                format!("fn({}) -> {}", ps.iter().map(|t| t.display()).collect::<Vec<_>>().join(", "), r.display())
            }
            Ty::Adt(n, args) if args.is_empty() => n.clone(),
            // the cell of an `int?` (check/nulls.rs)
            Ty::Adt(n, args) if n == "__Value" => args[0].display(),
            Ty::Adt(n, args) => format!("{n}<{}>", args.iter().map(|t| t.display()).collect::<Vec<_>>().join(", ")),
            Ty::Var(_) => "_".into(),
            Ty::Nullable(t) => format!("{}?", t.display()),
        }
    }
}

#[derive(Clone, Debug)]
pub enum AdtInfo {
    Struct { name: String, fields: Vec<(String, Ty)> },
    Enum { name: String, variants: Vec<(String, Vec<Ty>)> },
}

#[derive(Debug)]
pub struct TFunc {
    pub name: String,
    pub params: Vec<usize>,
    pub ret: Ty,
    pub body: Vec<TStmt>,
    /// Type of every local variable, indexed by variable id (params first).
    pub var_tys: Vec<Ty>,
}

/// A call target: resolved to a function index once its type arguments are known.
#[derive(Clone, Debug)]
pub enum FnRef {
    /// declaration id + type arguments (impl generics then function generics)
    Pending(usize, Vec<Ty>),
    Done(usize),
}

#[derive(Clone, Debug)]
pub enum TStmt {
    /// Declare (and optionally initialise); `None` means zero-initialise.
    Let(usize, Option<TExpr>),
    Set(usize, TExpr),
    SetGlobal(usize, TExpr),
    SetIndex { arr: TExpr, idx: TExpr, op: Option<BinOp>, val: TExpr, line: u32 },
    SetField { obj: TExpr, idx: usize, val: TExpr },
    Expr(TExpr),
    While(TExpr, Vec<TStmt>),
    For { var: usize, start: TExpr, end: TExpr, inclusive: bool, step: i64, body: Vec<TStmt> },
    Break,
    Continue,
    /// break / continue the n-th enclosing loop (1 = the loop around the innermost one)
    BreakN(usize),
    ContinueN(usize),
    Return(Option<TExpr>),
}

#[derive(Clone, Debug)]
pub struct TExpr {
    pub kind: TK,
    pub ty: Ty,
    pub line: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    /// array op array
    AA,
    /// array op scalar
    AS,
    /// scalar op array
    SA,
}

/// Compiler-known operations implemented in code generation or the runtime.
#[derive(Clone, Debug, PartialEq)]
pub enum Intr {
    /// args are Int/Float/Bool/Str expressions, printed separated by spaces
    Print { newline: bool },
    /// call a runtime function; floats/bools in integer slots are converted by code generation;
    /// `true` appends the source line as the last argument
    Rt(&'static str, bool),
    /// call a C function declared with `extern` (index into `Program::externs`); the checker
    /// has already lowered strings/structs/callbacks to pointers (see check/ffi.rs)
    Extern(usize),
    /// the machine address of function `n` (a C callback); set by the checker after inference
    FnAddr(usize),
    Sqrt,
    Floor,
    Ceil,
    Abs,
    Min,
    Max,
    ArrLen,
    ListLen,
    StrLen,
    ListGet,
    ListSet,
    /// Fast paths for whole lists; `false` when the element type has none and the library's own
    /// code must do the work. `[list]` sorts numbers and strings in place.
    ListSort,
    /// `[len]` -> new zeroed array (element type taken from the expression type)
    ArrNew,
    ListNew,
    MapNew,
    /// load capture `n` from a closure environment (arg 0)
    EnvLoad(usize),
    IsNull,
    /// condition of the loop around a `try` body that can catch runtime errors; the arg is the
    /// variable that tells whether one happened. Gone after `faults::outline`.
    TryMark,
    /// `[generator, value]`: hand a value to the user of a generator and stop here until the
    /// next one is asked for. Gone after `generators::lower`.
    Yield,
    Panic,
    /// string conversion of any value (`true`: quote strings); lowered after type inference
    ToStr(bool),
    /// `==` / `!=` on non-scalar values; lowered after type inference (`true` = negate)
    EqOp(bool),
    /// a number that is the same for equal values; lowered after type inference
    HashOp,
    /// GCC-style inline assembly (C backend only); the args are the input operands
    Asm(Box<AsmSpec>),
}

/// `asm(...)` / `asm_int(...)` / `asm_float(...)`: operands are numbered outputs first (`%0`),
/// then inputs in order.
#[derive(Clone, Debug, PartialEq)]
pub struct AsmSpec {
    pub template: String,
    /// output constraint (e.g. `=a`, `=r`, `=x`); None for the statement form
    pub out: Option<String>,
    /// one constraint per input argument (e.g. `r`, `x`)
    pub ins: Vec<String>,
    pub clobbers: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct TArm {
    pub pat: TPatN,
    pub guard: Option<TExpr>,
    pub body: TExpr,
}

#[derive(Clone, Debug)]
pub struct TPatN {
    pub pat: TPat,
    pub ty: Ty,
}

#[derive(Clone, Debug)]
pub enum TPat {
    Wild,
    Bind(usize),
    Int(i64),
    Float(f64),
    Bool(bool),
    Str(String),
    Variant { idx: usize, fields: Vec<TPatN> },
    Tuple(Vec<TPatN>),
    /// inclusive integer range
    Range(i64, i64),
}

#[derive(Clone, Debug)]
pub enum TK {
    Int(i64),
    Float(f64),
    Bool(bool),
    Str(String),
    Unit,
    Var(usize),
    Global(usize),
    Neg(Box<TExpr>),
    Not(Box<TExpr>),
    /// Scalar arithmetic / comparison; both operands have the same type.
    Bin(BinOp, Box<TExpr>, Box<TExpr>),
    /// Element-wise array arithmetic.
    ArrBin(BinOp, Shape, Box<TExpr>, Box<TExpr>),
    And(Box<TExpr>, Box<TExpr>),
    Or(Box<TExpr>, Box<TExpr>),
    Call(FnRef, Vec<TExpr>),
    CallClosure(Box<TExpr>, Vec<TExpr>),
    /// virtual call through the receiver's vtable; args[0] is the receiver
    CallVirtual { slot: usize, args: Vec<TExpr> },
    /// allocate a zeroed class instance of type `ty` with its vtable installed
    ClassAlloc,
    /// a named function used as a value; lowered to MakeClosure after inference
    FuncValue(FnRef),
    MakeClosure { func: usize, captures: Vec<TExpr> },
    Intr(Intr, Vec<TExpr>),
    /// array element read
    Index(Box<TExpr>, Box<TExpr>),
    ArrLit(Vec<TExpr>),
    StructNew(Vec<TExpr>),
    TupleNew(Vec<TExpr>),
    EnumNew { variant: usize, fields: Vec<TExpr> },
    Field(Box<TExpr>, usize),
    Match { scrut: Box<TExpr>, arms: Vec<TArm> },
    If(Box<TExpr>, Box<TExpr>, Box<TExpr>),
    Block(Vec<TStmt>, Box<TExpr>),
    IntToFloat(Box<TExpr>),
    /// numeric conversion between any two numeric types (source type is the operand's type)
    Conv(Box<TExpr>),
    /// wrap an integer result to the width of its (sized) type
    Wrap(Box<TExpr>),
    FloatToInt(Box<TExpr>),
    /// an index expression proven to be within bounds (see `bce.rs`); only appears as the index
    /// operand of `Index`, `SetIndex`, `ListGet` and `ListSet`, whose bounds check is then omitted
    InBounds(Box<TExpr>),
}

/// Virtual method table of one concrete class type.
pub struct VTable {
    pub ty: Ty,
    /// class ids this class conforms to (itself, ancestors, interfaces) for `is` / `as`
    pub ids: Vec<i64>,
    /// function implementing each global slot (None if the class does not have it)
    pub slots: Vec<Option<usize>>,
}

pub struct Program {
    pub funcs: Vec<TFunc>,
    pub main: usize,
    pub adts: HashMap<Ty, AdtInfo>,
    pub vtables: Vec<VTable>,
    pub n_slots: usize,
    /// slots with exactly one implementation program-wide: calls are devirtualised
    pub slot_single: Vec<Option<usize>>,
    /// types of the program's global variables (static storage)
    pub globals: Vec<Ty>,
    /// C functions called through `extern`
    pub externs: Vec<ExternSig>,
    /// libraries named by `link "name"`
    pub links: Vec<String>,
    /// the program contains inline assembly (only the C backend can compile it)
    pub uses_asm: bool,
    /// source names for debuggers and stack traces
    pub dbg: DebugInfo,
    /// layout of value types (`value struct`) and of objects holding them inline
    pub vl: crate::vlayout::Layout,
}

/// Source-level names, for debuggers and runtime stack traces.
#[derive(Clone, Debug, Default)]
pub struct DebugInfo {
    /// source file name by file id (see `error::file_of`); filled in by the driver
    pub files: Vec<String>,
    /// see `debuginfo::portable_files`
    pub portable: std::sync::OnceLock<Vec<String>>,
    /// per function: its name in the source (`fib`, `Point.norm`, `main.<lambda>`)
    pub fn_names: Vec<String>,
    /// per function: the (encoded) line where it is defined, 0 if unknown
    pub fn_lines: Vec<u32>,
    /// per function, per local variable id: its source name ("" for compiler temporaries)
    pub var_names: Vec<Vec<String>>,
}

#[derive(Clone, Debug)]
pub struct ExternSig {
    pub sym: String,
    /// C-level types: Int (int64_t), Sized (exact width; `ptr` = void*), Float (double),
    /// F32 (float), Char (int64_t). Never strings, structs or bools (lowered by the checker).
    pub params: Vec<Ty>,
    pub ret: Ty,
    /// `extern int printf(string fmt, ...)`: C variadic (C backend only)
    pub variadic: bool,
    /// how many of `params` come before the `...` (all of them without one). Some systems pass the
    /// others differently, e.g. macOS on ARM64.
    pub named: usize,
}

/// Bytes per element of an array of `t` (compact arrays): `u8`/`i8`/`bool` 1, `i16`/`u16` 2,
/// `i32`/`u32`/`f32`/`char` 4, everything else (int, float, u64, pointers) 8. Lists keep 8-byte slots.
pub fn elem_size(t: &Ty) -> i64 {
    match t {
        Ty::Bool | Ty::Sized(Sk::I8 | Sk::U8) => 1,
        Ty::Sized(Sk::I16 | Sk::U16) => 2,
        Ty::Sized(Sk::I32 | Sk::U32) | Ty::F32 | Ty::Char => 4,
        _ => 8,
    }
}

/// `log2(elem_size(t))`
pub fn elem_shift(t: &Ty) -> i64 {
    elem_size(t).trailing_zeros() as i64
}

/// The `flags` argument of `firefly_arr_new` / `firefly_arr_copy` for an array of `el`:
/// bit 0 = elements are heap pointers (the GC scans the array), bits 8.. = element size in bytes.
pub fn arr_flags(el: &Ty) -> i64 {
    let ptr = !matches!(el, Ty::Int | Ty::Float | Ty::Char | Ty::Sized(_) | Ty::F32 | Ty::Bool | Ty::Void | Ty::Never);
    ptr as i64 | (elem_size(el) << 8)
}

/// Human-readable dimension, e.g. `kg*m/s^2`.
pub fn unit_label(d: &[(String, i32)]) -> String {
    let fmt = |n: &str, e: i32| if e == 1 { n.to_string() } else { format!("{n}^{e}") };
    let pos: Vec<String> = d.iter().filter(|(_, e)| *e > 0).map(|(n, e)| fmt(n, *e)).collect();
    let neg: Vec<String> = d.iter().filter(|(_, e)| *e < 0).map(|(n, e)| fmt(n, -*e)).collect();
    let top = if pos.is_empty() { "1".to_string() } else { pos.join("*") };
    if neg.is_empty() {
        top
    } else if neg.len() == 1 {
        format!("{top}/{}", neg[0])
    } else {
        format!("{top}/({})", neg.join("*"))
    }
}

/// Prefix of entry-file items renamed by the module linker because they share a std name.
pub const MAIN_PREFIX: &str = "__main.";
pub fn shown_name(n: &str) -> String {
    n.replace(MAIN_PREFIX, "")
}

/// The header word of a string literal: byte length plus the ASCII / not-ASCII flag of the
/// runtime (rt/src/text.rs, rt-c/firefly_rt.h).
pub fn str_header(s: &str) -> i64 {
    s.len() as i64 | if s.is_ascii() { 1 << 62 } else { 1 << 61 }
}

/// The `kind` argument of `firefly_list_sort` for a list type: 0 = signed numbers, 1 = unsigned
/// numbers, 2 = floats, 3 = strings. `None`: the element type has its own order.
pub fn sort_kind(list: &Ty) -> Option<i64> {
    let Ty::List(el) = list else { return None };
    match &**el {
        Ty::Int => Some(0),
        Ty::Sized(k) if k.signed() => Some(0),
        Ty::Sized(_) | Ty::Char => Some(1),
        Ty::Float | Ty::F32 | Ty::Unit(_) => Some(2),
        Ty::Str => Some(3),
        _ => None,
    }
}
