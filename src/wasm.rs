//! WebAssembly target: `firefly build --target wasm` / `firefly run --target wasm`.
//!
//! Pipeline: typed IR -> C (the ordinary C backend, `cgen::compile_c`) -> a wasm-specific
//! rewrite of that C (this file) -> `zig cc -target wasm32-wasi` together with the C runtime in
//! `rt-c/` -> `out.wasm`, plus generated JavaScript glue (`out.js`, from `web/glue.js`) and a
//! page (`out.html`, from `web/page.html`).
//!
//! The rewrite does three things:
//!   1. **GC roots.** WebAssembly locals live outside linear memory, so the collector cannot
//!      scan them. Every function gets a `volatile i64 ffr[N]` array (which clang must keep
//!      on the C shadow stack in linear memory) and each assignment of a value that may be a
//!      heap pointer to a local or temporary is followed by a copy into its slot. The
//!      collector scans the shadow stack conservatively. The heap is non-moving, so the
//!      register copy stays valid and slots are write-only (no reloads). Values that are
//!      provably not pointers (arithmetic, comparisons, int-typed variables, calls returning
//!      numbers) are not copied, so numeric code pays nothing.
//!   2. **Externs.** `extern` functions that name a C math function with a matching
//!      all-float signature bind to wasi-libc; `abs`/`labs`/`llabs` get small adapters; every
//!      other extern becomes a Wasm import from module `env`, supplied from JavaScript.
//!   3. **Exports.** Functions marked with a `// @export` comment (or `--export a,b`) are
//!      exported to JavaScript under their own name.

use crate::hir::{Program, Ty};
use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

pub const RT_FILES: &[(&str, &str)] = &[
    ("firefly_rt.h", include_str!("../rt-c/firefly_rt.h")),
    ("gc.c", include_str!("../rt-c/gc.c")),
    ("text.c", include_str!("../rt-c/text.c")),
    ("coll.c", include_str!("../rt-c/coll.c")),
    ("sys.c", include_str!("../rt-c/sys.c")),
    ("fmath.c", include_str!("../rt-c/fmath.c")),
    ("json.c", include_str!("../rt-c/json.c")),
    ("ui.c", include_str!("../rt-c/ui.c")),
    ("net.c", include_str!("../rt-c/net.c")),
    ("gfx.c", include_str!("../rt-c/gfx.c")),
    ("app.c", include_str!("../rt-c/app.c")),
];
const GLUE: &str = include_str!("../web/glue.js");
const PAGE: &str = include_str!("../web/page.html");
const UI_JS: &str = include_str!("../web/ui.js");
const GFX_JS: &str = include_str!("../web/gfx.js");
const APP_JS: &str = include_str!("../web/app.js");

// ------------------------------------------------------------------ toolchain

/// The command that runs zig as a C compiler: `$FIREFLY_ZIG` (a path or a command line),
/// `zig` on PATH, the `ziglang` Python package (`python3 -m ziglang`), or the one fetched earlier (zig.rs).
pub fn find_zig() -> Option<Vec<String>> {
    let mut cands: Vec<Vec<String>> = Vec::new();
    if let Ok(z) = std::env::var("FIREFLY_ZIG") {
        let parts: Vec<String> = z.split_whitespace().map(String::from).collect();
        if !parts.is_empty() {
            cands.push(parts);
        }
    }
    cands.push(vec!["zig".into()]);
    for py in ["python3", "python"] {
        cands.push(vec![py.into(), "-m".into(), "ziglang".into()]);
    }
    cands.extend(crate::zig::fetched().map(|z| vec![z]));
    cands.into_iter().find(|c| {
        Command::new(&c[0]).args(&c[1..]).arg("version").output().map(|o| o.status.success()).unwrap_or(false)
    })
}

pub fn find_node() -> Option<String> {
    let mut cands = Vec::new();
    if let Ok(n) = std::env::var("FIREFLY_NODE") {
        cands.push(n);
    }
    cands.push("node".into());
    cands.into_iter().find(|c| Command::new(c).arg("--version").output().map(|o| o.status.success()).unwrap_or(false))
}

/// For `firefly info`.
pub fn info_line() -> String {
    match find_zig() {
        Some(z) => format!("wasm target: available (zig: {})", z.join(" ")),
        None => "wasm target: available (zig is fetched the first time it is needed)".into(),
    }
}

// ------------------------------------------------------------- runtime check

/// Names of the runtime functions the C runtime implements.
pub fn implemented() -> HashSet<String> {
    let mut s = HashSet::new();
    for (name, src) in RT_FILES {
        if !name.ends_with(".c") {
            continue;
        }
        for line in src.lines() {
            for ty in ["i64 ", "double ", "void ", "int32_t "] {
                if let Some(rest) = line.strip_prefix(ty) {
                    if let Some(p) = rest.find('(') {
                        let n = &rest[..p];
                        if n.starts_with("firefly_") && n.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
                            s.insert(n.to_string());
                        }
                    }
                }
            }
        }
    }
    s
}

