//! Untyped syntax tree produced by the parser.

#[derive(Clone, Debug)]
pub struct TypeExpr {
    pub kind: TyKind,
    pub line: u32,
    pub col: u32,
}

#[derive(Clone, Debug)]
pub enum TyKind {
    /// `int`, `string`, `Point`, `List<int>`, `T`, `Self` ...
    Named(String, Vec<TypeExpr>),
    Array(Box<TypeExpr>),
    Fn(Vec<TypeExpr>, Box<TypeExpr>),
    /// `float<m/s^2>`: (unit name, exponent) factors
    Unit(Vec<(String, i32)>),
    Tuple(Vec<TypeExpr>),
    /// `var`: infer from the initializer.
    Infer,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    /// `+%`, `-%`, `*%`: whole numbers that wrap around instead of stopping the program
    AddW,
    SubW,
    MulW,
    Div,
    Rem,
    Pow,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
    Lt,
    Le,
    Gt,
    Ge,
    Eq,
    Ne,
    And,
    Or,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum UnOp {
    Neg,
    Not,
    BitNot,
}

#[derive(Clone, Debug)]
pub struct Expr {
    pub kind: ExprKind,
    pub line: u32,
    pub col: u32,
}

#[derive(Clone, Debug)]
pub struct Arg {
    pub name: Option<String>,
    pub value: Expr,
}

#[derive(Clone, Debug)]
pub enum InterpPart {
    Lit(String),
    /// expression plus optional `:format`
    Expr(Expr, Option<Format>),
}

/// How a value is shown: `[[fill]align][+][0][width][,][.digits][kind]`, as in `"{x:>10.2}"`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Format {
    pub fill: Option<char>,
    /// `<`, `>` or `^`
    pub align: Option<char>,
    pub plus: bool,
    pub zero: bool,
    pub width: i64,
    /// groups of three digits: 1,234,567
    pub comma: bool,
    pub digits: Option<i64>,
    /// `x X b o` for int, `e %` for float
    pub kind: Option<char>,
}

impl Format {
    pub fn parse(s: &str) -> Option<Format> {
        let mut f = Format::default();
        let cs: Vec<char> = s.chars().collect();
        let mut i = 0;
        let is_align = |c: Option<&char>| matches!(c, Some('<' | '>' | '^'));
        if is_align(cs.get(1)) {
            f.fill = Some(cs[0]);
            i = 1;
        }
        if is_align(cs.get(i)) {
            f.align = Some(cs[i]);
            i += 1;
        }
        let has = |c: char, i: &mut usize| {
            let y = cs.get(*i) == Some(&c);
            *i += y as usize;
            y
        };
        f.plus = has('+', &mut i);
        f.zero = has('0', &mut i);
        let number = |i: &mut usize| {
            let from = *i;
            while cs.get(*i).is_some_and(|c| c.is_ascii_digit()) {
                *i += 1;
            }
            cs[from..*i].iter().collect::<String>()
        };
        let w = number(&mut i);
        f.width = if w.is_empty() { 0 } else { w.parse().ok().filter(|&w| w <= 10_000)? };
        f.comma = has(',', &mut i);
        if has('.', &mut i) {
            f.digits = Some(number(&mut i).parse().ok().filter(|&d| d <= 100)?);
        }
        if let Some(&c) = cs.get(i) {
            if matches!(c, 'x' | 'X' | 'b' | 'o' | 'e' | '%') {
                f.kind = Some(c);
                i += 1;
            }
        }
        (i == cs.len() && !s.is_empty()).then_some(f)
    }

    /// For `firefly_str_format`: 1 left, 2 right, 3 middle, 4 zeros, 8 plus, 16 groups; the
    /// fill character is in the bits from 8 on.
    pub fn flags(&self) -> i64 {
        let align = match self.align {
            Some('<') => 1,
            Some('>') => 2,
            Some('^') => 3,
            _ => 0,
        };
        align | (self.zero as i64) << 2 | (self.plus as i64) << 3 | (self.comma as i64) << 4 | (self.fill.unwrap_or(' ') as i64) << 8
    }
}

#[derive(Clone, Debug)]
pub struct LParam {
    pub name: String,
    pub line: u32,
    pub col: u32,
    pub ty: Option<TypeExpr>,
}

