//! Cranelift: value types (`value struct`, see `vlayout.rs`).
//!
//! A value-typed expression is evaluated to one SSA value per leaf (`vread`); locals are one
//! variable per leaf, so copies are free and Cranelift keeps the fields in registers (scalar
//! replacement). Places (`vstore`) are locals, globals, object fields and array elements.

use super::*;
use crate::vlayout::is_ptr_leaf;

impl<'a, 'm, M: Module> FnGen<'a, 'm, M> {
    /// Statements that involve value types; returns false for everything else.
    pub(super) fn value_stmt(&mut self, s: &TStmt) -> bool {
        match s {
            TStmt::Let(id, init) if self.vvars.contains_key(id) => {
                let vs = match init {
                    Some(e) => self.vall(e),
                    None => {
                        let t = self.var_tys[*id].clone();
                        self.vl.flat(&t).iter().map(|l| self.dummy(l)).collect()
                    }
                };
                self.set_vvar(*id, 0, &vs);
                true
            }
            TStmt::Set(id, e) if self.vvars.contains_key(id) => {
                let vs = self.vall(e);
                self.set_vvar(*id, 0, &vs);
                true
            }
            TStmt::SetGlobal(g, e) if self.vl.is_value(&e.ty) => {
                let vs = self.vall(e);
                let a = self.global_addr(self.sh.globals[*g]);
                let leaves = self.vl.flat(&e.ty);
                for (k, v) in vs.iter().enumerate() {
                    self.store_leaf(*v, &leaves[k], a, 8 * k as i32);
                }
                true
            }
            TStmt::SetIndex { arr, idx, op: None, val, line } if matches!(&arr.ty, Ty::Array(t) if self.vl.is_value(t)) => {
                let Ty::Array(el) = &arr.ty else { unreachable!() };
                let el = (**el).clone();
                let a = self.val(arr);
                let (idx, checked) = unwrap_in_bounds(idx);
                let i = self.val(idx);
                let vs = self.vall(val);
                let addr = self.varr_addr(a, i, *line, &el, checked);
                let leaves = self.vl.flat(&el);
                for (k, v) in vs.iter().enumerate() {
                    self.store_leaf(*v, &leaves[k], addr, 8 + 8 * k as i32);
                }
                true
            }
            TStmt::SetField { obj, idx, val } if self.vl.is_value(&obj.ty) => {
                let vs = self.vall(val);
                let (s, _) = self.vl.field(&obj.ty, *idx);
                self.vstore(obj, s, &vs);
                true
            }
            TStmt::SetField { obj, idx, val } if self.vl.has_inline(&obj.ty) => {
                let o = self.val(obj);
                let vs = self.vall(val);
                let slot = self.vl.slot(&obj.ty, *idx);
                let leaves = self.vl.flat(&val.ty);
                for (k, v) in vs.iter().enumerate() {
                    self.store_leaf(*v, &leaves[k], o, 8 * (slot + k) as i32);
                }
                true
            }
            TStmt::Return(Some(e)) if self.vl.is_value(&e.ty) => {
                let vs = self.vall(e);
                self.open();
                self.return_poll();
                self.b.ins().return_(&vs);
                self.term = true;
                true
            }
            _ => false,
        }
    }

    /// Store one leaf of a value into an existing object, global or array element (with the GC
    /// write barrier for pointer leaves; fresh objects are initialised with `store_slot`).
    fn store_leaf(&mut self, v: Value, leaf: &Ty, base: Value, off: i32) {
        if is_ptr_leaf(leaf) {
            self.barrier_at(base, off);
        }
        self.store_slot(v, leaf, base, off);
    }

    /// Store all leaves of a value of type `t` at an address.
    pub(super) fn store_leaves(&mut self, t: &Ty, vs: &[Value], addr: Value) {
        let leaves = self.vl.flat(t);
        for (k, v) in vs.iter().enumerate() {
            self.store_leaf(*v, &leaves[k], addr, 8 * k as i32);
        }
    }

