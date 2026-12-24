//! Exceptions, lowered entirely in the front end (no unwinding in the back ends).
//!
//! * A function marked `throws` returns `__Throws<T>` (`__Val(T)` or `__Exc(Exception)`;
//!   `void` becomes `bool`). `return v` wraps `v`; `throw e` produces `__Exc(e)`.
//! * Every call of a throwing function is unwrapped at the call site: on `__Exc(e)` the
//!   exception is *propagated*: to the innermost enclosing `try` of the same function, or out of
//!   a `throws` function, or (top-level code) to the uncaught-exception handler. Anywhere else a
//!   throwing call is a compile error, except in a lambda: there the exception leaves as a fault
//!   (`__uncaught`), passes through the functions between, and a `try` further out catches it.
//! * `try` blocks are one-shot loops (`while true { body; break }`) so a throw can `break` out
//!   of them; the exception lives in a local variable and a flag. Catch clauses are an `is`
//!   chain. With `finally`, `return`/`break`/`continue` leaving the try or catch blocks record
//!   a pending jump, leave through the pseudo-loop, run the finally code and then re-issue the
//!   jump (which may pass through further `finally` blocks).
//! * A `try` that can catch runtime errors (`catch e`, `catch (IndexError e)`, ... or any
//!   `finally`) has its body run by the runtime, which reports whether it was cut short; the
//!   error then becomes an exception object. Every way out of such a body goes through its
//!   pseudo-loop, as with `finally`, so `faults.rs` can move the body into its own function.

use super::expr::{bx, mk};
use super::*;

/// label used in `FnCtx::labels` for the pseudo-loops of try blocks
pub const TRY_LABEL: &str = "\u{0}try";

/// Library functions that returned a `Result` before 1.0 (for `firefly upgrade`).
#[rustfmt::skip]
const RETURNED_RESULT: &[&str] = &[
    "read_file", "write_file", "append_file", "gunzip", "inflate", "parse_json", "parse", "json", "json_body",
    "http_request", "http_get", "http_post", "http_post_json", "bind", "bind_host", "use_tls",
    "open", "connect", "exec", "exec_script", "query", "query_one", "begin", "commit", "rollback", "transaction",
];

pub struct Fin {
    /// int: 0 = fall through, 1 = return, 2+k = jump k
    pub exit: usize,
    /// pending return value
    pub retv: Option<usize>,
    pub has_ret: bool,
    /// (is_break, target index in `labels`)
    pub jumps: Vec<(bool, usize)>,
}

pub struct TryFrame {
    pub flag: usize,
    pub exc: usize,
    /// index in `FnCtx::labels` of the current pseudo-loop
    pub label_idx: usize,
    pub fin: Option<Fin>,
}

fn int(v: i64, line: u32) -> TExpr {
    mk(TK::Int(v), Ty::Int, line)
}

fn eq_int(var: usize, v: i64, line: u32) -> TExpr {
    mk(TK::Bin(BinOp::Eq, bx(mk(TK::Var(var), Ty::Int, line)), bx(int(v, line))), Ty::Bool, line)
}

fn when(cond: TExpr, body: Vec<TStmt>, line: u32) -> TStmt {
    let b = mk(TK::Block(body, bx(mk(TK::Unit, Ty::Void, line))), Ty::Void, line);
    TStmt::Expr(mk(TK::If(bx(cond), bx(b), bx(mk(TK::Unit, Ty::Void, line))), Ty::Void, line))
}

/// statements that never fall through, as one `never` statement
fn diverge(stmts: Vec<TStmt>, line: u32) -> TStmt {
    TStmt::Expr(mk(TK::Block(stmts, bx(mk(TK::Unit, Ty::Never, line))), Ty::Never, line))
}

/// Does this AST statement list always leave (return / throw)?
pub fn ast_exits(stmts: &[Stmt]) -> bool {
    stmts.iter().any(|s| match &s.kind {
        StmtKind::Return(_) | StmtKind::Throw(_) => true,
        StmtKind::Expr(Expr { kind: ExprKind::If { then_b, else_b: Some(eb), .. }, .. }) => ast_exits(then_b) && ast_exits(eb),
        StmtKind::Try { body, catches, finally } => {
            finally.as_deref().map_or(false, ast_exits) || (ast_exits(body) && catches.iter().all(|c| ast_exits(&c.body)))
        }
        StmtKind::Unsafe(b) => ast_exits(b),
        StmtKind::Expr(e) => ends_program(e),
        _ => false,
    })
}

