//! C foreign-function interface: `extern` calls are lowered here into plain HIR, so the back
//! ends only ever see C-level scalars (see `hir::ExternSig`).
//!
//!     extern int strlen(string s)                 // string  -> temporary NUL-terminated copy
//!     extern string getenv(string name)           // const char* -> copied string ("" for NULL)
//!     extern Option<string> getenv(string name)   //  ... or None for NULL
//!     extern ptr malloc(int n)                    // ptr = void*
//!     extern struct TimeVal { int sec; int usec } // C layout
//!     extern i32 gettimeofday(TimeVal tv, ptr tz) // struct -> pointer to a C copy, copied back
//!     extern void qsort(ptr base, int n, int size, fn(ptr, ptr) -> i32 cmp)   // callback
//!     extern i32 printf(string fmt, ...)          // C variadic (C backend; `firefly run` uses it)
//!
//! Every argument is evaluated left to right into a temporary, temporaries (C strings, struct
//! buffers) are freed right after the call, and struct arguments are copied back field by field
//! (so C "out-parameters" work).

use super::expr::{bx, mk};
use super::*;

/// How one extern parameter is passed.
enum PassAs {
    /// a C scalar of this (C-level) type
    Scalar(Ty),
    /// Firefly bool -> C int (0/1)
    Bool,
    /// Firefly string -> `const char*` to a temporary copy
    Str,
    /// `extern struct` -> pointer to a temporary C-layout copy (copied back after the call)
    Struct(Ty),
    /// top-level Firefly function -> C function pointer
    Callback(Ty),
}

enum RetAs {
    Void,
    Scalar(Ty),
    Bool,
    Str,
    OptStr(Ty),
}

/// Store/load kinds understood by `firefly_ffi_load` / `firefly_ffi_store`.
fn mem_kind(t: &Ty) -> Option<(i64, usize)> {
    Some(match t {
        Ty::Sized(Sk::I8) => (1, 1),
        Ty::Sized(Sk::U8) | Ty::Bool => (2, 1),
        Ty::Sized(Sk::I16) => (3, 2),
        Ty::Sized(Sk::U16) => (4, 2),
        Ty::Sized(Sk::I32) => (5, 4),
        Ty::Sized(Sk::U32) | Ty::Char => (6, 4),
        Ty::Int | Ty::Sized(Sk::U64) | Ty::Sized(Sk::Ptr) => (7, 8),
        Ty::F32 => (8, 4),
        Ty::Float | Ty::Unit(_) => (9, 8),
        _ => return None,
    })
}

const PTR: Ty = Ty::Sized(Sk::Ptr);

impl Checker {
    /// Field layout of an `extern struct`: (field type, byte offset) and (size, alignment).
    pub fn c_layout(&mut self, ty: &Ty, line: u32, col: u32) -> Result<(Vec<(Ty, usize)>, usize)> {
        let AdtInfo::Struct { name, fields } = self.adt_info(ty)? else { unreachable!("extern struct") };
        let (mut off, mut align) = (0usize, 1usize);
        let mut out = Vec::new();
        for (fname, ft) in fields {
            let ft = self.deep(&ft);
            let Some((_, sz)) = mem_kind(&ft) else {
                return err(
                    line,
                    col,
                    format!(
                        "field '{fname}' of extern struct '{name}' has type {}; C-layout fields must be int, i8..u64, ptr, float, f32, bool or char",
                        ft.display()
                    ),
                );
            };
            off = off.div_ceil(sz) * sz;
            align = align.max(sz);
            out.push((ft, off));
            off += sz;
        }
        Ok((out, off.div_ceil(align).max(1) * align))
    }

