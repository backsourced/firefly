//! C backend: typed tree (`hir::Program`) -> one C source file, compiled with the system C
//! compiler and linked against the runtime static library.
//!
//! Mirrors `codegen.rs` node for node. Expressions are lowered to A-normal form: every
//! sub-expression is either a literal, a local variable or a fresh temporary, so C's unspecified
//! argument evaluation order never matters and the C compiler sees plain SSA-like code.
//!
//! Value conventions (same as the Cranelift backend): everything is `i64` (ints, chars, sized
//! ints normalised to their width, bools 0/1, pointers) except floats / f32, which are `double`
//! (f32 rounded to single precision after every operation). Heap layouts are identical.

use crate::ast::BinOp;
use crate::cparts::{Data, Func, Unit};
use crate::hir::*;
use firefly_rt::RtTy;
use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::Path;
use std::process::Command;

#[path = "cgen_values.rs"]
mod values;

fn ctype(t: &Ty) -> &'static str {
    match t {
        Ty::Float | Ty::F32 => "double",
        _ => "i64",
    }
}

/// C type of an `extern` parameter/result (see `hir::ExternSig`).
fn c_abi_ctype(t: &Ty) -> &'static str {
    match t {
        Ty::F32 => "float",
        Ty::Sized(Sk::I8) => "int8_t",
        Ty::Sized(Sk::U8) => "uint8_t",
        Ty::Sized(Sk::I16) => "int16_t",
        Ty::Sized(Sk::U16) => "uint16_t",
        Ty::Sized(Sk::I32) => "int32_t",
        Ty::Sized(Sk::U32) => "uint32_t",
        Ty::Sized(Sk::U64) => "uint64_t",
        Ty::Sized(Sk::Ptr) => "void*",
        t if t.is_floatlike() => "double",
        Ty::Str => "const char*",
        _ => "int64_t",
    }
}

fn has_val(t: &Ty) -> bool {
    !matches!(t, Ty::Void | Ty::Never)
}

fn ret_ctype(t: &Ty) -> &'static str {
    if has_val(t) {
        ctype(t)
    } else {
        "void"
    }
}

/// See `codegen::unwrap_in_bounds`.
fn unwrap_in_bounds(e: &TExpr) -> (&TExpr, bool) {
    match &e.kind {
        TK::InBounds(x) => (x, false),
        _ => (e, true),
    }
}

/// C expression loading an array element of type `el` stored in its compact width.
fn load_elem(el: &Ty, base: &str, off: i64) -> String {
    let ct = match el {
        Ty::Sized(Sk::I8) => "int8_t",
        Ty::Bool | Ty::Sized(Sk::U8) => "uint8_t",
        Ty::Sized(Sk::I16) => "int16_t",
        Ty::Sized(Sk::U16) => "uint16_t",
        Ty::Sized(Sk::I32) => "int32_t",
        Ty::Sized(Sk::U32) | Ty::Char => "uint32_t",
        Ty::F32 => return format!("((double)*(float *)((char *)({base}) + ({off})))"),
        Ty::Float => return format!("LDF({base}, {off})"),
        _ => return format!("LDI({base}, {off})"),
    };
    format!("((i64)*({ct} *)((char *)({base}) + ({off})))")
}

fn is_ptr(t: &Ty) -> bool {
    !matches!(t, Ty::Int | Ty::Float | Ty::Char | Ty::Sized(_) | Ty::F32 | Ty::Bool | Ty::Void | Ty::Never)
}

fn dummy(t: &Ty) -> String {
    if ctype(t) == "double" {
        "0.0".into()
    } else {
        "0".into()
    }
}

fn lit(v: i64) -> String {
    if v == i64::MIN {
        "(-INT64_C(9223372036854775807)-1)".into()
    } else {
        format!("INT64_C({v})")
    }
}

fn flit(x: f64) -> String {
    if x.is_nan() {
        "__builtin_nan(\"\")".into()
    } else if x.is_infinite() {
        if x > 0.0 { "__builtin_inf()".into() } else { "(-__builtin_inf())".into() }
    } else {
        let s = format!("{x:?}");
        if x.is_sign_negative() { format!("({s})") } else { s }
    }
}

/// What `firefly_panic_overflow` needs to know: the operator and the type.
pub fn overflow_code(op: BinOp, k: crate::hir::Sk) -> i64 {
    let op = match op {
        BinOp::Add => 0,
        BinOp::Sub => 1,
        BinOp::Mul => 2,
        _ => 3,
    };
    op | (k.bits() as i64) << 4 | (!k.signed() as i64) << 12
}

/// Wrap an `i64` C expression to the width / signedness of a sized integer type.
fn wrap_expr(ty: &Ty, x: String) -> String {
    match ty {
        Ty::Sized(k) => {
            let b = k.bits();
            if b == 64 {
                x
            } else if k.signed() {
                format!("(i64)(int{b}_t)({x})")
            } else {
                format!("(i64)(uint{b}_t)({x})")
            }
        }
        _ => x,
    }
}

fn is_var(s: &str) -> bool {
    s.len() > 1 && s.starts_with('v') && s[1..].bytes().all(|b| b.is_ascii_digit())
}

fn c_escape(s: &str) -> String {
    let mut o = String::new();
    for &b in s.as_bytes() {
        if b.is_ascii_alphanumeric() || b == b' ' || b"_-.,:;+*/=<>()[]{}!@#%^&|~".contains(&b) {
            o.push(b as char);
        } else {
            let _ = write!(o, "\\{:03o}", b);
        }
    }
    o
}

struct RtSig {
    params: Vec<RtTy>,
    ret: Option<RtTy>,
}

struct Shared<'a> {
    prog: &'a Program,
    rt: HashMap<&'static str, RtSig>,
    /// text literals and their C names
    strs: HashMap<String, String>,
    str_defs: Vec<(String, String)>,
    /// (vtable index, field count incl. vtable word) per concrete class type
    classes: HashMap<Ty, (usize, usize)>,
    /// C name of every function (see `debuginfo::symbol_names`)
    fnames: Vec<String>,
}

struct LoopCtx {
    id: usize,
    cont: bool,
    brk: bool,
}

struct FnGen<'s, 'a> {
    sh: &'s mut Shared<'a>,
    out: String,
    nt: usize,
    nl: usize,
    loops: Vec<LoopCtx>,
    /// for each `for` loop around that counts up: its variable and the least value it has
    few_known: Vec<Option<(usize, i64)>>,
    /// variables that get one value for good, and the least it can be
    few_lets: HashMap<usize, i64>,
    /// variables that are assigned after their declaration
    changing: std::collections::HashSet<usize>,
    /// the most rounds (as far as known) that the loops around make together
    few_total: i64,
    var_tys: Vec<Ty>,
    /// a call to a Firefly (or foreign) function has been emitted: returns from here on poll
    called: bool,
    /// emit `#line` directives (source line of the code being generated: `cur_line`)
    lines_on: bool,
    cur_line: u32,
}

/// Source line of a statement (0-line positions are skipped).
pub(crate) fn stmt_line(s: &TStmt) -> Option<u32> {
    let l = match s {
        TStmt::Let(_, Some(e)) | TStmt::Set(_, e) | TStmt::SetGlobal(_, e) | TStmt::Expr(e) | TStmt::While(e, _) | TStmt::Return(Some(e)) => e.line,
        TStmt::SetIndex { line, .. } => *line,
        TStmt::SetField { val, .. } => val.line,
        TStmt::For { start, .. } => start.line,
        _ => 0,
    };
    (l != 0).then_some(l)
}

fn first_line(body: &[TStmt]) -> Option<u32> {
    body.iter().find_map(stmt_line)
}

/// What the generated C carries for debuggers and stack traces.
#[derive(Clone, Copy, Default)]
pub struct CgOpts {
    /// `#line` directives mapping the C code to the `.ffx` sources
    pub lines: bool,
    /// readable names: functions `fn_<name>`, locals `<name>` (else `ff_<n>` / `v<n>`)
    pub names: bool,
}

impl CgOpts {
    /// The options `firefly build` uses (see `debuginfo`).
    pub fn for_build() -> CgOpts {
        CgOpts { lines: crate::debuginfo::trace_on() || crate::debuginfo::debug_on(), names: true }
    }
}

/// C keywords and names the generated code relies on: a local variable never takes these names.
fn reserved_c_name(n: &str) -> bool {
    const KW: &[&str] = &[
        "auto", "break", "case", "char", "const", "continue", "default", "do", "double", "else", "enum", "extern", "float", "for",
        "goto", "if", "inline", "int", "long", "register", "restrict", "return", "short", "signed", "sizeof", "static", "struct",
        "switch", "typedef", "union", "unsigned", "void", "volatile", "while", "bool", "true", "false", "asm", "typeof",
        "i64", "u64", "main", "errno", "NULL", "INFINITY", "NAN",
    ];
    KW.contains(&n)
        || n.starts_with('_')
        || n.starts_with("ff")
        || n.starts_with("fn_")
        || n.starts_with("firefly")
        || n.ends_with("_t")
        || n.chars().next().is_some_and(|c| c.is_ascii_uppercase()) && n.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
        || (n.len() > 1 && (n.starts_with('v') || n.starts_with('t') || n.starts_with('L')) && n[1..].bytes().all(|b| b.is_ascii_digit()))
}

/// Give locals readable names: `v<id>` becomes the variable's source name when that name is
/// unique in the function and clashes with nothing the function's code mentions (else
/// `<name>_<id>`). Works on whole identifier tokens outside string and char literals.
fn rename_locals(text: &str, names: &[String]) -> String {
    let ident = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    // identifiers used anywhere in the function
    let mut used: std::collections::HashSet<&str> = std::collections::HashSet::new();
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if ident(bytes[i]) {
            let st = i;
            while i < bytes.len() && ident(bytes[i]) {
                i += 1;
            }
            used.insert(&text[st..i]);
        } else {
            i += 1;
        }
    }
    let mut count: HashMap<&str, usize> = HashMap::new();
    for n in names {
        if !n.is_empty() {
            *count.entry(n.as_str()).or_insert(0) += 1;
        }
    }
    let new: Vec<Option<String>> = names
        .iter()
        .enumerate()
        .map(|(id, n)| {
            let n = crate::debuginfo::sanitize(n);
            if names[id].is_empty() || n == "anon" {
                return None;
            }
            if count.get(names[id].as_str()) == Some(&1) && n == names[id] && !reserved_c_name(&n) && !used.contains(n.as_str()) {
                Some(n)
            } else {
                Some(format!("{n}_{id}"))
            }
        })
        .collect();
    let mut out = String::with_capacity(text.len() + text.len() / 8);
    let mut i = 0;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            out.push(b as char);
            if b == b'\\' && i + 1 < bytes.len() {
                out.push(bytes[i + 1] as char);
                i += 2;
                continue;
            }
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        if b == b'"' || b == b'\'' {
            quote = Some(b);
            out.push(b as char);
            i += 1;
            continue;
        }
        if ident(b) {
            let st = i;
            while i < bytes.len() && ident(bytes[i]) {
                i += 1;
            }
            let w = &text[st..i];
            let rep = w.strip_prefix('v').filter(|d| !d.is_empty() && d.bytes().all(|x| x.is_ascii_digit())).and_then(|d| d.parse::<usize>().ok()).and_then(|id| new.get(id).cloned().flatten());
            match rep {
                Some(r) => out.push_str(&r),
                None => out.push_str(w),
            }
            continue;
        }
        // copy one UTF-8 character
        let ch = text[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn rt_ctype(t: RtTy) -> &'static str {
    match t {
        RtTy::I64 => "i64",
        RtTy::F64 => "double",
    }
}