/// `panic(..)` and `exit(..)`
fn ends_program(e: &Expr) -> bool {
    matches!(&e.kind, ExprKind::Call { callee, .. } if matches!(&callee.kind, ExprKind::Ident(n) if n == "panic" || n == "exit"))
}

/// Does nothing after these statements in the same block run? (`break` and `continue` count.)
pub fn ast_leaves(stmts: &[Stmt]) -> bool {
    ast_exits(stmts) || stmts.iter().any(|s| matches!(s.kind, StmtKind::Break | StmtKind::Continue | StmtKind::BreakTo(_) | StmtKind::ContinueTo(_)))
}

impl Checker {
    pub fn exception_ty(&self) -> Ty {
        Ty::Adt("Exception".into(), vec![])
    }

    pub fn is_throws_ty(&self, t: &Ty) -> Option<Ty> {
        match self.shallow(t) {
            Ty::Adt(n, a) if n == "__Throws" => Some(a[0].clone()),
            _ => None,
        }
    }

    /// `__Val(v)` of the current function's outcome type
    pub fn wrap_val(&mut self, v: TExpr, ret: &Ty, line: u32) -> TExpr {
        let i = self.variant_index("__Throws", "__Val").expect("std __Throws");
        mk(TK::EnumNew { variant: i, fields: vec![v] }, ret.clone(), line)
    }

    fn real_label_target(&mut self) -> usize {
        let labels = &self.ctx().labels;
        labels.iter().rposition(|l| l.as_deref() != Some(TRY_LABEL)).expect("inside a loop")
    }

    /// `break` / `continue` the loop at `labels[t]`, running `finally` blocks on the way.
    pub fn emit_jump(&mut self, is_break: bool, t: usize, out: &mut Vec<TStmt>) {
        let nlab = self.ctx().labels.len();
        let fi = self.ctx().tries.iter().rposition(|f| f.fin.is_some() && f.label_idx > t);
        if let Some(fi) = fi {
            let f = &mut self.ctx().tries[fi];
            let fin = f.fin.as_mut().unwrap();
            let k = match fin.jumps.iter().position(|j| *j == (is_break, t)) {
                Some(k) => k,
                None => {
                    fin.jumps.push((is_break, t));
                    fin.jumps.len() - 1
                }
            };
            let (exit, li) = (fin.exit, f.label_idx);
            out.push(TStmt::Set(exit, int(2 + k as i64, 0)));
            out.push(TStmt::BreakN(nlab - 1 - li));
            return;
        }
        let n = nlab - 1 - t;
        out.push(match (is_break, n) {
            (true, 0) => TStmt::Break,
            (false, 0) => TStmt::Continue,
            (true, n) => TStmt::BreakN(n),
            (false, n) => TStmt::ContinueN(n),
        });
    }

    /// Plain `break` / `continue` (the innermost real loop).
    pub fn emit_loop_jump(&mut self, is_break: bool, out: &mut Vec<TStmt>) {
        let t = self.real_label_target();
        self.emit_jump(is_break, t, out);
    }

    /// `return v` (already converted to the function's return type), running `finally` blocks.
    pub fn emit_return(&mut self, v: Option<TExpr>, out: &mut Vec<TStmt>) {
        let nlab = self.ctx().labels.len();
        let ret = self.ctx().ret.clone();
        let fi = self.ctx().tries.iter().rposition(|f| f.fin.is_some());
        let Some(fi) = fi else {
            out.push(TStmt::Return(v));
            return;
        };
        let need = v.is_some() && self.ctx().tries[fi].fin.as_ref().unwrap().retv.is_none();
        if need {
            let r = self.new_var(ret);
            self.ctx().tries[fi].fin.as_mut().unwrap().retv = Some(r);
        }
        let f = &mut self.ctx().tries[fi];
        let li = f.label_idx;
        let fin = f.fin.as_mut().unwrap();
        fin.has_ret = true;
        let (exit, retv) = (fin.exit, fin.retv);
        if let (Some(v), Some(r)) = (v, retv) {
            out.push(TStmt::Set(r, v));
        }
        out.push(TStmt::Set(exit, int(1, 0)));
        out.push(TStmt::BreakN(nlab - 1 - li));
    }