    fn ffi_param(&mut self, t: &Ty, line: u32, col: u32) -> Result<PassAs> {
        let t = self.deep(t);
        Ok(match &t {
            Ty::Int | Ty::Char | Ty::Sized(_) | Ty::Float | Ty::F32 => PassAs::Scalar(t.clone()),
            Ty::Unit(_) => PassAs::Scalar(Ty::Float),
            Ty::Bool => PassAs::Bool,
            Ty::Str => PassAs::Str,
            Ty::Adt(n, a) if a.is_empty() && self.c_structs.contains(n) => PassAs::Struct(t.clone()),
            Ty::Adt(n, _) if matches!(self.adts.get(n).map(|d| &d.kind), Some(AdtKind::Struct(_))) => {
                return err(line, col, format!("struct '{n}' cannot be passed to C: declare it `extern struct {n} {{ ... }}` to give it C layout"))
            }
            Ty::Fn(ps, r) => {
                for p in ps {
                    match self.deep(p) {
                        Ty::Int | Ty::Char | Ty::Sized(_) | Ty::Float | Ty::Unit(_) | Ty::Bool => {}
                        Ty::F32 => return err(line, col, "a C callback cannot take f32 parameters (use float/double)"),
                        Ty::Str => return err(line, col, "a C callback cannot take a string; take a ptr and convert it with from_cstr(p)"),
                        o => return err(line, col, format!("a C callback cannot take a parameter of type {}", o.display())),
                    }
                }
                match self.deep(r) {
                    Ty::Void | Ty::Int | Ty::Char | Ty::Sized(_) | Ty::Float | Ty::Unit(_) | Ty::Bool => {}
                    o => return err(line, col, format!("a C callback cannot return {}", o.display())),
                }
                PassAs::Callback(t.clone())
            }
            o => return err(line, col, format!("extern functions cannot take {} (allowed: numbers, char, bool, string, ptr, extern struct, fn callbacks)", o.display())),
        })
    }

    fn ffi_ret(&mut self, t: &Ty, line: u32, col: u32) -> Result<RetAs> {
        let t = self.deep(t);
        Ok(match &t {
            Ty::Void => RetAs::Void,
            Ty::Int | Ty::Char | Ty::Sized(_) | Ty::Float | Ty::F32 => RetAs::Scalar(t.clone()),
            Ty::Unit(_) => RetAs::Scalar(t.clone()),
            Ty::Bool => RetAs::Bool,
            Ty::Str => RetAs::Str,
            Ty::Adt(n, a) if n == "Option" && a.len() == 1 && self.deep(&a[0]) == Ty::Str => RetAs::OptStr(t.clone()),
            Ty::Adt(n, _) if self.c_structs.contains(n) => {
                return err(line, col, format!("extern functions cannot return a struct by value; pass a '{n}' argument (out-parameter) instead"))
            }
            o => return err(line, col, format!("extern functions cannot return {} (allowed: numbers, char, bool, string, Option<string>, ptr, void)", o.display())),
        })
    }