#[derive(Clone, Debug)]
pub enum LambdaBody {
    Expr(Box<Expr>),
    Block(Vec<Stmt>),
}

#[derive(Clone, Debug)]
pub struct Arm {
    pub pat: Pattern,
    pub guard: Option<Expr>,
    pub body: Vec<Stmt>,
}

#[derive(Clone, Debug)]
pub enum ExprKind {
    Int(i64),
    Char(i64),
    Float(f64),
    Bool(bool),
    Str(String),
    Interp(Vec<InterpPart>),
    Ident(String),
    /// `A::b` or `Enum::Variant`
    Path(Vec<String>),
    Unary(UnOp, Box<Expr>),
    Binary(BinOp, Box<Expr>, Box<Expr>),
    Call { callee: Box<Expr>, args: Vec<Arg> },
    MethodCall { recv: Box<Expr>, name: String, args: Vec<Arg> },
    Field(Box<Expr>, String),
    Index(Box<Expr>, Box<Expr>),
    /// `a[lo..hi]`, `a[..hi]`, `a[lo..]`, `a[lo..=hi]`
    Slice { base: Box<Expr>, lo: Option<Box<Expr>>, hi: Option<Box<Expr>>, inclusive: bool },
    /// `new int[n]`
    NewArray { elem: TypeExpr, len: Box<Expr> },
    /// `new List<int>()`, `new Map<string, int>()`, `new Point(1, 2)`
    NewObj { ty: TypeExpr, args: Vec<Arg> },
    ArrayLit(Vec<Expr>),
    TupleLit(Vec<Expr>),
    Lambda { params: Vec<LParam>, body: LambdaBody },
    If { cond: Box<Expr>, then_b: Vec<Stmt>, else_b: Option<Vec<Stmt>> },
    Match { scrut: Box<Expr>, arms: Vec<Arm> },
    /// postfix `?` on Option / Result
    Try(Box<Expr>),
    /// `x is Type`
    Is(Box<Expr>, TypeExpr),
    /// `x as Type` (checked down-cast)
    As(Box<Expr>, TypeExpr),
    /// `super` (only as `super(...)` or `super.method(...)`)
    Super,
    /// `9.8 m/s**2`: a number followed by a unit expression
    UnitLit { value: Box<Expr>, unit: Box<Expr> },
    /// a unit name inside a unit expression
    UnitRef(String),
    /// a generic class named with type arguments, `Box<int>`: only as the receiver of
    /// `.field` / `.method(...)` (static members of that instantiation)
    TypeName(TypeExpr),
}

#[derive(Clone, Debug)]
pub struct Pattern {
    pub kind: PatKind,
    pub line: u32,
    pub col: u32,
}

#[derive(Clone, Debug)]
pub enum PatKind {
    Wild,
    /// a binding, or a payload-less variant such as `None`
    Ident(String),
    Int(i64),
    Float(f64),
    Bool(bool),
    Str(String),
    /// `Some(x)`, `Shape::Circle(r)`
    Variant(Vec<String>, Vec<Pattern>),
    /// `width: w`, only inside the brackets of `Rect(width: w)`
    Field(String, Box<Pattern>),
    Tuple(Vec<Pattern>),
    /// inclusive integer range `lo..=hi` (`lo..hi` is normalised)
    Range(i64, i64),
    /// `a | b` alternatives
    Or(Vec<Pattern>),
}

#[derive(Clone, Debug)]
pub struct Stmt {
    pub kind: StmtKind,
    pub line: u32,
    pub col: u32,
}

#[derive(Clone, Debug)]
pub enum StmtKind {
    Decl { ty: TypeExpr, name: String, init: Option<Expr> },
    /// `var (a, b) = expr`
    DeclPat { pat: Pattern, init: Expr },
    /// `target op= value`; `op` is None for plain `=`.
    Assign { target: Expr, op: Option<BinOp>, value: Expr },
    Expr(Expr),
    While { cond: Expr, body: Vec<Stmt> },
    For { var: String, start: Expr, end: Expr, inclusive: bool, step: i64, body: Vec<Stmt> },
    ForEach { vars: Vec<String>, iter: Expr, body: Vec<Stmt> },
    Break,
    Continue,
    BreakTo(String),
    ContinueTo(String),
    Labeled(String, Box<Stmt>),
    /// `unsafe { ... }`: a transparent scope in which raw-memory builtins are allowed
    Unsafe(Vec<Stmt>),
    Return(Option<Expr>),
    /// `throw expr` (an Exception object)
    Throw(Expr),
    /// `try { } catch (Type name) { } ... finally { }`
    Try { body: Vec<Stmt>, catches: Vec<CatchClause>, finally: Option<Vec<Stmt>> },
}

