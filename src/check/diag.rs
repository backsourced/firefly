//! Error recovery and debug names.
//!
//! * The checker reports every independent error: a statement that fails is recorded here and
//!   checking goes on with the next statement (the names it declares are still declared, with
//!   their annotated type or an unconstrained one, and marked *poisoned*: a later failing
//!   statement that uses a poisoned name is not reported, so one mistake gives one error).
//!   A function whose body had errors is not finished (no return-path or inference checks).
//! * Names of functions and locals are collected for debuggers and stack traces
//!   (`hir::DebugInfo`).

use super::*;
use std::cell::RefCell;

#[derive(Default)]
struct Diags {
    errors: Vec<FireflyError>,
    poisoned: HashSet<String>,
    /// name of the function being checked (lambdas are named after it)
    cur_fn: String,
    fn_names: HashMap<usize, String>,
    fn_lines: HashMap<usize, u32>,
    var_names: HashMap<usize, Vec<String>>,
}

thread_local! {
    /// Mistakes in code that nothing runs yet; None when nobody asked for them (`firefly check` and the editor do).
    static WARNINGS: RefCell<Option<Vec<FireflyError>>> = const { RefCell::new(None) };
}

/// From now on, collect warnings.
pub fn want_warnings() {
    WARNINGS.with(|w| *w.borrow_mut() = Some(Vec::new()));
}

pub fn wants_warnings() -> bool {
    WARNINGS.with(|w| w.borrow().is_some())
}

pub fn warn(e: FireflyError) {
    WARNINGS.with(|w| w.borrow_mut().as_mut().map(|w| w.push(e)));
}

/// The warnings so far; the list starts anew.
pub fn take_warnings() -> Vec<FireflyError> {
    WARNINGS.with(|w| w.borrow_mut().as_mut().map(std::mem::take)).unwrap_or_default()
}

thread_local! {
    static D: RefCell<Diags> = RefCell::new(Diags::default());
}