fn unsupported_reason(name: &str) -> String {
    let f = name.trim_start_matches("firefly_");
    let threads = ["thread_", "cond_", "mutex_", "atomic_", "sync_", "condvar_", "safepoint", "chan", "task_", "in_task"];
    if threads.iter().any(|p| f.starts_with(p)) {
        "threads are not available on the wasm target yet (go, async/await, spawn_light, Channel, Mutex, Atomic and parallel_for use them)".into()
    } else if f.starts_with("ui_") || name.starts_with("__ui_") {
        "this UI builtin is not available on the wasm target".into()
    } else if f.starts_with("http") || f.starts_with("net_") {
        "networking (sockets, the HTTP server and client) is not available on the wasm target".into()
    } else if f.starts_with("file_") || f.starts_with("fs_") {
        "files and folders are not available on the wasm target (use web_storage, or load over HTTP)".into()
    } else if f.starts_with("code_") {
        "machine code can't be made and called on the wasm target".into()
    } else if f.starts_with("proc_") {
        "a web page can't start other programs".into()
    } else if f.starts_with("re_") || matches!(f, "gzip" | "gunzip" | "deflate" | "inflate") {
        "regular expressions and gzip/deflate are not available on the wasm target yet".to_string()
    } else if f.starts_with("sql_") {
        "databases are not available on the wasm target (talk to a server that uses them)".into()
    } else if f.starts_with("crypto_") {
        "the crypto/auth helpers (hashing, passwords, random tokens) are not available on the wasm target".into()
    } else if f.starts_with("db_") {
        "SQLite databases are not available on the wasm target".into()
    } else {
        format!("the runtime function `{name}` is not available on the wasm target yet")
    }
}

/// Every runtime function the generated C calls must exist in the C runtime.
fn check_runtime(c: &str) -> Result<(), String> {
    let have = implemented();
    let table: HashSet<&'static str> = firefly_rt::table().iter().map(|f| f.name).collect();
    let mut missing: Vec<String> = Vec::new();
    for line in c.lines() {
        if line.starts_with("extern ") {
            continue;
        }
        for name in idents(line) {
            if (name.starts_with("firefly_") || name.starts_with("__ui_")) && table.contains(name) && !have.contains(name) && !missing.iter().any(|m| m == name) {
                missing.push(name.to_string());
            }
        }
    }
    if missing.is_empty() {
        return Ok(());
    }
    let mut reasons: Vec<String> = Vec::new();
    for m in &missing {
        let r = unsupported_reason(m);
        if !reasons.contains(&r) {
            reasons.push(r);
        }
    }
    Err(format!("error: this program cannot be built for wasm: {} (uses {})", reasons.join("; "), missing.join(", ")))
}

fn idents(line: &str) -> impl Iterator<Item = &str> {
    line.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).filter(|s| !s.is_empty())
}

// ------------------------------------------------------------ the C rewrite

fn is_ptr(t: &Ty) -> bool {
    !matches!(t, Ty::Int | Ty::Float | Ty::Char | Ty::Sized(_) | Ty::F32 | Ty::Bool | Ty::Void | Ty::Never)
}

/// Runtime functions whose `i64` result is never a heap pointer.
const RT_NUMERIC: &[&str] = &[
    "firefly_str_len", "firefly_str_byte_len", "firefly_str_byte_at", "firefly_str_starts_with", "firefly_str_ends_with", "firefly_str_eq", "firefly_str_cmp", "firefly_str_find", "firefly_str_byte_find", "firefly_str_code", "firefly_str_is_int",
    "firefly_str_to_int", "firefly_str_is_float", "firefly_map_len", "firefly_map_has", "firefly_map_find", "firefly_map_remove",
    "firefly_is_instance", "firefly_ipow", "firefly_heap_bytes", "firefly_args_count", "firefly_now_ms",
    "firefly_unix_time_ms", "firefly_cpu_count", "firefly_stop_requested", "firefly_thread_current", "firefly_write_file", "firefly_file_exists",
    "firefly_sum_i", "firefly_dot_i", "firefly_load8",
];
/// Raw-memory builtins: a function using them may keep pointers in `int` variables.
const RT_RAW: &[&str] = &["firefly_raw_alloc", "firefly_identity", "firefly_load64", "firefly_store64", "firefly_load8", "firefly_store8", "firefly_loadf64", "firefly_storef64"];

/// libm functions with an all-`double` signature (bound to wasi-libc when declared so).
const LIBM: &[&str] = &[
    "sin", "cos", "tan", "asin", "acos", "atan", "atan2", "sinh", "cosh", "tanh", "asinh", "acosh", "atanh", "exp", "exp2",
    "expm1", "log", "log2", "log10", "log1p", "pow", "sqrt", "cbrt", "hypot", "fmod", "floor", "ceil", "round", "trunc",
    "fabs", "fmin", "fmax", "copysign", "erf", "erfc", "tgamma", "lgamma", "remainder", "nextafter", "fdim", "rint",
    "nearbyint",
];

/// libm functions replaced by the runtime's correctly rounded versions.
const MATH_OVERRIDES: &[&str] = &["sin", "cos", "tan", "asin", "acos", "atan", "atan2", "sinh", "cosh", "tanh", "exp", "log", "log10", "cbrt", "pow", "hypot"];

fn is_ident(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') && !s.as_bytes()[0].is_ascii_digit()
}

/// `ff_12` -> 12
fn fn_index(s: &str) -> Option<usize> {
    s.strip_prefix("ff_").and_then(|n| n.parse().ok())
}

