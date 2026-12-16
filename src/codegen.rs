//! Cranelift code generator: typed tree -> native machine code (JIT).

use crate::ast::BinOp;
use crate::check::*;
use crate::runtime::{self, RtTy};
use cranelift_codegen::ir::condcodes::{FloatCC, IntCC};
use cranelift_codegen::ir::{
    types, AbiParam, Block, BlockArg, FuncRef, InstBuilder, MemFlagsData, TrapCode, Type, UserFuncName, Value,
};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Variable};
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::{default_libcall_names, FuncId, Linkage, Module};
use std::collections::HashMap;

fn cl_ty(t: Ty) -> Type {
    match t {
        Ty::Int | Ty::IntArr | Ty::FloatArr => types::I64,
        Ty::Float => types::F64,
        Ty::Bool => types::I8,
        Ty::Void | Ty::Str => unreachable!("no machine type for {:?}", t),
    }
}

pub struct Compiled {
    /// Keeps the generated machine code alive (never read, only held).
    #[allow(dead_code)]
    pub module: JITModule,
    pub main: *const u8,
}

pub fn compile(checked: &Checked) -> Result<Compiled, String> {
    let mut builder = JITBuilder::with_flags(&[("opt_level", "speed")], default_libcall_names())
        .map_err(|e| format!("cannot configure JIT: {e}"))?;
    let rt_table = runtime::table();
    for f in &rt_table {
        builder.symbol(f.name, f.addr);
    }
    let mut module = JITModule::new(builder);

    // runtime imports
    let mut rt: HashMap<&'static str, FuncId> = HashMap::new();
    for f in &rt_table {
        let mut sig = module.make_signature();
        for p in &f.params {
            sig.params.push(AbiParam::new(match p {
                RtTy::I64 => types::I64,
                RtTy::F64 => types::F64,
            }));
        }
        if let Some(r) = &f.ret {
            sig.returns.push(AbiParam::new(match r {
                RtTy::I64 => types::I64,
                RtTy::F64 => types::F64,
            }));
        }
        let id = module.declare_function(f.name, Linkage::Import, &sig).map_err(|e| e.to_string())?;
        rt.insert(f.name, id);
    }

    // user function declarations
    let mut fids = Vec::new();
    for f in &checked.funcs {
        let mut sig = module.make_signature();
        for &p in &f.params {
            sig.params.push(AbiParam::new(cl_ty(f.var_tys[p])));
        }
        if f.ret != Ty::Void {
            sig.returns.push(AbiParam::new(cl_ty(f.ret)));
        }
        let name = format!("firefly_fn_{}", f.name);
        let id = module.declare_function(&name, Linkage::Export, &sig).map_err(|e| e.to_string())?;
        fids.push(id);
    }

    // user function bodies
    let mut ctx = module.make_context();
    let mut fctx = FunctionBuilderContext::new();
    for (i, f) in checked.funcs.iter().enumerate() {
        module.clear_context(&mut ctx);
        let mut sig = module.make_signature();
        for &p in &f.params {
            sig.params.push(AbiParam::new(cl_ty(f.var_tys[p])));
        }
        if f.ret != Ty::Void {
            sig.returns.push(AbiParam::new(cl_ty(f.ret)));
        }
        ctx.func.signature = sig;
        ctx.func.name = UserFuncName::user(0, fids[i].as_u32());
        {
            let b = FunctionBuilder::new(&mut ctx.func, &mut fctx);
            let mut g = FnGen {
                b,
                module: &mut module,
                rt: &rt,
                fids: &fids,
                vars: Vec::new(),
                var_tys: f.var_tys.clone(),
                loops: Vec::new(),
                term: false,
                refs: HashMap::new(),
            };
            g.gen_function(f);
            let cfg = g.module.target_config();
            g.b.seal_all_blocks();
            g.b.finalize(cfg);
        }
        module
            .define_function(fids[i], &mut ctx)
            .map_err(|e| format!("code generation failed for '{}': {e:?}", f.name))?;
    }
    module.clear_context(&mut ctx);
    module.finalize_definitions().map_err(|e| e.to_string())?;
    let main = module.get_finalized_function(fids[checked.main]);
    Ok(Compiled { module, main })
}