    fn set_vvar(&mut self, id: usize, off: usize, vs: &[Value]) {
        let vars = self.vvars[&id].clone();
        for (k, v) in vs.iter().enumerate() {
            self.b.def_var(vars[off + k], *v);
        }
    }

    /// Bind value-typed local `id` from a boxed copy (pattern bindings, see vlayout.rs).
    pub(super) fn unbox_into(&mut self, id: usize, w: Value) {
        let t = self.var_tys[id].clone();
        let leaves = self.vl.flat(&t);
        let vs: Vec<Value> = leaves.iter().enumerate().map(|(k, l)| self.load_slot(l, w, 8 * k as i32)).collect();
        self.set_vvar(id, 0, &vs);
    }

    /// A fresh heap copy of a value (its one-word form).
    pub(super) fn boxv(&mut self, t: &Ty, vs: &[Value]) -> Value {
        let leaves = self.vl.flat(t);
        let p = self.alloc(8 * vs.len() as i64, self.vl.has_ptr(t));
        for (k, v) in vs.iter().enumerate() {
            self.store_slot(*v, &leaves[k], p, 8 * k as i32);
        }
        p
    }

    /// Every leaf of an expression (one value for a non-value type).
    pub(super) fn vall(&mut self, e: &TExpr) -> Vec<Value> {
        if self.vl.is_value(&e.ty) {
            let n = self.vl.n(&e.ty);
            self.vread(e, 0, n)
        } else {
            vec![self.val(e)]
        }
    }

    /// Leaves `off .. off + n` of value-typed `e`.
    pub(super) fn vread(&mut self, e: &TExpr, off: usize, n: usize) -> Vec<Value> {
        self.open();
        let leaves = self.vl.flat(&e.ty);
        if leaves.len() < off + n {
            // a branch of type `never` (return, panic, ...) inside a value-typed expression
            let _ = self.expr_word(e);
            self.open();
            return (0..n).map(|_| self.iconst(0)).collect();
        }
        match &e.kind {
            TK::Var(id) if self.vvars.contains_key(id) => {
                let vars = self.vvars[id].clone();
                (off..off + n).map(|k| self.b.use_var(vars[k])).collect()
            }
            TK::Global(g) => {
                let a = self.global_addr(self.sh.globals[*g]);
                (off..off + n).map(|k| self.load_slot(&leaves[k], a, 8 * k as i32)).collect()
            }
            TK::Field(o, idx) if self.vl.is_value(&o.ty) => {
                let (s, _) = self.vl.field(&o.ty, *idx);
                self.vread(o, s + off, n)
            }
            TK::Field(o, idx) if self.vl.has_inline(&o.ty) => {
                let p = self.val(o);
                let slot = self.vl.slot(&o.ty, *idx);
                (off..off + n).map(|k| self.load_slot(&leaves[k], p, 8 * (slot + k) as i32)).collect()
            }
            TK::Index(a, i) if matches!(&a.ty, Ty::Array(_)) => {
                let av = self.val(a);
                let (i, checked) = unwrap_in_bounds(i);
                let iv = self.val(i);
                let addr = self.varr_addr(av, iv, e.line, &e.ty, checked);
                (off..off + n).map(|k| self.load_slot(&leaves[k], addr, 8 + 8 * k as i32)).collect()
            }
            TK::Intr(Intr::ListGet, args) if self.vl.flat_list(&e.ty) => {
                let l = self.val(&args[0]);
                let (i, checked) = unwrap_in_bounds(&args[1]);
                let iv = self.val(i);
                let addr = self.list_addr(l, iv, e.line, &e.ty, checked);
                (off..off + n).map(|k| self.load_slot(&leaves[k], addr, 8 * k as i32)).collect()
            }
            TK::StructNew(fs) => {
                let mut all = Vec::new();
                for f in fs {
                    let vs = self.vall(f);
                    all.extend(vs);
                }
                all[off..off + n].to_vec()
            }
            TK::Call(..) | TK::CallClosure(..) | TK::CallVirtual { .. } => {
                let r = self.call_vals(e);
                if r.len() < off + n {
                    self.open();
                    return (0..n).map(|_| self.iconst(0)).collect();
                }
                r[off..off + n].to_vec()
            }
            TK::Block(stmts, v) => {
                self.stmts(stmts);
                self.vread(v, off, n)
            }
            TK::If(c, a, b) => {
                let cv = self.val(c);
                let tb = self.b.create_block();
                let eb = self.b.create_block();
                let join = self.b.create_block();
                for l in &leaves[off..off + n] {
                    self.b.append_block_param(join, cl_ty(l).unwrap_or(types::I64));
                }
                self.b.ins().brif(cv, tb, &[], eb, &[]);
                for (blk, br) in [(tb, a), (eb, b)] {
                    self.b.switch_to_block(blk);
                    self.term = false;
                    let vs = self.vread_branch(br, &leaves, off, n);
                    if !self.term {
                        let args: Vec<BlockArg> = vs.into_iter().map(BlockArg::Value).collect();
                        self.b.ins().jump(join, &args);
                    }
                }
                self.b.switch_to_block(join);
                self.term = false;
                self.b.block_params(join).to_vec()
            }
            _ => match self.expr_word(e) {
                Some(w) => (off..off + n).map(|k| self.load_slot(&leaves[k], w, 8 * k as i32)).collect(),
                None => {
                    self.open();
                    leaves[off..off + n].to_vec().iter().map(|l| self.dummy(l)).collect()
                }
            },
        }
    }