struct FnState<'a> {
    prog: &'a Program,
    var_ptr: HashMap<String, bool>,
    /// i64 locals and temporaries declared so far
    ints: HashSet<String>,
    /// names that were assigned a value that may be a pointer
    ptrish: HashSet<String>,
    slots: HashMap<String, usize>,
    raw: bool,
}

impl FnState<'_> {
    fn slot(&mut self, name: &str) -> usize {
        let n = self.slots.len();
        *self.slots.entry(name.to_string()).or_insert(n)
    }

    /// May `rhs`, assigned to the i64 local `name`, be a heap pointer?
    fn may_be_ptr(&self, name: &str, rhs: &str) -> bool {
        let rhs = rhs.trim();
        if self.raw {
            return true;
        }
        if let Some(&p) = self.var_ptr.get(name) {
            if !p {
                return false;
            }
        }
        if rhs == "0" || rhs.starts_with("INT64_C(") || rhs.starts_with("(i64)(") || rhs.starts_with('-') || rhs.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
        for p in ["ff_div(", "ff_rem(", "ff_udiv(", "ff_urem(", "ff_smin(", "ff_smax(", "ff_umin(", "ff_umax(", "ff_clamp(", "ff_iabs(", "ff_f2i(", "ff_f2u(", "ff_bits_of_f(", "LDB(", "((i64)*(", "((double)*("] {
            if rhs.starts_with(p) {
                return false;
            }
        }
        if is_ident(rhs) {
            if let Some(&p) = self.var_ptr.get(rhs) {
                return p;
            }
            return self.ptrish.contains(rhs) || !self.ints.contains(rhs);
        }
        // a direct call: f(...)
        if let Some(open) = rhs.find('(') {
            let callee = &rhs[..open];
            if is_ident(callee) && rhs.ends_with(')') {
                if let Some(i) = fn_index(callee) {
                    return self.prog.funcs.get(i).map(|f| is_ptr(&f.ret)).unwrap_or(true);
                }
                if RT_NUMERIC.contains(&callee) {
                    return false;
                }
                return true;
            }
        }
        if rhs.starts_with("LDI(") || rhs.starts_with("((") {
            return true; // field loads, closure / virtual calls
        }
        // remaining forms are arithmetic on locals (array element addresses are used at once)
        false
    }
}
/// Calls that never allocate (so never collect): the generated helpers and macros, printing,
/// panics and the runtime's read-only functions.
const NO_GC: &[&str] = &[
    "LDI", "LDF", "LDB", "STI", "STF", "ff_chk", "ff_r32", "ff_f_of_bits", "ff_bits_of_f", "ff_div", "ff_rem", "ff_udiv",
    "ff_urem", "ff_f2i", "ff_f2u", "ff_smin", "ff_smax", "ff_umin", "ff_umax", "ff_clamp", "ff_iabs", "ff_fmin", "ff_fmax",
    "INT64_C", "UNLIKELY", "ff_byte_len", "ff_byte_at", "ff_str_eq", "FF_TEXT_LEN", "memcmp", "FF_POLL", "FF_WB", "fmod", "pow", "sqrt", "floor", "ceil", "firefly_str_len", "firefly_str_byte_len", "firefly_str_byte_at", "firefly_str_starts_with", "firefly_str_ends_with", "firefly_str_eq", "firefly_str_cmp",
    "firefly_str_find", "firefly_str_byte_find", "firefly_str_code", "firefly_str_is_int", "firefly_str_to_int", "firefly_str_is_float",
    "firefly_str_to_float", "firefly_map_len", "firefly_map_has", "firefly_map_get", "firefly_map_find", "firefly_map_at", "firefly_map_remove",
    "firefly_list_pop", "firefly_list_remove", "firefly_list_clear", "firefly_is_instance", "firefly_class_cast",
    "firefly_sum_i", "firefly_sum_f", "firefly_dot_i", "firefly_dot_f", "firefly_ipow", "firefly_gc_add_root",
    "firefly_heap_bytes", "firefly_now_ms", "firefly_unix_time_ms", "firefly_clock", "firefly_rand", "firefly_seed",
    "firefly_flush", "firefly_exit",
];

fn calls(line: &str) -> impl Iterator<Item = &str> {
    let b = line.as_bytes();
    let mut i = 0;
    std::iter::from_fn(move || {
        while i < b.len() {
            if b[i].is_ascii_alphabetic() || b[i] == b'_' {
                let s = i;
                while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                    i += 1;
                }
                if i < b.len() && b[i] == b'(' && (s == 0 || !b[s - 1].is_ascii_digit()) {
                    return Some(&line[s..i]);
                }
            } else {
                i += 1;
            }
        }
        None
    })
}

/// May this line start a collection? (any call except the known non-allocating ones)
fn is_gc_point(line: &str) -> bool {
    calls(line).any(|c| {
        !(NO_GC.contains(&c) || c.starts_with("firefly_print_") || c.starts_with("firefly_panic") || c.starts_with("__builtin_") || c.starts_with("ff_m_"))
    })
}

/// `FIREFLY_WASM_NO_ROOTS=1` disables root slots (only to check that the GC tests detect it).
fn no_roots() -> bool {
    std::env::var_os("FIREFLY_WASM_NO_ROOTS").is_some()
}