struct FnGen<'a, 'm> {
    b: FunctionBuilder<'a>,
    module: &'m mut JITModule,
    rt: &'m HashMap<&'static str, FuncId>,
    fids: &'m [FuncId],
    vars: Vec<Variable>,
    var_tys: Vec<Ty>,
    /// (continue target, break target)
    loops: Vec<(Block, Block)>,
    /// The current block already ends in a terminator.
    term: bool,
    refs: HashMap<FuncId, FuncRef>,
}

const TRUSTED: MemFlagsData = MemFlagsData::trusted();

impl<'a, 'm> FnGen<'a, 'm> {
    fn gen_function(&mut self, f: &TFunc) {
        let entry = self.b.create_block();
        self.b.append_block_params_for_function_params(entry);
        self.b.switch_to_block(entry);
        for &t in &f.var_tys {
            let v = self.b.declare_var(cl_ty(t));
            self.vars.push(v);
        }
        let params: Vec<Value> = self.b.block_params(entry).to_vec();
        for (i, &p) in f.params.iter().enumerate() {
            self.b.def_var(self.vars[p], params[i]);
        }
        self.stmts(&f.body);
        if !self.term {
            if f.ret == Ty::Void {
                self.b.ins().return_(&[]);
            } else {
                let line = self.b.ins().iconst(types::I64, 0);
                self.call_rt("firefly_panic_noreturn", &[line]);
                self.b.ins().trap(TrapCode::unwrap_user(1));
            }
            self.term = true;
        }
    }

    // ----------------------------------------------------------- helpers

    fn fref(&mut self, id: FuncId) -> FuncRef {
        if let Some(&r) = self.refs.get(&id) {
            return r;
        }
        let r = self.module.declare_func_in_func(id, self.b.func);
        self.refs.insert(id, r);
        r
    }

    fn call_rt(&mut self, name: &str, args: &[Value]) -> Option<Value> {
        let id = *self.rt.get(name).unwrap_or_else(|| panic!("missing runtime fn {name}"));
        let r = self.fref(id);
        let call = self.b.ins().call(r, args);
        self.b.inst_results(call).first().copied()
    }

    fn iconst(&mut self, v: i64) -> Value {
        self.b.ins().iconst(types::I64, v)
    }

    /// If `cond` is true, call the runtime failure function `name` and trap.
    fn fail_if(&mut self, cond: Value, name: &str, args: &[Value]) {
        let fail = self.b.create_block();
        let cont = self.b.create_block();
        self.b.set_cold_block(fail);
        self.b.ins().brif(cond, fail, &[], cont, &[]);
        self.b.switch_to_block(fail);
        self.call_rt(name, args);
        self.b.ins().trap(TrapCode::unwrap_user(1));
        self.b.switch_to_block(cont);
    }

    fn zero(&mut self, t: Ty) -> Value {
        match t {
            Ty::Float => self.b.ins().f64const(0.0),
            Ty::Bool => self.b.ins().iconst(types::I8, 0),
            _ => self.iconst(0),
        }
    }

    /// Bounds-check and return the address of element 0 + idx*8 (the caller
    /// loads/stores at offset 8).
    fn elem_addr(&mut self, arr: Value, idx: Value, line: u32) -> Value {
        let len = self.b.ins().load(types::I64, TRUSTED, arr, 0);
        let bad = self.b.ins().icmp(IntCC::UnsignedGreaterThanOrEqual, idx, len);
        let l = self.iconst(line as i64);
        self.fail_if(bad, "firefly_panic_bounds", &[idx, len, l]);
        let off = self.b.ins().ishl_imm_s(idx, 3);
        self.b.ins().iadd(arr, off)
    }

