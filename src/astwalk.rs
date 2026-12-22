//! Read-only syntax-tree scans used to decide which variables must live in static storage
//! (globals used by functions) or in a shared cell (variables assigned inside closures).

use crate::ast::*;
use std::collections::HashSet;

#[derive(Default)]
pub struct Scan {
    /// every identifier read or assigned
    pub used: HashSet<String>,
    /// every name introduced by a declaration, parameter, loop variable or pattern
    pub declared: HashSet<String>,
    /// plain variables assigned inside a lambda
    pub lambda_assigned: HashSet<String>,
}

impl Scan {
    pub fn pat(&mut self, p: &Pattern) {
        match &p.kind {
            PatKind::Ident(n) => {
                self.declared.insert(n.clone());
            }
            PatKind::Variant(_, ps) | PatKind::Tuple(ps) | PatKind::Or(ps) => ps.iter().for_each(|x| self.pat(x)),
            _ => {}
        }
    }

    pub fn stmts(&mut self, ss: &[Stmt], lam: bool) {
        for s in ss {
            self.stmt(s, lam);
        }
    }

    pub fn stmt(&mut self, s: &Stmt, lam: bool) {
        match &s.kind {
            StmtKind::Decl { name, init, .. } => {
                self.declared.insert(name.clone());
                if let Some(e) = init {
                    self.expr(e, lam);
                }
            }
            StmtKind::DeclPat { pat, init } => {
                self.pat(pat);
                self.expr(init, lam);
            }
            StmtKind::Assign { target, value, .. } => {
                if let ExprKind::Ident(n) = &target.kind {
                    if lam {
                        self.lambda_assigned.insert(n.clone());
                    }
                }
                self.expr(target, lam);
                self.expr(value, lam);
            }
            StmtKind::Expr(e) => self.expr(e, lam),
            StmtKind::While { cond, body } => {
                self.expr(cond, lam);
                self.stmts(body, lam);
            }
            StmtKind::For { var, start, end, body, .. } => {
                self.declared.insert(var.clone());
                self.expr(start, lam);
                self.expr(end, lam);
                self.stmts(body, lam);
            }
            StmtKind::ForEach { vars, iter, body } => {
                vars.iter().for_each(|v| {
                    self.declared.insert(v.clone());
                });
                self.expr(iter, lam);
                self.stmts(body, lam);
            }
            StmtKind::Unsafe(body) => self.stmts(body, lam),
            StmtKind::Labeled(_, inner) => self.stmt(inner, lam),
            StmtKind::Return(Some(e)) | StmtKind::Throw(e) => self.expr(e, lam),
            StmtKind::Try { body, catches, finally } => {
                self.stmts(body, lam);
                for c in catches {
                    self.declared.insert(c.name.clone());
                    self.stmts(&c.body, lam);
                }
                if let Some(f) = finally {
                    self.stmts(f, lam);
                }
            }
            StmtKind::Return(None) | StmtKind::Break | StmtKind::Continue | StmtKind::BreakTo(_) | StmtKind::ContinueTo(_) => {}
        }
    }

