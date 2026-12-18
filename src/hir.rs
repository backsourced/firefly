//! Typed, monomorphic intermediate representation produced by the checker.

use crate::ast::BinOp;
use std::collections::HashMap;

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum Ty {
    Int,
    Float,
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

impl Ty {
    pub fn is_num(&self) -> bool {
        matches!(self, Ty::Int | Ty::Float)
    }
    pub fn display(&self) -> String {
        match self {
            Ty::Int => "int".into(),
            Ty::Float => "float".into(),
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
    SetIndex { arr: TExpr, idx: TExpr, op: Option<BinOp>, val: TExpr, line: u32 },
    SetField { obj: TExpr, idx: usize, val: TExpr },
    Expr(TExpr),
    While(TExpr, Vec<TStmt>),
    For { var: usize, start: TExpr, end: TExpr, inclusive: bool, step: i64, body: Vec<TStmt> },
    Break,
    Continue,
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
}

#[derive(Debug)]
pub enum TK {
    Int(i64),
    Float(f64),
    Bool(bool),
    Str(String),
    Unit,
    Var(usize),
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
    FloatToInt(Box<TExpr>),
}

pub struct Program {
    pub funcs: Vec<TFunc>,
    pub main: usize,
    pub adts: HashMap<Ty, AdtInfo>,
}
