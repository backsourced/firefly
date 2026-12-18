//! Cranelift code generator: typed tree -> machine code, either in memory (JIT) or as an
//! object file for ahead-of-time linking. Generic over `cranelift_module::Module`.

use crate::ast::BinOp;
use crate::hir::*;
use cranelift_codegen::ir::condcodes::{FloatCC, IntCC};
use cranelift_codegen::ir::{
    types, AbiParam, Block, BlockArg, FuncRef, InstBuilder, MemFlagsData, Signature, TrapCode, Type, UserFuncName, Value,
};
use cranelift_codegen::settings::{self, Configurable};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Variable};
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::{default_libcall_names, DataDescription, DataId, FuncId, Linkage, Module};
use cranelift_object::{ObjectBuilder, ObjectModule};
use firefly_rt::{RtFn, RtTy};
use std::collections::HashMap;

const TRUSTED: MemFlagsData = MemFlagsData::trusted();

fn cl_ty(t: &Ty) -> Option<Type> {
    match t {
        Ty::Void | Ty::Never => None,
        Ty::Float => Some(types::F64),
        Ty::Bool => Some(types::I8),
        _ => Some(types::I64),
    }
}

fn is_ptr(t: &Ty) -> bool {
    !matches!(t, Ty::Int | Ty::Float | Ty::Bool | Ty::Void | Ty::Never)
}

fn make_sig<M: Module>(m: &M, params: &[Ty], ret: &Ty) -> Signature {
    let mut sig = m.make_signature();
    for p in params {
        sig.params.push(AbiParam::new(cl_ty(p).unwrap_or(types::I64)));
    }
    if let Some(r) = cl_ty(ret) {
        sig.returns.push(AbiParam::new(r));
    }
    sig
}

struct RtInfo {
    id: FuncId,
    params: Vec<RtTy>,
    ret: Option<RtTy>,
}

struct Shared {
    rt: HashMap<&'static str, RtInfo>,
    fids: Vec<FuncId>,
    strs: HashMap<String, DataId>,
}

fn compile_all<M: Module>(module: &mut M, prog: &Program, table: &[RtFn]) -> Result<Vec<FuncId>, String> {
    let mut sh = Shared { rt: HashMap::new(), fids: Vec::new(), strs: HashMap::new() };
    for f in table {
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
        sh.rt.insert(f.name, RtInfo { id, params: f.params.clone(), ret: f.ret });
    }
    for (i, f) in prog.funcs.iter().enumerate() {
        let ptys: Vec<Ty> = f.params.iter().map(|&p| f.var_tys[p].clone()).collect();
        let sig = make_sig(module, &ptys, &f.ret);
        let (name, linkage) = if i == prog.main {
            ("firefly_user_main".to_string(), Linkage::Export)
        } else {
            (format!("ff_{i}"), Linkage::Local)
        };
        sh.fids.push(module.declare_function(&name, linkage, &sig).map_err(|e| e.to_string())?);
    }
    let mut ctx = module.make_context();
    let mut fctx = FunctionBuilderContext::new();
    for (i, f) in prog.funcs.iter().enumerate() {
        module.clear_context(&mut ctx);
        let ptys: Vec<Ty> = f.params.iter().map(|&p| f.var_tys[p].clone()).collect();
        ctx.func.signature = make_sig(module, &ptys, &f.ret);
        ctx.func.name = UserFuncName::user(0, sh.fids[i].as_u32());
        {
            let b = FunctionBuilder::new(&mut ctx.func, &mut fctx);
            let mut g = FnGen {
                b,
                module: &mut *module,
                sh: &mut sh,
                vars: Vec::new(),
                var_tys: f.var_tys.clone(),
                ret: f.ret.clone(),
                loops: Vec::new(),
                term: false,
                refs: HashMap::new(),
                nstr: 0,
            };
            g.gen_function(f);
            let cfg = g.module.target_config();
            g.b.seal_all_blocks();
            g.b.finalize(cfg);
        }
        let id = sh.fids[i];
        module
            .define_function(id, &mut ctx)
            .map_err(|e| format!("code generation failed for '{}': {e:?}", f.name))?;
    }
    module.clear_context(&mut ctx);
    Ok(sh.fids)
}