    /// A branch of a value-typed `if`: may have type `never`.
    fn vread_branch(&mut self, br: &TExpr, leaves: &[Ty], off: usize, n: usize) -> Vec<Value> {
        if self.vl.is_value(&br.ty) {
            return self.vread(br, off, n);
        }
        let _ = self.expr(br);
        self.open();
        leaves[off..off + n].to_vec().iter().map(|l| self.dummy(l)).collect()
    }

    /// Store leaves into a place (local, global, object field, array element; through value
    /// fields), starting at leaf `off` of the place.
    fn vstore(&mut self, place: &TExpr, off: usize, vs: &[Value]) {
        let leaves = self.vl.flat(&place.ty);
        match &place.kind {
            TK::Var(id) if self.vvars.contains_key(id) => self.set_vvar(*id, off, vs),
            TK::Global(g) => {
                let a = self.global_addr(self.sh.globals[*g]);
                for (k, v) in vs.iter().enumerate() {
                    self.store_leaf(*v, &leaves[off + k], a, 8 * (off + k) as i32);
                }
            }
            TK::Field(o, idx) if self.vl.is_value(&o.ty) => {
                let (s, _) = self.vl.field(&o.ty, *idx);
                self.vstore(o, s + off, vs);
            }
            TK::Field(o, idx) => {
                let p = self.val(o);
                let slot = self.vl.slot(&o.ty, *idx);
                for (k, v) in vs.iter().enumerate() {
                    self.store_leaf(*v, &leaves[off + k], p, 8 * (slot + off + k) as i32);
                }
            }
            TK::Index(a, i) => {
                let av = self.val(a);
                let (i, checked) = unwrap_in_bounds(i);
                let iv = self.val(i);
                let addr = self.varr_addr(av, iv, place.line, &place.ty, checked);
                for (k, v) in vs.iter().enumerate() {
                    self.store_leaf(*v, &leaves[off + k], addr, 8 + 8 * (off + k) as i32);
                }
            }
            other => unreachable!("value field assignment to a non-place {other:?}"),
        }
    }

    /// Bounds-checked address of element `idx` of an array of value type `el` (the caller adds 8).
    fn varr_addr(&mut self, arr: Value, idx: Value, line: u32, el: &Ty, checked: bool) -> Value {
        if checked && checks_on() {
            let len = self.b.ins().load(types::I64, TRUSTED, arr, 0);
            let bad = self.b.ins().icmp(IntCC::UnsignedGreaterThanOrEqual, idx, len);
            let l = self.iconst(line as i64);
            self.fail_if(bad, "firefly_panic_bounds", &[idx, len, l]);
        }
        let off = self.b.ins().imul_imm_s(idx, self.vl.elem_size(el));
        self.b.ins().iadd(arr, off)
    }