    /// Can a throw here go anywhere (enclosing try, `throws` function or top-level code)?
    pub fn can_throw_here(&mut self) -> bool {
        let c = self.ctx();
        !c.tries.is_empty() || c.throws_inner.is_some() || c.is_main || c.is_lambda
    }

    fn no_throw_err<T>(&self, what: &str, line: u32, col: u32) -> Result<T> {
        err(
            line,
            col,
            format!("{what} must be inside `try {{ }} catch` or in a function marked `throws` (e.g. `int f() throws {{ ... }}`)"),
        )
    }

    /// Statements that raise the exception `e` (of a class type) from the current position.
    pub fn throw_stmts(&mut self, e: TExpr, line: u32, col: u32, what: &str) -> Result<Vec<TStmt>> {
        let nlab = self.ctx().labels.len();
        let mut out = Vec::new();
        let mut e = e;
        e.ty = self.exception_ty();
        if let Some(f) = self.ctx().tries.last() {
            let (flag, exc, li) = (f.flag, f.exc, f.label_idx);
            out.push(TStmt::Set(exc, e));
            out.push(TStmt::Set(flag, int(1, line)));
            out.push(TStmt::BreakN(nlab - 1 - li));
            return Ok(out);
        }
        if self.ctx().throws_inner.is_some() {
            let ret = self.ctx().ret.clone();
            let i = self.variant_index("__Throws", "__Exc").expect("std __Throws");
            out.push(TStmt::Return(Some(mk(TK::EnumNew { variant: i, fields: vec![e] }, ret, line))));
            return Ok(out);
        }
        if self.ctx().is_main {
            let decl = *self.free_fns.get("__uncaught").expect("std __uncaught");
            let (targs, _, _) = self.decl_sig(decl, vec![])?;
            out.push(TStmt::Expr(mk(TK::Call(FnRef::Pending(decl, targs), vec![e, int(line as i64, line)]), Ty::Void, line)));
            out.push(TStmt::Return(None));
            return Ok(out);
        }
        if self.ctx().is_lambda {
            // it goes on to whoever called the lambda, like a runtime error (see `faults.rs`)
            out.push(TStmt::Expr(self.uncaught_panic(e, line)?));
            out.push(TStmt::Expr(mk(TK::Intr(Intr::Rt("firefly_panic_noreturn", true), vec![]), Ty::Never, line)));
            return Ok(out);
        }
        self.no_throw_err(what, line, col)
    }

    /// `if exc.line == 0 { exc.line = line }` for user code positions
    fn record_line(&mut self, exc: usize, line: u32) -> Result<Option<TStmt>> {
        if (line >> 20) == 1 || line == 0 {
            return Ok(None);
        }
        let et = self.exception_ty();
        let AdtInfo::Struct { fields, .. } = self.adt_info(&et)? else { return Ok(None) };
        let Some(li) = fields.iter().position(|f| f.0 == "line") else { return Ok(None) };
        let v = || mk(TK::Var(exc), et.clone(), line);
        let cur = mk(TK::Field(bx(v()), li), Ty::Int, line);
        let cond = mk(TK::Bin(BinOp::Eq, bx(cur), bx(int(0, line))), Ty::Bool, line);
        let mut first = vec![TStmt::SetField { obj: v(), idx: li, val: int(line as i64, line) }];
        if crate::debuginfo::trace_on() {
            // remember the call stack of the first throw point (printed if it goes uncaught)
            first.push(TStmt::Expr(mk(TK::Intr(Intr::Rt("firefly_trace_throw", false), vec![]), Ty::Void, line)));
        }
        Ok(Some(when(cond, first, line)))
    }