pub fn jit_run(prog: &Program, args: Vec<String>) -> Result<i32, String> {
    let table = firefly_rt::table();
    let mut builder = JITBuilder::with_flags(&[("opt_level", "speed")], default_libcall_names())
        .map_err(|e| format!("cannot configure the JIT: {e}"))?;
    for f in &table {
        builder.symbol(f.name, f.addr as *const u8);
    }
    let mut module = JITModule::new(builder);
    let fids = compile_all(&mut module, prog, &table)?;
    module.finalize_definitions().map_err(|e| e.to_string())?;
    let ptr = module.get_finalized_function(fids[prog.main]);
    firefly_rt::sys::set_args(args);
    let entry: extern "C" fn() = unsafe { std::mem::transmute(ptr) };
    firefly_rt::run_big_stack(entry);
    drop(module);
    Ok(0)
}

pub fn compile_object(prog: &Program) -> Result<Vec<u8>, String> {
    let table = firefly_rt::table();
    let mut flags = settings::builder();
    flags.set("opt_level", "speed").map_err(|e| e.to_string())?;
    flags.set("is_pic", "true").map_err(|e| e.to_string())?;
    let isa = cranelift_native::builder()
        .map_err(|e| e.to_string())?
        .finish(settings::Flags::new(flags))
        .map_err(|e| e.to_string())?;
    let builder = ObjectBuilder::new(isa, "firefly_program", default_libcall_names()).map_err(|e| e.to_string())?;
    let mut module = ObjectModule::new(builder);
    compile_all(&mut module, prog, &table)?;
    let product = module.finish();
    product.emit().map_err(|e| e.to_string())
}

struct FnGen<'a, 'm, M: Module> {
    b: FunctionBuilder<'a>,
    module: &'m mut M,
    sh: &'m mut Shared,
    vars: Vec<Variable>,
    var_tys: Vec<Ty>,
    ret: Ty,
    /// (continue target, break target)
    loops: Vec<(Block, Block)>,
    /// the current block already ends in a terminator
    term: bool,
    refs: HashMap<FuncId, FuncRef>,
    nstr: usize,
}

impl<'a, 'm, M: Module> FnGen<'a, 'm, M> {
    fn gen_function(&mut self, f: &TFunc) {
        let entry = self.b.create_block();
        self.b.append_block_params_for_function_params(entry);
        self.b.switch_to_block(entry);
        for t in &f.var_tys {
            let v = self.b.declare_var(cl_ty(t).unwrap_or(types::I64));
            self.vars.push(v);
        }
        let params: Vec<Value> = self.b.block_params(entry).to_vec();
        for (i, &p) in f.params.iter().enumerate() {
            self.b.def_var(self.vars[p], params[i]);
        }
        self.stmts(&f.body);
        self.open();
        if f.ret == Ty::Void {
            self.b.ins().return_(&[]);
        } else {
            let line = self.iconst(0);
            self.call_rt("firefly_panic_noreturn", &[line]);
            self.b.ins().trap(TrapCode::unwrap_user(1));
        }
        self.term = true;
    }

    // ----------------------------------------------------------- helpers

    /// If the current block is already terminated, continue in a fresh (unreachable) block.
    fn open(&mut self) {
        if self.term {
            let dead = self.b.create_block();
            self.b.switch_to_block(dead);
            self.term = false;
        }
    }

    fn fref(&mut self, id: FuncId) -> FuncRef {
        if let Some(&r) = self.refs.get(&id) {
            return r;
        }
        let r = self.module.declare_func_in_func(id, self.b.func);
        self.refs.insert(id, r);
        r
    }

    fn call_rt(&mut self, name: &str, args: &[Value]) -> Option<Value> {
        let id = self.sh.rt.get(name).unwrap_or_else(|| panic!("missing runtime function {name}")).id;
        let r = self.fref(id);
        let call = self.b.ins().call(r, args);
        self.b.inst_results(call).first().copied()
    }

    fn iconst(&mut self, v: i64) -> Value {
        self.b.ins().iconst(types::I64, v)
    }