const PREAMBLE: &str = r#"/* generated by firefly (C backend) */
#include <stdint.h>
#include <string.h>
#include <math.h>
typedef int64_t i64;
typedef uint64_t u64;
#define UNLIKELY(x) __builtin_expect(!!(x), 0)
#define LDI(b, o) (*(i64 *)((char *)(b) + (o)))
#define LDF(b, o) (*(double *)((char *)(b) + (o)))
#define LDB(b, o) ((i64)*(uint8_t *)((char *)(b) + (o)))
#define STI(b, o, v) (*(i64 *)((char *)(b) + (o)) = (v))
#define STF(b, o, v) (*(double *)((char *)(b) + (o)) = (v))
/* safepoint poll (loop back-edges, returns after calls): one load, one predictable branch */
extern volatile i64 firefly_safepoint_flag;
#define FF_POLL() do { if (UNLIKELY(firefly_safepoint_flag)) firefly_safepoint(); } while (0)
/* GC write barrier before overwriting a pointer slot (incremental marking, see rt/src/gc.rs) */
extern volatile i64 firefly_gc_marking;
#define FF_WB(slot) do { if (UNLIKELY(firefly_gc_marking)) firefly_gc_wb((i64)(slot)); } while (0)
/* nonzero once a second thread has started: changing a list then takes the guarded way */
extern volatile i64 firefly_multi;
/* runs of free objects, while there is one thread (see `Win` in rt/src/gc.rs) */
extern i64 firefly_win[];
extern i64 firefly_gc_born;
"#;
/// `FIREFLY_NO_WB=1`: barriers compile to nothing (measuring their cost only: such a program
/// must run with FIREFLY_GC_MODE=stw, incremental collection is unsafe without them).
const NO_WB: &str = "#undef FF_WB\n#define FF_WB(slot) do { } while (0)\n";

const HELPERS: &str = r#"
/* measuring what the overflow checks cost: compile the C with -DFIREFLY_WRAP */
#ifdef FIREFLY_WRAP
#define FF_BAD(x) ((void)(x), 0)
#else
#define FF_BAD(x) UNLIKELY(x)
#endif
/* `size` bytes that may hold pointers: from window `w`, whose objects have `room` bytes */
static inline i64 ff_new(i64 size, i64 w, i64 room) {
    i64 p = firefly_win[w];
    if (UNLIKELY(p == firefly_win[w + 1])) return firefly_alloc(size, 1);
    uint8_t *state = (uint8_t *)firefly_win[w + 2];
    firefly_win[w] = p + room;
    firefly_win[w + 2] = (i64)(state + 1);
    *state = (uint8_t)(firefly_gc_born | 2);
    memset((void *)p, 0, (size_t)room);
    return p;
}
static inline double ff_r32(double x) { return (double)(float)x; }
static inline double ff_f_of_bits(i64 x) { double d; memcpy(&d, &x, 8); return d; }
static inline i64 ff_bits_of_f(double d) { i64 x; memcpy(&x, &d, 8); return x; }
static inline i64 ff_add(i64 a, i64 b, i64 line) {
    i64 r;
    if (FF_BAD(__builtin_add_overflow(a, b, &r))) firefly_panic_overflow(a, b, 0, line);
    return r;
}
static inline i64 ff_sub(i64 a, i64 b, i64 line) {
    i64 r;
    if (FF_BAD(__builtin_sub_overflow(a, b, &r))) firefly_panic_overflow(a, b, 1, line);
    return r;
}
static inline i64 ff_mul(i64 a, i64 b, i64 line) {
    i64 r;
    if (FF_BAD(__builtin_mul_overflow(a, b, &r))) firefly_panic_overflow(a, b, 2, line);
    return r;
}
static inline i64 ff_uadd(i64 a, i64 b, i64 line) {
    u64 r;
    if (UNLIKELY(__builtin_add_overflow((u64)a, (u64)b, &r))) firefly_panic_overflow(a, b, 5120, line);
    return (i64)r;
}
static inline i64 ff_usub(i64 a, i64 b, i64 line) {
    if (UNLIKELY((u64)a < (u64)b)) firefly_panic_overflow(a, b, 5121, line);
    return (i64)((u64)a - (u64)b);
}
static inline i64 ff_umul(i64 a, i64 b, i64 line) {
    u64 r;
    if (UNLIKELY(__builtin_mul_overflow((u64)a, (u64)b, &r))) firefly_panic_overflow(a, b, 5122, line);
    return (i64)r;
}
/* a result computed in 64 bits, for a type of fewer: `w` is it cut to that type */
static inline i64 ff_fit(i64 r, i64 w, i64 a, i64 b, i64 code, i64 line) {
    if (UNLIKELY(r != w)) firefly_panic_overflow(a, b, code, line);
    return w;
}
static inline i64 ff_div(i64 a, i64 b, i64 line) {
    if (UNLIKELY(b == 0)) firefly_panic_div(line);
    if (UNLIKELY(b == -1)) {
        if (UNLIKELY(a == INT64_MIN)) firefly_panic_overflow(a, b, 3, line);
        return -a;
    }
    return a / b;
}
static inline i64 ff_rem(i64 a, i64 b, i64 line) {
    if (UNLIKELY(b == 0)) firefly_panic_div(line);
    if (UNLIKELY(b == -1)) return 0;
    return a % b;
}
static inline i64 ff_udiv(i64 a, i64 b, i64 line) {
    if (UNLIKELY(b == 0)) firefly_panic_div(line);
    return (i64)((u64)a / (u64)b);
}
static inline i64 ff_urem(i64 a, i64 b, i64 line) {
    if (UNLIKELY(b == 0)) firefly_panic_div(line);
    return (i64)((u64)a % (u64)b);
}
static inline void ff_chk(i64 arr, i64 i, i64 line) {
#ifndef FIREFLY_NO_CHECKS
    i64 n = LDI(arr, 0);
    if (UNLIKELY((u64)i >= (u64)n)) firefly_panic_bounds(i, n, line);
#else
    (void)arr; (void)i; (void)line;
#endif
}
static inline void ff_push(i64 l, i64 v) {
    i64 n = LDI(l, 0);
    if (UNLIKELY(n >= LDI(l, 8) || firefly_multi)) {
        firefly_list_push(l, v);
        return;
    }
    STI(LDI(l, 16) + n * 8, 0, v);
    STI(l, 0, n + 1);
}
/* the length and bytes of a text: see rt/src/text.rs for how it is stored */
#define FF_TEXT_LEN(s) (LDI(s, 0) & 0xffffffffffff)
static inline i64 ff_byte_len(i64 s) { return s ? FF_TEXT_LEN(s) : 0; }
static inline i64 ff_str_eq(i64 a, i64 b) { return ff_byte_len(a) == ff_byte_len(b) && firefly_str_eq(a, b); }
static inline i64 ff_byte_at(i64 s, i64 i, i64 line) {
    if (UNLIKELY(!s || (u64)i >= (u64)FF_TEXT_LEN(s))) return firefly_str_byte_at(s, i, line);
    return LDB(s + i, 8);
}
static inline i64 ff_f2i(double x) {
    if (x != x) return 0;
    if (x >= 9223372036854775808.0) return INT64_MAX;
    if (x <= -9223372036854775808.0) return INT64_MIN;
    return (i64)x;
}
static inline i64 ff_f2u(double x) {
    if (!(x > 0.0)) return 0;
    if (x >= 18446744073709551616.0) return -1;
    return (i64)(u64)x;
}
static inline i64 ff_smin(i64 a, i64 b) { return a < b ? a : b; }
static inline i64 ff_smax(i64 a, i64 b) { return a > b ? a : b; }
static inline i64 ff_umin(i64 a, i64 b) { return (u64)a < (u64)b ? a : b; }
static inline i64 ff_umax(i64 a, i64 b) { return (u64)a > (u64)b ? a : b; }
static inline i64 ff_clamp(i64 x, i64 lo, i64 hi) { return ff_smin(ff_smax(x, lo), hi); }
static inline i64 ff_iabs(i64 a) { return a < 0 ? (i64)(0 - (u64)a) : a; }
/* IEEE minimum / maximum: NaN propagates, -0 < +0 (same as Cranelift fmin / fmax) */
static inline double ff_fmin(double a, double b) {
    if (a != a || b != b) return a + b;
    if (a < b) return a;
    if (b < a) return b;
    return __builtin_signbit(a) ? a : b;
}
static inline double ff_fmax(double a, double b) {
    if (a != a || b != b) return a + b;
    if (a > b) return a;
    if (b > a) return b;
    return __builtin_signbit(a) ? b : a;
}
"#;

fn no_poll() -> bool {
    std::env::var_os("FIREFLY_NO_POLL").is_some_and(|v| v == "1")
}

/// The C translation as the wasm target expects it (no debug names or `#line` directives).
pub fn compile_c(prog: &Program) -> Result<String, String> {
    compile_c_with(prog, CgOpts::default())
}

pub fn compile_c_with(prog: &Program, opts: CgOpts) -> Result<String, String> {
    Ok(translate(prog, opts)?.whole())
}

