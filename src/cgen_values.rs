//! C backend: value types (`value struct`, see `vlayout.rs`).
//!
//! Mirrors `codegen_values.rs`: a value-typed local `v12` is one C local per leaf
//! (`v12_0`, `v12_1`, ...), parameters are flattened the same way, and a value-typed result is
//! returned as a small struct `ffrv_<leaf kinds>` (`d` = double, `i` = i64) whose members are
//! copied into temporaries at once. gcc/clang keep all of it in registers.

use super::*;
use crate::vlayout::{is_ptr_leaf, Layout};

/// `ffrv_ddd` for three doubles.
fn sig_name(vl: &Layout, t: &Ty) -> String {
    let mut s = String::from("ffrv_");
    for l in vl.flat(t) {
        s.push(if ctype(&l) == "double" { 'd' } else { 'i' });
    }
    s
}

/// C parameter declarations of parameter `v<p>` of type `t`.
pub(super) fn param_decls(vl: &Layout, p: usize, t: &Ty) -> Vec<String> {
    if vl.is_value(t) {
        vl.flat(t).iter().enumerate().map(|(j, l)| format!("{} v{p}_{j}", ctype(l))).collect()
    } else {
        vec![format!("{} v{p}", ctype(t))]
    }
}

/// C result type of a function returning `t`.
pub(super) fn ret_ty(vl: &Layout, t: &Ty) -> String {
    if vl.is_value(t) {
        sig_name(vl, t)
    } else {
        ret_ctype(t).to_string()
    }
}

/// The result structs used by value-returning functions.
pub(super) fn ret_structs(vl: &Layout) -> String {
    let mut seen = std::collections::BTreeMap::new();
    for t in vl.value_types() {
        let name = sig_name(vl, t);
        let members: Vec<String> = vl.flat(t).iter().enumerate().map(|(j, l)| format!("{} a{j};", ctype(l))).collect();
        seen.insert(name, members.join(" "));
    }
    let mut out = String::new();
    for (name, m) in seen {
        let _ = writeln!(out, "typedef struct {{ {m} }} {name};");
    }
    out
}

/// `v12` or `v12_3`: a local that later code might assign.
fn is_var_like(s: &str) -> bool {
    let Some(rest) = s.strip_prefix('v') else { return false };
    let (a, b) = rest.split_once('_').unwrap_or((rest, "0"));
    !a.is_empty() && a.bytes().all(|c| c.is_ascii_digit()) && !b.is_empty() && b.bytes().all(|c| c.is_ascii_digit())
}