    fn binop(&mut self, op: BinOp, ty: Ty, a: Value, b: Value, line: u32) -> Value {
        use BinOp::*;
        match ty {
            Ty::Int => match op {
                Add => self.b.ins().iadd(a, b),
                Sub => self.b.ins().isub(a, b),
                Mul => self.b.ins().imul(a, b),
                Div | Rem => {
                    let zero = self.b.ins().icmp_imm_s(IntCC::Equal, b, 0);
                    let l = self.iconst(line as i64);
                    self.fail_if(zero, "firefly_panic_div", &[l]);
                    // x / -1 would trap on i64::MIN; compute it via negation instead
                    let neg1 = self.b.ins().icmp_imm_s(IntCC::Equal, b, -1);
                    let one = self.iconst(1);
                    let safe = self.b.ins().select(neg1, one, b);
                    if op == Rem {
                        self.b.ins().srem(a, safe)
                    } else {
                        let q = self.b.ins().sdiv(a, safe);
                        let n = self.b.ins().ineg(a);
                        self.b.ins().select(neg1, n, q)
                    }
                }
                Pow => {
                    let l = self.iconst(line as i64);
                    self.call_rt("firefly_ipow", &[a, b, l]).unwrap()
                }
                Lt => self.b.ins().icmp(IntCC::SignedLessThan, a, b),
                Le => self.b.ins().icmp(IntCC::SignedLessThanOrEqual, a, b),
                Gt => self.b.ins().icmp(IntCC::SignedGreaterThan, a, b),
                Ge => self.b.ins().icmp(IntCC::SignedGreaterThanOrEqual, a, b),
                Eq => self.b.ins().icmp(IntCC::Equal, a, b),
                Ne => self.b.ins().icmp(IntCC::NotEqual, a, b),
                And | Or => unreachable!(),
            },
            Ty::Float => match op {
                Add => self.b.ins().fadd(a, b),
                Sub => self.b.ins().fsub(a, b),
                Mul => self.b.ins().fmul(a, b),
                Div => self.b.ins().fdiv(a, b),
                Rem => self.call_rt("firefly_fmod", &[a, b]).unwrap(),
                Pow => self.call_rt("firefly_pow", &[a, b]).unwrap(),
                Lt => self.b.ins().fcmp(FloatCC::LessThan, a, b),
                Le => self.b.ins().fcmp(FloatCC::LessThanOrEqual, a, b),
                Gt => self.b.ins().fcmp(FloatCC::GreaterThan, a, b),
                Ge => self.b.ins().fcmp(FloatCC::GreaterThanOrEqual, a, b),
                Eq => self.b.ins().fcmp(FloatCC::Equal, a, b),
                Ne => self.b.ins().fcmp(FloatCC::NotEqual, a, b),
                And | Or => unreachable!(),
            },
            Ty::Bool => match op {
                Eq => self.b.ins().icmp(IntCC::Equal, a, b),
                Ne => self.b.ins().icmp(IntCC::NotEqual, a, b),
                _ => unreachable!(),
            },
            _ => unreachable!("binop on {:?}", ty),
        }
    }

    // -------------------------------------------------------- statements

    fn stmts(&mut self, ss: &[TStmt]) {
        for s in ss {
            self.stmt(s);
        }
    }