    /// Arguments of a call: value types contribute one argument per leaf.
    fn flat_args(&mut self, args: &[TExpr]) -> (Vec<Value>, Vec<Ty>) {
        let mut vals = Vec::new();
        let mut tys = Vec::new();
        for a in args {
            let vs = self.vall(a);
            vals.extend(vs);
            tys.push(a.ty.clone());
        }
        (vals, tys)
    }

    /// Emit a call; returns every result (one per leaf of a value-typed result).
    pub(super) fn call_vals(&mut self, e: &TExpr) -> Vec<Value> {
        match &e.kind {
            TK::Call(FnRef::Done(idx), args) => {
                let (vals, _) = self.flat_args(args);
                let r = self.fref(self.sh.fids[*idx]);
                let call = self.b.ins().call(r, &vals);
                self.b.inst_results(call).to_vec()
            }
            TK::CallClosure(f, args) => {
                let fv = self.val(f);
                let (rest, tys) = self.flat_args(args);
                let mut vals = vec![fv];
                vals.extend(rest);
                let mut ptys = vec![Ty::Int];
                ptys.extend(tys);
                let sig = make_sig(&*self.module, self.vl, &ptys, &e.ty);
                let sigref = self.b.import_signature(sig);
                let fptr = self.b.ins().load(types::I64, TRUSTED, fv, 0);
                self.called = true;
                let call = self.b.ins().call_indirect(sigref, fptr, &vals);
                self.b.inst_results(call).to_vec()
            }
            TK::CallVirtual { slot, args } => {
                let (vals, ptys) = self.flat_args(args);
                if let Some(f) = self.sh.devirt[*slot] {
                    let r = self.fref(self.sh.fids[f]);
                    let call = self.b.ins().call(r, &vals);
                    return self.b.inst_results(call).to_vec();
                }
                let sig = make_sig(&*self.module, self.vl, &ptys, &e.ty);
                let sigref = self.b.import_signature(sig);
                let vt = self.b.ins().load(types::I64, TRUSTED, vals[0], 0);
                let fptr = self.b.ins().load(types::I64, TRUSTED, vt, 8 * (1 + *slot as i32));
                self.called = true;
                let call = self.b.ins().call_indirect(sigref, fptr, &vals);
                self.b.inst_results(call).to_vec()
            }
            _ => unreachable!("call_vals on a non-call"),
        }
    }

    /// `[a, b, c]` of a value type: elements stored inline.
    pub(super) fn value_arr_lit(&mut self, e: &TExpr, xs: &[TExpr]) -> Value {
        let Ty::Array(el) = &e.ty else { unreachable!() };
        let el = (**el).clone();
        let n = self.iconst(xs.len() as i64);
        let flags = self.iconst(self.vl.arr_flags(&el));
        let l = self.iconst(e.line as i64);
        let arr = self.call_rt("firefly_arr_new", &[n, flags, l]).unwrap();
        let esz = self.vl.elem_size(&el) as i32;
        let leaves = self.vl.flat(&el);
        for (k, x) in xs.iter().enumerate() {
            let vs = self.vall(x);
            for (j, v) in vs.iter().enumerate() {
                self.store_slot(*v, &leaves[j], arr, 8 + esz * k as i32 + 8 * j as i32);
            }
        }
        arr
    }

    /// A (reference) struct holding value-typed fields inline.
    pub(super) fn value_struct_new(&mut self, e: &TExpr, fs: &[TExpr]) -> Value {
        let n = self.vl.nslots(&e.ty, fs.len());
        let p = self.alloc(8 * n as i64, true);
        for (k, f) in fs.iter().enumerate() {
            let slot = self.vl.slot(&e.ty, k);
            let leaves = self.vl.flat(&f.ty);
            let vs = self.vall(f);
            for (j, v) in vs.iter().enumerate() {
                self.store_slot(*v, &leaves[j], p, 8 * (slot + j) as i32);
            }
        }
        p
    }
}