/// Rewrite one function body (lines between its opening and closing brace).
fn root_function(header: &str, body: &[&str], idx: usize, prog: &Program, out: &mut String) {
    let f = &prog.funcs[idx];
    let mut st = FnState { prog, var_ptr: HashMap::new(), ints: HashSet::new(), ptrish: HashSet::new(), slots: HashMap::new(), raw: false };
    for (id, t) in f.var_tys.iter().enumerate() {
        st.var_ptr.insert(format!("v{id}"), is_ptr(t));
        if prog.vl.is_value(t) {
            // value types: one C local per leaf (see cgen_values.rs)
            for (j, l) in prog.vl.flat(t).iter().enumerate() {
                st.var_ptr.insert(format!("v{id}_{j}"), crate::vlayout::is_ptr_leaf(l));
            }
        }
    }
    st.raw = body.iter().any(|l| RT_RAW.iter().any(|r| l.contains(r)));

    // ---- liveness facts: loops, collection points, definitions and uses of every name
    let n = body.len();
    let mut loop_of: Vec<Vec<usize>> = Vec::with_capacity(n); // enclosing loops (ids) per line
    let mut loop_span: Vec<(usize, usize)> = Vec::new(); // (start, end) line per loop id
    let mut stack: Vec<Option<usize>> = Vec::new();
    for (i, l) in body.iter().enumerate() {
        loop_of.push(stack.iter().flatten().copied().collect());
        let is_loop = l.trim_start().starts_with("for (") || l.trim_start().starts_with("while (");
        for ch in l.bytes() {
            if ch == b'{' {
                if is_loop {
                    loop_span.push((i, n));
                    stack.push(Some(loop_span.len() - 1));
                } else {
                    stack.push(None);
                }
            } else if ch == b'}' {
                if let Some(Some(id)) = stack.pop() {
                    loop_span[id].1 = i;
                }
            }
        }
    }
    let mut gc_before = vec![0usize; n + 1]; // number of collection points in lines [0, i)
    for (i, l) in body.iter().enumerate() {
        gc_before[i + 1] = gc_before[i] + is_gc_point(l) as usize;
    }
    let mut defs: HashMap<&str, Vec<usize>> = HashMap::new();
    let mut uses: HashMap<&str, Vec<usize>> = HashMap::new();
    for (i, l) in body.iter().enumerate() {
        let lhs = l.strip_prefix("i64 ").unwrap_or(l).split_once(" = ").map(|(n, _)| n).filter(|n| is_ident(n));
        if let Some(name) = lhs {
            defs.entry(name).or_default().push(i);
        }
        let rest = match lhs {
            Some(_) => &l[l.find(" = ").unwrap() + 3..],
            None => l,
        };
        for id in idents(rest) {
            uses.entry(id).or_default().push(i);
        }
    }
    // a single-assignment temporary needs a root only if it is live across a collection point
    let needs_root = |name: &str, def: usize| -> bool {
        let Some(us) = uses.get(name) else { return false };
        let mut end = def;
        for &u in us {
            let mut e = u;
            // used inside a loop that does not contain the definition: live for the whole loop
            if let Some(&outer) = loop_of[u].iter().find(|id| !loop_of[def].contains(id)) {
                e = e.max(loop_span[outer].1);
            }
            end = end.max(e);
        }
        gc_before[end + 1] - gc_before[def + 1] > 0
    };

    let mut lines: Vec<String> = Vec::with_capacity(body.len() + 4);
    // pointer parameters are rooted on entry (callers from JavaScript have no frame)
    let mut entry = String::new();
    for &p in &f.params {
        if prog.vl.is_value(&f.var_tys[p]) {
            for (j, l) in prog.vl.flat(&f.var_tys[p]).iter().enumerate() {
                if (crate::vlayout::is_ptr_leaf(l) || st.raw) && !l.is_floatlike() {
                    let k = st.slot(&format!("v{p}_{j}"));
                    let _ = write!(entry, "ffr[{k}] = v{p}_{j}; ");
                    st.ints.insert(format!("v{p}_{j}")); // the body may assign it: the slot follows
                    st.ptrish.insert(format!("v{p}_{j}"));
                }
            }
            continue;
        }
        if (is_ptr(&f.var_tys[p]) || st.raw) && !f.var_tys[p].is_floatlike() {
            let k = st.slot(&format!("v{p}"));
            let _ = write!(entry, "ffr[{k}] = v{p}; ");
            st.ints.insert(format!("v{p}"));
            st.ptrish.insert(format!("v{p}"));
        }
    }
    let mut decls_done = false;
    for (i, line) in body.iter().enumerate() {
        let l = line.trim_end();
        let top_decl = (l.starts_with("i64 v") && l.ends_with(" = 0;")) || (l.starts_with("double v") && l.ends_with(" = 0.0;"));
        if !decls_done && !top_decl {
            decls_done = true;
            lines.push(String::from("/*@ENTRY@*/"));
        }
        if top_decl && !decls_done {
            if let Some(rest) = l.strip_prefix("i64 ") {
                st.ints.insert(rest[..rest.find(' ').unwrap_or(0)].to_string());
            }
            lines.push(l.to_string());
            continue;
        }
        // `i64 tN = rhs;` declares a temporary; `name = rhs;` assigns a local
        let (name, rhs) = match l.strip_prefix("i64 ").and_then(|r| r.split_once(" = ")) {
            Some((n, r)) if is_ident(n) => {
                st.ints.insert(n.to_string());
                (n, r)
            }
            _ => match l.split_once(" = ") {
                Some((n, r)) if is_ident(n) && st.ints.contains(n) => (n, r),
                _ => {
                    lines.push(l.to_string());
                    continue;
                }
            },
        };
        if rhs.ends_with(';') && rhs.matches(';').count() == 1 {
            let rhs = &rhs[..rhs.len() - 1];
            if st.may_be_ptr(name, rhs) && !no_roots() {
                st.ptrish.insert(name.to_string());
                let single = !name.starts_with('v') && defs.get(name).map(|d| d.len() == 1).unwrap_or(false);
                if st.raw || !single || needs_root(name, i) {
                    let k = st.slot(name);
                    lines.push(format!("{l} ffr[{k}] = {name};"));
                    continue;
                }
            }
        }
        lines.push(l.to_string());
    }
    if !decls_done {
        lines.push(String::from("/*@ENTRY@*/"));
    }
    out.push_str(header);
    out.push('\n');
    if !st.slots.is_empty() {
        let _ = writeln!(out, "volatile i64 ffr[{}];", st.slots.len());
    }
    for l in lines {
        if l == "/*@ENTRY@*/" {
            if !entry.is_empty() {
                out.push_str(&entry);
                out.push('\n');
            }
        } else {
            out.push_str(&l);
            out.push('\n');
        }
    }
}