fn translate(prog: &Program, opts: CgOpts) -> Result<Unit, String> {
    let table = firefly_rt::table();
    let mut rt = HashMap::new();
    let mut protos = String::new();
    for f in &table {
        let ps: Vec<&str> = f.params.iter().map(|p| rt_ctype(*p)).collect();
        let ps = if ps.is_empty() { "void".to_string() } else { ps.join(", ") };
        let r = f.ret.map(rt_ctype).unwrap_or("void");
        let attr = match f.name {
            "firefly_panic" | "firefly_panic_bounds" | "firefly_panic_div" | "firefly_panic_overflow" | "firefly_panic_noreturn" | "firefly_panic_match" | "firefly_panic_uncaught"
            | "firefly_exit" => " __attribute__((noreturn, cold))",
            "firefly_safepoint" | "firefly_gc_wb" => " __attribute__((cold))",
            _ => "",
        };
        let _ = writeln!(protos, "extern {r} {}({ps}){attr};", f.name);
        rt.insert(f.name, RtSig { params: f.params.clone(), ret: f.ret });
    }
    let _ = writeln!(protos, "#define FF_XSTR2(x) #x\n#define FF_XSTR(x) FF_XSTR2(x)");
    let mut externs = Vec::new();
    for (k, x) in prog.externs.iter().enumerate() {
        let mut ps: Vec<&str> = x.params[..x.named].iter().map(c_abi_ctype).collect();
        if x.variadic {
            ps.push("...");
        }
        let ps = if ps.is_empty() { "void".to_string() } else { ps.join(", ") };
        let r = if x.ret == Ty::Void { "void" } else { c_abi_ctype(&x.ret) };
        // the user-chosen symbol, declared under a stable alias so a clashing prototype (from
        // <string.h>, <math.h>, or the same symbol with other types) can't collide
        externs.push((format!("ffx_{k}"), format!("extern {r} ffx_{k}({ps}) __asm__(FF_XSTR(__USER_LABEL_PREFIX__) \"{}\");\n", x.sym)));
    }
    let fnames: Vec<String> = if opts.names {
        crate::debuginfo::symbol_names(prog)
    } else {
        (0..prog.funcs.len()).map(|i| if i == prog.main { "firefly_user_main".to_string() } else { format!("ff_{i}") }).collect()
    };
    let mut sh = Shared { prog, rt, strs: HashMap::new(), str_defs: Vec::new(), classes: HashMap::new(), fnames: fnames.clone() };

    let fname = |i: usize| fnames[i].clone();
    let fsig = |i: usize| -> String {
        let f = &prog.funcs[i];
        let ps: Vec<String> = f.params.iter().flat_map(|&p| values::param_decls(&prog.vl, p, &f.var_tys[p])).collect();
        let ps = if ps.is_empty() { "void".to_string() } else { ps.join(", ") };
        format!("{} {}({ps})", values::ret_ty(&prog.vl, &f.ret), fname(i))
    };

    let mut data: Vec<Data> = Vec::new();
    for (k, t) in prog.globals.iter().enumerate() {
        if prog.vl.is_value(t) {
            for (j, l) in prog.vl.flat(t).iter().enumerate() {
                let name = format!("ffglobal_{k}_{j}");
                data.push(Data { decl: format!("{} {name}", ctype(l)), name, init: String::new() });
            }
            continue;
        }
        let name = format!("ffglobal_{k}");
        data.push(Data { decl: format!("{} {name}", ctype(t)), name, init: String::new() });
    }
    for (k, vt) in prog.vtables.iter().enumerate() {
        let mut ids = format!("{}", vt.ids.len());
        for i in &vt.ids {
            let _ = write!(ids, ", {}", lit(*i));
        }
        data.push(Data { name: format!("ffids_{k}"), decl: format!("i64 ffids_{k}[]"), init: format!("{{ {ids} }}") });
        let mut slots = format!("(i64)ffids_{k}");
        for s in &vt.slots {
            match s {
                Some(f) => {
                    let _ = write!(slots, ", (i64)&{}", fname(*f));
                }
                None => slots.push_str(", 0"),
            }
        }
        data.push(Data { name: format!("ffvt_{k}"), decl: format!("i64 ffvt_{k}[]"), init: format!("{{ {slots} }}") });
        let nf = match prog.adts.get(&vt.ty) {
            Some(AdtInfo::Struct { fields, .. }) => prog.vl.nslots(&vt.ty, fields.len()),
            _ => 1,
        };
        sh.classes.insert(vt.ty.clone(), (k, nf));
    }

    let mut funcs: Vec<Func> = Vec::with_capacity(prog.funcs.len());
    let mut gen_outs: Vec<String> = Vec::with_capacity(prog.funcs.len());
    for (i, f) in prog.funcs.iter().enumerate() {
        let mut g = FnGen { sh: &mut sh, out: String::new(), nt: 0, nl: 0, loops: Vec::new(), few_known: Vec::new(), few_lets: HashMap::new(), changing: Default::default(), few_total: 1, var_tys: f.var_tys.clone(), called: false, lines_on: opts.lines, cur_line: 0 };
        if opts.lines && i == prog.main && opts.names {
            // stack traces: C symbol -> Firefly name (see rt/src/trace.rs)
            g.line(format!("firefly_trace_names((i64)ff_trace_names, {});", prog.funcs.len()));
        }
        if i == prog.main && crate::debuginfo::profile_on() {
            g.line(format!("firefly_prof_init((i64)ff_prof_tab, {});", prog.funcs.len()));
        }
        g.gen_function(f, i == prog.main);
        gen_outs.push(std::mem::take(&mut g.out));
    }
    for (i, f) in prog.funcs.iter().enumerate() {
        let out = std::mem::take(&mut gen_outs[i]);
        let (mut line, mut text) = (String::new(), String::new());
        // the function's own line (its first statement's) for the header and declarations
        let l = prog.dbg.fn_lines.get(i).copied().filter(|&l| l != 0).or_else(|| first_line(&f.body)).unwrap_or(0);
        if opts.lines {
            if l != 0 {
                let _ = writeln!(line, "#line {} \"{}\"", l & 0xF_FFFF, c_escape(&crate::debuginfo::file_of(prog, l)));
            }
        }
        let _ = writeln!(text, "{} {{", fsig(i));
        for (id, t) in f.var_tys.iter().enumerate() {
            if !f.params.contains(&id) {
                if prog.vl.is_value(t) {
                    for (j, l) in prog.vl.flat(t).iter().enumerate() {
                        let _ = writeln!(text, "{} v{id}_{j} = {};", ctype(l), dummy(l));
                    }
                    continue;
                }
                let _ = writeln!(text, "{} v{id} = {};", ctype(t), dummy(t));
            }
        }
        text.push_str(&out);
        text.push_str("}\n\n");
        if let (true, Some(names)) = (opts.names, prog.dbg.var_names.get(i)) {
            text = rename_locals(&text, names);
        }
        funcs.push(Func { name: fname(i), sig: fsig(i), line, text, file: crate::error::file_of(l) });
    }

    if opts.lines && opts.names {
        let mut t = String::from("{");
        for (i, n) in fnames.iter().enumerate() {
            let _ = write!(t, " \"{}\", \"{}\",", c_escape(n), c_escape(&crate::debuginfo::display_name(prog, i)));
        }
        t.push_str(" 0 }");
        data.push(Data { name: "ff_trace_names".into(), decl: "const char *const ff_trace_names[]".into(), init: t });
    }
    if crate::debuginfo::profile_on() {
        // address -> Firefly name, for the profiler's report (rt/src/prof.rs)
        let mut t = String::from("{");
        for (i, n) in fnames.iter().enumerate() {
            let _ = write!(t, " {{ (void *){n}, \"{}\" }},", c_escape(&crate::debuginfo::display_name(prog, i)));
        }
        t.push_str(" { 0, 0 } }");
        data.push(Data { name: "ff_prof_tab".into(), decl: "const struct { void *f; const char *n; } ff_prof_tab[]".into(), init: t });
    }
    let mut head = String::from(PREAMBLE);
    if std::env::var_os("FIREFLY_NO_WB").is_some_and(|v| v == "1") {
        head.push_str(NO_WB);
    }
    head.push_str(&protos);
    head.push_str(HELPERS);
    head.push('\n');
    head.push_str(&values::ret_structs(&prog.vl));
    Ok(Unit { head, externs, data, texts: sh.str_defs, funcs })
}

/// Does this loop body assign the variable?
fn sets_var(body: &[TStmt], v: usize) -> bool {
    let mut found = false;
    crate::gpromote::stmts(body, &mut |s| found |= matches!(s, TStmt::Set(x, _) if *x == v));
    found
}

/// The most iterations of a loop between two safepoint polls.
const CHUNK: i64 = 4096;

impl<'s, 'a> FnGen<'s, 'a> {
    /// The least value an integer expression can have, if that is easy to see.
    fn least(&self, e: &TExpr) -> Option<i64> {
        match &e.kind {
            TK::Int(k) if *k > -CHUNK => Some(*k),
            TK::Var(v) => self.few_known.iter().flatten().find(|(x, _)| x == v).map(|(_, a)| *a).or_else(|| self.few_lets.get(v).copied()),
            TK::Bin(BinOp::Add, a, b) if e.ty == Ty::Int => match b.kind {
                TK::Int(k) if (0..CHUNK).contains(&k) => self.least(a).map(|a| a + k),
                _ => None,
            },
            _ => None,
        }
    }

    fn line(&mut self, s: impl AsRef<str>) {
        if self.lines_on && self.cur_line != 0 {
            // one directive per C line keeps every line attributed to its Firefly line
            let f = crate::debuginfo::file_of(self.sh.prog, self.cur_line);
            let _ = writeln!(self.out, "#line {} \"{}\"", self.cur_line & 0xF_FFFF, c_escape(&f));
        }
        self.out.push_str(s.as_ref());
        self.out.push('\n');
    }

    fn tmp(&mut self, ty: &str, rhs: String) -> String {
        let n = format!("t{}", self.nt);
        self.nt += 1;
        self.line(format!("{ty} {n} = {rhs};"));
        n
    }

    fn label(&mut self) -> usize {
        self.nl += 1;
        self.nl
    }

    fn snap(&mut self, s: String, ty: &Ty) -> String {
        if is_var(&s) {
            self.tmp(ctype(ty), s)
        } else {
            s
        }
    }

    /// Safepoint poll (see `FF_POLL`): at loop headers and, once a call has been emitted, at
    /// returns (see `return_poll` in codegen.rs). `FIREFLY_NO_POLL=1` omits them: for measuring
    /// their cost only, since a program with several threads then cannot be collected safely.
    fn poll(&mut self) {
        if !no_poll() {
            self.line("FF_POLL();");
        }
    }