    /// `throw expr`
    pub fn check_throw(&mut self, x: &Expr, s: &Stmt, out: &mut Vec<TStmt>) -> Result<()> {
        let v = self.check_expr(x, None)?;
        let vt = self.shallow(&v.ty);
        let ok = matches!(&vt, Ty::Adt(n, _) if self.is_class(n) && self.name_conforms(n, "Exception"));
        if !ok {
            return err(x.line, x.col, format!("only Exception objects can be thrown, found {}", self.show(&vt)));
        }
        if !self.can_throw_here() {
            return self.no_throw_err("`throw`", s.line, s.col);
        }
        let et = self.exception_ty();
        let tmp = self.new_var(et.clone());
        let mut stmts = vec![TStmt::Let(tmp, Some(TExpr { ty: et.clone(), ..v }))];
        if let Some(r) = self.record_line(tmp, s.line)? {
            stmts.push(r);
        }
        let ev = mk(TK::Var(tmp), et, s.line);
        stmts.extend(self.throw_stmts(ev, s.line, s.col, "`throw`")?);
        out.push(diverge(stmts, s.line));
        Ok(())
    }

    /// Unwrap the outcome of a call to a throwing function, propagating its exception.
    /// `lenient`: generic library code that calls a function value gets the outcome unchanged
    /// (`spawn(f)` passes it on to `join()`).
    pub fn after_call_mode(&mut self, call: TExpr, lenient: bool) -> Result<TExpr> {
        let Some(inner) = self.is_throws_ty(&call.ty) else { return Ok(call) };
        let line = call.line;
        let c = self.ctx();
        if lenient && (line >> 20) == 1 && c.tries.is_empty() && c.throws_inner.is_none() && !c.is_main {
            return Ok(call);
        }
        if !self.can_throw_here() {
            return self.no_throw_err("a call of a throwing function", line, 0);
        }
        let ct = call.ty.clone();
        let (vi, ei) = (self.variant_index("__Throws", "__Val").unwrap(), self.variant_index("__Throws", "__Exc").unwrap());
        let et = self.exception_ty();
        let bv = self.new_var(inner.clone());
        let be = self.new_var(et.clone());
        let mut stmts = Vec::new();
        if let Some(r) = self.record_line(be, line)? {
            stmts.push(r);
        }
        stmts.extend(self.throw_stmts(mk(TK::Var(be), et.clone(), line), line, 0, "a call of a throwing function")?);
        let a1 = TArm {
            pat: TPatN { pat: TPat::Variant { idx: vi, fields: vec![TPatN { pat: TPat::Bind(bv), ty: inner.clone() }] }, ty: ct.clone() },
            guard: None,
            body: mk(TK::Var(bv), inner.clone(), line),
        };
        let a2 = TArm {
            pat: TPatN { pat: TPat::Variant { idx: ei, fields: vec![TPatN { pat: TPat::Bind(be), ty: et }] }, ty: ct },
            guard: None,
            body: mk(TK::Block(stmts, bx(mk(TK::Unit, Ty::Never, line))), Ty::Never, line),
        };
        Ok(mk(TK::Match { scrut: bx(call), arms: vec![a1, a2] }, inner, line))
    }

    /// `after_call` for a call `e` of function `decl`. While old code is converted (upgrade.rs),
    /// a library function that throws today still returns a `Result`, and the call is noted.
    pub fn after_decl(&mut self, decl: usize, call: TExpr, e: &Expr) -> Result<TExpr> {
        if diag::converting() && self.fns[decl].is_prelude && RETURNED_RESULT.contains(&self.fns[decl].item.name.as_str()) {
            return self.after_std_call(call, e.line, e.col);
        }
        self.after_call(call)
    }

    pub fn after_std_call(&mut self, call: TExpr, line: u32, col: u32) -> Result<TExpr> {
        let throws = self.is_throws_ty(&call.ty).is_some() && (line >> 20) != 1 && diag::converting();
        let c = self.ctx();
        let how = if !c.tries.is_empty() || c.throws_inner.is_some() || c.is_main {
            diag::Old::Throws
        } else if c.is_lambda {
            diag::Old::Leaves
        } else {
            diag::Old::Stuck
        };
        if throws && diag::note_old_call(diag::OldCall { line, col, how }) {
            return self.serde_call("__as_result", vec![call], line);
        }
        self.after_call(call)
    }

    pub fn after_call(&mut self, call: TExpr) -> Result<TExpr> {
        self.after_call_mode(call, false)
    }