    pub(super) fn call_extern(&mut self, xi: usize, args: &[Arg], e: &Expr) -> Result<TExpr> {
        let item = self.extern_items[xi].clone();
        let line = e.line;
        let mut ptys = Vec::new();
        let mut kinds = Vec::new();
        for p in &item.item.params {
            let te = p.ty.clone().ok_or_else(|| FireflyError::new(p.line, p.col, "extern parameters need types"))?;
            let t = self.resolve_ty(&te)?;
            kinds.push(self.ffi_param(&t, te.line, te.col)?);
            ptys.push(t);
        }
        let ret = self.resolve_ty(&item.item.ret)?;
        let ret_as = self.ffi_ret(&ret, item.item.ret.line, item.item.ret.col)?;
        if args.len() != ptys.len() && !(item.variadic && args.len() > ptys.len()) {
            let n = if item.variadic { format!("at least {}", ptys.len()) } else { ptys.len().to_string() };
            return err(e.line, e.col, format!("'{}' expects {n} argument(s), but {} were given", item.item.name, args.len()));
        }
        if let Some(a) = args.iter().find(|a| a.name.is_some()) {
            return err(a.value.line, a.value.col, "extern functions take positional arguments only");
        }
        let mut pre: Vec<TStmt> = Vec::new();
        let mut post: Vec<TStmt> = Vec::new();
        let mut cargs: Vec<TExpr> = Vec::new();
        let mut ctys: Vec<Ty> = Vec::new();
        let mut named = None; // C arguments before the `...`
        let rt = |n: &'static str, xs: Vec<TExpr>, t: Ty| mk(TK::Intr(Intr::Rt(n, false), xs), t, line);
        for (i, a) in args.iter().enumerate() {
            let kind = if i < kinds.len() {
                std::mem::replace(&mut kinds[i], PassAs::Bool)
            } else {
                named.get_or_insert(ctys.len());
                // variadic extras: by their own type, after C's default promotions
                let v = self.check_expr(&a.value, None)?;
                let t = self.deep(&v.ty);
                let k = match &t {
                    Ty::F32 | Ty::Unit(_) => PassAs::Scalar(Ty::Float),
                    Ty::Str => PassAs::Str,
                    Ty::Int | Ty::Char | Ty::Sized(_) | Ty::Float | Ty::Bool => self.ffi_param(&t, a.value.line, a.value.col)?,
                    o => return err(a.value.line, a.value.col, format!("cannot pass {} as a variadic C argument", o.display())),
                };
                let id = self.new_var(t.clone());
                pre.push(TStmt::Let(id, Some(v)));
                self.push_ffi_arg(k, mk(TK::Var(id), t, line), &mut pre, &mut post, &mut cargs, &mut ctys, line)?;
                continue;
            };
            let v = match &kind {
                PassAs::Callback(ft) => self.ffi_callback(&a.value, ft)?,
                _ => self.check_to(&a.value, &ptys[i])?,
            };
            let t = v.ty.clone();
            let id = self.new_var(t.clone());
            pre.push(TStmt::Let(id, Some(v)));
            self.push_ffi_arg(kind, mk(TK::Var(id), t, line), &mut pre, &mut post, &mut cargs, &mut ctys, line)?;
        }
        let cret = match &ret_as {
            RetAs::Void => Ty::Void,
            RetAs::Scalar(Ty::Unit(_)) => Ty::Float,
            RetAs::Scalar(t) => t.clone(),
            RetAs::Bool => Ty::Sized(Sk::U8),
            RetAs::Str | RetAs::OptStr(_) => PTR,
        };
        let variadic = item.variadic;
        let named = named.unwrap_or(ctys.len());
        let idx = match self.extern_sigs.iter().position(|s| s.sym == item.symbol && s.params == ctys && s.ret == cret && s.variadic == variadic && s.named == named) {
            Some(i) => i,
            None => {
                self.extern_sigs.push(crate::hir::ExternSig { sym: item.symbol.clone(), params: ctys, ret: cret.clone(), variadic, named });
                self.extern_sigs.len() - 1
            }
        };
        let call = mk(TK::Intr(Intr::Extern(idx), cargs), cret.clone(), line);
        // C returns narrow integers in the low bits of the register: normalize them
        let call = match &cret {
            Ty::Sized(k) if k.bits() < 64 => mk(TK::Wrap(bx(call)), cret.clone(), line),
            _ => call,
        };
        if matches!(ret_as, RetAs::Void) {
            pre.push(TStmt::Expr(call));
            pre.extend(post);
            return Ok(mk(TK::Block(pre, bx(mk(TK::Unit, Ty::Void, line))), Ty::Void, line));
        }
        let r = self.new_var(cret.clone());
        pre.push(TStmt::Let(r, Some(call)));
        pre.extend(post);
        let rv = mk(TK::Var(r), cret.clone(), line);
        let result = match ret_as {
            RetAs::Void => unreachable!(),
            RetAs::Scalar(t) => {
                let mut rv = rv;
                rv.ty = t.clone();
                rv
            }
            RetAs::Bool => mk(TK::Bin(BinOp::Ne, bx(rv), bx(mk(TK::Int(0), Ty::Sized(Sk::U8), line))), Ty::Bool, line),
            RetAs::Str => rt("firefly_ffi_str", vec![rv], Ty::Str),
            RetAs::OptStr(t) => {
                self.adt_info(&t)?;
                let some = self.variant_index("Option", "Some").expect("Option::Some");
                let none = self.variant_index("Option", "None").expect("Option::None");
                let is_null = mk(TK::Bin(BinOp::Eq, bx(rv), bx(mk(TK::Int(0), PTR, line))), Ty::Bool, line);
                let s = rt("firefly_ffi_str", vec![mk(TK::Var(r), PTR, line)], Ty::Str);
                let a = mk(TK::EnumNew { variant: none, fields: vec![] }, t.clone(), line);
                let b = mk(TK::EnumNew { variant: some, fields: vec![s] }, t.clone(), line);
                mk(TK::If(bx(is_null), bx(a), bx(b)), t, line)
            }
        };
        let ty = result.ty.clone();
        Ok(mk(TK::Block(pre, bx(result)), ty, line))
    }