    fn stmt(&mut self, s: &TStmt) {
        if self.term {
            // unreachable code after return/break/continue: give it its own block
            let dead = self.b.create_block();
            self.b.switch_to_block(dead);
            self.term = false;
        }
        match s {
            TStmt::Let(id, init) => {
                let v = match init {
                    Some(e) => self.expr(e),
                    None => {
                        let ty = self.var_tys[*id];
                        self.zero(ty)
                    }
                };
                self.b.def_var(self.vars[*id], v);
            }
            TStmt::Set(id, e) => {
                let v = self.expr(e);
                self.b.def_var(self.vars[*id], v);
            }
            TStmt::SetIndex { arr, idx, op, val, line } => {
                let a = self.expr(arr);
                let i = self.expr(idx);
                let v = self.expr(val);
                let addr = self.elem_addr(a, i, *line);
                let ety = arr.ty.elem();
                let nv = match op {
                    None => v,
                    Some(bop) => {
                        let old = self.b.ins().load(cl_ty(ety), TRUSTED, addr, 8);
                        self.binop(*bop, ety, old, v, *line)
                    }
                };
                self.b.ins().store(TRUSTED, nv, addr, 8);
            }
            TStmt::Expr(e) => {
                self.expr(e);
            }
            TStmt::If(c, t, e) => {
                let cv = self.expr(c);
                let tb = self.b.create_block();
                let eb = self.b.create_block();
                let end = self.b.create_block();
                self.b.ins().brif(cv, tb, &[], eb, &[]);
                self.b.switch_to_block(tb);
                self.stmts(t);
                if !self.term {
                    self.b.ins().jump(end, &[]);
                }
                self.term = false;
                self.b.switch_to_block(eb);
                self.stmts(e);
                if !self.term {
                    self.b.ins().jump(end, &[]);
                }
                self.b.switch_to_block(end);
                self.term = false;
            }
            TStmt::While(c, body) => {
                let header = self.b.create_block();
                let bb = self.b.create_block();
                let exit = self.b.create_block();
                self.b.ins().jump(header, &[]);
                self.b.switch_to_block(header);
                let cv = self.expr(c);
                self.b.ins().brif(cv, bb, &[], exit, &[]);
                self.b.switch_to_block(bb);
                self.loops.push((header, exit));
                self.stmts(body);
                self.loops.pop();
                if !self.term {
                    self.b.ins().jump(header, &[]);
                }
                self.b.switch_to_block(exit);
                self.term = false;
            }
            TStmt::For { var, start, end, inclusive, step, body } => {
                let counter = self.b.declare_var(types::I64);
                let endv = self.b.declare_var(types::I64);
                let sv = self.expr(start);
                self.b.def_var(counter, sv);
                let ev = self.expr(end);
                self.b.def_var(endv, ev);
                let header = self.b.create_block();
                let bb = self.b.create_block();
                let latch = self.b.create_block();
                let exit = self.b.create_block();
                self.b.ins().jump(header, &[]);
                self.b.switch_to_block(header);
                let cnt = self.b.use_var(counter);
                let en = self.b.use_var(endv);
                let cc = match (*step > 0, *inclusive) {
                    (true, false) => IntCC::SignedLessThan,
                    (true, true) => IntCC::SignedLessThanOrEqual,
                    (false, false) => IntCC::SignedGreaterThan,
                    (false, true) => IntCC::SignedGreaterThanOrEqual,
                };
                let cond = self.b.ins().icmp(cc, cnt, en);
                self.b.ins().brif(cond, bb, &[], exit, &[]);
                self.b.switch_to_block(bb);
                let cur = self.b.use_var(counter);
                self.b.def_var(self.vars[*var], cur);
                self.loops.push((latch, exit));
                self.stmts(body);
                self.loops.pop();
                if !self.term {
                    self.b.ins().jump(latch, &[]);
                }
                self.b.switch_to_block(latch);
                let cnt = self.b.use_var(counter);
                let next = self.b.ins().iadd_imm_s(cnt, *step);
                self.b.def_var(counter, next);
                self.b.ins().jump(header, &[]);
                self.b.switch_to_block(exit);
                self.term = false;
            }
            TStmt::Break => {
                let (_, brk) = *self.loops.last().expect("checked: break inside loop");
                self.b.ins().jump(brk, &[]);
                self.term = true;
            }
            TStmt::Continue => {
                let (cont, _) = *self.loops.last().expect("checked: continue inside loop");
                self.b.ins().jump(cont, &[]);
                self.term = true;
            }
            TStmt::Return(v) => {
                match v {
                    Some(e) => {
                        let x = self.expr(e);
                        self.b.ins().return_(&[x]);
                    }
                    None => {
                        self.b.ins().return_(&[]);
                    }
                }
                self.term = true;
            }
        }
    }

    // -------------------------------------------------------- expressions