/// `static i64 ffvt_3[] = { (i64)ffids_3, (i64)&ff_7, 0 };` — on wasm32 a pointer cast to a
/// 64-bit integer is not a link-time constant, so vtables become arrays of
/// {32-bit pointer, 0} pairs with the same 8-byte little-endian layout.
fn vtable_line(line: &str) -> Option<String> {
    let rest = line.strip_prefix("static i64 ffvt_")?;
    let (name, init) = rest.split_once("[] = { ")?;
    let init = init.strip_suffix(" };")?;
    let ents: Vec<String> = init
        .split(", ")
        .map(|e| match e.strip_prefix("(i64)") {
            Some(x) => format!("{{(const void *){x}, 0}}"),
            None => format!("{{(const void *){e}, 0}}"),
        })
        .collect();
    Some(format!(
        "static struct {{ const void *p; uint32_t hi; }} __attribute__((aligned(8))) ffvt_{name}[] = {{ {} }};\n",
        ents.join(", ")
    ))
}

/// Parse a function header line produced by cgen; returns the function index.
fn header_index(line: &str, prog: &Program) -> Option<usize> {
    if !line.ends_with(") {") || line.starts_with(' ') {
        return None;
    }
    let l = line.strip_prefix("static ").unwrap_or(line);
    let rest = ["i64 ", "double ", "void "].iter().find_map(|t| l.strip_prefix(t))?;
    let name = &rest[..rest.find('(')?];
    if name == "firefly_user_main" {
        return Some(prog.main);
    }
    fn_index(name)
}

pub struct Export {
    pub name: String,
    pub func: usize,
}

fn js_ty(t: &Ty) -> Option<&'static str> {
    match t {
        Ty::Float | Ty::F32 => Some("f64"),
        Ty::Bool => Some("bool"),
        Ty::Str => Some("str"),
        Ty::Void => Some("void"),
        t if t.is_intlike() => Some("i64"),
        _ => None,
    }
}

/// Find the functions to export: `// @export` comments in the entry file plus `extra` names.
pub fn find_exports(prog: &Program, entry_src: &str, extra: &[String]) -> Result<Vec<Export>, String> {
    let mut names: Vec<String> = Vec::new();
    let lines: Vec<&str> = entry_src.lines().collect();
    for (i, l) in lines.iter().enumerate() {
        let t = l.trim_start();
        let Some(c) = t.strip_prefix("//") else { continue };
        if !c.trim_start().starts_with("@export") {
            continue;
        }
        let next = lines[i + 1..].iter().map(|s| s.trim()).find(|s| !s.is_empty() && !s.starts_with("//"));
        let Some(next) = next else { continue };
        let mut found = None;
        let b = next.as_bytes();
        let mut k = 0;
        while k < b.len() {
            if b[k].is_ascii_alphabetic() || b[k] == b'_' {
                let s = k;
                while k < b.len() && (b[k].is_ascii_alphanumeric() || b[k] == b'_') {
                    k += 1;
                }
                if k < b.len() && b[k] == b'(' {
                    found = Some(next[s..k].to_string());
                    break;
                }
            } else {
                k += 1;
            }
        }
        match found {
            Some(n) => names.push(n),
            None => return Err(format!("error: `// @export` on line {} must precede a function definition", i + 1)),
        }
    }
    names.extend(extra.iter().cloned());
    let mut out = Vec::new();
    for n in names {
        if out.iter().any(|e: &Export| e.name == n) {
            continue;
        }
        let cands: Vec<usize> = (0..prog.funcs.len())
            .filter(|&i| i != prog.main && prog.funcs[i].name == n)
            .filter(|&i| {
                let f = &prog.funcs[i];
                f.params.iter().all(|&p| js_ty(&f.var_tys[p]).is_some_and(|t| t != "void")) && js_ty(&f.ret).is_some()
            })
            .collect();
        match cands.as_slice() {
            [i] => out.push(Export { name: n, func: *i }),
            [] => {
                return Err(format!(
                    "error: cannot export '{n}': no top-level function of that name whose parameters and result are numbers, bools, chars or strings"
                ))
            }
            [.., i] => out.push(Export { name: n, func: *i }),
        }
    }
    Ok(out)
}