    /// `return` inside a function marked `throws`: wrap the value in `__Val`.
    pub fn throws_return(&mut self, e: Option<&Expr>, s: &Stmt) -> Result<TExpr> {
        let inner = self.ctx().throws_inner.clone().unwrap();
        let ret = self.ctx().ret.clone();
        let v = match e {
            None => {
                let bare = self.ctx().is_lambda && self.shallow(&inner) == Ty::Bool;
                if bare {
                    return Ok(self.wrap_val(mk(TK::Bool(true), Ty::Bool, s.line), &ret, s.line));
                }
                let is_void = self.ctx().throws_void || (matches!(self.shallow(&inner), Ty::Var(_)) && self.try_unify(&inner, &Ty::Bool));
                if !is_void {
                    return err(s.line, s.col, format!("this function must return a {} value", self.show(&inner)));
                }
                self.ctx().throws_void = true;
                mk(TK::Bool(true), Ty::Bool, s.line)
            }
            Some(x) => {
                if self.ctx().throws_void {
                    return err(x.line, x.col, "a function that returns void cannot return a value");
                }
                self.check_to(x, &inner)?
            }
        };
        Ok(self.wrap_val(v, &ret, s.line))
    }

    /// `try { body } catch (T e) { ... } ... finally { ... }`
    pub fn check_try_stmt(&mut self, body: &[Stmt], catches: &[CatchClause], finally: Option<&[Stmt]>, s: &Stmt, out: &mut Vec<TStmt>) -> Result<()> {
        let line = s.line;
        let et = self.exception_ty();
        // validate catch types first
        let mut ctys: Vec<Option<(Ty, i64)>> = Vec::new();
        for c in catches {
            match &c.ty {
                None => ctys.push(None),
                Some(te) => {
                    let t = self.resolve_ty(te)?;
                    let n = match &t {
                        Ty::Adt(n, _) if self.is_class(n) && self.name_conforms(n, "Exception") => n.clone(),
                        _ => return err(te.line, te.col, format!("catch type {} is not an Exception class", self.show(&t))),
                    };
                    if n == "Exception" {
                        ctys.push(None);
                    } else {
                        let id = self.class_id(&t).unwrap_or(self.class_ids[&n]);
                        ctys.push(Some((t, id)));
                    }
                }
            }
        }
        // Runtime errors, and exceptions that left a lambda or came through a function without
        // `throws`, arrive as faults: the body needs a catch frame. Only a body without calls
        // that names other classes cannot meet any.
        let faults = true;
        let flag = self.new_var(Ty::Int);
        let exc = self.new_var(et.clone());
        out.push(TStmt::Let(flag, Some(int(0, line))));
        out.push(TStmt::Let(exc, None));
        let fin = match faults {
            true => {
                let exit = self.new_var(Ty::Int);
                out.push(TStmt::Let(exit, Some(int(0, line))));
                Some(Fin { exit, retv: None, has_ret: false, jumps: vec![] })
            }
            false => None,
        };
        let has_fin = fin.is_some();
        // the try body, as a one-shot loop
        self.ctx().labels.push(Some(TRY_LABEL.into()));
        let li = self.ctx().labels.len() - 1;
        self.ctx().tries.push(TryFrame { flag, exc, label_idx: li, fin });
        let r = self.check_stmts(body);
        let mut held = Some(self.ctx().tries.pop().unwrap());
        self.ctx().labels.pop();
        let mut b = r?;
        b.push(TStmt::Break);
        let fault = if faults {
            let fv = self.new_var(Ty::Bool);
            out.push(TStmt::Let(fv, Some(mk(TK::Bool(false), Ty::Bool, line))));
            let var = || mk(TK::Var(fv), Ty::Bool, line);
            out.push(TStmt::While(mk(TK::Intr(Intr::TryMark, vec![var()]), Ty::Bool, line), b));
            let made = self.std_call("__caught_fault", vec![], et.clone(), line)?;
            out.push(when(var(), vec![TStmt::Set(exc, made), TStmt::Set(flag, int(1, line))], line));
            Some(fv)
        } else {
            out.push(TStmt::While(mk(TK::Bool(true), Ty::Bool, line), b));
            None
        };

        // catch clauses (inside another one-shot loop when there is a finally block)
        if has_fin {
            let mut frame = held.take().unwrap();
            self.ctx().labels.push(Some(TRY_LABEL.into()));
            frame.label_idx = self.ctx().labels.len() - 1;
            self.ctx().tries.push(frame);
        }
        let r = (|| -> Result<TStmt> {
            let mut chain: Vec<TStmt> = vec![TStmt::Set(flag, int(1, line))]; // unmatched: still pending
            for (c, ct) in catches.iter().zip(&ctys).rev() {
                self.push_scope();
                let r = (|| -> Result<Vec<TStmt>> {
                    let (bty, cond) = match ct {
                        None => (et.clone(), None),
                        Some((t, id)) => {
                            let mut v = mk(TK::Var(exc), et.clone(), c.line);
                            v.ty = Ty::Int;
                            let test = mk(TK::Intr(Intr::Rt("firefly_is_instance", false), vec![v, int(*id, c.line)]), Ty::Bool, c.line);
                            (t.clone(), Some(test))
                        }
                    };
                    let mut stmts = Vec::new();
                    if c.name != "_" {
                        let v = self.declare(&c.name, bty.clone(), c.line, c.col)?;
                        stmts.push(TStmt::Let(v, Some(mk(TK::Var(exc), bty, c.line))));
                    }
                    stmts.extend(self.check_stmts(&c.body)?);
                    Ok(match cond {
                        None => stmts,
                        Some(test) => {
                            let then = mk(TK::Block(stmts, bx(mk(TK::Unit, Ty::Void, c.line))), Ty::Void, c.line);
                            let els = mk(TK::Block(std::mem::take(&mut chain), bx(mk(TK::Unit, Ty::Void, c.line))), Ty::Void, c.line);
                            vec![TStmt::Expr(mk(TK::If(bx(test), bx(then), bx(els)), Ty::Void, c.line))]
                        }
                    })
                })();
                self.pop_scope();
                chain = r?;
            }
            let mut body = vec![TStmt::Set(flag, int(0, line))];
            body.extend(chain);
            Ok(when(eq_int(flag, 1, line), body, line))
        })();
        let frame = if has_fin {
            let f = self.ctx().tries.pop().unwrap();
            self.ctx().labels.pop();
            f
        } else {
            held.take().unwrap()
        };
        let dispatch = r?;
        if has_fin {
            out.push(TStmt::While(mk(TK::Bool(true), Ty::Bool, line), vec![dispatch, TStmt::Break]));
        } else {
            out.push(dispatch);
        }
        // finally, then the pending exception / jump
        if let Some(fb) = finally {
            out.extend(self.check_stmts(fb)?);
        }
        if self.can_throw_here() {
            let ts = self.throw_stmts(mk(TK::Var(exc), et.clone(), line), line, s.col, "a rethrow")?;
            out.push(when(eq_int(flag, 1, line), ts, line));
        } else {
            // a runtime error goes on to the callers; an unmatched exception is fatal
            let ex = || mk(TK::Var(exc), et.clone(), line);
            let mut end = Vec::new();
            if let Some(fv) = fault {
                let again = self.std_call("__fault_again", vec![ex()], Ty::Void, line)?;
                end.push(when(mk(TK::Var(fv), Ty::Bool, line), vec![TStmt::Expr(again)], line));
            }
            end.push(TStmt::Expr(self.uncaught_panic(ex(), line)?));
            out.push(when(eq_int(flag, 1, line), end, line));
        }
        if let Some(fin) = frame.fin {
            if fin.has_ret {
                let mut st = Vec::new();
                let v = fin.retv.map(|r| {
                    let t = self.st.ctxs.last().unwrap().var_tys[r].clone();
                    mk(TK::Var(r), t, line)
                });
                self.emit_return(v, &mut st);
                out.push(when(eq_int(fin.exit, 1, line), st, line));
            }
            for (k, (is_break, t)) in fin.jumps.iter().enumerate() {
                let mut st = Vec::new();
                self.emit_jump(*is_break, *t, &mut st);
                out.push(when(eq_int(fin.exit, 2 + k as i64, line), st, line));
            }
        }
        if ast_exits(std::slice::from_ref(s)) {
            out.push(TStmt::Expr(mk(TK::Intr(Intr::Rt("firefly_panic_noreturn", true), vec![]), Ty::Never, line)));
        }
        Ok(())
    }