    fn gen_function(&mut self, f: &TFunc, is_main: bool) {
        if is_main {
            for k in 0..self.sh.prog.globals.len() {
                let t = &self.sh.prog.globals[k];
                if self.sh.prog.vl.is_value(t) {
                    for j in 0..self.sh.prog.vl.n(t) {
                        self.line(format!("firefly_gc_add_root((i64)&ffglobal_{k}_{j});"));
                    }
                    continue;
                }
                self.line(format!("firefly_gc_add_root((i64)&ffglobal_{k});"));
            }
        }
        let changing = &mut self.changing;
        crate::gpromote::stmts(&f.body, &mut |s| {
            if let TStmt::Set(v, _) = s {
                changing.insert(*v);
            }
        });
        self.stmts(&f.body);
        if !has_val(&f.ret) && self.called {
            self.poll();
        }
        if has_val(&f.ret) {
            self.line("firefly_panic_noreturn(0);");
        }
    }

    fn str_lit(&mut self, s: &str) -> String {
        if s.is_empty() {
            return "0".into();
        }
        if let Some(name) = self.sh.strs.get(s) {
            return format!("((i64)&{name})");
        }
        // named after what it says, so that a new text elsewhere doesn't rename it (see cparts.rs)
        let mut h = crate::cparts::hash(s);
        let mut name = format!("ffs_{h:x}");
        while self.sh.str_defs.iter().any(|d| d.0 == name) {
            h = h.wrapping_add(1);
            name = format!("ffs_{h:x}");
        }
        let def = format!("static const struct {{ i64 n; char b[{}]; }} {name} = {{ {}, \"{}\" }};\n", s.len() + 1, crate::hir::str_header(s), c_escape(s));
        self.sh.str_defs.push((name.clone(), def));
        self.sh.strs.insert(s.to_string(), name.clone());
        format!("((i64)&{name})")
    }

    /// Is `v`, a variable, the text `s`? The length says no most of the time, and gcc and clang turn a
    /// `memcmp` of a known, small size into a few comparisons of whole words.
    fn is_text(&mut self, v: &str, s: &str) -> String {
        let l = self.str_lit(s);
        match s.len() {
            0 => format!("(ff_byte_len({v}) == 0)"),
            n @ 1..=32 => format!("({v} && FF_TEXT_LEN({v}) == {n} && memcmp((char *){v} + 8, (char *){l} + 8, {n}) == 0)"),
            _ => format!("ff_str_eq({v}, {l})"),
        }
    }

    // ------------------------------------------------------------ operands

    fn val(&mut self, e: &TExpr) -> String {
        match self.expr(e) {
            Some(v) => v,
            None => dummy(&e.ty),
        }
    }

    /// Evaluate several expressions left to right; operands that read a local variable are
    /// snapshotted if a later operand emits code (which might assign that variable).
    fn vals(&mut self, es: &[&TExpr]) -> Vec<String> {
        let mut ops: Vec<String> = Vec::new();
        for e in es {
            let saved = std::mem::take(&mut self.out);
            let o = self.val(e);
            let sub = std::mem::replace(&mut self.out, saved);
            if !sub.is_empty() {
                for k in 0..ops.len() {
                    if is_var(&ops[k]) {
                        let t = self.tmp(ctype(&es[k].ty), ops[k].clone());
                        ops[k] = t;
                    }
                }
            }
            self.out.push_str(&sub);
            ops.push(o);
        }
        ops
    }

    fn load_slot(&self, t: &Ty, base: &str, off: i64) -> String {
        match t {
            Ty::Float | Ty::F32 => format!("LDF({base}, {off})"),
            Ty::Bool => format!("LDB({base}, {off})"),
            _ => format!("LDI({base}, {off})"),
        }
    }

    /// Store an array element of type `el` in its compact width (see `hir::elem_size`).
    fn store_elem(&mut self, v: &str, el: &Ty, base: &str, off: i64) {
        let ct = match el {
            Ty::Bool | Ty::Sized(Sk::I8 | Sk::U8) => "uint8_t",
            Ty::Sized(Sk::I16 | Sk::U16) => "uint16_t",
            Ty::Sized(Sk::I32 | Sk::U32) | Ty::Char => "uint32_t",
            Ty::F32 => "float",
            _ => return self.store_slot(v, el, base, off),
        };
        self.line(format!("(*({ct} *)((char *)({base}) + ({off})) = ({ct})({v}));"));
    }

    fn store_slot(&mut self, v: &str, t: &Ty, base: &str, off: i64) {
        let m = if ctype(t) == "double" { "STF" } else { "STI" };
        self.line(format!("{m}({base}, {off}, {v});"));
    }

    fn alloc(&mut self, size: i64) -> String {
        let size = size.max(8);
        match firefly_rt::gc::window_for(size as usize) {
            Some((at, room)) if room <= 128 => self.tmp("i64", format!("ff_new({size}, {}, {room})", at / 8)),
            _ => self.tmp("i64", format!("firefly_alloc({size}, 1)")),
        }
    }

    // ----------------------------------------------------------- arithmetic

    fn binop(&self, op: BinOp, ty: &Ty, a: &str, b: &str, line: u32) -> String {
        use BinOp::*;
        let l = line;
        match ty {
            Ty::Sized(k) if matches!(op, Add | Sub | Mul) || (op == Div && k.signed()) => {
                let wide = match op {
                    Add => format!("(i64)((u64){a} + (u64){b})"),
                    Sub => format!("(i64)((u64){a} - (u64){b})"),
                    Mul => format!("(i64)((u64){a} * (u64){b})"),
                    _ => format!("ff_div({a}, {b}, {l})"),
                };
                match (k.bits(), k.signed()) {
                    (64, signed) => {
                        let name = match op {
                            Add => "add",
                            Sub => "sub",
                            Mul => "mul",
                            _ => return wide,
                        };
                        format!("ff_{}{name}({a}, {b}, {l})", if signed { "" } else { "u" })
                    }
                    _ => format!("ff_fit({wide}, {}, {a}, {b}, {}, {l})", wrap_expr(ty, wide.clone()), overflow_code(op, *k)),
                }
            }
            Ty::Char | Ty::Sized(_) if ty.is_unsigned() => {
                let r = match op {
                    Add | AddW => format!("(i64)((u64){a} + (u64){b})"),
                    Sub | SubW => format!("(i64)((u64){a} - (u64){b})"),
                    Mul | MulW => format!("(i64)((u64){a} * (u64){b})"),
                    Div => format!("ff_udiv({a}, {b}, {l})"),
                    Rem => format!("ff_urem({a}, {b}, {l})"),
                    BitAnd => format!("({a} & {b})"),
                    BitOr => format!("({a} | {b})"),
                    BitXor => format!("({a} ^ {b})"),
                    Shl => format!("(i64)((u64){a} << ({b} & 63))"),
                    Shr => format!("(i64)((u64){a} >> ({b} & 63))"),
                    Lt => return format!("(i64)((u64){a} < (u64){b})"),
                    Le => return format!("(i64)((u64){a} <= (u64){b})"),
                    Gt => return format!("(i64)((u64){a} > (u64){b})"),
                    Ge => return format!("(i64)((u64){a} >= (u64){b})"),
                    Eq => return format!("(i64)({a} == {b})"),
                    Ne => return format!("(i64)({a} != {b})"),
                    Pow | And | Or => unreachable!(),
                };
                wrap_expr(ty, r)
            }
            Ty::F32 => {
                let r = match op {
                    Add => format!("{a} + {b}"),
                    Sub => format!("{a} - {b}"),
                    Mul => format!("{a} * {b}"),
                    Div => format!("{a} / {b}"),
                    Rem => format!("fmod({a}, {b})"),
                    Pow => format!("pow({a}, {b})"),
                    Lt => return format!("(i64)({a} < {b})"),
                    Le => return format!("(i64)({a} <= {b})"),
                    Gt => return format!("(i64)({a} > {b})"),
                    Ge => return format!("(i64)({a} >= {b})"),
                    Eq => return format!("(i64)({a} == {b})"),
                    Ne => return format!("(i64)({a} != {b})"),
                    _ => unreachable!(),
                };
                format!("ff_r32({r})")
            }
            Ty::Sized(_) => {
                let r = match op {
                    Add | AddW => format!("(i64)((u64){a} + (u64){b})"),
                    Sub | SubW => format!("(i64)((u64){a} - (u64){b})"),
                    Mul | MulW => format!("(i64)((u64){a} * (u64){b})"),
                    Div => format!("ff_div({a}, {b}, {l})"),
                    Rem => format!("ff_rem({a}, {b}, {l})"),
                    BitAnd => format!("({a} & {b})"),
                    BitOr => format!("({a} | {b})"),
                    BitXor => format!("({a} ^ {b})"),
                    Shl => format!("(i64)((u64){a} << ({b} & 63))"),
                    Shr => format!("({a} >> ({b} & 63))"),
                    Lt => return format!("(i64)({a} < {b})"),
                    Le => return format!("(i64)({a} <= {b})"),
                    Gt => return format!("(i64)({a} > {b})"),
                    Ge => return format!("(i64)({a} >= {b})"),
                    Eq => return format!("(i64)({a} == {b})"),
                    Ne => return format!("(i64)({a} != {b})"),
                    Pow | And | Or => unreachable!(),
                };
                wrap_expr(ty, r)
            }
            Ty::Int => match op {
                Add => format!("ff_add({a}, {b}, {l})"),
                Sub => format!("ff_sub({a}, {b}, {l})"),
                Mul => format!("ff_mul({a}, {b}, {l})"),
                AddW => format!("(i64)((u64){a} + (u64){b})"),
                SubW => format!("(i64)((u64){a} - (u64){b})"),
                MulW => format!("(i64)((u64){a} * (u64){b})"),
                Div => format!("ff_div({a}, {b}, {l})"),
                Rem => format!("ff_rem({a}, {b}, {l})"),
                BitAnd => format!("{a} & {b}"),
                BitOr => format!("{a} | {b}"),
                BitXor => format!("{a} ^ {b}"),
                Shl => format!("(i64)((u64){a} << ({b} & 63))"),
                Shr => format!("{a} >> ({b} & 63)"),
                Lt => format!("(i64)({a} < {b})"),
                Le => format!("(i64)({a} <= {b})"),
                Gt => format!("(i64)({a} > {b})"),
                Ge => format!("(i64)({a} >= {b})"),
                Eq => format!("(i64)({a} == {b})"),
                Ne => format!("(i64)({a} != {b})"),
                Pow => unreachable!("lowered by the checker"),
                And | Or => unreachable!(),
            },
            Ty::Float => match op {
                Add => format!("{a} + {b}"),
                Sub => format!("{a} - {b}"),
                Mul => format!("{a} * {b}"),
                Div => format!("{a} / {b}"),
                Rem => format!("fmod({a}, {b})"),
                Pow => format!("pow({a}, {b})"),
                Lt => format!("(i64)({a} < {b})"),
                Le => format!("(i64)({a} <= {b})"),
                Gt => format!("(i64)({a} > {b})"),
                Ge => format!("(i64)({a} >= {b})"),
                Eq => format!("(i64)({a} == {b})"),
                Ne => format!("(i64)({a} != {b})"),
                _ => unreachable!(),
            },
            Ty::Bool => match op {
                BitAnd => format!("({a} & {b})"),
                BitOr => format!("({a} | {b})"),
                BitXor => format!("({a} ^ {b})"),
                Eq => format!("(i64)({a} == {b})"),
                Ne => format!("(i64)({a} != {b})"),
                _ => unreachable!(),
            },
            _ => unreachable!("binary operator on {ty:?}"),
        }
    }