/// `catch (Type name) { body }`; `ty` is None for a catch-all (`catch e`, `catch (e)`, `catch`).
#[derive(Clone, Debug)]
pub struct CatchClause {
    pub ty: Option<TypeExpr>,
    pub name: String,
    pub body: Vec<Stmt>,
    pub line: u32,
    pub col: u32,
}

#[derive(Clone, Debug)]
pub struct GenericParam {
    pub name: String,
    pub line: u32,
    pub col: u32,
    /// head name of each bound (`Comparable` for `Comparable<T>`)
    pub bounds: Vec<String>,
    /// the bounds as written: `T extends Number & Comparable<T>` or `T: Shape + Named`
    pub bound_types: Vec<TypeExpr>,
}

#[derive(Clone, Debug)]
pub struct ParamItem {
    pub name: String,
    /// None for `self`
    pub ty: Option<TypeExpr>,
    /// default value used when the argument is omitted
    pub default: Option<Expr>,
    /// `T... name`: extra arguments are collected into a List<T>
    pub variadic: bool,
    pub line: u32,
    pub col: u32,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Vis {
    #[default]
    Public,
    Protected,
    Private,
}

/// Modifiers of class members (`private`, `abstract`, `override`, ...).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Mods {
    pub vis: Vis,
    pub is_static: bool,
    pub is_abstract: bool,
    pub is_final: bool,
    pub is_override: bool,
}

#[derive(Clone, Debug)]
pub struct FnItem {
    pub mods: Mods,
    pub name: String,
    pub generics: Vec<GenericParam>,
    pub params: Vec<ParamItem>,
    pub ret: TypeExpr,
    /// None for interface methods without a default body
    pub body: Option<Vec<Stmt>>,
    pub line: u32,
    pub col: u32,
}

#[derive(Clone, Debug)]
pub struct StructItem {
    pub name: String,
    pub generics: Vec<GenericParam>,
    pub fields: Vec<(String, TypeExpr)>,
    /// for each field: its default value and its name in JSON
    pub notes: Vec<FieldNote>,
    /// `data class X implements ...` (see check/boxes.rs)
    pub interfaces: Vec<TypeExpr>,
    /// `value struct`: copied on assignment, stored inline
    pub is_value: bool,
    pub line: u32,
    pub col: u32,
}

#[derive(Clone, Debug, Default)]
pub struct FieldNote {
    pub default: Option<Expr>,
    /// `@json("name")`; empty for `@json(skip)`
    pub json: Option<String>,
}

#[derive(Clone, Debug)]
pub struct VariantItem {
    pub name: String,
    pub line: u32,
    pub col: u32,
    pub json: Option<String>,
    pub fields: Vec<TypeExpr>,
    /// names of the fields with their places, `Rect(float width, float height)`; empty: they have none
    pub names: Vec<(String, u32, u32)>,
}

#[derive(Clone, Debug)]
pub struct FieldItem {
    pub is_static: bool,
    pub name: String,
    pub ty: TypeExpr,
    pub vis: Vis,
    pub init: Option<Expr>,
    /// `@json("name")`; empty for `@json(skip)`
    pub json: Option<String>,
    pub line: u32,
    pub col: u32,
}

#[derive(Clone, Debug)]
pub struct ClassItem {
    pub name: String,
    pub generics: Vec<GenericParam>,
    pub parent: Option<TypeExpr>,
    pub interfaces: Vec<TypeExpr>,
    pub is_abstract: bool,
    pub is_final: bool,
    pub fields: Vec<FieldItem>,
    pub methods: Vec<FnItem>,
    /// constructors (`Name(params) { ... }`)
    pub ctors: Vec<FnItem>,
    pub line: u32,
    pub col: u32,
}

#[derive(Clone, Debug)]
pub struct InterfaceItem {
    pub name: String,
    pub generics: Vec<GenericParam>,
    pub extends: Vec<TypeExpr>,
    pub methods: Vec<FnItem>,
    pub line: u32,
    pub col: u32,
}

