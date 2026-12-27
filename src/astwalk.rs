//! Read-only syntax-tree scans used to decide which variables must live in static storage
//! (globals used by functions) or in a cell shared with closures.

use crate::ast::*;
use std::collections::HashSet;

#[derive(Default)]
pub struct Scan {
    /// every identifier read or assigned
    pub used: HashSet<String>,
    /// every name introduced by a declaration, parameter, loop variable or pattern
    pub declared: HashSet<String>,
}

impl Scan {
    pub fn pat(&mut self, p: &Pattern) {
        match &p.kind {
            PatKind::Ident(n) => {
                self.declared.insert(n.clone());
            }
            PatKind::Variant(_, ps) | PatKind::Tuple(ps) | PatKind::Or(ps) => ps.iter().for_each(|x| self.pat(x)),
            PatKind::Field(_, p) => self.pat(p),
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

/// A variable, by its declaration.
pub type DeclKey = (String, u32, u32);

struct Var {
    name: String,
    /// None: a parameter, loop variable or pattern binding
    key: Option<DeclKey>,
    /// how many lambdas are around the declaration
    depth: usize,
    /// when it was last used by a deeper lambda and last assigned (0: never)
    captured: usize,
    assigned: usize,
}

/// Finds the variables that a closure has to share with the code around it instead of copying:
/// those a lambda assigns, and those assigned again after a lambda has captured them.
#[derive(Default)]
struct Shared {
    vars: Vec<Var>,
    depth: usize,
    clock: usize,
    out: HashSet<DeclKey>,
}

impl Shared {
    fn declare(&mut self, name: &str, key: Option<DeclKey>) {
        self.vars.push(Var { name: name.into(), key, depth: self.depth, captured: 0, assigned: 0 });
    }
    fn share(&mut self, i: usize) {
        if let Some(k) = &self.vars[i].key {
            self.out.insert(k.clone());
        }
    }
    fn find(&mut self, name: &str) -> Option<usize> {
        self.clock += 1;
        self.vars.iter().rposition(|v| v.name == name)
    }
    fn read(&mut self, name: &str) {
        if let Some(i) = self.find(name) {
            if self.depth > self.vars[i].depth {
                self.vars[i].captured = self.clock;
            }
        }
    }
    fn assign(&mut self, name: &str) {
        if let Some(i) = self.find(name) {
            self.vars[i].assigned = self.clock;
            if self.depth > self.vars[i].depth || self.vars[i].captured > 0 {
                self.share(i);
            }
        }
    }
    /// Code that may run several times: what comes later in it also comes before.
    fn looped(&mut self, f: impl FnOnce(&mut Self)) {
        let (start, n) = (self.clock, self.vars.len());
        f(self);
        self.vars.truncate(n);
        for i in 0..n {
            if self.vars[i].captured > start && self.vars[i].assigned > start {
                self.share(i);
            }
        }
    }
    fn block(&mut self, ss: &[Stmt]) {
        let n = self.vars.len();
        ss.iter().for_each(|s| self.stmt(s));
        self.vars.truncate(n);
    }
    fn pat(&mut self, p: &Pattern) {
        match &p.kind {
            PatKind::Ident(n) => self.declare(n, None),
            PatKind::Variant(_, ps) | PatKind::Tuple(ps) | PatKind::Or(ps) => ps.iter().for_each(|x| self.pat(x)),
            PatKind::Field(_, p) => self.pat(p),
            _ => {}
        }
    }
    fn stmt(&mut self, s: &Stmt) {
        match &s.kind {
            StmtKind::Decl { name, init, .. } => {
                if let Some(e) = init {
                    self.expr(e);
                }
                self.declare(name, Some((name.clone(), s.line, s.col)));
            }
            StmtKind::DeclPat { pat, init } => {
                self.expr(init);
                self.pat(pat);
            }
            StmtKind::Assign { target, value, .. } => {
                self.expr(value);
                match &target.kind {
                    ExprKind::Ident(n) => self.assign(n),
                    _ => self.expr(target),
                }
            }
            StmtKind::Expr(e) => self.expr(e),
            StmtKind::While { cond, body } => self.looped(|c| {
                c.expr(cond);
                c.block(body);
            }),
            StmtKind::For { var, start, end, body, .. } => {
                self.expr(start);
                self.expr(end);
                self.looped(|c| {
                    c.declare(var, None);
                    c.block(body);
                });
            }
            StmtKind::ForEach { vars, iter, body } => {
                self.expr(iter);
                self.looped(|c| {
                    vars.iter().for_each(|v| c.declare(v, None));
                    c.block(body);
                });
            }
            StmtKind::Unsafe(body) => self.block(body),
            StmtKind::Labeled(_, inner) => self.stmt(inner),
            StmtKind::Return(Some(e)) | StmtKind::Throw(e) => self.expr(e),
            StmtKind::Try { body, catches, finally } => {
                self.block(body);
                for c in catches {
                    let n = self.vars.len();
                    self.declare(&c.name, None);
                    self.block(&c.body);
                    self.vars.truncate(n);
                }
                if let Some(f) = finally {
                    self.block(f);
                }
            }
            StmtKind::Return(None) | StmtKind::Break | StmtKind::Continue | StmtKind::BreakTo(_) | StmtKind::ContinueTo(_) => {}
        }
    }
    fn args(&mut self, args: &[Arg]) {
        args.iter().for_each(|a| self.expr(&a.value));
    }
    fn expr(&mut self, e: &Expr) {
        match &e.kind {
            ExprKind::Ident(n) => self.read(n),
            ExprKind::Int(_) | ExprKind::Char(_) | ExprKind::Float(_) | ExprKind::Bool(_) | ExprKind::Str(_) | ExprKind::Path(_) | ExprKind::Super | ExprKind::UnitRef(_) | ExprKind::TypeName(_) => {}
            ExprKind::UnitLit { value, .. } => self.expr(value),
            ExprKind::Interp(parts) => {
                for p in parts {
                    if let InterpPart::Expr(x, _) = p {
                        self.expr(x);
                    }
                }
            }
            ExprKind::Unary(_, x) | ExprKind::Try(x) | ExprKind::Is(x, _) | ExprKind::As(x, _) | ExprKind::Field(x, _) => self.expr(x),
            ExprKind::Binary(_, a, b) | ExprKind::Index(a, b) => {
                self.expr(a);
                self.expr(b);
            }
            ExprKind::Call { callee, args } => {
                self.expr(callee);
                self.args(args);
            }
            ExprKind::MethodCall { recv, args, .. } => {
                self.expr(recv);
                self.args(args);
            }
            ExprKind::NewArray { len, .. } => self.expr(len),
            ExprKind::NewObj { args, .. } => self.args(args),
            ExprKind::ArrayLit(xs) | ExprKind::TupleLit(xs) => xs.iter().for_each(|x| self.expr(x)),
            ExprKind::Slice { base, lo, hi, .. } => {
                self.expr(base);
                lo.iter().chain(hi).for_each(|x| self.expr(x));
            }
            ExprKind::Lambda { params, body } => {
                let n = self.vars.len();
                self.depth += 1;
                params.iter().for_each(|p| self.declare(&p.name, None));
                match body {
                    LambdaBody::Expr(b) => self.expr(b),
                    LambdaBody::Block(ss) => self.block(ss),
                }
                self.depth -= 1;
                self.vars.truncate(n);
            }
            ExprKind::If { cond, then_b, else_b } => {
                self.expr(cond);
                self.block(then_b);
                if let Some(b) = else_b {
                    self.block(b);
                }
            }
            ExprKind::Match { scrut, arms } => {
                self.expr(scrut);
                for a in arms {
                    let n = self.vars.len();
                    self.pat(&a.pat);
                    if let Some(g) = &a.guard {
                        self.expr(g);
                    }
                    self.block(&a.body);
                    self.vars.truncate(n);
                }
            }
        }
    }
    fn func(&mut self, f: &FnItem) {
        self.vars.clear();
        for p in &f.params {
            self.declare(&p.name, None);
        }
        if let Some(b) = &f.body {
            self.block(b);
        }
    }
}

/// Names of top-level variables that some function uses as a free name (so they need
/// static storage), and the variables closures share with the code around them (so they need a
/// cell).
pub fn analyse(items: &Items, main: &[Stmt]) -> (HashSet<String>, HashSet<DeclKey>) {
    let mut top: HashSet<String> = HashSet::new();
    for s in main {
        if let StmtKind::Decl { name, .. } = &s.kind {
            top.insert(name.clone());
        }
    }
    let mut free: HashSet<String> = HashSet::new();
    let mut shared = Shared::default();
    let mut fns: Vec<&FnItem> = Vec::new();
    fns.extend(items.fns.iter());
    for im in &items.impls {
        fns.extend(im.methods.iter());
    }
    // the standard library (file 1) never refers to the program's top-level variables: its
    // methods' bare field names (`a`, `b`, `pos`...) must not make same-named user variables
    // globals (globals are slower: reloaded in loops, no bounds-check elimination)
    let user = |line: u32| (line >> 20) != 1;
    fns.retain(|f| {
        if !user(f.line) {
            shared.func(f);
        }
        user(f.line)
    });
    for f in items.classes.iter().filter(|c| !user(c.line)).flat_map(|c| c.methods.iter().chain(&c.ctors)) {
        shared.func(f);
    }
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
    for e in items.structs.iter().filter(|s| user(s.line)).flat_map(|s| &s.notes).filter_map(|n| n.default.as_ref()) {
        let mut sc = Scan::default();
        sc.expr(e, false);
        free.extend(sc.used);
    }
    for i in &items.interfaces {
        fns.extend(i.methods.iter());
    }
    for f in fns.into_iter().filter(|f| user(f.line)) {
        let mut sc = Scan::default();
        sc.func(f);
        for u in &sc.used {
            if !sc.declared.contains(u) {
                free.insert(u.clone());
            }
        }
        shared.func(f);
    }
    shared.vars.clear();
    shared.block(main);
    let globals: HashSet<String> = top.intersection(&free).cloned().collect();
    (globals, shared.out)
}