    fn dummy(&mut self, t: &Ty) -> Value {
        match cl_ty(t) {
            Some(types::F64) => self.b.ins().f64const(0.0),
            Some(types::I8) => self.b.ins().iconst(types::I8, 0),
            _ => self.iconst(0),
        }
    }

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

    fn str_lit(&mut self, s: &str) -> Value {
        if s.is_empty() {
            return self.iconst(0);
        }
        let id = match self.sh.strs.get(s) {
            Some(&id) => id,
            None => {
                let name = format!("ffstr_{}_{}", self.sh.strs.len(), self.nstr);
                self.nstr += 1;
                let id = self.module.declare_data(&name, Linkage::Local, false, false).expect("declare string data");
                let mut bytes = (s.len() as i64).to_le_bytes().to_vec();
                bytes.extend_from_slice(s.as_bytes());
                let mut desc = DataDescription::new();
                desc.define(bytes.into_boxed_slice());
                desc.set_align(8);
                self.module.define_data(id, &desc).expect("define string data");
                self.sh.strs.insert(s.to_string(), id);
                id
            }
        };
        let gv = self.module.declare_data_in_func(id, self.b.func);
        self.b.ins().symbol_value(types::I64, gv)
    }

    fn load_slot(&mut self, t: &Ty, base: Value, off: i32) -> Value {
        let ty = cl_ty(t).unwrap_or(types::I64);
        self.b.ins().load(ty, TRUSTED, base, off)
    }

    fn store_slot(&mut self, v: Value, t: &Ty, base: Value, off: i32) {
        let v = if *t == Ty::Bool { self.b.ins().uextend(types::I64, v) } else { v };
        self.b.ins().store(TRUSTED, v, base, off);
    }

    fn alloc(&mut self, size: i64, scan: bool) -> Value {
        let s = self.iconst(size.max(8));
        let f = self.iconst(scan as i64);
        self.call_rt("firefly_alloc", &[s, f]).unwrap()
    }

    /// Bounds-check an array index; returns the address of slot `idx` relative to the array
    /// header (the caller adds 8).
    fn arr_addr(&mut self, arr: Value, idx: Value, line: u32) -> Value {
        let len = self.b.ins().load(types::I64, TRUSTED, arr, 0);
        let bad = self.b.ins().icmp(IntCC::UnsignedGreaterThanOrEqual, idx, len);
        let l = self.iconst(line as i64);
        self.fail_if(bad, "firefly_panic_bounds", &[idx, len, l]);
        let off = self.b.ins().ishl_imm_s(idx, 3);
        self.b.ins().iadd(arr, off)
    }

    /// Bounds-check a list index; returns the address of the element.
    fn list_addr(&mut self, l: Value, idx: Value, line: u32) -> Value {
        let len = self.b.ins().load(types::I64, TRUSTED, l, 0);
        let bad = self.b.ins().icmp(IntCC::UnsignedGreaterThanOrEqual, idx, len);
        let ln = self.iconst(line as i64);
        self.fail_if(bad, "firefly_panic_bounds", &[idx, len, ln]);
        let data = self.b.ins().load(types::I64, TRUSTED, l, 16);
        let off = self.b.ins().ishl_imm_s(idx, 3);
        self.b.ins().iadd(data, off)
    }

    fn rt_arg(&mut self, v: Value, ty: &Ty, want: RtTy) -> Value {
        match want {
            RtTy::F64 => v,
            RtTy::I64 => match ty {
                Ty::Float => self.b.ins().bitcast(types::I64, MemFlagsData::new(), v),
                Ty::Bool => self.b.ins().uextend(types::I64, v),
                _ => v,
            },
        }
    }

    fn rt_ret(&mut self, v: Value, ret: RtTy, ty: &Ty) -> Value {
        match ret {
            RtTy::F64 => v,
            RtTy::I64 => match ty {
                Ty::Float => self.b.ins().bitcast(types::F64, MemFlagsData::new(), v),
                Ty::Bool => self.b.ins().icmp_imm_s(IntCC::NotEqual, v, 0),
                _ => v,
            },
        }
    }