    fn conv(&self, v: &str, from: &Ty, to: &Ty) -> String {
        match (from.is_floatlike(), to.is_floatlike()) {
            (false, false) => wrap_expr(to, v.to_string()),
            (false, true) => {
                let f = if matches!(from, Ty::Sized(Sk::U64)) { format!("(double)(u64){v}") } else { format!("(double){v}") };
                if *to == Ty::F32 {
                    format!("ff_r32({f})")
                } else {
                    f
                }
            }
            (true, false) => match to {
                Ty::Sized(Sk::U64) => format!("ff_f2u({v})"),
                Ty::Sized(k) => format!("ff_clamp(ff_f2i({v}), {}, {})", lit(k.min()), lit(k.max())),
                Ty::Char => format!("ff_clamp(ff_f2i({v}), 0, 0x10FFFF)"),
                _ => format!("ff_f2i({v})"),
            },
            (true, true) => {
                if *to == Ty::F32 && *from != Ty::F32 {
                    format!("ff_r32({v})")
                } else {
                    v.to_string()
                }
            }
        }
    }

    // ----------------------------------------------------------- statements

    fn stmts(&mut self, ss: &[TStmt]) {
        for s in ss {
            self.stmt(s);
        }
    }

    fn stmt(&mut self, s: &TStmt) {
        match stmt_line(s).filter(|_| self.lines_on) {
            Some(l) => {
                let saved = std::mem::replace(&mut self.cur_line, l);
                self.stmt_at(s);
                self.cur_line = saved;
            }
            None => self.stmt_at(s),
        }
    }

    fn stmt_at(&mut self, s: &TStmt) {
        if self.value_stmt(s) {
            return;
        }
        match s {
            TStmt::Let(id, init) => {
                if let Some(a) = init.as_ref().and_then(|e| self.least(e)).filter(|_| !self.changing.contains(id)) {
                    self.few_lets.insert(*id, a);
                }
                let v = match init {
                    Some(e) => self.val(e),
                    None => dummy(&self.var_tys[*id].clone()),
                };
                self.line(format!("v{id} = {v};"));
            }
            TStmt::Set(id, e) => {
                let v = self.val(e);
                self.line(format!("v{id} = {v};"));
            }
            TStmt::SetGlobal(g, e) => {
                let v = self.val(e);
                if is_ptr(&e.ty) {
                    self.line(format!("FF_WB(&ffglobal_{g});"));
                }
                self.line(format!("ffglobal_{g} = {v};"));
            }
            TStmt::SetIndex { arr, idx, op, val, line } => {
                let (idx, checked) = unwrap_in_bounds(idx);
                let o = self.vals(&[arr, idx, val]);
                let el = match &arr.ty {
                    Ty::Array(t) => (**t).clone(),
                    t => unreachable!("SetIndex on {t:?}"),
                };
                if checked {
                    self.line(format!("ff_chk({}, {}, {line});", o[0], o[1]));
                }
                let addr = format!("{} + {} * {}", o[0], o[1], elem_size(&el));
                let addr = self.tmp("i64", addr);
                let nv = match op {
                    None => o[2].clone(),
                    Some(bop) => {
                        let old = self.tmp(ctype(&el), load_elem(&el, &addr, 8));
                        let r = self.binop(*bop, &el, &old, &o[2], *line);
                        self.tmp(ctype(&el), r)
                    }
                };
                if is_ptr(&el) {
                    self.line(format!("FF_WB({addr} + 8);"));
                }
                self.store_elem(&nv, &el, &addr, 8);
            }
            TStmt::SetField { obj, idx, val } => {
                let o = self.vals(&[obj, val]);
                if is_ptr(&val.ty) {
                    self.line(format!("FF_WB({} + {});", o[0], 8 * *idx as i64));
                }
                self.store_slot(&o[1], &val.ty, &o[0], 8 * *idx as i64);
            }
            TStmt::Expr(e) => {
                self.expr(e);
            }
            TStmt::While(c, body) => {
                let id = self.label();
                self.loops.push(LoopCtx { id, cont: false, brk: false });
                self.line("for (;;) {");
                self.poll();
                let cv = self.val(c);
                self.line(format!("if (!{cv}) break;"));
                self.stmts(body);
                let lp = self.loops.pop().unwrap();
                if lp.cont {
                    self.line(format!("cont_{id}: ;"));
                }
                self.line("}");
                if lp.brk {
                    self.line(format!("brk_{id}: ;"));
                }
            }
            TStmt::For { var, start, end, inclusive, step, body } => {
                let sv = self.val(start);
                self.line(format!("v{var} = {sv};"));
                let ev = self.val(end);
                let ev = self.snap(ev, &end.ty);
                let id = self.label();
                // A loop of a few rounds needs no poll and no chunks, so the C compiler can unroll it.
                let least = self.least(start).filter(|_| *step > 0 && !sets_var(body, *var));
                let most = match (least, &end.kind) {
                    (Some(a), TK::Int(b)) => (b.saturating_sub(a).saturating_add(*inclusive as i64) / step).max(0) + 1,
                    _ => CHUNK,
                };
                let around = self.few_total;
                self.few_total = around.saturating_mul(most);
                let few = most <= 64 && self.few_total <= 64 * CHUNK;
                self.few_known.push(least.map(|a| (*var, a)));
                self.loops.push(LoopCtx { id, cont: false, brk: false });
                let cmp = match (*step > 0, *inclusive) {
                    (true, false) => "<",
                    (true, true) => "<=",
                    (false, false) => ">",
                    (false, true) => ">=",
                };
                // Strip-mined: the safepoint poll runs once per chunk of up to CHUNK iterations, so
                // the inner loop has no poll in it and the C compiler can vectorize it. Time to a
                // safepoint stays bounded: a chunk's body is either call- and loop-free (at most
                // CHUNK straight-line iterations) or reaches the polls of its own calls and loops.
                let st = *step;
                let span = if *inclusive { (CHUNK - 1) * st.abs() } else { CHUNK * st.abs() };
                let (dl, dr) = if st > 0 { (ev.clone(), format!("v{var}")) } else { (format!("v{var}"), ev.clone()) };
                if few {
                    self.line(format!("{{ {{ const i64 ce_{id} = {ev};"));
                } else {
                self.line("for (;;) {");
                self.poll();
                self.line(format!("if (!(v{var} {cmp} {ev})) break;"));
                self.line(format!(
                    "{{ i64 d_{id}, ce_{id}; if (__builtin_sub_overflow({dl}, {dr}, &d_{id}) || d_{id} > {span}LL) ce_{id} = v{var} {} {span}LL; else ce_{id} = {ev};",
                    if st > 0 { "+" } else { "-" }
                ));
                }
                self.line(format!("for (; v{var} {cmp} ce_{id}; v{var} = v{var} + {}) {{", lit(st)));
                self.stmts(body);
                let lp = self.loops.pop().unwrap();
                self.few_known.pop();
                self.few_total = around;
                if lp.cont {
                    self.line(format!("cont_{id}: ;"));
                }
                self.line("} }");
                self.line("}");
                if lp.brk {
                    self.line(format!("brk_{id}: ;"));
                }
            }
            TStmt::Break => {
                let n = self.loops.len();
                let lp = &mut self.loops[n - 1];
                lp.brk = true;
                let id = lp.id;
                self.line(format!("goto brk_{id};"));
            }
            TStmt::Continue => {
                let n = self.loops.len();
                let lp = &mut self.loops[n - 1];
                lp.cont = true;
                let id = lp.id;
                self.line(format!("goto cont_{id};"));
            }
            TStmt::BreakN(k) => {
                let n = self.loops.len();
                let lp = &mut self.loops[n - 1 - *k];
                lp.brk = true;
                let id = lp.id;
                self.line(format!("goto brk_{id};"));
            }
            TStmt::ContinueN(k) => {
                let n = self.loops.len();
                let lp = &mut self.loops[n - 1 - *k];
                lp.cont = true;
                let id = lp.id;
                self.line(format!("goto cont_{id};"));
            }
            TStmt::Return(e) => match e {
                Some(e) => {
                    let v = self.val(e);
                    if self.called {
                        self.poll();
                    }
                    self.line(format!("return {v};"));
                }
                None => {
                    if self.called {
                        self.poll();
                    }
                    self.line("return;")
                }
            },
        }
    }

    // ------------------------------------------------------------- patterns

    fn pat(&mut self, p: &TPatN, v: &str, fail: usize) {
        match &p.pat {
            TPat::Wild => {}
            TPat::Bind(id) if self.sh.prog.vl.is_value(&self.var_tys[*id]) => self.unbox_into(*id, v),
            TPat::Bind(id) => self.line(format!("v{id} = {v};")),
            TPat::Int(n) => self.line(format!("if ({v} != {}) goto L{fail};", lit(*n))),
            TPat::Range(lo, hi) => {
                self.line(format!("if ({v} < {}) goto L{fail};", lit(*lo)));
                self.line(format!("if ({v} > {}) goto L{fail};", lit(*hi)));
            }
            TPat::Float(x) => self.line(format!("if (!({v} == {})) goto L{fail};", flit(*x))),
            TPat::Bool(x) => self.line(format!("if ({v} != {}) goto L{fail};", *x as i64)),
            TPat::Str(s) => {
                let same = self.is_text(&v, s);
                self.line(format!("if (!{same}) goto L{fail};"));
            }
            TPat::Variant { idx, fields } => {
                self.line(format!("if (LDI({v}, 0) != {idx}) goto L{fail};"));
                for (j, f) in fields.iter().enumerate() {
                    let ld = self.load_slot(&f.ty, v, 8 * (1 + j as i64));
                    let fv = self.tmp(ctype(&f.ty), ld);
                    self.pat(f, &fv, fail);
                }
            }
            TPat::Tuple(fs) => {
                for (j, f) in fs.iter().enumerate() {
                    let ld = self.load_slot(&f.ty, v, 8 * j as i64);
                    let fv = self.tmp(ctype(&f.ty), ld);
                    self.pat(f, &fv, fail);
                }
            }
        }
    }