fn c_ty(t: &Ty) -> &'static str {
    if t.is_floatlike() {
        "double"
    } else if *t == Ty::Void {
        "void"
    } else {
        "i64"
    }
}

/// Signature description for the JavaScript glue: `{"params":["i64",...],"ret":"f64"}`.
fn sig_json(params: &[&Ty], ret: &Ty) -> String {
    let ps: Vec<String> = params.iter().map(|t| format!("\"{}\"", js_ty(t).unwrap_or("i64"))).collect();
    let r = match js_ty(ret) {
        Some("void") | None => "null".to_string(),
        Some(t) => format!("\"{t}\""),
    };
    format!("{{\"params\":[{}],\"ret\":{r}}}", ps.join(","))
}

pub struct Rewritten {
    pub c: String,
    /// JSON object literal describing imports and exports for the glue
    pub meta_imports: String,
    pub meta_exports: String,
}

/// Turn the C backend's output into C for the wasm target.
pub fn rewrite(c: &str, prog: &Program, exports: &[Export]) -> Result<Rewritten, String> {
    // single-threaded target: safepoint polls compile to nothing
    let c = &c
        .lines()
        .filter(|l| !l.starts_with("extern volatile i64 firefly_safepoint_flag"))
        .map(|l| if l.starts_with("#define FF_POLL()") { "#define FF_POLL() do { } while (0)" } else { l })
        .collect::<Vec<_>>()
        .join("\n");
    // `extern` declarations from cgen (`extern R ffx_<k>(..) __asm__("sym");`) are dropped and
    // re-bound below (libm / adapters / JS imports). Externs that pass pointers (strings, ptr,
    // extern structs, callbacks) or are variadic are refused: wasm32 pointers and C `int`/`size_t`
    // differ from the 64-bit types the declarations are written for, and wasm calls through a
    // function pointer must match the C signature exactly, so they cannot be bound soundly.
    if let Some(x) = prog.externs.iter().find(|x| x.variadic || x.ret == Ty::Sized(crate::hir::Sk::Ptr) || x.params.iter().any(|t| *t == Ty::Sized(crate::hir::Sk::Ptr))) {
        return Err(format!(
            "error: this program cannot be built for wasm: the extern function '{}' passes pointers (string, ptr, extern struct or callback arguments) or is variadic; on the wasm target only numeric externs are supported (bound to JavaScript imports from module `env`, or to libm)",
            x.sym
        ));
    }
    let is_decl = |l: &str| l.starts_with("extern ") && l.contains(" ffx_") && l.contains(") __asm__(");
    let c = &c.lines().filter(|l| !is_decl(l)).collect::<Vec<_>>().join("\n");
    check_runtime(c)?;
    if c.lines().any(|l| l.contains("__asm__") && !is_decl(l)) {
        return Err("error: this program cannot be built for wasm: inline assembly (`asm`) is machine code for x86-64/AArch64 and is not available on the wasm target".into());
    }
    // ---- externs
    let mut head = String::from("/* --- wasm target --- */\n");
    // glibc-compatible math (see rt-c/fmath.c) for operators (`**` -> pow) and libm externs
    for f in MATH_OVERRIDES {
        let two = matches!(*f, "pow" | "atan2" | "hypot");
        let _ = writeln!(head, "double ff_m_{f}(double{});\n#define {f} ff_m_{f}", if two { ", double" } else { "" });
    }
    let mut imports = Vec::new();
    let mut seen = HashSet::new();
    for (k, x) in prog.externs.iter().enumerate() {
        let _ = writeln!(head, "#define ffx_{k} {}", x.sym);
        if !seen.insert(x.sym.clone()) {
            continue;
        }
        let all_f = x.params.iter().all(|t| t.is_floatlike()) && x.ret.is_floatlike();
        if LIBM.contains(&x.sym.as_str()) && all_f {
            continue; // wasi-libc
        }
        if matches!(x.sym.as_str(), "abs" | "labs" | "llabs") && x.params.len() == 1 && !x.params[0].is_floatlike() && x.ret.is_intlike() {
            let narrow = if x.sym == "abs" { "(i64)(int)" } else { "" };
            let _ = writeln!(head, "#define {s} ff_libc_{s}\nstatic i64 ff_libc_{s}(i64 x) {{ i64 v = {narrow}x; return v < 0 ? (i64)(0 - (u64)v) : v; }}", s = x.sym);
            continue;
        }
        let ps: Vec<&str> = x.params.iter().map(c_ty).collect();
        let ps = if ps.is_empty() { "void".to_string() } else { ps.join(", ") };
        let _ = writeln!(
            head,
            "#define {s} ffimp_{s}\nextern {r} ffimp_{s}({ps}) __attribute__((import_module(\"env\"), import_name(\"{s}\")));",
            s = x.sym,
            r = c_ty(&x.ret)
        );
        let pt: Vec<&Ty> = x.params.iter().collect();
        imports.push(format!("\"{}\":{}", x.sym, sig_json(&pt, &x.ret)));
    }
    // ---- functions
    let mut out = String::with_capacity(c.len() + c.len() / 4);
    let all: Vec<&str> = c.lines().collect();
    let mut i = 0;
    let mut inserted = false;
    while i < all.len() {
        let line = all[i];
        if !inserted && line.starts_with("extern ") {
            out.push_str(&head);
            inserted = true;
        }
        if let Some(v) = vtable_line(line) {
            out.push_str(&v);
            i += 1;
            continue;
        }
        if let Some(idx) = header_index(line, prog) {
            // body runs to the matching closing brace
            let mut depth = 1i32;
            let mut j = i + 1;
            while j < all.len() {
                for ch in all[j].bytes() {
                    if ch == b'{' {
                        depth += 1;
                    } else if ch == b'}' {
                        depth -= 1;
                    }
                }
                if depth == 0 {
                    break;
                }
                j += 1;
            }
            root_function(line, &all[i + 1..j], idx, prog, &mut out);
            out.push_str("}\n");
            i = j + 1;
            continue;
        }
        out.push_str(line);
        out.push('\n');
        i += 1;
    }
    // ---- exports
    let mut ex_meta = Vec::new();
    for e in exports {
        let f = &prog.funcs[e.func];
        let ps: Vec<String> = f.params.iter().enumerate().map(|(k, &p)| format!("{} a{k}", c_ty(&f.var_tys[p]))).collect();
        let args: Vec<String> = (0..f.params.len()).map(|k| format!("a{k}")).collect();
        let fname = if e.func == prog.main { "firefly_user_main".to_string() } else { format!("ff_{}", e.func) };
        let ret = c_ty(&f.ret);
        let call = format!("{fname}({})", args.join(", "));
        let _ = writeln!(
            out,
            "__attribute__((export_name(\"{n}\"))) {ret} ffexp_{n}({}) {{ {}{call}; }}",
            if ps.is_empty() { "void".to_string() } else { ps.join(", ") },
            if ret == "void" { "" } else { "return " },
            n = e.name
        );
        let pt: Vec<&Ty> = f.params.iter().map(|&p| &f.var_tys[p]).collect();
        ex_meta.push(format!("\"{}\":{}", e.name, sig_json(&pt, &f.ret)));
    }
    Ok(Rewritten { c: out, meta_imports: format!("{{{}}}", imports.join(",")), meta_exports: format!("{{{}}}", ex_meta.join(",")) })
}