    fn binop(&mut self, op: BinOp, ty: &Ty, a: Value, b: Value, line: u32) -> Value {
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
                        let r = self.b.ins().srem(a, safe);
                        let z = self.iconst(0);
                        self.b.ins().select(neg1, z, r)
                    } else {
                        let q = self.b.ins().sdiv(a, safe);
                        let n = self.b.ins().ineg(a);
                        self.b.ins().select(neg1, n, q)
                    }
                }
                Pow => unreachable!("lowered by the checker"),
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
            _ => unreachable!("binary operator on {ty:?}"),
        }
    }

    // -------------------------------------------------------- statements

    fn stmts(&mut self, ss: &[TStmt]) {
        for s in ss {
            self.stmt(s);
        }
    }

    fn val(&mut self, e: &TExpr) -> Value {
        match self.expr(e) {
            Some(v) => v,
            None => {
                self.open();
                self.dummy(&e.ty)
            }
        }
    }

    fn stmt(&mut self, s: &TStmt) {
        self.open();
        match s {
            TStmt::Let(id, init) => {
                let v = match init {
                    Some(e) => self.val(e),
                    None => {
                        let ty = self.var_tys[*id].clone();
                        self.dummy(&ty)
                    }
                };
                self.b.def_var(self.vars[*id], v);
            }
            TStmt::Set(id, e) => {
                let v = self.val(e);
                self.b.def_var(self.vars[*id], v);
            }
            TStmt::SetIndex { arr, idx, op, val, line } => {
                let a = self.val(arr);
                let i = self.val(idx);
                let v = self.val(val);
                let addr = self.arr_addr(a, i, *line);
                let el = match &arr.ty {
                    Ty::Array(t) => (**t).clone(),
                    t => unreachable!("SetIndex on {t:?}"),
                };
                let nv = match op {
                    None => v,
                    Some(bop) => {
                        let old = self.load_slot(&el, addr, 8);
                        self.binop(*bop, &el, old, v, *line)
                    }
                };
                self.store_slot(nv, &el, addr, 8);
            }
            TStmt::SetField { obj, idx, val } => {
                let o = self.val(obj);
                let v = self.val(val);
                self.store_slot(v, &val.ty, o, 8 * *idx as i32);
            }
            TStmt::Expr(e) => {
                self.expr(e);
            }
            TStmt::While(c, body) => {
                let head = self.b.create_block();
                let bb = self.b.create_block();
                let exit = self.b.create_block();
                self.b.ins().jump(head, &[]);
                self.b.switch_to_block(head);
                let cv = self.val(c);
                self.b.ins().brif(cv, bb, &[], exit, &[]);
                self.b.switch_to_block(bb);
                self.loops.push((head, exit));
                self.stmts(body);
                self.loops.pop();
                if !self.term {
                    self.b.ins().jump(head, &[]);
                }
                self.b.switch_to_block(exit);
                self.term = false;
            }
            TStmt::For { var, start, end, inclusive, step, body } => {
                let sv = self.val(start);
                self.b.def_var(self.vars[*var], sv);
                let ev = self.val(end);
                let head = self.b.create_block();
                let bb = self.b.create_block();
                let incr = self.b.create_block();
                let exit = self.b.create_block();
                self.b.ins().jump(head, &[]);
                self.b.switch_to_block(head);
                let cur = self.b.use_var(self.vars[*var]);
                let cc = match (*step > 0, *inclusive) {
                    (true, false) => IntCC::SignedLessThan,
                    (true, true) => IntCC::SignedLessThanOrEqual,
                    (false, false) => IntCC::SignedGreaterThan,
                    (false, true) => IntCC::SignedGreaterThanOrEqual,
                };
                let cond = self.b.ins().icmp(cc, cur, ev);
                self.b.ins().brif(cond, bb, &[], exit, &[]);
                self.b.switch_to_block(bb);
                self.loops.push((incr, exit));
                self.stmts(body);
                self.loops.pop();
                if !self.term {
                    self.b.ins().jump(incr, &[]);
                }
                self.b.switch_to_block(incr);
                self.term = false;
                let cur = self.b.use_var(self.vars[*var]);
                let next = self.b.ins().iadd_imm_s(cur, *step);
                self.b.def_var(self.vars[*var], next);
                self.b.ins().jump(head, &[]);
                self.b.switch_to_block(exit);
                self.term = false;
            }
            TStmt::Break => {
                let (_, brk) = *self.loops.last().expect("break inside loop");
                self.b.ins().jump(brk, &[]);
                self.term = true;
            }
            TStmt::Continue => {
                let (cont, _) = *self.loops.last().expect("continue inside loop");
                self.b.ins().jump(cont, &[]);
                self.term = true;
            }
            TStmt::Return(e) => {
                match e {
                    Some(e) => {
                        let v = self.val(e);
                        self.open();
                        self.b.ins().return_(&[v]);
                    }
                    None => {
                        self.b.ins().return_(&[]);
                    }
                }
                self.term = true;
            }
        }
    }

    // ------------------------------------------------------------ patterns

    fn test(&mut self, cond: Value, fail: Block) {
        let ok = self.b.create_block();
        self.b.ins().brif(cond, ok, &[], fail, &[]);
        self.b.switch_to_block(ok);
    }

    fn pat(&mut self, p: &TPatN, v: Value, fail: Block) {
        match &p.pat {
            TPat::Wild => {}
            TPat::Bind(id) => self.b.def_var(self.vars[*id], v),
            TPat::Int(n) => {
                let c = self.b.ins().icmp_imm_s(IntCC::Equal, v, *n);
                self.test(c, fail);
            }
            TPat::Float(x) => {
                let k = self.b.ins().f64const(*x);
                let c = self.b.ins().fcmp(FloatCC::Equal, v, k);
                self.test(c, fail);
            }
            TPat::Bool(x) => {
                let c = self.b.ins().icmp_imm_s(IntCC::Equal, v, *x as i64);
                self.test(c, fail);
            }
            TPat::Str(s) => {
                let l = self.str_lit(s);
                let r = self.call_rt("firefly_str_eq", &[v, l]).unwrap();
                let c = self.b.ins().icmp_imm_s(IntCC::NotEqual, r, 0);
                self.test(c, fail);
            }
            TPat::Variant { idx, fields } => {
                let tag = self.b.ins().load(types::I64, TRUSTED, v, 0);
                let c = self.b.ins().icmp_imm_s(IntCC::Equal, tag, *idx as i64);
                self.test(c, fail);
                for (j, f) in fields.iter().enumerate() {
                    let fv = self.load_slot(&f.ty, v, 8 * (1 + j as i32));
                    self.pat(f, fv, fail);
                }
            }
            TPat::Tuple(fs) => {
                for (j, f) in fs.iter().enumerate() {
                    let fv = self.load_slot(&f.ty, v, 8 * j as i32);
                    self.pat(f, fv, fail);
                }
            }
        }
    }

    // --------------------------------------------------------- expressions

    fn expr(&mut self, e: &TExpr) -> Option<Value> {
        self.open();
        let line = e.line;
        match &e.kind {
            TK::Int(v) => Some(self.iconst(*v)),
            TK::Float(v) => Some(self.b.ins().f64const(*v)),
            TK::Bool(v) => Some(self.b.ins().iconst(types::I8, *v as i64)),
            TK::Str(s) => Some(self.str_lit(s)),
            TK::Unit => None,
            TK::Var(id) => Some(self.b.use_var(self.vars[*id])),
            TK::Neg(a) => {
                let v = self.val(a);
                Some(if a.ty == Ty::Float { self.b.ins().fneg(v) } else { self.b.ins().ineg(v) })
            }
            TK::Not(a) => {
                let v = self.val(a);
                Some(self.b.ins().icmp_imm_s(IntCC::Equal, v, 0))
            }
            TK::Bin(op, a, b) => {
                let x = self.val(a);
                let y = self.val(b);
                Some(self.binop(*op, &a.ty, x, y, line))
            }
            TK::ArrBin(op, shape, a, b) => {
                let x = self.val(a);
                let y = self.val(b);
                let arr_ty = if *shape == Shape::SA { &b.ty } else { &a.ty };
                let float = matches!(arr_ty, Ty::Array(t) if **t == Ty::Float);
                let sfx = if float { "f" } else { "i" };
                let opc = self.iconst(match op {
                    BinOp::Add => 0,
                    BinOp::Sub => 1,
                    BinOp::Mul => 2,
                    _ => 3,
                });
                let l = self.iconst(line as i64);
                let (name, args) = match shape {
                    Shape::AA => (format!("firefly_arr_aa_{sfx}"), [opc, x, y, l]),
                    Shape::AS => (format!("firefly_arr_as_{sfx}"), [opc, x, y, l]),
                    Shape::SA => (format!("firefly_arr_sa_{sfx}"), [opc, x, y, l]),
                };
                self.call_rt(&name, &args)
            }
            TK::And(l, r) | TK::Or(l, r) => {
                let is_and = matches!(e.kind, TK::And(..));
                let lv = self.val(l);
                let rhs = self.b.create_block();
                let end = self.b.create_block();
                self.b.append_block_param(end, types::I8);
                if is_and {
                    self.b.ins().brif(lv, rhs, &[], end, &[BlockArg::Value(lv)]);
                } else {
                    self.b.ins().brif(lv, end, &[BlockArg::Value(lv)], rhs, &[]);
                }
                self.b.switch_to_block(rhs);
                let rv = self.val(r);
                self.open();
                self.b.ins().jump(end, &[BlockArg::Value(rv)]);
                self.b.switch_to_block(end);
                Some(self.b.block_params(end)[0])
            }
            TK::Call(FnRef::Done(idx), args) => {
                let vals: Vec<Value> = args.iter().map(|a| self.val(a)).collect();
                let r = self.fref(self.sh.fids[*idx]);
                let call = self.b.ins().call(r, &vals);
                self.b.inst_results(call).first().copied()
            }
            TK::Call(FnRef::Pending(..), _) | TK::FuncValue(_) => unreachable!("resolved by the checker"),
            TK::CallClosure(f, args) => {
                let fv = self.val(f);
                let mut vals = vec![fv];
                let mut ptys = vec![Ty::Int];
                for a in args {
                    vals.push(self.val(a));
                    ptys.push(a.ty.clone());
                }
                let sig = make_sig(&*self.module, &ptys, &e.ty);
                let sigref = self.b.import_signature(sig);
                let fptr = self.b.ins().load(types::I64, TRUSTED, fv, 0);
                let call = self.b.ins().call_indirect(sigref, fptr, &vals);
                self.b.inst_results(call).first().copied()
            }
            TK::MakeClosure { func, captures } => {
                let p = self.alloc(8 * (1 + captures.len() as i64), true);
                let fr = self.fref(self.sh.fids[*func]);
                let addr = self.b.ins().func_addr(types::I64, fr);
                self.b.ins().store(TRUSTED, addr, p, 0);
                for (k, c) in captures.iter().enumerate() {
                    let v = self.val(c);
                    self.store_slot(v, &c.ty, p, 8 * (1 + k as i32));
                }
                Some(p)
            }
            TK::Intr(i, args) => self.intr(i, args, e),
            TK::Index(a, i) => {
                let av = self.val(a);
                let iv = self.val(i);
                let addr = self.arr_addr(av, iv, line);
                Some(self.load_slot(&e.ty, addr, 8))
            }
            TK::ArrLit(xs) => {
                let n = self.iconst(xs.len() as i64);
                let flags = self.iconst(matches!(&e.ty, Ty::Array(t) if is_ptr(t)) as i64);
                let l = self.iconst(line as i64);
                let arr = self.call_rt("firefly_arr_new", &[n, flags, l]).unwrap();
                for (k, x) in xs.iter().enumerate() {
                    let v = self.val(x);
                    self.store_slot(v, &x.ty, arr, 8 + 8 * k as i32);
                }
                Some(arr)
            }
            TK::StructNew(fs) | TK::TupleNew(fs) => {
                let p = self.alloc(8 * fs.len() as i64, true);
                for (k, f) in fs.iter().enumerate() {
                    let v = self.val(f);
                    self.store_slot(v, &f.ty, p, 8 * k as i32);
                }
                Some(p)
            }
            TK::EnumNew { variant, fields } => {
                let p = self.alloc(8 * (1 + fields.len() as i64), true);
                let tag = self.iconst(*variant as i64);
                self.b.ins().store(TRUSTED, tag, p, 0);
                for (k, f) in fields.iter().enumerate() {
                    let v = self.val(f);
                    self.store_slot(v, &f.ty, p, 8 * (1 + k as i32));
                }
                Some(p)
            }
            TK::Field(o, idx) => {
                let ov = self.val(o);
                Some(self.load_slot(&e.ty, ov, 8 * *idx as i32))
            }
            TK::Match { scrut, arms } => {
                let sv = self.val(scrut);
                let want = cl_ty(&e.ty);
                let join = self.b.create_block();
                if let Some(t) = want {
                    self.b.append_block_param(join, t);
                }
                for arm in arms {
                    let next = self.b.create_block();
                    self.pat(&arm.pat, sv, next);
                    if let Some(g) = &arm.guard {
                        let gv = self.val(g);
                        self.test(gv, next);
                    }
                    let bv = self.expr(&arm.body);
                    if !self.term {
                        match (want, bv) {
                            (Some(_), Some(v)) => self.b.ins().jump(join, &[BlockArg::Value(v)]),
                            (Some(_), None) => {
                                let d = self.dummy(&e.ty);
                                self.b.ins().jump(join, &[BlockArg::Value(d)])
                            }
                            (None, _) => self.b.ins().jump(join, &[]),
                        };
                    }
                    self.b.switch_to_block(next);
                    self.term = false;
                }
                let l = self.iconst(line as i64);
                self.call_rt("firefly_panic_match", &[l]);
                self.b.ins().trap(TrapCode::unwrap_user(1));
                self.b.switch_to_block(join);
                self.term = false;
                want.map(|_| self.b.block_params(join)[0])
            }
            TK::If(c, a, b) => {
                let cv = self.val(c);
                let tb = self.b.create_block();
                let eb = self.b.create_block();
                let join = self.b.create_block();
                let want = cl_ty(&e.ty);
                if let Some(t) = want {
                    self.b.append_block_param(join, t);
                }
                self.b.ins().brif(cv, tb, &[], eb, &[]);
                for (blk, branch) in [(tb, a), (eb, b)] {
                    self.b.switch_to_block(blk);
                    self.term = false;
                    let v = self.expr(branch);
                    if !self.term {
                        match (want, v) {
                            (Some(_), Some(v)) => self.b.ins().jump(join, &[BlockArg::Value(v)]),
                            (Some(_), None) => {
                                let d = self.dummy(&e.ty);
                                self.b.ins().jump(join, &[BlockArg::Value(d)])
                            }
                            (None, _) => self.b.ins().jump(join, &[]),
                        };
                    }
                }
                self.b.switch_to_block(join);
                self.term = false;
                want.map(|_| self.b.block_params(join)[0])
            }
            TK::Block(stmts, v) => {
                self.stmts(stmts);
                self.expr(v)
            }
            TK::IntToFloat(a) => {
                let v = self.val(a);
                Some(self.b.ins().fcvt_from_sint(types::F64, v))
            }
            TK::FloatToInt(a) => {
                let v = self.val(a);
                Some(self.b.ins().fcvt_to_sint_sat(types::I64, v))
            }
        }
    }

    fn intr(&mut self, i: &Intr, args: &[TExpr], e: &TExpr) -> Option<Value> {
        let line = e.line;
        match i {
            Intr::Print { newline } => {
                for (k, a) in args.iter().enumerate() {
                    let v = self.val(a);
                    if k > 0 {
                        self.call_rt("firefly_print_sp", &[]);
                    }
                    match &a.ty {
                        Ty::Int => self.call_rt("firefly_print_int", &[v]),
                        Ty::Float => self.call_rt("firefly_print_float", &[v]),
                        Ty::Bool => {
                            let w = self.b.ins().uextend(types::I64, v);
                            self.call_rt("firefly_print_bool", &[w])
                        }
                        _ => self.call_rt("firefly_print_str", &[v]),
                    };
                }
                if *newline {
                    self.call_rt("firefly_print_nl", &[]);
                }
                None
            }
            Intr::Rt(name, with_line) => {
                let (params, ret) = {
                    let info = self.sh.rt.get(name).unwrap_or_else(|| panic!("missing runtime function {name}"));
                    (info.params.clone(), info.ret)
                };
                let mut vals = Vec::new();
                for (a, p) in args.iter().zip(&params) {
                    let v = self.val(a);
                    vals.push(self.rt_arg(v, &a.ty, *p));
                }
                if *with_line {
                    vals.push(self.iconst(line as i64));
                }
                let r = self.call_rt(name, &vals)?;
                Some(self.rt_ret(r, ret?, &e.ty))
            }
            Intr::Sqrt | Intr::Floor | Intr::Ceil => {
                let x = self.val(&args[0]);
                Some(match i {
                    Intr::Sqrt => self.b.ins().sqrt(x),
                    Intr::Floor => self.b.ins().floor(x),
                    _ => self.b.ins().ceil(x),
                })
            }
            Intr::Abs => {
                let x = self.val(&args[0]);
                Some(if e.ty == Ty::Float { self.b.ins().fabs(x) } else { self.b.ins().iabs(x) })
            }
            Intr::Min | Intr::Max => {
                let a = self.val(&args[0]);
                let b = self.val(&args[1]);
                Some(match (i, &e.ty) {
                    (Intr::Min, Ty::Int) => self.b.ins().smin(a, b),
                    (Intr::Max, Ty::Int) => self.b.ins().smax(a, b),
                    (Intr::Min, _) => self.b.ins().fmin(a, b),
                    _ => self.b.ins().fmax(a, b),
                })
            }
            Intr::ArrLen | Intr::ListLen => {
                let a = self.val(&args[0]);
                Some(self.b.ins().load(types::I64, TRUSTED, a, 0))
            }
            Intr::StrLen => {
                let a = self.val(&args[0]);
                self.call_rt("firefly_str_len", &[a])
            }
            Intr::ListGet => {
                let l = self.val(&args[0]);
                let ix = self.val(&args[1]);
                let addr = self.list_addr(l, ix, line);
                Some(self.load_slot(&e.ty, addr, 0))
            }
            Intr::ListSet => {
                let l = self.val(&args[0]);
                let ix = self.val(&args[1]);
                let v = self.val(&args[2]);
                let addr = self.list_addr(l, ix, line);
                self.store_slot(v, &args[2].ty, addr, 0);
                None
            }
            Intr::ArrNew => {
                let n = self.val(&args[0]);
                let flags = self.iconst(matches!(&e.ty, Ty::Array(t) if is_ptr(t)) as i64);
                let l = self.iconst(line as i64);
                self.call_rt("firefly_arr_new", &[n, flags, l])
            }
            Intr::ListNew => {
                let flags = self.iconst(matches!(&e.ty, Ty::List(t) if is_ptr(t)) as i64);
                self.call_rt("firefly_list_new", &[flags])
            }
            Intr::MapNew => {
                let (k, v) = match &e.ty {
                    Ty::Map(k, v) => ((**k).clone(), (**v).clone()),
                    t => unreachable!("MapNew of {t:?}"),
                };
                let kind = self.iconst((k == Ty::Str) as i64);
                let kp = self.iconst(is_ptr(&k) as i64);
                let vp = self.iconst(is_ptr(&v) as i64);
                self.call_rt("firefly_map_new", &[kind, kp, vp])
            }
            Intr::EnvLoad(k) => {
                let env = self.val(&args[0]);
                Some(self.load_slot(&e.ty, env, 8 * (1 + *k as i32)))
            }
            Intr::IsNull => {
                let v = self.val(&args[0]);
                Some(self.b.ins().icmp_imm_s(IntCC::Equal, v, 0))
            }
            Intr::Panic => {
                let m = self.val(&args[0]);
                let l = self.iconst(line as i64);
                self.call_rt("firefly_panic", &[m, l]);
                self.b.ins().trap(TrapCode::unwrap_user(1));
                self.term = true;
                None
            }
            Intr::ToStr(_) | Intr::EqOp(_) => unreachable!("lowered by the checker"),
        }
    }
}