    fn expr(&mut self, e: &TExpr) -> Value {
        let line = e.line;
        match &e.kind {
            TK::Int(v) => self.iconst(*v),
            TK::Float(v) => self.b.ins().f64const(*v),
            TK::Bool(v) => self.b.ins().iconst(types::I8, *v as i64),
            TK::Str(_) => unreachable!("strings are only valid inside print"),
            TK::Var(id) => self.b.use_var(self.vars[*id]),
            TK::Neg(x) => {
                let v = self.expr(x);
                if x.ty == Ty::Float { self.b.ins().fneg(v) } else { self.b.ins().ineg(v) }
            }
            TK::Not(x) => {
                let v = self.expr(x);
                self.b.ins().bxor_imm_s(v, 1)
            }
            TK::Bin(op, l, r) => {
                // cheap special cases for x ** small-constant
                if *op == BinOp::Pow && l.ty == Ty::Float {
                    if let TK::Float(c) = r.kind {
                        let x = self.expr(l);
                        if c == 2.0 {
                            return self.b.ins().fmul(x, x);
                        }
                        if c == 3.0 {
                            let sq = self.b.ins().fmul(x, x);
                            return self.b.ins().fmul(sq, x);
                        }
                        if c == 4.0 {
                            let sq = self.b.ins().fmul(x, x);
                            return self.b.ins().fmul(sq, sq);
                        }
                        if c == 0.5 {
                            return self.b.ins().sqrt(x);
                        }
                        let rv = self.b.ins().f64const(c);
                        return self.call_rt("firefly_pow", &[x, rv]).unwrap();
                    }
                }
                let a = self.expr(l);
                let b = self.expr(r);
                self.binop(*op, l.ty, a, b, line)
            }
            TK::ArrBin(op, shape, l, r) => {
                let code = match op {
                    BinOp::Add => 0,
                    BinOp::Sub => 1,
                    BinOp::Mul => 2,
                    BinOp::Div => 3,
                    _ => unreachable!(),
                };
                let opv = self.iconst(code);
                let a = self.expr(l);
                let b = self.expr(r);
                let lv = self.iconst(line as i64);
                let suffix = if e.ty == Ty::FloatArr { "f" } else { "i" };
                let name = match shape {
                    Shape::AA => format!("firefly_arr_aa_{suffix}"),
                    Shape::AS => format!("firefly_arr_as_{suffix}"),
                    Shape::SA => format!("firefly_arr_sa_{suffix}"),
                };
                self.call_rt(&name, &[opv, a, b, lv]).unwrap()
            }
            TK::And(l, r) | TK::Or(l, r) => {
                let is_and = matches!(e.kind, TK::And(..));
                let lv = self.expr(l);
                let rhs = self.b.create_block();
                let end = self.b.create_block();
                self.b.append_block_param(end, types::I8);
                if is_and {
                    self.b.ins().brif(lv, rhs, &[], end, &[BlockArg::Value(lv)]);
                } else {
                    self.b.ins().brif(lv, end, &[BlockArg::Value(lv)], rhs, &[]);
                }
                self.b.switch_to_block(rhs);
                let rv = self.expr(r);
                self.b.ins().jump(end, &[BlockArg::Value(rv)]);
                self.b.switch_to_block(end);
                self.b.block_params(end)[0]
            }
            TK::Call(fid, args) => {
                let vals: Vec<Value> = args.iter().map(|a| self.expr(a)).collect();
                let r = self.fref(self.fids[*fid]);
                let call = self.b.ins().call(r, &vals);
                match self.b.inst_results(call).first() {
                    Some(&v) => v,
                    None => self.iconst(0),
                }
            }
            TK::Index(a, i) => {
                let av = self.expr(a);
                let iv = self.expr(i);
                let addr = self.elem_addr(av, iv, line);
                self.b.ins().load(cl_ty(e.ty), TRUSTED, addr, 8)
            }
            TK::NewArr(n) => {
                let nv = self.expr(n);
                let l = self.iconst(line as i64);
                self.call_rt("firefly_alloc", &[nv, l]).unwrap()
            }
            TK::ArrLit(items) => {
                let n = self.iconst(items.len() as i64);
                let l = self.iconst(line as i64);
                let p = self.call_rt("firefly_alloc", &[n, l]).unwrap();
                for (i, it) in items.iter().enumerate() {
                    let v = self.expr(it);
                    self.b.ins().store(TRUSTED, v, p, 8 + 8 * i as i32);
                }
                p
            }
            TK::IntToFloat(x) => {
                let v = self.expr(x);
                self.b.ins().fcvt_from_sint(types::F64, v)
            }
            TK::FloatToInt(x) => {
                let v = self.expr(x);
                self.b.ins().fcvt_to_sint_sat(types::I64, v)
            }
            TK::Builtin(bi, args) => self.builtin(*bi, args, e),
        }
    }