#[derive(Clone, Debug)]
pub struct EnumItem {
    pub name: String,
    pub generics: Vec<GenericParam>,
    pub variants: Vec<VariantItem>,
    /// `enum X implements ...` (see check/boxes.rs)
    pub interfaces: Vec<TypeExpr>,
    pub line: u32,
    pub col: u32,
}

#[derive(Clone, Debug)]
pub struct ImplItem {
    pub generics: Vec<GenericParam>,
    pub self_ty: TypeExpr,
    pub methods: Vec<FnItem>,
    pub line: u32,
    pub col: u32,
}

#[derive(Clone, Debug)]
pub struct ConstItem {
    pub name: String,
    pub ty: Option<TypeExpr>,
    pub init: Expr,
    pub line: u32,
    pub col: u32,
}

/// `type Table<T> = Map<string, List<T>>`: another name for the same type; gone after `modules::link`.
#[derive(Clone, Debug)]
pub struct AliasItem {
    pub name: String,
    pub generics: Vec<GenericParam>,
    pub ty: TypeExpr,
    pub line: u32,
    pub col: u32,
}

#[derive(Clone, Debug)]
pub struct ImportItem {
    /// `import "lib/x"`: the file path as written; `import game.physics`: the dotted module path
    pub path: String,
    pub line: u32,
    pub col: u32,
    /// what the import brings into scope (see docs/modules.md)
    pub form: ImportForm,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ImportForm {
    /// `import "path"` (the original form): every public item of the file, unqualified
    File,
    /// `import game.physics` / `import game.physics as phys`: the module, used qualified
    Module(Option<String>),
    /// `import game.physics.{World, Body as B}`: (name, alias, line, col)
    Select(Vec<(String, Option<String>, u32, u32)>),
    /// `import game.physics.*`: every public item, unqualified
    All,
}

#[derive(Debug, Default)]
pub struct Items {
    pub externs: Vec<ExternItem>,
    pub links: Vec<String>,
    /// structs declared `extern struct`: C layout, passable to `extern` functions by pointer
    pub c_structs: Vec<String>,
    pub units: Vec<UnitItem>,
    pub fns: Vec<FnItem>,
    pub structs: Vec<StructItem>,
    pub classes: Vec<ClassItem>,
    pub interfaces: Vec<InterfaceItem>,
    pub enums: Vec<EnumItem>,
    pub impls: Vec<ImplItem>,
    pub consts: Vec<ConstItem>,
    pub aliases: Vec<AliasItem>,
    pub imports: Vec<ImportItem>,
    /// top-level items marked `private`: visible only inside their own file (module)
    pub private: Vec<String>,
    /// `test "name" { }` and its relatives. Only `firefly test`, `bench` and `check` use them.
    pub tests: Vec<TestItem>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TestKind {
    Test,
    /// `before { }` / `after { }`: around every test of the file
    Before,
    After,
    Bench,
}

#[derive(Clone, Debug)]
pub struct TestItem {
    pub kind: TestKind,
    pub name: String,
    /// the block as a function
    pub func: FnItem,
}

impl Items {
    pub fn merge(&mut self, o: Items) {
        self.fns.extend(o.fns);
        self.structs.extend(o.structs);
        self.classes.extend(o.classes);
        self.interfaces.extend(o.interfaces);
        self.enums.extend(o.enums);
        self.impls.extend(o.impls);
        self.consts.extend(o.consts);
        self.units.extend(o.units);
        self.externs.extend(o.externs);
        self.links.extend(o.links);
        self.c_structs.extend(o.c_structs);
    }
}

#[derive(Debug)]
pub struct Program {
    pub items: Items,
    /// Top-level statements: the implicit main body.
    pub main: Vec<Stmt>,
}

/// `unit m` (a base dimension) or `unit km = 1000 m` (a scaled/derived unit).
#[derive(Clone, Debug)]
pub struct UnitItem {
    pub name: String,
    pub def: Option<Expr>,
    pub line: u32,
    pub col: u32,
}

/// `extern int abs(int x)` / `extern float cbrt_c(float x) = "cbrt"`: a function of a C library.
#[derive(Clone, Debug)]
pub struct ExternItem {
    pub item: FnItem,
    pub symbol: String,
    /// `extern int printf(string fmt, ...)`
    pub variadic: bool,
}