/// A call of a library function in code from before 1.0, when it returned a `Result` and did
/// not throw yet.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct OldCall {
    pub line: u32,
    pub col: u32,
    pub how: Old,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Old {
    /// an exception can propagate from here to a `try` or out of a function with `throws`
    Throws,
    /// or out of a lambda
    Leaves,
    /// or not at all
    Stuck,
    /// a method that is now written as an index
    Index,
    /// a function or method with a new name
    Renamed(&'static str),
}

thread_local! {
    static OLD: RefCell<Option<Vec<OldCall>>> = const { RefCell::new(None) };
}

/// Is code from before 1.0 being looked at (see upgrade.rs)?
pub fn converting() -> bool {
    OLD.with(|o| o.borrow().is_some())
}

/// Note such a call; false when code is just being checked.
pub fn note_old_call(call: OldCall) -> bool {
    OLD.with(|o| match &mut *o.borrow_mut() {
        Some(v) => {
            v.push(call);
            true
        }
        None => false,
    })
}

/// Run `f` (a check) in this mode: its result and the calls it met.
pub fn converted<T>(f: impl FnOnce() -> T) -> (T, Vec<OldCall>) {
    OLD.with(|o| *o.borrow_mut() = Some(Vec::new()));
    let r = f();
    (r, OLD.with(|o| o.borrow_mut().take()).unwrap_or_default())
}

pub fn reset() {
    D.with(|d| *d.borrow_mut() = Diags::default());
}

pub fn report(e: FireflyError) {
    D.with(|d| d.borrow_mut().errors.push(e));
}

pub fn count() -> usize {
    D.with(|d| d.borrow().errors.len())
}

pub fn take_errors() -> Vec<FireflyError> {
    D.with(|d| std::mem::take(&mut d.borrow_mut().errors))
}

/// Start checking a new function body.
pub fn begin_fn(name: &str) {
    D.with(|d| {
        let mut d = d.borrow_mut();
        d.poisoned.clear();
        d.cur_fn = name.to_string();
    });
}

/// Record a checked function's display name, line and local variable names.
pub fn note_fn(idx: usize, name: Option<&str>, line: u32, ctx: &FnCtx) {
    let mut names = vec![String::new(); ctx.var_tys.len()];
    for (id, n) in &ctx.var_names {
        if *id < names.len() {
            names[*id] = n.clone();
        }
    }
    for (n, id) in &ctx.cap_names {
        if *id < names.len() && names[*id].is_empty() {
            names[*id] = n.clone();
        }
    }
    D.with(|d| {
        let mut d = d.borrow_mut();
        let name = match name {
            Some(n) => n.to_string(),
            None => format!("{}.<lambda>", d.cur_fn),
        };
        d.fn_names.insert(idx, name);
        d.fn_lines.insert(idx, line);
        d.var_names.insert(idx, names);
    });
}

/// Debug names for `n` functions (functions the checker synthesised get their HIR name).
pub fn debug_info(funcs: &[TFunc]) -> DebugInfo {
    D.with(|d| {
        let d = d.borrow();
        let mut di = DebugInfo::default();
        for (i, f) in funcs.iter().enumerate() {
            di.fn_names.push(d.fn_names.get(&i).cloned().unwrap_or_else(|| f.name.clone()));
            di.fn_lines.push(d.fn_lines.get(&i).copied().unwrap_or(0));
            let mut vn = d.var_names.get(&i).cloned().unwrap_or_default();
            vn.resize(f.var_tys.len(), String::new());
            di.var_names.push(vn);
        }
        di
    })
}

/// Display name of a declared function: `name`, or `Type.name` for a method.
pub fn display_name(ck: &Checker, decl: usize) -> String {
    let d = &ck.fns[decl];
    let base = overload::pretty_name(&d.item.name);
    if let Some(i) = d.impl_id {
        if let TyKind::Named(n, _) = &ck.impls[i].self_ty.kind {
            return crate::hir::shown_name(&format!("{n}.{base}"));
        }
    }
    crate::hir::shown_name(&base)
}

#[derive(Clone)]
pub struct Mark {
    ctxs: usize,
    scopes: usize,
    loop_depth: u32,
    labels: usize,
    tries: usize,
    unsafe_depth: u32,
    const_depth: u32,
}

impl Checker {
    pub fn diag_mark(&mut self) -> Mark {
        let const_depth = self.st.const_depth;
        let ctxs = self.st.ctxs.len();
        let c = self.ctx();
        Mark { ctxs, scopes: c.scopes.len(), loop_depth: c.loop_depth, labels: c.labels.len(), tries: c.tries.len(), unsafe_depth: c.unsafe_depth, const_depth }
    }

    /// A statement failed with `e`: undo its partial effects on the checker state, report the
    /// error unless it follows from an earlier one, and declare the names it introduces.
    pub fn recover_stmt(&mut self, m: Mark, s: &Stmt, e: FireflyError) {
        self.st.ctxs.truncate(m.ctxs);
        self.st.const_depth = m.const_depth;
        {
            let c = self.ctx();
            c.scopes.truncate(m.scopes);
            c.loop_depth = m.loop_depth;
            c.labels.truncate(m.labels);
            c.tries.truncate(m.tries);
            c.unsafe_depth = m.unsafe_depth;
            c.pending_label = None;
        }
        let mut sc = crate::astwalk::Scan::default();
        sc.stmt(s, false);
        let follows = D.with(|d| {
            let d = d.borrow();
            sc.used.iter().any(|n| d.poisoned.contains(n))
        });
        if !follows {
            report(e);
        }
        // declare what the statement would have declared, so later uses do not cascade
        let mut names: Vec<(String, Option<TypeExpr>)> = Vec::new();
        match &s.kind {
            StmtKind::Decl { ty, name, .. } => names.push((name.clone(), Some(ty.clone()))),
            StmtKind::DeclPat { pat, .. } => {
                let mut ps = crate::astwalk::Scan::default();
                ps.pat(pat);
                names.extend(ps.declared.into_iter().map(|n| (n, None)));
            }
            _ => {}
        }
        for (name, te) in names {
            D.with(|d| d.borrow_mut().poisoned.insert(name.clone()));
            let ty = match te.map(|te| self.resolve_ty(&te)) {
                Some(Ok(t)) => t,
                _ => self.fresh(),
            };
            let is_global = self.global_names.contains(&name) && self.ctx().is_main && self.ctx().scopes.len() == 1;
            if is_global {
                if !self.globals.contains_key(&name) {
                    let g = self.global_tys.len();
                    self.global_tys.push(ty);
                    self.globals.insert(name, g);
                }
            } else if !self.ctx().scopes.last().unwrap().contains_key(&name) {
                let _ = self.declare(&name, ty, s.line, s.col);
            }
        }
    }
}