impl<'s, 'a> FnGen<'s, 'a> {
    fn vl(&self) -> &'a Layout {
        &self.sh.prog.vl
    }

    /// Statements that involve value types; returns false for everything else.
    pub(super) fn value_stmt(&mut self, s: &TStmt) -> bool {
        let vl = self.vl();
        match s {
            TStmt::Let(id, init) if vl.is_value(&self.var_tys[*id]) => {
                let t = self.var_tys[*id].clone();
                let vs = match init {
                    Some(e) => self.vall(e),
                    None => vl.flat(&t).iter().map(dummy).collect(),
                };
                self.set_vvar(*id, 0, vs);
                true
            }
            TStmt::Set(id, e) if vl.is_value(&self.var_tys[*id]) => {
                let vs = self.vall(e);
                self.set_vvar(*id, 0, vs);
                true
            }
            TStmt::SetGlobal(g, e) if vl.is_value(&e.ty) => {
                let vs = self.vall(e);
                let leaves = vl.flat(&e.ty);
                for (k, v) in vs.iter().enumerate() {
                    if is_ptr_leaf(&leaves[k]) {
                        self.line(format!("FF_WB(&ffglobal_{g}_{k});"));
                    }
                    self.line(format!("ffglobal_{g}_{k} = {v};"));
                }
                true
            }
            TStmt::SetIndex { arr, idx, op: None, val, line } if matches!(&arr.ty, Ty::Array(t) if vl.is_value(t)) => {
                let Ty::Array(el) = &arr.ty else { unreachable!() };
                let (idx, checked) = unwrap_in_bounds(idx);
                let o = self.flat_vals(&[arr, idx, val]);
                if checked {
                    self.line(format!("ff_chk({}, {}, {line});", o[0], o[1]));
                }
                let addr = self.tmp("i64", format!("{} + {} * {}", o[0], o[1], vl.elem_size(el)));
                let leaves = vl.flat(el);
                for (k, v) in o[2..].iter().enumerate() {
                    self.store_leaf(v, &leaves[k], &addr, 8 + 8 * k as i64);
                }
                true
            }
            TStmt::SetField { obj, idx, val } if vl.is_value(&obj.ty) => {
                let vs = self.vall(val);
                let (s, _) = vl.field(&obj.ty, *idx);
                self.vstore(obj, s, vs);
                true
            }
            TStmt::SetField { obj, idx, val } if vl.has_inline(&obj.ty) => {
                let o = self.flat_vals(&[obj, val]);
                let slot = vl.slot(&obj.ty, *idx);
                let leaves = vl.flat(&val.ty);
                for (k, v) in o[1..].iter().enumerate() {
                    self.store_leaf(v, &leaves[k], &o[0], 8 * (slot + k) as i64);
                }
                true
            }
            TStmt::Return(Some(e)) if vl.is_value(&e.ty) => {
                let vs = self.vall(e);
                if self.called {
                    self.poll();
                }
                self.line(format!("return ({}){{ {} }};", sig_name(vl, &e.ty), vs.join(", ")));
                true
            }
            _ => false,
        }
    }

    /// Store one leaf of a value into an existing object or array element (with the GC write
    /// barrier for pointer leaves; fresh objects are initialised with `store_slot`).
    fn store_leaf(&mut self, v: &str, leaf: &Ty, base: &str, off: i64) {
        if is_ptr_leaf(leaf) {
            self.line(format!("FF_WB({base} + {off});"));
        }
        self.store_slot(v, leaf, base, off);
    }

    /// Assign leaves `off..` of value local `id` (operands that are locals are copied first,
    /// so `v = Vec2(v.y, v.x)` swaps correctly).
    fn set_vvar(&mut self, id: usize, off: usize, vs: Vec<String>) {
        let t = self.var_tys[id].clone();
        let leaves = self.vl().flat(&t);
        let vs: Vec<String> = vs
            .into_iter()
            .enumerate()
            .map(|(k, v)| if is_var_like(&v) { self.tmp(ctype(&leaves[off + k]), v) } else { v })
            .collect();
        for (k, v) in vs.iter().enumerate() {
            self.line(format!("v{id}_{} = {v};", off + k));
        }
    }

    /// Bind value-typed local `id` from a boxed copy (pattern bindings, see vlayout.rs).
    pub(super) fn unbox_into(&mut self, id: usize, w: &str) {
        let t = self.var_tys[id].clone();
        for (k, l) in self.vl().flat(&t).iter().enumerate() {
            let ld = self.load_slot(l, w, 8 * k as i64);
            self.line(format!("v{id}_{k} = {ld};"));
        }
    }

    /// A fresh heap copy of a value (its one-word form).
    pub(super) fn boxv(&mut self, t: &Ty, vs: &[String]) -> String {
        let leaves = self.vl().flat(t);
        let p = self.tmp("i64", format!("firefly_alloc({}, {})", 8 * vs.len().max(1), self.vl().has_ptr(t) as i64));
        for (k, v) in vs.iter().enumerate() {
            self.store_slot(v, &leaves[k], &p, 8 * k as i64);
        }
        p
    }

    /// `list[i] = v` where the list holds the leaves of its elements.
    pub(super) fn list_set_value(&mut self, l: &TExpr, i: &TExpr, v: &TExpr, line: u32) {
        let (i, checked) = unwrap_in_bounds(i);
        let o = self.flat_vals(&[l, i, v]);
        if checked {
            self.line(format!("ff_chk({}, {}, {line});", o[0], o[1]));
        }
        let addr = self.tmp("i64", format!("LDI({}, 16) + {} * {}", o[0], o[1], self.vl().elem_size(&v.ty)));
        let leaves = self.vl().flat(&v.ty);
        for (k, x) in o[2..].iter().enumerate() {
            self.store_leaf(x, &leaves[k], &addr, 8 * k as i64);
        }
    }

    /// `list.push(v)`: in place while there is room and one thread, else in the runtime.
    pub(super) fn list_push_value(&mut self, l: &TExpr, v: &TExpr) {
        let o = self.flat_vals(&[l, v]);
        let n = self.tmp("i64", format!("LDI({}, 0)", o[0]));
        self.line(format!("if (UNLIKELY({n} >= LDI({}, 8) || firefly_multi)) {{", o[0]));
        let b = self.boxv(&v.ty, &o[1..]);
        self.line(format!("firefly_list_push({}, {b});", o[0]));
        self.line("} else {");
        let addr = self.tmp("i64", format!("LDI({}, 16) + {n} * {}", o[0], self.vl().elem_size(&v.ty)));
        let leaves = self.vl().flat(&v.ty);
        for (k, x) in o[1..].iter().enumerate() {
            self.store_slot(x, &leaves[k], &addr, 8 * k as i64);
        }
        self.line(format!("STI({}, 0, {n} + 1);", o[0]));
        self.line("}");
    }

    /// Every leaf of an expression (one operand for a non-value type).
    pub(super) fn vall(&mut self, e: &TExpr) -> Vec<String> {
        if self.vl().is_value(&e.ty) {
            let n = self.vl().n(&e.ty);
            self.vread(e, 0, n)
        } else {
            vec![self.val(e)]
        }
    }

    /// Several expressions left to right, value types flattened (see `vals`).
    fn flat_vals(&mut self, es: &[&TExpr]) -> Vec<String> {
        let mut ops: Vec<(String, &'static str)> = Vec::new();
        for e in es {
            let saved = std::mem::take(&mut self.out);
            let o = self.vall(e);
            let sub = std::mem::replace(&mut self.out, saved);
            if !sub.is_empty() {
                for k in 0..ops.len() {
                    if is_var_like(&ops[k].0) {
                        let t = self.tmp(ops[k].1, ops[k].0.clone());
                        ops[k].0 = t;
                    }
                }
            }
            self.out.push_str(&sub);
            let tys = self.vl().flat(&e.ty);
            for (k, x) in o.into_iter().enumerate() {
                let ct = tys.get(k).map(ctype).unwrap_or("i64");
                ops.push((x, ct));
            }
        }
        ops.into_iter().map(|(o, _)| o).collect()
    }

    /// Leaves `off .. off + n` of value-typed `e`, as C operands.
    pub(super) fn vread(&mut self, e: &TExpr, off: usize, n: usize) -> Vec<String> {
        let vl = self.vl();
        let leaves = vl.flat(&e.ty);
        if leaves.len() < off + n {
            let _ = self.expr_word(e);
            return vec!["0".to_string(); n];
        }
        match &e.kind {
            TK::Var(id) => (off..off + n).map(|k| format!("v{id}_{k}")).collect(),
            TK::Global(g) => (off..off + n).map(|k| self.tmp(ctype(&leaves[k]), format!("ffglobal_{g}_{k}"))).collect(),
            TK::Field(o, idx) if vl.is_value(&o.ty) => {
                let (s, _) = vl.field(&o.ty, *idx);
                self.vread(o, s + off, n)
            }
            TK::Field(o, idx) if vl.has_inline(&o.ty) => {
                let p = self.val(o);
                let slot = vl.slot(&o.ty, *idx);
                (off..off + n)
                    .map(|k| {
                        let ld = self.load_slot(&leaves[k], &p, 8 * (slot + k) as i64);
                        self.tmp(ctype(&leaves[k]), ld)
                    })
                    .collect()
            }
            TK::Index(a, i) if matches!(&a.ty, Ty::Array(_)) => {
                let (i, checked) = unwrap_in_bounds(i);
                let o = self.vals(&[a, i]);
                if checked {
                    self.line(format!("ff_chk({}, {}, {});", o[0], o[1], e.line));
                }
                let addr = self.tmp("i64", format!("{} + {} * {}", o[0], o[1], vl.elem_size(&e.ty)));
                (off..off + n)
                    .map(|k| {
                        let ld = self.load_slot(&leaves[k], &addr, 8 + 8 * k as i64);
                        self.tmp(ctype(&leaves[k]), ld)
                    })
                    .collect()
            }
            TK::Intr(Intr::ListGet, args) if vl.flat_list(&e.ty) => {
                let (i, checked) = unwrap_in_bounds(&args[1]);
                let o = self.vals(&[&args[0], i]);
                if checked {
                    self.line(format!("ff_chk({}, {}, {});", o[0], o[1], e.line));
                }
                let addr = self.tmp("i64", format!("LDI({}, 16) + {} * {}", o[0], o[1], vl.elem_size(&e.ty)));
                (off..off + n)
                    .map(|k| {
                        let ld = self.load_slot(&leaves[k], &addr, 8 * k as i64);
                        self.tmp(ctype(&leaves[k]), ld)
                    })
                    .collect()
            }
            TK::StructNew(fs) => {
                let refs: Vec<&TExpr> = fs.iter().collect();
                let all = self.flat_vals(&refs);
                all[off..off + n].to_vec()
            }
            TK::Call(..) | TK::CallClosure(..) | TK::CallVirtual { .. } => {
                let r = self.call_vals(e);
                if r.len() < off + n {
                    return vec!["0".to_string(); n];
                }
                r[off..off + n].to_vec()
            }
            TK::Block(stmts, v) => {
                self.stmts(stmts);
                self.vread(v, off, n)
            }
            TK::If(c, a, b) => {
                let cv = self.val(c);
                let res: Vec<String> = (off..off + n).map(|k| self.tmp(ctype(&leaves[k]), dummy(&leaves[k]))).collect();
                self.line(format!("if ({cv}) {{"));
                for (k, br) in [a, b].into_iter().enumerate() {
                    if k == 1 {
                        self.line("} else {");
                    }
                    if vl.is_value(&br.ty) {
                        let vs = self.vread(br, off, n);
                        for (r, v) in res.iter().zip(vs) {
                            self.line(format!("{r} = {v};"));
                        }
                    } else {
                        let _ = self.expr(br);
                    }
                }
                self.line("}");
                res
            }
            _ => match self.expr_word(e) {
                Some(w) => (off..off + n)
                    .map(|k| {
                        let ld = self.load_slot(&leaves[k], &w, 8 * k as i64);
                        self.tmp(ctype(&leaves[k]), ld)
                    })
                    .collect(),
                None => leaves[off..off + n].iter().map(dummy).collect(),
            },
        }
    }

    /// Store leaves into a place, starting at leaf `off` of the place.
    fn vstore(&mut self, place: &TExpr, off: usize, vs: Vec<String>) {
        let vl = self.vl();
        let leaves = vl.flat(&place.ty);
        match &place.kind {
            TK::Var(id) => self.set_vvar(*id, off, vs),
            TK::Global(g) => {
                for (k, v) in vs.iter().enumerate() {
                    if is_ptr_leaf(&leaves[off + k]) {
                        self.line(format!("FF_WB(&ffglobal_{g}_{});", off + k));
                    }
                    self.line(format!("ffglobal_{g}_{} = {v};", off + k));
                }
            }
            TK::Field(o, idx) if vl.is_value(&o.ty) => {
                let (s, _) = vl.field(&o.ty, *idx);
                self.vstore(o, s + off, vs);
            }
            TK::Field(o, idx) => {
                let p = self.val(o);
                let slot = vl.slot(&o.ty, *idx);
                for (k, v) in vs.iter().enumerate() {
                    self.store_leaf(v, &leaves[off + k], &p, 8 * (slot + off + k) as i64);
                }
            }
            TK::Index(a, i) => {
                let (i, checked) = unwrap_in_bounds(i);
                let o = self.vals(&[a, i]);
                if checked {
                    self.line(format!("ff_chk({}, {}, {});", o[0], o[1], place.line));
                }
                let addr = self.tmp("i64", format!("{} + {} * {}", o[0], o[1], vl.elem_size(&place.ty)));
                for (k, v) in vs.iter().enumerate() {
                    self.store_leaf(v, &leaves[off + k], &addr, 8 + 8 * (off + k) as i64);
                }
            }
            other => unreachable!("value field assignment to a non-place {other:?}"),
        }
    }

    /// The result of a call expression `call` of type `ty`: one temporary per leaf.
    fn call_result(&mut self, call: String, ty: &Ty) -> Vec<String> {
        let vl = self.vl();
        if vl.is_value(ty) {
            let r = self.tmp(&sig_name(vl, ty), call);
            // pointer leaves go through a cast the wasm rewrite recognises as a possible pointer
            return vl
                .flat(ty)
                .iter()
                .enumerate()
                .map(|(j, l)| if is_ptr_leaf(l) { self.tmp("i64", format!("((i64)({r}.a{j}))")) } else { self.tmp(ctype(l), format!("{r}.a{j}")) })
                .collect();
        }
        if has_val(ty) {
            vec![self.tmp(ctype(ty), call)]
        } else {
            self.line(format!("{call};"));
            vec![]
        }
    }

    /// Emit a call; returns every result (one per leaf of a value-typed result).
    pub(super) fn call_vals(&mut self, e: &TExpr) -> Vec<String> {
        let vl = self.vl();
        match &e.kind {
            TK::Call(FnRef::Done(idx), args) => {
                let refs: Vec<&TExpr> = args.iter().collect();
                let ops = self.flat_vals(&refs);
                let ret = self.sh.prog.funcs[*idx].ret.clone();
                let name = self.sh.fnames[*idx].clone();
                let call = format!("{name}({})", self.call_args(&ops));
                self.called = true;
                self.call_result(call, &ret)
            }
            TK::CallClosure(f, args) => {
                let mut refs: Vec<&TExpr> = vec![f];
                refs.extend(args.iter());
                let ops = self.flat_vals(&refs);
                let mut pts = vec!["i64".to_string()];
                for a in args {
                    pts.extend(vl.flat(&a.ty).iter().map(|l| ctype(l).to_string()));
                }
                let ret = ret_ty(vl, &e.ty);
                let call = format!("(({ret}(*)({}))LDI({}, 0))({})", pts.join(", "), ops[0], ops.join(", "));
                self.called = true;
                self.call_result(call, &e.ty)
            }
            TK::CallVirtual { slot, args } => {
                let refs: Vec<&TExpr> = args.iter().collect();
                let ops = self.flat_vals(&refs);
                self.called = true;
                let call = if let Some(f) = self.sh.prog.slot_single[*slot] {
                    let name = self.sh.fnames[f].clone();
                    format!("{name}({})", ops.join(", "))
                } else {
                    let mut pts: Vec<&str> = Vec::new();
                    for a in args {
                        pts.extend(vl.flat(&a.ty).iter().map(ctype));
                    }
                    let ret = ret_ty(vl, &e.ty);
                    let vt = self.tmp("i64", format!("LDI({}, 0)", ops[0]));
                    format!("(({ret}(*)({}))LDI({vt}, {}))({})", pts.join(", "), 8 * (1 + *slot), ops.join(", "))
                };
                self.call_result(call, &e.ty)
            }
            _ => unreachable!("call_vals on a non-call"),
        }
    }

    /// `[a, b, c]` of a value type: elements stored inline.
    pub(super) fn value_arr_lit(&mut self, e: &TExpr, xs: &[TExpr]) -> String {
        let Ty::Array(el) = &e.ty else { unreachable!() };
        let vl = self.vl();
        let arr = self.tmp("i64", format!("firefly_arr_new({}, {}, {})", xs.len(), vl.arr_flags(el), e.line));
        let esz = vl.elem_size(el);
        let leaves = vl.flat(el);
        for (k, x) in xs.iter().enumerate() {
            let vs = self.vall(x);
            for (j, v) in vs.iter().enumerate() {
                self.store_slot(v, &leaves[j], &arr, 8 + esz * k as i64 + 8 * j as i64);
            }
        }
        arr
    }

    /// A (reference) struct holding value-typed fields inline.
    pub(super) fn value_struct_new(&mut self, e: &TExpr, fs: &[TExpr]) -> String {
        let vl = self.vl();
        let p = self.alloc(8 * vl.nslots(&e.ty, fs.len()) as i64);
        for (k, f) in fs.iter().enumerate() {
            let slot = vl.slot(&e.ty, k);
            let leaves = vl.flat(&f.ty);
            let vs = self.vall(f);
            for (j, v) in vs.iter().enumerate() {
                self.store_slot(v, &leaves[j], &p, 8 * (slot + j) as i64);
            }
        }
        p
    }
}