    /// `__uncaught(e, line)`: print `uncaught Type: message` and exit with status 1.
    fn uncaught_panic(&mut self, e: TExpr, line: u32) -> Result<TExpr> {
        self.std_call("__uncaught", vec![e, int(line as i64, line)], Ty::Void, line)
    }

    /// Call a (not generic) function of the standard library.
    fn std_call(&mut self, name: &str, args: Vec<TExpr>, ret: Ty, line: u32) -> Result<TExpr> {
        let decl = *self.free_fns.get(name).unwrap_or_else(|| panic!("std {name}"));
        let (targs, _, _) = self.decl_sig(decl, vec![])?;
        Ok(mk(TK::Call(FnRef::Pending(decl, targs), args), ret, line))
    }

    /// `__to_exception(x)`: an Exception as is, anything else wrapped in a ValueError.
    pub fn check_to_exception(&mut self, args: &[Arg], line: u32, col: u32) -> Result<TExpr> {
        if args.len() != 1 {
            return err(line, col, "'__to_exception' expects 1 argument");
        }
        let v = self.check_expr(&args[0].value, None)?;
        let t = self.shallow(&v.ty);
        if matches!(&t, Ty::Adt(n, _) if self.is_class(n) && self.name_conforms(n, "Exception")) {
            let mut v = v;
            v.ty = self.exception_ty();
            return Ok(v);
        }
        let s = mk(TK::Intr(Intr::ToStr(false), vec![v]), Ty::Str, line);
        let tmp = self.new_var(Ty::Str);
        self.ctx().scopes.last_mut().unwrap().insert(format!("__exc_msg{tmp}"), tmp);
        let call = Expr {
            kind: ExprKind::Call {
                callee: Box::new(Expr { kind: ExprKind::Ident("ValueError".into()), line, col }),
                args: vec![Arg { name: None, value: Expr { kind: ExprKind::Ident(format!("__exc_msg{tmp}")), line, col } }],
            },
            line,
            col,
        };
        let obj = self.check_expr(&call, None)?;
        let et = self.exception_ty();
        Ok(mk(TK::Block(vec![TStmt::Let(tmp, Some(s))], bx(TExpr { ty: et.clone(), ..obj })), et, line))
    }

