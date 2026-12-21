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
}

impl Sk {
    pub fn bits(self) -> u32 {
        match self {
            Sk::I8 | Sk::U8 => 8,
            Sk::I16 | Sk::U16 => 16,
            Sk::I32 | Sk::U32 => 32,
            Sk::U64 => 64,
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
            _ => return None,
        })
    }
    pub fn min(self) -> i64 {
        if self.signed() { -(1i64 << (self.bits() - 1)) } else { 0 }
    }
    /// largest value (as i64 bits; for u64 this is -1 = all ones)
    pub fn max(self) -> i64 {
        match self {
            Sk::U64 => -1,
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
            Ty::Adt(n, args) => format!("{n}<{}>", args.iter().map(|t| t.display()).collect::<Vec<_>>().join(", ")),
            Ty::Var(_) => "_".into(),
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

#[derive(Debug)]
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

#[derive(Debug)]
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
    /// call a C function declared with `extern` (index into `Program::externs`)
    Extern(usize),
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
    /// `[len]` -> new zeroed array (element type taken from the expression type)
    ArrNew,
    ListNew,
    MapNew,
    /// load capture `n` from a closure environment (arg 0)
    EnvLoad(usize),
    IsNull,
    Panic,
    /// string conversion of any value (`true`: quote strings); lowered after type inference
    ToStr(bool),
    /// `==` / `!=` on non-scalar values; lowered after type inference (`true` = negate)
    EqOp(bool),
}

#[derive(Debug)]
pub struct TArm {
    pub pat: TPatN,
    pub guard: Option<TExpr>,
    pub body: TExpr,
}

#[derive(Debug)]
pub struct TPatN {
    pub pat: TPat,
    pub ty: Ty,
}

#[derive(Debug)]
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

#[derive(Debug)]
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
}

#[derive(Clone, Debug)]
pub struct ExternSig {
    pub sym: String,
    pub params: Vec<Ty>,
    pub ret: Ty,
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