    // ---------------------------------------------------------- expressions

    fn call_args(&self, ops: &[String]) -> String {
        ops.join(", ")
    }

    fn expr(&mut self, e: &TExpr) -> Option<String> {
        if !self.lines_on || e.line == 0 {
            return self.expr_at(e);
        }
        let saved = std::mem::replace(&mut self.cur_line, e.line);
        let r = self.expr_at(e);
        self.cur_line = saved;
        r
    }

    fn expr_at(&mut self, e: &TExpr) -> Option<String> {
        if self.sh.prog.vl.is_value(&e.ty) {
            // a value type wanted as one word: a fresh heap copy (see vlayout.rs)
            let n = self.sh.prog.vl.n(&e.ty);
            let vs = self.vread(e, 0, n);
            return Some(self.boxv(&e.ty, &vs));
        }
        self.expr_word(e)
    }

    /// An expression as one word (value types only reach here from `vread`'s fallback).
    fn expr_word(&mut self, e: &TExpr) -> Option<String> {
        let line = e.line;
        match &e.kind {
            TK::Int(v) => Some(lit(*v)),
            TK::Float(v) => Some(flit(*v)),
            TK::Bool(v) => Some(if *v { "1".into() } else { "0".into() }),
            TK::Str(s) => Some(self.str_lit(s)),
            TK::Unit => None,
            TK::Var(id) => Some(format!("v{id}")),
            TK::Neg(a) => {
                let v = self.val(a);
                let rhs = if a.ty.is_floatlike() { format!("-{v}") } else { self.binop(BinOp::Sub, &a.ty, "0", &v, line) };
                Some(self.tmp(ctype(&a.ty), rhs))
            }
            TK::Not(a) => {
                let v = self.val(a);
                Some(self.tmp("i64", format!("(i64)({v} == 0)")))
            }
            TK::Bin(op, a, b) => {
                let o = self.vals(&[a, b]);
                let rhs = self.binop(*op, &a.ty, &o[0], &o[1], line);
                Some(self.tmp(ctype(&e.ty), rhs))
            }
            TK::ArrBin(op, shape, a, b) => {
                let o = self.vals(&[a, b]);
                let arr_ty = if *shape == Shape::SA { &b.ty } else { &a.ty };
                let float = matches!(arr_ty, Ty::Array(t) if **t == Ty::Float);
                let sfx = if float { "f" } else { "i" };
                let opc = match op {
                    BinOp::Add => 0,
                    BinOp::Sub => 1,
                    BinOp::Mul => 2,
                    _ => 3,
                };
                let sh = match shape {
                    Shape::AA => "aa",
                    Shape::AS => "as",
                    Shape::SA => "sa",
                };
                let name = format!("firefly_arr_{sh}_{sfx}");
                Some(self.tmp("i64", format!("{name}({opc}, {}, {}, {line})", o[0], o[1])))
            }
            TK::And(l, r) | TK::Or(l, r) => {
                let is_and = matches!(e.kind, TK::And(..));
                let lv = self.val(l);
                let res = self.tmp("i64", lv);
                self.line(if is_and { format!("if ({res}) {{") } else { format!("if (!{res}) {{") });
                let rv = self.val(r);
                self.line(format!("{res} = {rv};"));
                self.line("}");
                Some(res)
            }
            TK::Call(FnRef::Done(_), _) => self.call_vals(e).into_iter().next(),
            TK::Call(FnRef::Pending(..), _) | TK::FuncValue(_) => unreachable!("resolved by the checker"),
            TK::CallClosure(..) | TK::CallVirtual { .. } => self.call_vals(e).into_iter().next(),
            TK::Global(g) => {
                let t = self.sh.prog.globals[*g].clone();
                Some(self.tmp(ctype(&t), format!("ffglobal_{g}")))
            }
            TK::ClassAlloc => {
                let (vt, nf) = *self.sh.classes.get(&e.ty).expect("class vtable");
                let p = self.alloc(8 * nf as i64);
                self.line(format!("STI({p}, 0, (i64)ffvt_{vt});"));
                Some(p)
            }
            TK::MakeClosure { func, captures } => {
                let p = self.alloc(8 * (1 + captures.len() as i64));
                let name = self.sh.fnames[*func].clone();
                self.line(format!("STI({p}, 0, (i64)&{name});"));
                for (k, c) in captures.iter().enumerate() {
                    let v = self.val(c);
                    self.store_slot(&v, &c.ty, &p, 8 * (1 + k as i64));
                }
                Some(p)
            }
            TK::Intr(i, args) => self.intr(i, args, e),
            TK::Index(a, i) => {
                let (i, checked) = unwrap_in_bounds(i);
                let o = self.vals(&[a, i]);
                if checked {
                    self.line(format!("ff_chk({}, {}, {line});", o[0], o[1]));
                }
                let ld = load_elem(&e.ty, &format!("({} + {} * {})", o[0], o[1], elem_size(&e.ty)), 8);
                Some(self.tmp(ctype(&e.ty), ld))
            }
            TK::InBounds(x) => self.expr(x),
            TK::ArrLit(xs) if matches!(&e.ty, Ty::Array(t) if self.sh.prog.vl.is_value(t)) => Some(self.value_arr_lit(e, xs)),
            TK::StructNew(fs) if self.sh.prog.vl.has_inline(&e.ty) => Some(self.value_struct_new(e, fs)),
            TK::ArrLit(xs) => {
                let el = match &e.ty {
                    Ty::Array(t) => (**t).clone(),
                    _ => Ty::Int,
                };
                let flags = arr_flags(&el);
                let arr = self.tmp("i64", format!("firefly_arr_new({}, {flags}, {line})", xs.len()));
                let esz = elem_size(&el);
                for (k, x) in xs.iter().enumerate() {
                    let v = self.val(x);
                    self.store_elem(&v, &el, &arr, 8 + esz * k as i64);
                }
                Some(arr)
            }
            TK::StructNew(fs) | TK::TupleNew(fs) => {
                let p = self.alloc(8 * fs.len() as i64);
                for (k, f) in fs.iter().enumerate() {
                    let v = self.val(f);
                    self.store_slot(&v, &f.ty, &p, 8 * k as i64);
                }
                Some(p)
            }
            TK::EnumNew { variant, fields } => {
                let p = self.alloc(8 * (1 + fields.len() as i64));
                self.line(format!("STI({p}, 0, {variant});"));
                for (k, f) in fields.iter().enumerate() {
                    let v = self.val(f);
                    self.store_slot(&v, &f.ty, &p, 8 * (1 + k as i64));
                }
                Some(p)
            }
            TK::Field(o, idx) => {
                if self.sh.prog.vl.is_value(&o.ty) {
                    let (s, _) = self.sh.prog.vl.field(&o.ty, *idx);
                    return self.vread(o, s, 1).into_iter().next();
                }
                let ov = self.val(o);
                let slot = self.sh.prog.vl.slot(&o.ty, *idx);
                let ld = self.load_slot(&e.ty, &ov, 8 * slot as i64);
                Some(self.tmp(ctype(&e.ty), ld))
            }
            TK::Match { scrut, arms } => {
                let sv0 = self.val(scrut);
                let sv = self.snap(sv0, &scrut.ty);
                let res = if has_val(&e.ty) { Some(self.tmp(ctype(&e.ty), dummy(&e.ty))) } else { None };
                let join = self.label();
                for arm in arms {
                    let next = self.label();
                    self.line("{");
                    self.pat(&arm.pat, &sv, next);
                    if let Some(g) = &arm.guard {
                        let gv = self.val(g);
                        self.line(format!("if (!{gv}) goto L{next};"));
                    }
                    let bv = self.expr(&arm.body);
                    if let Some(r) = &res {
                        let v = bv.unwrap_or_else(|| dummy(&e.ty));
                        self.line(format!("{r} = {v};"));
                    }
                    self.line(format!("goto L{join};"));
                    self.line("}");
                    self.line(format!("L{next}: ;"));
                }
                self.line(format!("firefly_panic_match({line});"));
                self.line(format!("L{join}: ;"));
                res
            }
            TK::If(c, a, b) => {
                let cv = self.val(c);
                let res = if has_val(&e.ty) { Some(self.tmp(ctype(&e.ty), dummy(&e.ty))) } else { None };
                self.line(format!("if ({cv}) {{"));
                for (k, br) in [a, b].into_iter().enumerate() {
                    if k == 1 {
                        self.line("} else {");
                    }
                    let v = self.expr(br);
                    if let Some(r) = &res {
                        let v = v.unwrap_or_else(|| dummy(&e.ty));
                        self.line(format!("{r} = {v};"));
                    }
                }
                self.line("}");
                res
            }
            TK::Block(stmts, v) => {
                self.stmts(stmts);
                self.expr(v)
            }
            TK::Wrap(a) => {
                let v = self.val(a);
                Some(self.tmp(ctype(&e.ty), wrap_expr(&e.ty, v)))
            }
            TK::Conv(a) => {
                let v = self.val(a);
                let c = self.conv(&v, &a.ty, &e.ty);
                Some(self.tmp(ctype(&e.ty), c))
            }
            TK::IntToFloat(a) => {
                let v = self.val(a);
                Some(self.tmp("double", format!("(double){v}")))
            }
            TK::FloatToInt(a) => {
                let v = self.val(a);
                Some(self.tmp("i64", format!("ff_f2i({v})")))
            }
        }
    }