    /// `try f()`: `__try_value(() -> f())` or its variants for a nullable result and for none.
    pub fn check_try_expr(&mut self, lambda: &Expr, e: &Expr, hint: Option<&Ty>) -> Result<TExpr> {
        if is_from_json(lambda) {
            self.json_hint = hint.map(|h| self.nullable_inner(h).unwrap_or_else(|| h.clone()));
        }
        let f = self.check_expr(lambda, None);
        self.json_hint = None;
        let f = f?;
        let void = self.lambda_void;
        let Ty::Fn(_, r) = self.deep(&f.ty) else { return err(e.line, e.col, "`try` needs an expression") };
        let inner = self.is_throws_ty(&r).unwrap_or(Ty::Void);
        let name = match self.shallow(&inner) {
            _ if void => "__try_void",
            Ty::Nullable(_) => "__try_null",
            _ => "__try_value",
        };
        self.serde_call(name, vec![f], e.line)
    }

    /// A lambda that may throw: its body may `throw` and call throwing functions; it returns
    /// `__Throws<T>`.
    pub fn check_throwing_lambda(&mut self, params: &[LParam], body: &LambdaBody, hint: Option<&Ty>, line: u32, col: u32) -> Result<TExpr> {
        let h = hint.map(|h| self.shallow(h));
        let (hps, hret) = match h {
            Some(Ty::Fn(ps, r)) if ps.len() == params.len() => (Some(ps), Some(*r)),
            _ => (None, None),
        };
        let mut ptys = Vec::new();
        for (i, p) in params.iter().enumerate() {
            let t = match (&p.ty, &hps) {
                (Some(te), Some(ps)) => {
                    let t = self.resolve_ty(te)?;
                    if !self.try_unify(&t, &ps[i]) {
                        return err(te.line, te.col, format!("parameter type {} does not match the expected {}", self.show(&t), self.show(&ps[i])));
                    }
                    t
                }
                (Some(te), None) => self.resolve_ty(te)?,
                (None, Some(ps)) => ps[i].clone(),
                (None, None) => self.fresh(),
            };
            ptys.push(t);
        }
        let inner = match hret.as_ref().and_then(|r| self.is_throws_ty(r)) {
            Some(t) => t,
            None => self.fresh(),
        };
        let ret = Ty::Adt("__Throws".into(), vec![inner.clone()]);
        if let Some(r) = &hret {
            if !self.try_unify(r, &ret) {
                return err(line, col, format!("this lambda throws, but a function returning {} is expected", self.show(r)));
            }
        }
        let mut ctx = FnCtx::new(ret.clone(), true);
        ctx.throws_inner = Some(inner.clone());
        self.st.ctxs.push(ctx);
        let env = self.new_var(Ty::Int);
        let mut pids = vec![env];
        let mut void = false;
        let result = (|| -> Result<Vec<TStmt>> {
            for (p, t) in params.iter().zip(&ptys) {
                pids.push(self.declare(&p.name, t.clone(), line, col)?);
            }
            match body {
                LambdaBody::Expr(b) => {
                    let te = self.check_expr(b, Some(&inner))?;
                    if self.shallow(&te.ty) == Ty::Void {
                        if !self.try_unify(&inner, &Ty::Bool) {
                            return err(b.line, b.col, format!("this lambda must return {}, but its body has no value", self.show(&inner)));
                        }
                        let v = self.wrap_val(mk(TK::Bool(true), Ty::Bool, line), &ret, line);
                        void = true;
                        Ok(vec![TStmt::Expr(te), TStmt::Return(Some(v))])
                    } else {
                        let te = self.coerce(te, &inner, b.line, b.col)?;
                        Ok(vec![TStmt::Return(Some(self.wrap_val(te, &ret, line)))])
                    }
                }
                LambdaBody::Block(stmts) => {
                    let n_errors = super::diag::count();
                    let mut ss = self.check_stmts(stmts)?;
                    if !returns_stmts(&ss) && super::diag::count() == n_errors {
                        if !self.try_unify(&inner, &Ty::Bool) {
                            return err(line, col, format!("this lambda must return {}", self.show(&inner)));
                        }
                        let v = self.wrap_val(mk(TK::Bool(true), Ty::Bool, line), &ret, line);
                        ss.push(TStmt::Return(Some(v)));
                    }
                    Ok(ss)
                }
            }
        })();
        self.lambda_void = void;
        let ctx = self.st.ctxs.pop().unwrap();
        let body_stmts = result?;
        let mut stmts = Vec::new();
        for (k, c) in ctx.captures.iter().enumerate() {
            let load = mk(TK::Intr(Intr::EnvLoad(k), vec![mk(TK::Var(env), Ty::Int, line)]), c.ty.clone(), line);
            stmts.push(TStmt::Let(c.local_id, Some(load)));
        }
        stmts.extend(body_stmts);
        super::diag::note_fn(self.funcs.len(), None, line, &ctx);
        let tf = TFunc { name: "lambda".into(), params: pids, ret: ret.clone(), body: stmts, var_tys: ctx.var_tys };
        let fidx = self.funcs.len();
        self.funcs.push(Some(tf));
        self.st.lambdas.push(fidx);
        let captures: Vec<TExpr> = ctx.captures.iter().map(|c| mk(TK::Var(c.outer_id), c.ty.clone(), line)).collect();
        Ok(mk(TK::MakeClosure { func: fidx, captures }, Ty::Fn(ptys, Box::new(ret)), line))
    }
}

/// Is this the lambda of `try from_json(x)`?
fn is_from_json(lambda: &Expr) -> bool {
    let ExprKind::Call { args, .. } = &lambda.kind else { return false };
    let Some(ExprKind::Lambda { body: LambdaBody::Expr(b), .. }) = args.first().map(|a| &a.value.kind) else { return false };
    matches!(&b.kind, ExprKind::Call { callee, .. } if matches!(&callee.kind, ExprKind::Ident(n) if n == "from_json"))
}