    pub fn expr(&mut self, e: &Expr, lam: bool) {
        match &e.kind {
            ExprKind::Ident(n) => {
                self.used.insert(n.clone());
            }
            ExprKind::Int(_) | ExprKind::Char(_) | ExprKind::Float(_) | ExprKind::Bool(_) | ExprKind::Str(_) | ExprKind::Path(_) | ExprKind::Super | ExprKind::UnitRef(_) | ExprKind::TypeName(_) => {}
            ExprKind::UnitLit { value, .. } => self.expr(value, lam),
            ExprKind::Interp(parts) => {
                for p in parts {
                    if let InterpPart::Expr(x, _) = p {
                        self.expr(x, lam);
                    }
                }
            }
            ExprKind::Unary(_, x) | ExprKind::Try(x) | ExprKind::Is(x, _) | ExprKind::As(x, _) | ExprKind::Field(x, _) => self.expr(x, lam),
            ExprKind::Binary(_, a, b) | ExprKind::Index(a, b) => {
                self.expr(a, lam);
                self.expr(b, lam);
            }
            ExprKind::Call { callee, args } => {
                self.expr(callee, lam);
                args.iter().for_each(|a| self.expr(&a.value, lam));
            }
            ExprKind::MethodCall { recv, args, .. } => {
                self.expr(recv, lam);
                args.iter().for_each(|a| self.expr(&a.value, lam));
            }
            ExprKind::NewArray { len, .. } => self.expr(len, lam),
            ExprKind::NewObj { args, .. } => args.iter().for_each(|a| self.expr(&a.value, lam)),
            ExprKind::ArrayLit(xs) | ExprKind::TupleLit(xs) => xs.iter().for_each(|x| self.expr(x, lam)),
            ExprKind::Slice { base, lo, hi, .. } => {
                self.expr(base, lam);
                if let Some(x) = lo {
                    self.expr(x, lam);
                }
                if let Some(x) = hi {
                    self.expr(x, lam);
                }
            }
            ExprKind::Lambda { params, body } => {
                params.iter().for_each(|p| {
                    self.declared.insert(p.name.clone());
                });
                match body {
                    LambdaBody::Expr(b) => self.expr(b, true),
                    LambdaBody::Block(ss) => self.stmts(ss, true),
                }
            }
            ExprKind::If { cond, then_b, else_b } => {
                self.expr(cond, lam);
                self.stmts(then_b, lam);
                if let Some(b) = else_b {
                    self.stmts(b, lam);
                }
            }
            ExprKind::Match { scrut, arms } => {
                self.expr(scrut, lam);
                for a in arms {
                    self.pat(&a.pat);
                    if let Some(g) = &a.guard {
                        self.expr(g, lam);
                    }
                    self.stmts(&a.body, lam);
                }
            }
        }
    }

    pub fn func(&mut self, f: &FnItem) {
        for p in &f.params {
            self.declared.insert(p.name.clone());
            if let Some(d) = &p.default {
                self.expr(d, false);
            }
        }
        if let Some(b) = &f.body {
            self.stmts(b, false);
        }
    }
}

/// Names of top-level variables that some function uses as a free name (so they need
/// static storage), and names of variables assigned inside closures (so they need a cell).
pub fn analyse(items: &Items, main: &[Stmt]) -> (HashSet<String>, HashSet<String>) {
    let mut top: HashSet<String> = HashSet::new();
    for s in main {
        if let StmtKind::Decl { name, .. } = &s.kind {
            top.insert(name.clone());
        }
    }
    let mut free: HashSet<String> = HashSet::new();
    let mut boxed: HashSet<String> = HashSet::new();
    let mut fns: Vec<&FnItem> = Vec::new();
    fns.extend(items.fns.iter());
    for im in &items.impls {
        fns.extend(im.methods.iter());
    }
    // the standard library (file 1) never refers to the program's top-level variables: its
    // methods' bare field names (`a`, `b`, `pos`...) must not make same-named user variables
    // globals (globals are slower: reloaded in loops, no bounds-check elimination)
    let user = |line: u32| (line >> 20) != 1;
    fns.retain(|f| user(f.line));
    for c in items.classes.iter().filter(|c| user(c.line)) {
        fns.extend(c.methods.iter());
        fns.extend(c.ctors.iter());
        for f in &c.fields {
            if let Some(i) = &f.init {
                let mut sc = Scan::default();
                sc.expr(i, false);
                free.extend(sc.used);
            }
        }
    }
    for i in &items.interfaces {
        fns.extend(i.methods.iter());
    }
    for t in &items.traits {
        fns.extend(t.methods.iter());
    }
    for f in fns.into_iter().filter(|f| user(f.line)) {
        let mut sc = Scan::default();
        sc.func(f);
        for u in &sc.used {
            if !sc.declared.contains(u) {
                free.insert(u.clone());
            }
        }
        boxed.extend(sc.lambda_assigned);
    }
    let mut sc = Scan::default();
    sc.stmts(main, false);
    boxed.extend(sc.lambda_assigned);
    let globals: HashSet<String> = top.intersection(&free).cloned().collect();
    (globals, boxed)
}