// ------------------------------------------------------------------ building

fn cache_dir() -> PathBuf {
    let base = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))
        .unwrap_or_else(|| crate::scratch::folder("cache").unwrap_or_default());
    base.join("firefly")
}

/// Write the C runtime sources to a stable, content-addressed directory (so zig's cache hits).
fn runtime_dir() -> Result<PathBuf, String> {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for (n, s) in RT_FILES {
        for b in n.bytes().chain(s.bytes()) {
            h ^= b as u64;
            h = h.wrapping_mul(0x100_0000_01b3);
        }
    }
    let dir = cache_dir().join(format!("wasm-rt-{h:016x}"));
    if !dir.join(".complete").exists() {
        std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
        for (n, s) in RT_FILES {
            std::fs::write(dir.join(n), s).map_err(|e| e.to_string())?;
        }
        let _ = std::fs::write(dir.join(".complete"), "");
    }
    Ok(dir)
}

pub struct WasmOpts {
    pub exports: Vec<String>,
    /// keep the generated C next to the output (`out.c`)
    pub keep_c: bool,
}

/// `out` is the output base path: writes `out.wasm`, `out.js` and `out.html`.
pub fn build(prog: &Program, entry_src: &str, out: &Path, opts: &WasmOpts) -> Result<Vec<PathBuf>, String> {
    let zig = crate::zig::get("building for the browser")?;
    let exports = find_exports(prog, entry_src, &opts.exports)?;
    let c = crate::cgen::compile_c(prog)?;
    let rw = rewrite(&c, prog, &exports)?;
    let base = strip_ext(out);
    if let Some(parent) = base.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
    }
    let stem = base.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "out".into());
    let wasm_path = with_suffix(&base, ".wasm");
    let js_path = with_suffix(&base, ".js");
    let html_path = with_suffix(&base, ".html");

    let rt = runtime_dir()?;
    let tmp = crate::scratch::folder("wasm")?;
    let c_path = tmp.join("program.c");
    std::fs::write(&c_path, &rw.c).map_err(|e| e.to_string())?;
    if opts.keep_c {
        let _ = std::fs::write(with_suffix(&base, ".c"), &rw.c);
    }
    let stack = std::env::var("FIREFLY_WASM_STACK").ok().and_then(|s| s.parse::<u64>().ok()).unwrap_or(16 << 20);
    let mut cmd = Command::new(&zig[0]);
    cmd.args(&zig[1..]).arg("cc").args(["-target", "wasm32-wasi", "-O2", "-mexec-model=reactor"]);
    cmd.args(["-fwrapv", "-fno-strict-aliasing", "-fno-math-errno", "-ffp-contract=off", "-w"]);
    if !crate::codegen::BOUNDS_CHECKS.load(std::sync::atomic::Ordering::Relaxed) {
        cmd.arg("-DFIREFLY_NO_CHECKS");
    }
    cmd.arg(format!("-Wl,-z,stack-size={stack}"));
    cmd.args(["-Wl,--max-memory=4294901760", "-Wl,--strip-debug", "-s"]);
    if let Ok(extra) = std::env::var("FIREFLY_WASM_CFLAGS") {
        cmd.args(extra.split_whitespace());
    }
    cmd.arg(format!("-I{}", rt.display()));
    cmd.arg(&c_path);
    for (n, _) in RT_FILES {
        if n.ends_with(".c") {
            cmd.arg(rt.join(n));
        }
    }
    cmd.arg("-o").arg(&wasm_path);
    let output = cmd.output().map_err(|e| format!("could not run zig ({}): {e}", zig.join(" ")))?;
    if !std::env::var("FIREFLY_KEEP_C").is_ok() {
        let _ = std::fs::remove_dir_all(&tmp);
    }
    if !output.status.success() {
        return Err(format!("wasm compilation failed:\n{}", String::from_utf8_lossy(&output.stderr)));
    }
    let wasm_name = wasm_path.file_name().unwrap().to_string_lossy().into_owned();
    let assets = crate::webassets::collect_and_copy(entry_src, base.parent().unwrap_or(Path::new(".")))?;
    let assets_json: Vec<String> = assets.iter().map(|a| format!("\"{}\"", js_str(a))).collect();
    let meta = format!("{{\"wasm\":\"{}\",\"imports\":{},\"exports\":{},\"assets\":[{}]}}", js_str(&wasm_name), rw.meta_imports, rw.meta_exports, assets_json.join(","));
    let mut glue = GLUE.replace("/*@@META@@*/null", &meta);
    let ui = if rw.c.lines().any(|l| !l.starts_with("extern ") && l.contains("firefly_ui_run(")) {
        UI_JS.replace("export function fireflyUi", "function fireflyUi")
    } else {
        "const fireflyUi = null; // the program does not use the UI library\n".to_string()
    };
    glue = glue.replace("/*@@UI@@*/", &ui);
    let uses_gfx = rw.c.lines().any(|l| !l.starts_with("extern ") && (l.contains("firefly_gfx_") || l.contains("firefly_audio_")));
    let gfx = if uses_gfx {
        GFX_JS.replace("export function fireflyGfx", "function fireflyGfx")
    } else {
        "const fireflyGfx = null; // the program does not use the game engine\n".to_string()
    };
    glue = glue.replace("/*@@GFX@@*/", &gfx);
    // the component UI host (std/app.ffx) when the program calls run_app
    let app = if rw.c.lines().any(|l| !l.starts_with("extern ") && l.contains("firefly_app_run(")) {
        APP_JS.replace("export function fireflyApp", "function fireflyApp")
    } else {
        "const fireflyApp = null; // the program does not use the component UI\n".to_string()
    };
    glue = glue.replace("/*@@APP@@*/", &app);
    std::fs::write(&js_path, glue).map_err(|e| e.to_string())?;
    let js_name = js_path.file_name().unwrap().to_string_lossy().into_owned();
    let page = PAGE.replace("@@TITLE@@", &html_escape(&stem)).replace("@@SCRIPT@@", &js_str(&js_name));
    std::fs::write(&html_path, page).map_err(|e| e.to_string())?;
    Ok(vec![wasm_path, js_path, html_path])
}