    fn intr(&mut self, i: &Intr, args: &[TExpr], e: &TExpr) -> Option<String> {
        let line = e.line;
        match i {
            Intr::Print { newline } => {
                // everything is worked out first: a failing argument leaves no half-printed line
                let refs: Vec<&TExpr> = args.iter().collect();
                let vs = self.vals(&refs);
                for (k, (a, v)) in args.iter().zip(vs).enumerate() {
                    if k > 0 {
                        self.line("firefly_print_sp();");
                    }
                    let f = match &a.ty {
                        Ty::Int => "firefly_print_int",
                        Ty::Float => "firefly_print_float",
                        Ty::F32 => "firefly_print_f32",
                        Ty::Char => "firefly_print_char",
                        Ty::Sized(Sk::U64) => "firefly_print_uint",
                        Ty::Sized(_) => "firefly_print_int",
                        Ty::Bool => "firefly_print_bool",
                        _ => "firefly_print_str",
                    };
                    self.line(format!("{f}({v});"));
                }
                if *newline {
                    self.line("firefly_print_nl();");
                }
                None
            }
            Intr::Rt("firefly_list_push", _) if self.sh.prog.vl.flat_list(&args[1].ty) => {
                self.list_push_value(&args[0], &args[1]);
                None
            }
            Intr::Rt("firefly_str_eq", _) if matches!(args[1].kind, TK::Str(_)) => {
                let TK::Str(s) = &args[1].kind else { unreachable!() };
                let v = self.val(&args[0]);
                let v = self.tmp("i64", v);
                let same = self.is_text(&v, s);
                Some(self.tmp("i64", same))
            }
            Intr::Rt(name, with_line) => {
                let name = &self.sh.prog.vl.list_fn(name, &e.ty);
                let (params, ret) = {
                    let info = self.sh.rt.get(name).unwrap_or_else(|| panic!("missing runtime function {name}"));
                    (info.params.clone(), info.ret)
                };
                let used: Vec<&TExpr> = args.iter().zip(&params).map(|(a, _)| a).collect();
                let ops = self.vals(&used);
                let mut cargs: Vec<String> = Vec::new();
                for ((a, p), o) in args.iter().zip(&params).zip(&ops) {
                    cargs.push(match p {
                        RtTy::F64 => o.clone(),
                        RtTy::I64 => match &a.ty {
                            Ty::Float | Ty::F32 => format!("ff_bits_of_f({o})"),
                            _ => o.clone(),
                        },
                    });
                }
                if *with_line {
                    cargs.push(lit(line as i64));
                }
                let cname = match *name {
                    "firefly_list_push" => "ff_push",
                    "firefly_str_byte_at" => "ff_byte_at",
                    "firefly_str_byte_len" => "ff_byte_len",
                    "firefly_str_eq" => "ff_str_eq",
                    _ => name,
                };
                let call = format!("{cname}({})", cargs.join(", "));
                match ret {
                    None => {
                        self.line(format!("{call};"));
                        None
                    }
                    Some(r) => {
                        let t = self.tmp(rt_ctype(r), call);
                        Some(match r {
                            RtTy::F64 => t,
                            RtTy::I64 => match &e.ty {
                                ty if self.sh.prog.vl.boxes_to_values(name, ty).is_some() => {
                                    let flags = self.sh.prog.vl.boxes_to_values(name, ty).unwrap_or(0);
                                    self.tmp("i64", format!("firefly_list_of_values({t}, {flags})"))
                                }
                                Ty::Float | Ty::F32 => self.tmp("double", format!("ff_f_of_bits({t})")),
                                Ty::Bool => self.tmp("i64", format!("(i64)({t} != 0)")),
                                _ => t,
                            },
                        })
                    }
                }
            }
            Intr::Asm(spec) => {
                // GCC extended asm; operands: the output (%0), then the inputs
                let ops = self.vals(&args.iter().collect::<Vec<_>>());
                let q = |s: &str| format!("\"{}\"", c_escape(s));
                let res = spec.out.as_ref().map(|_| self.tmp(if e.ty.is_floatlike() { "double" } else { "i64" }, "0".into()));
                if spec.out.is_none() && ops.is_empty() && spec.clobbers.is_empty() {
                    self.line(format!("__asm__ __volatile__({});", q(&spec.template)));
                } else {
                    let outs = match (&spec.out, &res) {
                        (Some(c), Some(r)) => format!("{}({r})", q(c)),
                        _ => String::new(),
                    };
                    let ins: Vec<String> = spec.ins.iter().zip(&ops).map(|(c, o)| format!("{}({o})", q(c))).collect();
                    let cl: Vec<String> = spec.clobbers.iter().map(|c| q(c)).collect();
                    self.line(format!("__asm__ __volatile__({} : {outs} : {} : {});", q(&spec.template), ins.join(", "), cl.join(", ")));
                }
                res
            }
            Intr::Extern(xi) => {
                let x = &self.sh.prog.externs[*xi];
                let ops = self.vals(&args.iter().collect::<Vec<_>>());
                let ops: Vec<String> = ops.iter().zip(args).map(|(o, a)| format!("({})({o})", c_abi_ctype(&a.ty))).collect();
                let call = format!("ffx_{xi}({})", ops.join(", "));
                let call = match &x.ret {
                    Ty::Sized(Sk::Ptr) => format!("(i64)(intptr_t){call}"),
                    Ty::Void => call,
                    t => format!("({}){call}", ctype(t)),
                };
                self.called = true;
                if x.ret == Ty::Void {
                    self.line(format!("{call};"));
                    None
                } else {
                    Some(self.tmp(ctype(&x.ret), call))
                }
            }
            Intr::FnAddr(f) => Some(format!("((i64)(intptr_t)&{})", self.sh.fnames[*f])),
            Intr::Sqrt | Intr::Floor | Intr::Ceil => {
                let x = self.val(&args[0]);
                let f = match i {
                    Intr::Sqrt => "__builtin_sqrt",
                    Intr::Floor => "__builtin_floor",
                    _ => "__builtin_ceil",
                };
                Some(self.tmp("double", format!("{f}({x})")))
            }
            Intr::Abs => {
                let x = self.val(&args[0]);
                Some(if e.ty.is_floatlike() {
                    self.tmp("double", format!("__builtin_fabs({x})"))
                } else {
                    self.tmp("i64", wrap_expr(&e.ty, format!("ff_iabs({x})")))
                })
            }
            Intr::Min | Intr::Max => {
                let o = self.vals(&[&args[0], &args[1]]);
                let t = &e.ty;
                let is_min = matches!(i, Intr::Min);
                let f = if t.is_floatlike() {
                    if is_min { "ff_fmin" } else { "ff_fmax" }
                } else if t.is_unsigned() {
                    if is_min { "ff_umin" } else { "ff_umax" }
                } else if is_min {
                    "ff_smin"
                } else {
                    "ff_smax"
                };
                Some(self.tmp(ctype(t), format!("{f}({}, {})", o[0], o[1])))
            }
            Intr::ArrLen | Intr::ListLen => {
                let a = self.val(&args[0]);
                Some(self.tmp("i64", format!("LDI({a}, 0)")))
            }
            Intr::StrLen => {
                let a = self.val(&args[0]);
                Some(self.tmp("i64", format!("firefly_str_len({a})")))
            }
            Intr::ListGet => {
                let (i, checked) = unwrap_in_bounds(&args[1]);
                let o = self.vals(&[&args[0], i]);
                if checked {
                    self.line(format!("ff_chk({}, {}, {line});", o[0], o[1]));
                }
                let data = self.tmp("i64", format!("LDI({}, 16)", o[0]));
                let ld = self.load_slot(&e.ty, &format!("({data} + {} * 8)", o[1]), 0);
                Some(self.tmp(ctype(&e.ty), ld))
            }
            Intr::ListSet => {
                if self.sh.prog.vl.flat_list(&args[2].ty) {
                    self.list_set_value(&args[0], &args[1], &args[2], line);
                    return None;
                }
                let (i, checked) = unwrap_in_bounds(&args[1]);
                let o = self.vals(&[&args[0], i, &args[2]]);
                if checked {
                    self.line(format!("ff_chk({}, {}, {line});", o[0], o[1]));
                }
                let data = self.tmp("i64", format!("LDI({}, 16)", o[0]));
                if is_ptr(&args[2].ty) {
                    self.line(format!("FF_WB({data} + {} * 8);", o[1]));
                }
                self.store_slot(&o[2], &args[2].ty, &format!("({data} + {} * 8)", o[1]), 0);
                None
            }
            Intr::ArrNew => {
                let n = self.val(&args[0]);
                let flags = match &e.ty {
                    Ty::Array(t) => self.sh.prog.vl.arr_flags(t),
                    _ => 0,
                };
                Some(self.tmp("i64", format!("firefly_arr_new({n}, {flags}, {line})")))
            }
            Intr::ListNew => {
                let flags = match &e.ty {
                    Ty::List(t) => self.sh.prog.vl.list_flags(t),
                    _ => 0,
                };
                Some(self.tmp("i64", format!("firefly_list_new({flags})")))
            }
            Intr::MapNew => {
                let (k, v) = match &e.ty {
                    Ty::Map(k, v) => ((**k).clone(), (**v).clone()),
                    t => unreachable!("MapNew of {t:?}"),
                };
                if !args.is_empty() {
                    let (h, eq) = (self.val(&args[0]), self.val(&args[1]));
                    return Some(self.tmp("i64", format!("firefly_map_new_by({h}, {eq}, {})", is_ptr(&v) as i64)));
                }
                Some(self.tmp(
                    "i64",
                    format!("firefly_map_new({}, {}, {})", self.sh.prog.vl.map_kind(&k), is_ptr(&k) as i64, is_ptr(&v) as i64),
                ))
            }
            Intr::EnvLoad(k) => {
                let env = self.val(&args[0]);
                let ld = self.load_slot(&e.ty, &env, 8 * (1 + *k as i64));
                Some(self.tmp(ctype(&e.ty), ld))
            }
            Intr::TryMark | Intr::Yield => unreachable!("removed by faults::outline and generators::lower"),
            Intr::ListSort => {
                let l = self.val(&args[0]);
                Some(match crate::hir::sort_kind(&args[0].ty) {
                    Some(k) => self.tmp("i64", format!("firefly_list_sort({l}, {k})")),
                    None => "0".into(),
                })
            }
            Intr::IsNull => {
                let v = self.val(&args[0]);
                Some(self.tmp("i64", format!("(i64)({v} == 0)")))
            }
            Intr::Panic => {
                let m = self.val(&args[0]);
                self.line(format!("firefly_panic({m}, {line});"));
                None
            }
            Intr::ToStr(_) | Intr::EqOp(_) | Intr::HashOp => unreachable!("lowered by the checker"),
        }
    }
}

// ------------------------------------------------------------------ driver