    /// Lower one (already evaluated) argument `v` according to `kind`.
    #[allow(clippy::too_many_arguments)]
    fn push_ffi_arg(
        &mut self,
        kind: PassAs,
        v: TExpr,
        pre: &mut Vec<TStmt>,
        post: &mut Vec<TStmt>,
        cargs: &mut Vec<TExpr>,
        ctys: &mut Vec<Ty>,
        line: u32,
    ) -> Result<()> {
        let rt = |n: &'static str, xs: Vec<TExpr>, t: Ty| mk(TK::Intr(Intr::Rt(n, false), xs), t, line);
        let int = |v: i64| mk(TK::Int(v), Ty::Int, line);
        match kind {
            PassAs::Scalar(t) => {
                let mut v = v;
                if matches!(v.ty, Ty::Unit(_)) {
                    v.ty = Ty::Float;
                }
                cargs.push(v);
                ctys.push(t);
            }
            PassAs::Bool => {
                cargs.push(mk(TK::If(bx(v), bx(int(1)), bx(int(0))), Ty::Int, line));
                ctys.push(Ty::Int);
            }
            PassAs::Callback(_) => {
                cargs.push(v);
                ctys.push(PTR);
            }
            PassAs::Str => {
                let c = self.new_var(PTR);
                pre.push(TStmt::Let(c, Some(rt("firefly_ffi_cstr", vec![v], PTR))));
                post.push(TStmt::Expr(rt("firefly_ffi_free", vec![mk(TK::Var(c), PTR, line)], Ty::Void)));
                cargs.push(mk(TK::Var(c), PTR, line));
                ctys.push(PTR);
            }
            PassAs::Struct(st) => {
                let (fields, size) = self.c_layout(&st, line, 0)?;
                let TK::Var(obj) = v.kind else { unreachable!() };
                let o = || mk(TK::Var(obj), st.clone(), line);
                let buf = self.new_var(PTR);
                let b = || mk(TK::Var(buf), PTR, line);
                pre.push(TStmt::Let(buf, Some(rt("firefly_ffi_calloc", vec![int(size as i64)], PTR))));
                for (k, (ft, off)) in fields.iter().enumerate() {
                    let (mk_, _) = mem_kind(ft).unwrap();
                    let fv = mk(TK::Field(bx(o()), k), ft.clone(), line);
                    let st_ = match ft {
                        Ty::Float | Ty::Unit(_) | Ty::F32 => {
                            let mut fv = fv;
                            fv.ty = if *ft == Ty::F32 { Ty::F32 } else { Ty::Float };
                            rt("firefly_ffi_storef", vec![b(), int(*off as i64), int(mk_), fv], Ty::Void)
                        }
                        _ => rt("firefly_ffi_store", vec![b(), int(*off as i64), int(mk_), fv], Ty::Void),
                    };
                    pre.push(TStmt::Expr(st_));
                    // copy back (out-parameters)
                    let back = match ft {
                        Ty::Float | Ty::Unit(_) => rt("firefly_ffi_loadf", vec![b(), int(*off as i64), int(mk_)], Ty::Float),
                        Ty::F32 => rt("firefly_ffi_loadf", vec![b(), int(*off as i64), int(mk_)], Ty::F32),
                        Ty::Bool => {
                            let l = rt("firefly_ffi_load", vec![b(), int(*off as i64), int(mk_)], Ty::Int);
                            mk(TK::Bin(BinOp::Ne, bx(l), bx(int(0))), Ty::Bool, line)
                        }
                        Ty::Int => rt("firefly_ffi_load", vec![b(), int(*off as i64), int(mk_)], Ty::Int),
                        _ => {
                            let l = rt("firefly_ffi_load", vec![b(), int(*off as i64), int(mk_)], Ty::Int);
                            mk(TK::Conv(bx(l)), ft.clone(), line)
                        }
                    };
                    let mut back = back;
                    if matches!(ft, Ty::Unit(_)) {
                        back.ty = ft.clone();
                    }
                    post.push(TStmt::SetField { obj: o(), idx: k, val: back });
                }
                post.push(TStmt::Expr(rt("firefly_ffi_free", vec![b()], Ty::Void)));
                cargs.push(b());
                ctys.push(PTR);
            }
        }
        Ok(())
    }