fn js_str(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn strip_ext(p: &Path) -> PathBuf {
    match p.extension().and_then(|e| e.to_str()) {
        Some("wasm") | Some("js") | Some("html") => p.with_extension(""),
        _ => p.to_path_buf(),
    }
}

fn with_suffix(base: &Path, sfx: &str) -> PathBuf {
    let mut s = base.as_os_str().to_os_string();
    s.push(sfx);
    PathBuf::from(s)
}

const RUNNER: &str = r#"import run from "./program.js";
const app = await run({ args: process.argv.slice(2) });
process.exitCode = app.code;
"#;

/// `firefly run --target wasm`: build into a temporary directory and run under Node.
pub fn run(prog: &Program, entry_src: &str, args: &[String]) -> Result<i32, String> {
    let node = find_node().ok_or("error: `run --target wasm` needs Node.js (node) on PATH, or set FIREFLY_NODE")?;
    let tmp = crate::scratch::folder("wasm-run")?;
    let r = (|| {
        build(prog, entry_src, &tmp.join("program"), &WasmOpts { exports: vec![], keep_c: false })?;
        std::fs::write(tmp.join("run.mjs"), RUNNER).map_err(|e| e.to_string())?;
        let status = Command::new(&node)
            .arg("--stack-size=4000")
            .arg(tmp.join("run.mjs"))
            .args(args)
            .status()
            .map_err(|e| format!("could not run node: {e}"))?;
        Ok(status.code().unwrap_or(1))
    })();
    let _ = std::fs::remove_dir_all(&tmp);
    r
}