/// Translate to C, compile with the system C compiler and link with the runtime library.
/// `emit_c` additionally keeps the generated C source at that path.
/// Flags for the C compiler (everything but the input files and output).
fn c_flags(native: bool) -> Vec<String> {
    let mut v: Vec<String> = Vec::new();
    if crate::debuginfo::debug_on() {
        // for a debugger: no optimisation, full debug info (locals, types)
        v.extend(["-O0", "-g3", "-fno-omit-frame-pointer"].map(String::from));
    } else {
        v.push("-O3".into());
        if crate::debuginfo::trace_on() {
            // line tables only (no run-time cost): stack traces map back to .ffx lines
            v.push("-g1".into());
        }
    }
    if cfg!(target_os = "macos") && (crate::debuginfo::debug_on() || crate::debuginfo::trace_on()) {
        // Newer Apple compilers write DWARF 5, whose string table section name (.debug_str_offsets)
        // is cut to 16 characters in Mach-O files. The `backtrace` crate then can't find the function
        // names, and inlined functions show up under their caller's name.
        v.push("-gdwarf-4".into());
    }
    v.extend(["-fwrapv", "-fno-strict-aliasing", "-fno-math-errno", "-ffp-contract=off", "-w"].map(String::from));
    if native {
        v.push("-march=native".into());
    }
    if crate::debuginfo::SAMPLE.load(std::sync::atomic::Ordering::Relaxed) {
        v.push("-fno-omit-frame-pointer".into());
        v.push("-mno-omit-leaf-frame-pointer".into());
    }
    if crate::debuginfo::profile_on() {
        v.push("-finstrument-functions".into());
        // (`cc` is clang on a Mac)
        let cc = crate::driver::find_cc().unwrap_or_default();
        let version = std::process::Command::new(&cc).arg("--version").output().map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
        if !version.contains("clang") {
            // the runtime's C helpers (ff_*) are not the program's functions
            v.push("-finstrument-functions-exclude-function-list=ff_,FF_".into());
        }
    }
    if !crate::codegen::BOUNDS_CHECKS.load(std::sync::atomic::Ordering::Relaxed) {
        v.push("-DFIREFLY_NO_CHECKS".into());
    }
    if let Ok(extra) = std::env::var("FIREFLY_CFLAGS") {
        v.extend(extra.split_whitespace().map(String::from));
    }
    v
}

/// The build cache folder (`$FIREFLY_CACHE/builds` or the user's cache folder).
fn build_cache_dir() -> Option<std::path::PathBuf> {
    if std::env::var("FIREFLY_BUILD_CACHE").map(|v| v == "0").unwrap_or(false) {
        return None;
    }
    let base = if let Some(d) = std::env::var_os("FIREFLY_CACHE") {
        std::path::PathBuf::from(d)
    } else if let Some(d) = std::env::var_os("LOCALAPPDATA") {
        std::path::PathBuf::from(d).join("firefly")
    } else if let Some(d) = std::env::var_os("XDG_CACHE_HOME") {
        std::path::PathBuf::from(d).join("firefly")
    } else {
        std::path::PathBuf::from(std::env::var_os("HOME")?).join(".cache/firefly")
    };
    Some(base.join("builds"))
}

/// Keep the newest `keep` entries of the build cache.
fn prune_cache(dir: &Path, keep: usize) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut es: Vec<(std::time::SystemTime, std::path::PathBuf)> =
        rd.filter_map(|e| e.ok()).filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path()))).collect();
    if es.len() <= keep {
        return;
    }
    es.sort();
    for (_, p) in es.iter().take(es.len() - keep) {
        let _ = if p.is_dir() { std::fs::remove_dir_all(p) } else { std::fs::remove_file(p) };
    }
}

/// Copy the debug information that macOS and Windows keep outside the program: `prog.dSYM` (a
/// folder) or `prog.pdb`. Stack traces name source lines with it.
fn copy_debug_info(from: &Path, to: &Path) {
    if cfg!(target_env = "msvc") {
        let _ = std::fs::copy(from.with_extension("pdb"), to.with_extension("pdb"));
    } else if cfg!(target_os = "macos") {
        let dwarf = |p: &Path| {
            let mut d = p.as_os_str().to_os_string();
            d.push(".dSYM");
            Path::new(&d).join("Contents/Resources/DWARF").join(p.file_name().unwrap_or_default())
        };
        let (a, b) = (dwarf(from), dwarf(to));
        if let (true, Some(d)) = (a.is_file(), b.parent()) {
            let _ = std::fs::create_dir_all(d);
            let _ = std::fs::copy(a, b);
        }
    }
}

pub fn build_c(prog: &Program, out: &Path, native: bool, emit_c: Option<&Path>) -> Result<(), String> {
    let unit = translate(prog, CgOpts::for_build())?;
    let src = unit.whole();
    if let Some(p) = emit_c {
        std::fs::write(p, &src).map_err(|e| e.to_string())?;
    }
    let cc = crate::driver::find_cc().ok_or(crate::driver::NO_CC)?;
    let flags = c_flags(native);
    let mut links: Vec<String> = crate::driver::link_args(&prog.links);
    links.extend(crate::driver::link_libs());
    if cfg!(target_env = "msvc") && flags.iter().any(|f| f.starts_with("-g")) {
        links.push("-Wl,/debug".into()); // keep the line tables, in a .pdb file next to the program
        links.push("-Wl,/pdbaltpath:%_PDB%".into()); // and only its name in the program
    }
    if cfg!(target_env = "msvc") {
        links.push("-Wl,/Brepro".into()); // no time of building in the program
    }
    // build cache: same C, flags, C compiler and Firefly (runtime) -> same executable
    let cached = build_cache_dir().map(|d| {
        let me = std::env::current_exe().ok().and_then(|p| std::fs::metadata(p).ok());
        let stamp = me.map(|m| format!("{}:{:?}", m.len(), m.modified().ok())).unwrap_or_default();
        let key = format!("{cc}\n{flags:?}\n{links:?}\n{stamp}\n{}\n{}", env!("CARGO_PKG_VERSION"), src);
        let h = crate::bundle::sha256(key.as_bytes());
        let name: String = h.iter().take(16).map(|b| format!("{b:02x}")).collect();
        (d.clone(), d.join(if cfg!(windows) { format!("{name}.exe") } else { name }))
    });
    if let Some((_, hit)) = &cached {
        if hit.is_file() && std::fs::copy(hit, out).is_ok() {
            copy_debug_info(hit, out);
            let _ = filetime_touch(hit);
            return Ok(());
        }
    }
    let mut tmp = crate::scratch::folder("build-c")?;
    if cfg!(target_os = "macos") {
        // `/var` is a link there, and the linker writes down where it leads
        tmp = tmp.canonicalize().unwrap_or(tmp);
    }
    let lib_path = crate::driver::rt_lib(&tmp, build_cache_dir().map(|d| d.with_file_name("runtime")), &cc)?;
    // next to the library may be others that it needs (Windows)
    let lib_dir = lib_path.parent().unwrap_or(&tmp);
    let make = |inputs: &[std::path::PathBuf]| {
        let mut cmd = Command::new(&cc);
        cmd.args(&flags).args(crate::debuginfo::portable_flags(&tmp)).args(inputs).arg(&lib_path).arg(format!("-L{}", lib_dir.display())).arg("-o").arg(out);
        cmd.args(&links);
        if cfg!(target_os = "macos") {
            // the names of the object files, without their folder and time
            cmd.env("ZERO_AR_DATE", "1").arg(format!("-Wl,-oso_prefix,{}/", tmp.display()));
        }
        // a faster linker, if there is one; the usual one has the last word (and prints the errors)
        if let Some(ld) = crate::driver::fast_linker().filter(|_| !flags.iter().any(|f| f.starts_with("-fuse-ld"))) {
            let mut quick = Command::new(&cc);
            quick.args(cmd.get_args()).arg(ld);
            if let Some(o) = quick.output().ok().filter(|o| o.status.success()) {
                return Ok(o.status);
            }
        }
        cmd.status()
    };
    // a large program in parts, on all processors (see cparts.rs); if that fails, in one piece
    let plain = !crate::debuginfo::debug_on() && !crate::debuginfo::profile_on();
    let mut status = None;
    // (on a Mac always from object files with fixed names: the program mentions them)
    let parts = unit.parts().or_else(|| cfg!(target_os = "macos").then(|| vec![src.clone()]));
    if let Some(parts) = parts.filter(|_| plain) {
        let kept = build_cache_dir().map(|d| d.with_file_name("parts"));
        let objects = crate::cparts::build(&cc, &flags, &parts, &tmp, kept.as_deref());
        if let Some(d) = &kept {
            prune_cache(d, 600);
        }
        status = objects.map(|o| make(&o)).filter(|r| matches!(r, Ok(s) if s.success()));
        if cfg!(target_os = "macos") && status.is_some() && crate::debuginfo::trace_on() {
            // (`cc` does this by itself only when it compiles and links in one go)
            let r = Command::new("dsymutil").arg("--oso-prepend-path").arg(&tmp).arg(out).output();
            status = status.filter(|_| r.is_ok_and(|o| o.status.success()));
        }
    }
    let status = match status {
        Some(s) => s,
        None => {
            let c_path = tmp.join("program.c");
            std::fs::write(&c_path, src).map_err(|e| e.to_string())?;
            make(&[c_path])
        }
    };
    let keep = std::env::var("FIREFLY_KEEP_C").is_ok();
    if !keep {
        let _ = std::fs::remove_dir_all(&tmp);
    }
    match status {
        Ok(s) if s.success() => {
            if let Some((dir, slot)) = &cached {
                if std::fs::create_dir_all(dir).is_ok() {
                    let t = slot.with_extension(format!("tmp{}", std::process::id()));
                    if std::fs::copy(out, &t).is_ok() {
                        copy_debug_info(out, slot);
                        let _ = std::fs::rename(&t, slot);
                    }
                    prune_cache(dir, 30);
                }
            }
            Ok(())
        }
        Ok(s) => Err(format!("C compilation failed ({s}); is '{cc}' a working C compiler?")),
        Err(e) => Err(format!("could not run the C compiler '{cc}': {e}. Install gcc or clang, or set CC.")),
    }
}

/// Mark a cache entry as recently used (for pruning).
pub(crate) fn filetime_touch(p: &Path) -> std::io::Result<()> {
    let f = std::fs::OpenOptions::new().append(true).open(p)?;
    f.set_modified(std::time::SystemTime::now())
}