    /// A callback argument: must name a top-level function (C cannot call closures).
    fn ffi_callback(&mut self, a: &Expr, ft: &Ty) -> Result<TExpr> {
        let named = match &a.kind {
            ExprKind::Ident(n) => {
                self.lookup_var(n).is_none()
                    && !self.globals.contains_key(n)
                    && (self.free_fns.contains_key(n) || self.fn_overloads.contains_key(n))
            }
            _ => false,
        };
        if !named {
            return err(
                a.line,
                a.col,
                "a C callback must be the name of a top-level function (closures and lambdas cannot be passed to C; pass state through the C function's `void*` user-data argument)",
            );
        }
        let v = self.check_expr(a, Some(ft))?;
        if !self.try_unify(&v.ty, ft) {
            return err(a.line, a.col, format!("expected a function of type {}, found {}", self.show(ft), self.show(&v.ty)));
        }
        if !matches!(v.kind, TK::FuncValue(_)) {
            return err(a.line, a.col, "a C callback must be the name of a top-level function");
        }
        Ok(mk(TK::Intr(Intr::FnAddr(usize::MAX), vec![v]), PTR, a.line))
    }

    /// A function with the C calling convention for callbacks: integer parameters narrower than
    /// 64 bits arrive with undefined upper bits and are normalized before calling `target`.
    pub(super) fn c_callback(&mut self, target: usize, fty: &Ty, line: u32) -> usize {
        if let Some(&w) = self.ffi_callbacks.get(&target) {
            return w;
        }
        let Ty::Fn(ps, r) = fty else { unreachable!("callback has a function type") };
        let needs = **r == Ty::Bool || ps.iter().any(|p| matches!(p, Ty::Bool | Ty::Char) || matches!(p, Ty::Sized(k) if k.bits() < 64));
        if !needs {
            self.ffi_callbacks.insert(target, target);
            return target;
        }
        let var_tys: Vec<Ty> = ps.iter().map(|p| if p.is_floatlike() { Ty::Float } else { Ty::Int }).collect();
        let params: Vec<usize> = (0..var_tys.len()).collect();
        let args: Vec<TExpr> = ps
            .iter()
            .enumerate()
            .map(|(i, t)| {
                let v = mk(TK::Var(i), var_tys[i].clone(), line);
                match t {
                    Ty::Bool => {
                        let low = mk(TK::Wrap(bx(v)), Ty::Sized(Sk::U8), line);
                        mk(TK::Bin(BinOp::Ne, bx(low), bx(mk(TK::Int(0), Ty::Sized(Sk::U8), line))), Ty::Bool, line)
                    }
                    Ty::Char => mk(TK::Conv(bx(mk(TK::Wrap(bx(v)), Ty::Sized(Sk::U32), line))), Ty::Char, line),
                    Ty::Sized(_) => mk(TK::Wrap(bx(v)), t.clone(), line),
                    _ => {
                        let mut v = v;
                        v.ty = t.clone();
                        v
                    }
                }
            })
            .collect();
        let call = mk(TK::Call(FnRef::Done(target), args), (**r).clone(), line);
        let (call, ret) = if **r == Ty::Bool {
            (mk(TK::If(bx(call), bx(mk(TK::Int(1), Ty::Int, line)), bx(mk(TK::Int(0), Ty::Int, line))), Ty::Int, line), Ty::Int)
        } else {
            (call, (**r).clone())
        };
        let body = if ret == Ty::Void { vec![TStmt::Expr(call)] } else { vec![TStmt::Return(Some(call))] };
        let tf = TFunc { name: "c-callback".into(), params, ret, body, var_tys };
        let idx = self.funcs.len();
        self.funcs.push(Some(tf));
        self.ffi_callbacks.insert(target, idx);
        idx
    }
}