    fn builtin(&mut self, bi: Bi, args: &[TExpr], e: &TExpr) -> Value {
        let line = e.line;
        match bi {
            Bi::Print => {
                for (i, a) in args.iter().enumerate() {
                    if i > 0 {
                        self.call_rt("firefly_print_sp", &[]);
                    }
                    match (&a.kind, a.ty) {
                        (TK::Str(s), _) => {
                            let leaked: &'static str = Box::leak(s.clone().into_boxed_str());
                            let p = self.iconst(leaked.as_ptr() as i64);
                            let n = self.iconst(leaked.len() as i64);
                            self.call_rt("firefly_print_str", &[p, n]);
                        }
                        (TK::Builtin(Bi::Fmt, fargs), _) => {
                            let x = self.expr(&fargs[0]);
                            let d = self.expr(&fargs[1]);
                            self.call_rt("firefly_print_fmt", &[x, d]);
                        }
                        (_, Ty::Int) => {
                            let v = self.expr(a);
                            self.call_rt("firefly_print_int", &[v]);
                        }
                        (_, Ty::Float) => {
                            let v = self.expr(a);
                            self.call_rt("firefly_print_float", &[v]);
                        }
                        (_, Ty::Bool) => {
                            let v = self.expr(a);
                            let w = self.b.ins().uextend(types::I64, v);
                            self.call_rt("firefly_print_bool", &[w]);
                        }
                        (_, Ty::IntArr) => {
                            let v = self.expr(a);
                            self.call_rt("firefly_print_arr_i", &[v]);
                        }
                        (_, Ty::FloatArr) => {
                            let v = self.expr(a);
                            self.call_rt("firefly_print_arr_f", &[v]);
                        }
                        _ => unreachable!("unprintable type"),
                    }
                }
                self.call_rt("firefly_print_nl", &[]);
                self.iconst(0)
            }
            Bi::Fmt => unreachable!("fmt is only valid inside print"),
            Bi::Sqrt => {
                let x = self.expr(&args[0]);
                self.b.ins().sqrt(x)
            }
            Bi::Floor => {
                let x = self.expr(&args[0]);
                self.b.ins().floor(x)
            }
            Bi::Ceil => {
                let x = self.expr(&args[0]);
                self.b.ins().ceil(x)
            }
            Bi::Abs => {
                let x = self.expr(&args[0]);
                if e.ty == Ty::Float { self.b.ins().fabs(x) } else { self.b.ins().iabs(x) }
            }
            Bi::Min | Bi::Max => {
                let a = self.expr(&args[0]);
                let b = self.expr(&args[1]);
                match (bi, e.ty) {
                    (Bi::Min, Ty::Int) => self.b.ins().smin(a, b),
                    (Bi::Max, Ty::Int) => self.b.ins().smax(a, b),
                    (Bi::Min, _) => self.b.ins().fmin(a, b),
                    _ => self.b.ins().fmax(a, b),
                }
            }
            Bi::Sin | Bi::Cos | Bi::Tan | Bi::Asin | Bi::Acos | Bi::Atan | Bi::Exp | Bi::Ln | Bi::Log10 | Bi::Round => {
                let name = match bi {
                    Bi::Sin => "firefly_sin",
                    Bi::Cos => "firefly_cos",
                    Bi::Tan => "firefly_tan",
                    Bi::Asin => "firefly_asin",
                    Bi::Acos => "firefly_acos",
                    Bi::Atan => "firefly_atan",
                    Bi::Exp => "firefly_exp",
                    Bi::Ln => "firefly_ln",
                    Bi::Log10 => "firefly_log10",
                    _ => "firefly_round",
                };
                let x = self.expr(&args[0]);
                self.call_rt(name, &[x]).unwrap()
            }
            Bi::Pow | Bi::Atan2 => {
                let a = self.expr(&args[0]);
                let b = self.expr(&args[1]);
                self.call_rt(if bi == Bi::Pow { "firefly_pow" } else { "firefly_atan2" }, &[a, b]).unwrap()
            }
            Bi::Len => {
                let a = self.expr(&args[0]);
                self.b.ins().load(types::I64, TRUSTED, a, 0)
            }
            Bi::Sum => {
                let a = self.expr(&args[0]);
                let name = if e.ty == Ty::Float { "firefly_sum_f" } else { "firefly_sum_i" };
                self.call_rt(name, &[a]).unwrap()
            }
            Bi::Dot => {
                let a = self.expr(&args[0]);
                let b = self.expr(&args[1]);
                let l = self.iconst(line as i64);
                let name = if e.ty == Ty::Float { "firefly_dot_f" } else { "firefly_dot_i" };
                self.call_rt(name, &[a, b, l]).unwrap()
            }
            Bi::Copy => {
                let a = self.expr(&args[0]);
                self.call_rt("firefly_copy", &[a]).unwrap()
            }
            Bi::Rand => self.call_rt("firefly_rand", &[]).unwrap(),
            Bi::Clock => self.call_rt("firefly_clock", &[]).unwrap(),
            Bi::Seed => {
                let n = self.expr(&args[0]);
                self.call_rt("firefly_seed", &[n]);
                self.iconst(0)
            }
        }
    }
}
