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

#[path = "codegen_values.rs"]
mod values;

fn cl_ty(t: &Ty) -> Option<Type> {
    match t {
        Ty::Void | Ty::Never => None,
        Ty::Float | Ty::F32 => Some(types::F64),
        Ty::Bool => Some(types::I8),
        _ => Some(types::I64),
    }
}

/// Register type of a C-level extern parameter/result (narrow ints travel normalized in 64 bits).
fn c_abi_ty(t: &Ty) -> Type {
    match t {
        Ty::F32 => types::F32,
        t if t.is_floatlike() => types::F64,
        _ => types::I64,
    }
}

/// An index operand proven in bounds by `bce.rs` (`InBounds`) needs no check: returns the inner
/// expression and whether a check is still required.
fn unwrap_in_bounds(e: &TExpr) -> (&TExpr, bool) {
    match &e.kind {
        TK::InBounds(x) => (x, false),
        _ => (e, true),
    }
}

fn is_ptr(t: &Ty) -> bool {
    !matches!(t, Ty::Int | Ty::Float | Ty::Char | Ty::Sized(_) | Ty::F32 | Ty::Bool | Ty::Void | Ty::Never)
}

/// Value types (see `vlayout.rs`) are passed and returned as one parameter / result per leaf.
fn make_sig<M: Module>(m: &M, vl: &crate::vlayout::Layout, params: &[Ty], ret: &Ty) -> Signature {
    let mut sig = m.make_signature();
    for p in params {
        for l in vl.flat(p) {
            sig.params.push(AbiParam::new(cl_ty(&l).unwrap_or(types::I64)));
        }
    }
    for l in vl.flat(ret) {
        if let Some(r) = cl_ty(&l) {
            sig.returns.push(AbiParam::new(r));
        }
    }
    sig
}

struct RtInfo {
    id: FuncId,
    params: Vec<RtTy>,
    ret: Option<RtTy>,
}

/// When false, array/list bounds checks are not emitted (`firefly build --no-bounds-checks`).
pub static BOUNDS_CHECKS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

fn checks_on() -> bool {
    BOUNDS_CHECKS.load(std::sync::atomic::Ordering::Relaxed)
}

struct Shared {
    rt: HashMap<&'static str, RtInfo>,
    fids: Vec<FuncId>,
    strs: HashMap<String, DataId>,
    /// vtable data object and field count (incl. vtable word) per concrete class type
    classes: HashMap<Ty, (DataId, usize)>,
    globals: Vec<DataId>,
    devirt: Vec<Option<usize>>,
    externs: Vec<FuncId>,
    /// safepoint flag: its address (JIT) or an imported data symbol (object files)
    sp_flag: (usize, Option<DataId>),
    /// register-preserving slow path of a poll (x86-64), else `firefly_safepoint` is called
    sp_stub: Option<FuncId>,
    /// GC write-barrier flag (`firefly_gc_marking`): its address (JIT) or an imported symbol
    wb_flag: (usize, Option<DataId>),
    /// `firefly_win` and `firefly_gc_born`: free objects for code to take (see rt/src/gc.rs)
    windows: [(usize, Option<DataId>); 2],
    /// `firefly_multi`, nonzero once a second thread has started
    multi_flag: (usize, Option<DataId>),
    /// register-preserving barrier slow path (x86-64), else `firefly_gc_wb` is called
    wb_stub: Option<FuncId>,
    /// object files: the stack-trace table the entry point registers (see `define_trace_table`)
    trace_tab: Option<DataId>,
    /// the runtime's flags may be far from the code (src/image.rs)
    far_flags: bool,
    /// first global to register as a collector root (REPL: earlier ones already are)
    roots_from: usize,
}

fn compile_all<M: Module>(module: &mut M, prog: &Program, table: &[RtFn], jit_flag: Option<usize>) -> Result<Vec<FuncId>, String> {
    compile_all_repl(module, prog, table, jit_flag, None)
}

/// `repl`: globals live in caller-provided cells (imported symbols `ffrepl_cell_<k>`), and only
/// globals from index `.0` on are registered as new collector roots.
fn compile_all_repl<M: Module>(module: &mut M, prog: &Program, table: &[RtFn], jit_flag: Option<usize>, repl: Option<usize>) -> Result<Vec<FuncId>, String> {
    let sp_flag = match jit_flag {
        Some(a) => (a, None),
        None => (0, Some(module.declare_data("firefly_safepoint_flag", Linkage::Import, true, false).map_err(|e| e.to_string())?)),
    };
    let wb_flag = match jit_flag {
        Some(_) => (firefly_rt::gc::marking_flag_addr(), None),
        None => (0, Some(module.declare_data("firefly_gc_marking", Linkage::Import, true, false).map_err(|e| e.to_string())?)),
    };
    let multi_flag = match jit_flag {
        Some(_) => (firefly_rt::thread::multi_flag_addr(), None),
        None => (0, Some(module.declare_data("firefly_multi", Linkage::Import, true, false).map_err(|e| e.to_string())?)),
    };
    let mut windows = [(0, None); 2];
    for (w, (name, addr)) in windows.iter_mut().zip(firefly_rt::gc::window_addrs()) {
        *w = match jit_flag {
            Some(_) => (addr, None),
            None => (0, Some(module.declare_data(name, Linkage::Import, true, false).map_err(|e| e.to_string())?)),
        };
    }
    let mut sh = Shared { windows, rt: HashMap::new(), fids: Vec::new(), strs: HashMap::new(), classes: HashMap::new(), globals: Vec::new(), devirt: prog.slot_single.clone(), externs: Vec::new(), sp_flag, sp_stub: None, wb_flag, multi_flag, wb_stub: None, trace_tab: None, far_flags: false, roots_from: repl.unwrap_or(0) };
    TRACE_LINES.with(|t| t.borrow_mut().clear());
    if jit_flag.is_none() && crate::debuginfo::trace_on() {
        sh.trace_tab = Some(module.declare_data("firefly_trace_tab", Linkage::Local, false, false).map_err(|e| e.to_string())?);
    }
    sh.far_flags = FAR_FLAGS.get();
    if let Some((name, _)) = firefly_rt::thread::safepoint_stub() {
        let mut sig = module.make_signature();
        sig.call_conv = cranelift_codegen::isa::CallConv::PreserveAll;
        sh.sp_stub = Some(module.declare_function(name, Linkage::Import, &sig).map_err(|e| e.to_string())?);
    }
    if let Some((name, _)) = firefly_rt::gc::wb_stub() {
        let mut sig = module.make_signature();
        sig.call_conv = cranelift_codegen::isa::CallConv::PreserveAll;
        sig.params.push(AbiParam::new(types::I64));
        sh.wb_stub = Some(module.declare_function(name, Linkage::Import, &sig).map_err(|e| e.to_string())?);
    }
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
    for x in &prog.externs {
        let mut sig = module.make_signature();
        for p in &x.params {
            sig.params.push(AbiParam::new(c_abi_ty(p)));
        }
        if x.ret != Ty::Void {
            sig.returns.push(AbiParam::new(c_abi_ty(&x.ret)));
        }
        let id = module.declare_function(&x.sym, Linkage::Import, &sig).map_err(|e| e.to_string())?;
        sh.externs.push(id);
    }
    let symbols = crate::debuginfo::symbol_names(prog);
    for (i, f) in prog.funcs.iter().enumerate() {
        let ptys: Vec<Ty> = f.params.iter().map(|&p| f.var_tys[p].clone()).collect();
        let sig = make_sig(module, &prog.vl, &ptys, &f.ret);
        let (name, linkage) = if i == prog.main {
            ("firefly_user_main".to_string(), Linkage::Export)
        } else {
            // readable symbol names (debuggers show them): fn_<name>
            (symbols[i].clone(), Linkage::Local)
        };
        sh.fids.push(module.declare_function(&name, linkage, &sig).map_err(|e| e.to_string())?);
    }
    for k in 0..prog.globals.len() {
        if repl.is_some() {
            let id = module.declare_data(&format!("ffrepl_cell_{k}"), Linkage::Import, true, false).map_err(|e| e.to_string())?;
            sh.globals.push(id);
            continue;
        }
        let id = module.declare_data(&format!("ffglobal_{k}"), Linkage::Local, true, false).map_err(|e| e.to_string())?;
        let mut d = DataDescription::new();
        d.define(vec![0u8; 8 * prog.vl.n(&prog.globals[k])].into_boxed_slice());
        d.set_align(8);
        module.define_data(id, &d).map_err(|e| e.to_string())?;
        sh.globals.push(id);
    }
    // vtables: [ids pointer, slot 0, slot 1, ...] and id lists [n, id...]
    for (k, vt) in prog.vtables.iter().enumerate() {
        let ids_id = module.declare_data(&format!("ffids_{k}"), Linkage::Local, false, false).map_err(|e| e.to_string())?;
        let mut bytes = (vt.ids.len() as i64).to_le_bytes().to_vec();
        for i in &vt.ids {
            bytes.extend_from_slice(&i.to_le_bytes());
        }
        let mut d = DataDescription::new();
        d.define(bytes.into_boxed_slice());
        d.set_align(8);
        module.define_data(ids_id, &d).map_err(|e| e.to_string())?;
        let vt_id = module.declare_data(&format!("ffvt_{k}"), Linkage::Local, true, false).map_err(|e| e.to_string())?;
        let mut d = DataDescription::new();
        d.define(vec![0u8; 8 * (1 + vt.slots.len())].into_boxed_slice());
        d.set_align(8);
        let gv = module.declare_data_in_data(ids_id, &mut d);
        d.write_data_addr(0, gv, 0);
        for (s, f) in vt.slots.iter().enumerate() {
            if let Some(f) = f {
                let fr = module.declare_func_in_data(sh.fids[*f], &mut d);
                d.write_function_addr(8 * (1 + s) as u32, fr);
            }
        }
        module.define_data(vt_id, &d).map_err(|e| e.to_string())?;
        let nf = match prog.adts.get(&vt.ty) {
            Some(AdtInfo::Struct { fields, .. }) => prog.vl.nslots(&vt.ty, fields.len()),
            _ => 1,
        };
        sh.classes.insert(vt.ty.clone(), (vt_id, nf));
    }
    let mut ctx = module.make_context();
    let mut fctx = FunctionBuilderContext::new();
    for (i, f) in prog.funcs.iter().enumerate() {
        module.clear_context(&mut ctx);
        let ptys: Vec<Ty> = f.params.iter().map(|&p| f.var_tys[p].clone()).collect();
        ctx.func.signature = make_sig(module, &prog.vl, &ptys, &f.ret);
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
                called: false,
                cur_line: 0,
                vl: &prog.vl,
                gtys: &prog.globals,
                vvars: HashMap::new(),
            };
            g.gen_function(f, i == prog.main);
            let cfg = g.module.target_config();
            g.b.seal_all_blocks();
            g.b.finalize(cfg);
        }
        let id = sh.fids[i];
        module
            .define_function(id, &mut ctx)
            .map_err(|e| format!("code generation failed for '{}': {e:?}", f.name))?;
        if crate::debuginfo::trace_on() {
            let r = line_ranges(&ctx);
            TRACE_LINES.with(|t| t.borrow_mut().push(r));
        }
    }
    if let Some(tab) = sh.trace_tab {
        define_trace_table(module, prog, &sh.fids, tab)?;
    }
    module.clear_context(&mut ctx);
    Ok(sh.fids)
}

pub fn jit_run(prog: &Program, args: Vec<String>) -> Result<i32, String> {
    no_asm(prog)?;
    let table = firefly_rt::table();
    // the JIT always runs on this machine: tune for its CPU (AVX, BMI, FMA, ... as detected)
    let pic = if cfg!(target_arch = "x86_64") { "true" } else { "false" };
    let isa = target_isa(true, &[("is_pic", pic), ("use_colocated_libcalls", "false")]).map_err(|e| format!("cannot configure the JIT: {e}"))?;
    let mut builder = JITBuilder::with_isa(isa, default_libcall_names());
    builder.symbol_lookup_fn(Box::new(crate::driver::find_c_function));
    for f in &table {
        builder.symbol(f.name, f.addr as *const u8);
    }
    if let Some((name, addr)) = firefly_rt::thread::safepoint_stub() {
        builder.symbol(name, addr as *const u8);
    }
    if let Some((name, addr)) = firefly_rt::gc::wb_stub() {
        builder.symbol(name, addr as *const u8);
    }
    let mut module = JITModule::new(builder);
    let fids = compile_all(&mut module, prog, &table, Some(firefly_rt::thread::safepoint_flag_addr()))?;
    module.finalize_definitions().map_err(|e| e.to_string())?;
    if crate::debuginfo::trace_on() {
        register_jit_traces(&module, prog, &fids);
    }
    let ptr = module.get_finalized_function(fids[prog.main]);
    firefly_rt::sys::set_args(args);
    let entry: extern "C" fn() = unsafe { std::mem::transmute(ptr) };
    firefly_rt::run_big_stack(entry);
    drop(module);
    Ok(0)
}

/// Inline assembly is compiled only by the C backend.
/// REPL: run one input's program in this process. Global `k` lives in the 8-byte cell at
/// `cells[k]` (cells persist across inputs); `new_from` globals are already collector roots.
/// The compiled code is kept alive forever (later inputs may hold its closures and strings).
/// Returns the message of a runtime error, which is caught instead of ending the process.
pub fn jit_run_repl(prog: &Program, cells: &[usize], new_from: usize) -> Result<Option<String>, String> {
    no_asm(prog)?;
    if let Err(e) = crate::driver::jit_load_links(&prog.links) {
        return Err(format!("cannot load a linked library in the REPL: {e}"));
    }
    let table = firefly_rt::table();
    let mut builder = JITBuilder::with_flags(&[("opt_level", "speed"), ("enable_multi_ret_implicit_sret", "true")], default_libcall_names())
        .map_err(|e| format!("cannot configure the JIT: {e}"))?;
    builder.symbol_lookup_fn(Box::new(crate::driver::find_c_function));
    for f in &table {
        builder.symbol(f.name, f.addr as *const u8);
    }
    if let Some((name, addr)) = firefly_rt::thread::safepoint_stub() {
        builder.symbol(name, addr as *const u8);
    }
    if let Some((name, addr)) = firefly_rt::gc::wb_stub() {
        builder.symbol(name, addr as *const u8);
    }
    for (k, &c) in cells.iter().enumerate() {
        builder.symbol(format!("ffrepl_cell_{k}"), c as *const u8);
    }
    let mut module = JITModule::new(builder);
    let fids = compile_all_repl(&mut module, prog, &table, Some(firefly_rt::thread::safepoint_flag_addr()), Some(new_from))?;
    module.finalize_definitions().map_err(|e| e.to_string())?;
    let ptr = module.get_finalized_function(fids[prog.main]);
    std::mem::forget(module);
    REPL_ENTRY.store(ptr as usize, std::sync::atomic::Ordering::SeqCst);
    *REPL_ERR.lock().unwrap_or_else(|e| e.into_inner()) = None;
    firefly_rt::sys::set_args(vec![]);
    firefly_rt::run_big_stack(repl_main);
    Ok(REPL_ERR.lock().unwrap_or_else(|e| e.into_inner()).take())
}

static REPL_ENTRY: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static REPL_ERR: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

extern "C" fn repl_trampoline(_closure: i64) {
    let f: extern "C" fn() = unsafe { std::mem::transmute(REPL_ENTRY.load(std::sync::atomic::Ordering::SeqCst)) };
    f();
}

extern "C" fn repl_main() {
    // a closure object is [code pointer, captures...]
    let clo: Box<usize> = Box::new(repl_trampoline as *const () as usize);
    if firefly_rt::recover::firefly_catch(&*clo as *const usize as i64) != 0 {
        let m = firefly_rt::text::text(firefly_rt::recover::firefly_panic_message()).into_owned();
        *REPL_ERR.lock().unwrap_or_else(|e| e.into_inner()) = Some(m);
    }
}

pub fn no_asm(prog: &Program) -> Result<(), String> {
    if prog.uses_asm {
        return Err("error: this program uses inline assembly (asm/asm_int/asm_float), which only the C backend supports; build with `--backend c` (the default) or use `firefly run`".into());
    }
    if let Some(x) = prog.externs.iter().find(|x| x.variadic) {
        return Err(format!("error: '{}' is a variadic C function (`...`), which only the C backend can call; build with `--backend c` (the default) or use `firefly run`", x.sym));
    }
    Ok(())
}

/// Target ISA for the host architecture, optimising for speed. `native`: use every instruction-set
/// extension this CPU has (like `-march=native`); otherwise the portable baseline of the
/// architecture (x86-64: SSE2), so the executable runs on any machine of that architecture.
fn target_isa(native: bool, extra: &[(&str, &str)]) -> Result<cranelift_codegen::isa::OwnedTargetIsa, String> {
    let mut flags = settings::builder();
    flags.set("opt_level", "speed").map_err(|e| e.to_string())?;
    // value types return one result per leaf: more than fit in registers go through memory
    flags.set("enable_multi_ret_implicit_sret", "true").map_err(|e| e.to_string())?;
    // the IR is generated, not hand-written: skip the verifier pass (compile time only)
    flags.set("enable_verifier", "false").map_err(|e| e.to_string())?;
    // 32-byte function alignment: run times no longer depend on where a function happens to land
    flags.set("log2_min_function_alignment", "5").map_err(|e| e.to_string())?;
    if crate::debuginfo::trace_on() {
        // stack traces walk the frame-pointer chain
        flags.set("preserve_frame_pointers", "true").map_err(|e| e.to_string())?;
    }
    if cfg!(windows) {
        // Windows grows the stack one guard page at a time, so a large frame must touch each page
        flags.set("enable_probestack", "true").map_err(|e| e.to_string())?;
        flags.set("probestack_strategy", "inline").map_err(|e| e.to_string())?;
    }
    for (k, v) in extra {
        flags.set(k, v).map_err(|e| e.to_string())?;
    }
    cranelift_native::builder_with_options(native)
        .map_err(|e| e.to_string())?
        .finish(settings::Flags::new(flags))
        .map_err(|e| e.to_string())
}

/// Object file for `firefly build --backend cranelift` (`native`: `--native`, tune for this CPU).
pub fn compile_object(prog: &Program, native: bool) -> Result<Vec<u8>, String> {
    no_asm(prog)?;
    let table = firefly_rt::table();
    let isa = target_isa(native, &[("is_pic", "true")])?;
    let builder = ObjectBuilder::new(isa, "firefly_program", default_libcall_names()).map_err(|e| e.to_string())?;
    let mut module = ObjectModule::new(builder);
    compile_all(&mut module, prog, &table, None)?;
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
    /// a call to a Firefly (or foreign) function has been emitted: returns from here on poll
    called: bool,
    /// source line of the code being generated (instruction source locations, for traces)
    cur_line: u32,
    /// value-type layouts, global variable types
    vl: &'m crate::vlayout::Layout,
    gtys: &'m [Ty],
    /// one variable per leaf of each value-typed local (see codegen_values.rs)
    vvars: HashMap<usize, Vec<Variable>>,
}

thread_local! {
    /// per compiled function: code size and `(start, end, line)` ranges (see `trace_tables`)
    static TRACE_LINES: std::cell::RefCell<Vec<(u32, Vec<(u32, u32, u32)>)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Source line ranges of a just-compiled function, for stack traces.
fn line_ranges(ctx: &cranelift_codegen::Context) -> (u32, Vec<(u32, u32, u32)>) {
    let Some(cc) = ctx.compiled_code() else { return (0, vec![]) };
    let base = ctx.func.params.base_srcloc();
    let mut v = Vec::new();
    for l in cc.buffer.get_srclocs_sorted() {
        let loc = if l.loc.is_rel() { l.loc.relocate(base) } else { l.loc.as_abs() };
        if !loc.is_default() && loc.bits() != 0 {
            v.push((l.start, l.end, loc.bits()));
        }
    }
    (cc.code_info().total_size, v)
}

thread_local! {
    static FAR_FLAGS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The program for an executable made without a C compiler (see image.rs).
pub fn compile_image(prog: &Program, native: bool) -> Result<Vec<u8>, String> {
    no_asm(prog)?;
    // the same choices as for `firefly run`, but for any processor of this kind
    let pic = if cfg!(target_arch = "x86_64") { "true" } else { "false" };
    let isa = target_isa(native, &[("is_pic", pic), ("use_colocated_libcalls", "false")])?;
    let mut module = crate::image::ImageModule::new(isa, default_libcall_names());
    FAR_FLAGS.set(true);
    let fids = compile_all(&mut module, prog, &firefly_rt::table(), None);
    FAR_FLAGS.set(false);
    module.finish(fids?[prog.main], prog.links.clone())
}

/// Trace table of the program: register it with the runtime (JIT).
fn register_jit_traces(module: &JITModule, prog: &Program, fids: &[FuncId]) {
    firefly_rt::trace::clear_code();
    firefly_rt::trace::register_files(prog.dbg.files.clone());
    TRACE_LINES.with(|t| {
        for (i, (size, lines)) in t.borrow_mut().drain(..).enumerate() {
            let addr = module.get_finalized_function(fids[i]) as usize;
            firefly_rt::trace::register_code(addr, size as usize, &crate::debuginfo::display_name(prog, i), lines);
        }
    });
}

/// Trace table of the program as data in an object file (layout: `firefly_trace_init` in
/// rt/src/trace.rs), registered by the entry point at start-up.
fn define_trace_table<M: Module>(module: &mut M, prog: &Program, fids: &[FuncId], tab: DataId) -> Result<(), String> {
    let e = |e: cranelift_module::ModuleError| e.to_string();
    let cstr = |module: &mut M, name: String, s: &str| -> Result<DataId, String> {
        let id = module.declare_data(&name, Linkage::Local, false, false).map_err(e)?;
        let mut d = DataDescription::new();
        let mut b = s.as_bytes().to_vec();
        b.push(0);
        d.define(b.into_boxed_slice());
        module.define_data(id, &d).map_err(e)?;
        Ok(id)
    };
    let files: Vec<DataId> = prog.dbg.files.iter().enumerate().map(|(k, f)| cstr(module, format!("fftrf_{k}"), f)).collect::<Result<_, _>>()?;
    let fl = module.declare_data("fftr_files", Linkage::Local, false, false).map_err(e)?;
    let mut d = DataDescription::new();
    d.define(vec![0u8; 8 * files.len().max(1)].into_boxed_slice());
    d.set_align(8);
    for (k, f) in files.iter().enumerate() {
        let gv = module.declare_data_in_data(*f, &mut d);
        d.write_data_addr(8 * k as u32, gv, 0);
    }
    module.define_data(fl, &d).map_err(e)?;
    let lines = TRACE_LINES.with(|t| std::mem::take(&mut *t.borrow_mut()));
    let mut words = vec![0u8; 8 * (3 + 5 * lines.len())];
    words[..8].copy_from_slice(&(lines.len() as i64).to_le_bytes());
    words[16..24].copy_from_slice(&(files.len() as i64).to_le_bytes());
    let mut relocs: Vec<(u32, DataId)> = vec![(8, fl)];
    let mut frelocs: Vec<(u32, FuncId)> = Vec::new();
    for (i, (size, ls)) in lines.iter().enumerate() {
        let o = 8 * (3 + 5 * i);
        frelocs.push((o as u32, fids[i]));
        words[o + 8..o + 16].copy_from_slice(&(*size as i64).to_le_bytes());
        relocs.push(((o + 16) as u32, cstr(module, format!("fftrn_{i}"), &crate::debuginfo::display_name(prog, i))?));
        let lt = module.declare_data(&format!("fftrl_{i}"), Linkage::Local, false, false).map_err(e)?;
        let mut ld = DataDescription::new();
        let mut b = Vec::with_capacity(12 * ls.len() + 4);
        for (a, z, l) in ls {
            b.extend_from_slice(&a.to_le_bytes());
            b.extend_from_slice(&z.to_le_bytes());
            b.extend_from_slice(&l.to_le_bytes());
        }
        b.resize(b.len().max(4), 0);
        ld.define(b.into_boxed_slice());
        ld.set_align(4);
        module.define_data(lt, &ld).map_err(e)?;
        relocs.push(((o + 24) as u32, lt));
        words[o + 32..o + 40].copy_from_slice(&(ls.len() as i64).to_le_bytes());
    }
    let mut d = DataDescription::new();
    d.define(words.into_boxed_slice());
    d.set_align(8);
    for (off, id) in relocs {
        let gv = module.declare_data_in_data(id, &mut d);
        d.write_data_addr(off, gv, 0);
    }
    for (off, f) in frelocs {
        let fr = module.declare_func_in_data(f, &mut d);
        d.write_function_addr(off, fr);
    }
    module.define_data(tab, &d).map_err(e)
}

impl<'a, 'm, M: Module> FnGen<'a, 'm, M> {
    fn gen_function(&mut self, f: &TFunc, is_main: bool) {
        let entry = self.b.create_block();
        self.b.append_block_params_for_function_params(entry);
        self.b.switch_to_block(entry);
        for (id, t) in f.var_tys.iter().enumerate() {
            let v = self.b.declare_var(cl_ty(t).unwrap_or(types::I64));
            self.vars.push(v);
            if self.vl.is_value(t) {
                let vs: Vec<Variable> = self.vl.flat(t).iter().map(|l| self.b.declare_var(cl_ty(l).unwrap_or(types::I64))).collect();
                self.vvars.insert(id, vs);
            }
        }
        let params: Vec<Value> = self.b.block_params(entry).to_vec();
        let mut k = 0;
        for &p in f.params.iter() {
            match self.vvars.get(&p).cloned() {
                Some(vs) => {
                    for v in vs {
                        self.b.def_var(v, params[k]);
                        k += 1;
                    }
                }
                None => {
                    self.b.def_var(self.vars[p], params[k]);
                    k += 1;
                }
            }
        }
        if let (true, Some(tab)) = (is_main, self.sh.trace_tab) {
            let a = self.global_addr(tab);
            self.call_rt("firefly_trace_init", &[a]);
        }
        if is_main {
            // globals may hold heap pointers: tell the collector where they live
            for k in self.sh.roots_from..self.sh.globals.len() {
                let id = self.sh.globals[k];
                let a = self.global_addr(id);
                self.call_rt("firefly_gc_add_root", &[a]);
                for j in 1..self.vl.n(&self.gtys[k]) {
                    let aj = self.b.ins().iadd_imm_s(a, 8 * j as i64);
                    self.call_rt("firefly_gc_add_root", &[aj]);
                }
            }
        }
        self.stmts(&f.body);
        self.open();
        if f.ret == Ty::Void {
            self.return_poll();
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

    fn global_addr(&mut self, id: DataId) -> Value {
        let gv = self.module.declare_data_in_func(id, self.b.func);
        self.b.ins().symbol_value(types::I64, gv)
    }

    /// Safepoint polls sit at loop headers and at the returns of functions that call other
    /// functions (like HotSpot's return polls); returns reached before any call need none.
    /// Every path between two polls is then bounded: straight-line code, plus at most a
    /// stack-depth's worth of calls descending. (Polling at function entry instead costs
    /// up to ~60% in call-heavy code such as `fib` with the C backend.)
    fn return_poll(&mut self) {
        if self.called {
            self.safepoint_poll();
        }
    }

    /// Safepoint poll: one load of the global flag and a branch to a cold block that calls
    /// into the runtime when a collection is pending. An atomic load, so the optimizer never
    /// merges polls.
    fn safepoint_poll(&mut self) {
        if std::env::var_os("FIREFLY_NO_POLL").is_some_and(|v| v == "1") {
            return; // measuring the cost of polls only (see cgen.rs)
        }
        let flag = self.sh.sp_flag;
        let a = self.flag_addr(flag);
        let f = self.b.ins().atomic_load(types::I64, TRUSTED, a);
        let slow = self.b.create_block();
        let cont = self.b.create_block();
        self.b.ins().brif(f, slow, &[], cont, &[]);
        self.b.set_cold_block(slow);
        self.b.switch_to_block(slow);
        match self.sh.sp_stub {
            Some(id) => {
                let r = self.module.declare_func_in_func(id, self.b.func);
                self.b.ins().call(r, &[]);
            }
            None => {
                self.call_rt("firefly_safepoint", &[]);
            }
        }
        self.b.ins().jump(cont, &[]);
        self.b.switch_to_block(cont);
    }

    /// GC write barrier before overwriting the pointer slot at `slot` (a heap object field or
    /// element, or a global): one load of `firefly_gc_marking` and a branch; while incremental
    /// marking runs, a cold call logs the old value (see rt/src/gc.rs).
    fn write_barrier(&mut self, slot: Value) {
        if std::env::var_os("FIREFLY_NO_WB").is_some_and(|v| v == "1") {
            return; // measuring the cost of barriers only: incremental collection is then unsafe
        }
        let flag = self.sh.wb_flag;
        let a = self.flag_addr(flag);
        let f = self.b.ins().atomic_load(types::I64, TRUSTED, a);
        let slow = self.b.create_block();
        let cont = self.b.create_block();
        self.b.ins().brif(f, slow, &[], cont, &[]);
        self.b.set_cold_block(slow);
        self.b.switch_to_block(slow);
        match self.sh.wb_stub {
            Some(id) => {
                let r = self.module.declare_func_in_func(id, self.b.func);
                self.b.ins().call(r, &[slot]);
            }
            None => {
                self.call_rt("firefly_gc_wb", &[slot]);
            }
        }
        self.b.ins().jump(cont, &[]);
        self.b.switch_to_block(cont);
    }

    /// The address of a flag of the runtime.
    fn flag_addr(&mut self, flag: (usize, Option<DataId>)) -> Value {
        let (addr, Some(id)) = flag else { return self.iconst(flag.0 as i64) };
        debug_assert_eq!(addr, 0);
        let gv = self.module.declare_data_in_func(id, self.b.func);
        // the flag lives in the runtime library linked into the same executable
        if let cranelift_codegen::ir::GlobalValueData::Symbol { colocated, .. } = &mut self.b.func.global_values[gv] {
            *colocated = !self.sh.far_flags;
        }
        self.b.ins().symbol_value(types::I64, gv)
    }

    /// The length of a text in bytes (see rt/src/text.rs for how it is stored).
    fn byte_len(&mut self, s: Value) -> Value {
        let [some, cont] = std::array::from_fn(|_| self.b.create_block());
        self.b.append_block_param(cont, types::I64);
        // ("" may be 0, which is then its length too)
        self.b.ins().brif(s, some, &[], cont, &[s.into()]);
        self.b.switch_to_block(some);
        let head = self.b.ins().load(types::I64, TRUSTED, s, 0);
        let len = self.b.ins().band_imm_u(head, 0xffff_ffff_ffff);
        self.b.ins().jump(cont, &[len.into()]);
        self.b.switch_to_block(cont);
        self.b.block_params(cont)[0]
    }

    /// Are two texts the same? Most that are not differ in length, which is seen without a call.
    fn str_eq(&mut self, x: Value, y: Value) -> Value {
        let (n, m) = (self.byte_len(x), self.byte_len(y));
        let [look, cont] = std::array::from_fn(|_| self.b.create_block());
        self.b.append_block_param(cont, types::I64);
        let same = self.b.ins().icmp(IntCC::Equal, n, m);
        let no = self.iconst(0);
        self.b.ins().brif(same, look, &[], cont, &[no.into()]);
        self.b.switch_to_block(look);
        let r = self.call_rt("firefly_str_eq", &[x, y]).expect("a bool");
        self.b.ins().jump(cont, &[r.into()]);
        self.b.switch_to_block(cont);
        self.b.block_params(cont)[0]
    }

    /// `text.byte_at(i)`: read in place, or else the runtime says what is wrong. The arguments are
    /// the text (see rt/src/text.rs for how it is stored), the position and the line.
    fn byte_at(&mut self, args: &[Value]) -> Value {
        let (s, i) = (args[0], args[1]);
        let [some, fast, slow, cont] = std::array::from_fn(|_| self.b.create_block());
        self.b.append_block_param(cont, types::I64);
        self.b.set_cold_block(slow);
        self.b.ins().brif(s, some, &[], slow, &[]);
        self.b.switch_to_block(some);
        let head = self.b.ins().load(types::I64, TRUSTED, s, 0);
        let len = self.b.ins().band_imm_u(head, 0xffff_ffff_ffff);
        let inside = self.b.ins().icmp(IntCC::UnsignedLessThan, i, len);
        self.b.ins().brif(inside, fast, &[], slow, &[]);
        self.b.switch_to_block(fast);
        let at = self.b.ins().iadd(s, i);
        let v = self.b.ins().uload8(types::I64, TRUSTED, at, 8);
        self.b.ins().jump(cont, &[v.into()]);
        self.b.switch_to_block(slow);
        let v = self.call_rt("firefly_str_byte_at", args).expect("a byte");
        self.b.ins().jump(cont, &[v.into()]);
        self.b.switch_to_block(cont);
        self.b.block_params(cont)[0]
    }

    /// `list.push(v)`: in place while there is room and one thread, else in the runtime.
    fn list_push(&mut self, l: Value, v: Value) {
        let n = self.b.ins().load(types::I64, TRUSTED, l, 0);
        let cap = self.b.ins().load(types::I64, TRUSTED, l, 8);
        let flag = self.sh.multi_flag;
        let a = self.flag_addr(flag);
        let multi = self.b.ins().atomic_load(types::I64, TRUSTED, a);
        let full = self.b.ins().icmp(IntCC::SignedGreaterThanOrEqual, n, cap);
        let full = self.b.ins().uextend(types::I64, full);
        let slow_way = self.b.ins().bor(full, multi);
        let (slow, fast, cont) = (self.b.create_block(), self.b.create_block(), self.b.create_block());
        self.b.ins().brif(slow_way, slow, &[], fast, &[]);
        self.b.set_cold_block(slow);
        self.b.switch_to_block(slow);
        self.call_rt("firefly_list_push", &[l, v]);
        self.b.ins().jump(cont, &[]);
        self.b.switch_to_block(fast);
        let d = self.b.ins().load(types::I64, TRUSTED, l, 16);
        let off = self.b.ins().ishl_imm_s(n, 3);
        let slot = self.b.ins().iadd(d, off);
        self.b.ins().store(TRUSTED, v, slot, 0);
        let n1 = self.b.ins().iadd_imm_s(n, 1);
        self.b.ins().store(TRUSTED, n1, l, 0);
        self.b.ins().jump(cont, &[]);
        self.b.switch_to_block(cont);
    }

    /// `write_barrier` for the slot at `base + off`.
    fn barrier_at(&mut self, base: Value, off: i32) {
        let slot = if off == 0 { base } else { self.b.ins().iadd_imm_s(base, off as i64) };
        self.write_barrier(slot);
    }

    fn fref(&mut self, id: FuncId) -> FuncRef {
        self.called = true;
        if let Some(&r) = self.refs.get(&id) {
            return r;
        }
        let r = self.module.declare_func_in_func(id, self.b.func);
        self.refs.insert(id, r);
        r
    }

    fn call_rt(&mut self, name: &str, args: &[Value]) -> Option<Value> {
        let id = self.sh.rt.get(name).unwrap_or_else(|| panic!("missing runtime function {name}")).id;
        let called = self.called; // runtime functions do not count as calls for return polls
        let r = self.fref(id);
        self.called = called;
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

    fn fail_overflow(&mut self, bad: Value, a: Value, b: Value, code: i64, line: u32) {
        let c = self.iconst(code);
        let l = self.iconst(line as i64);
        self.fail_if(bad, "firefly_panic_overflow", &[a, b, c, l]);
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
                let mut bytes = crate::hir::str_header(s).to_le_bytes().to_vec();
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
        let size = size.max(8);
        let (s, f) = (self.iconst(size), self.iconst(scan as i64));
        let Some((at, room)) = firefly_rt::gc::window_for(size as usize).filter(|w| w.1 <= 128) else {
            return self.call_rt("firefly_alloc", &[s, f]).unwrap();
        };
        // the next object of the window, unless that is empty (see `Win` in rt/src/gc.rs)
        let [win, born] = self.sh.windows;
        let win = self.flag_addr(win);
        let at = at as i32;
        let p = self.b.ins().load(types::I64, TRUSTED, win, at);
        let end = self.b.ins().load(types::I64, TRUSTED, win, at + 8);
        let empty = self.b.ins().icmp(IntCC::Equal, p, end);
        let (slow, fast, cont) = (self.b.create_block(), self.b.create_block(), self.b.create_block());
        self.b.append_block_param(cont, types::I64);
        self.b.ins().brif(empty, slow, &[], fast, &[]);
        self.b.set_cold_block(slow);
        self.b.switch_to_block(slow);
        let r = self.call_rt("firefly_alloc", &[s, f]).unwrap();
        self.b.ins().jump(cont, &[BlockArg::Value(r)]);
        self.b.switch_to_block(fast);
        let state = self.b.ins().load(types::I64, TRUSTED, win, at + 16);
        let next = self.b.ins().iadd_imm_s(p, room as i64);
        self.b.ins().store(TRUSTED, next, win, at);
        let next = self.b.ins().iadd_imm_s(state, 1);
        self.b.ins().store(TRUSTED, next, win, at + 16);
        let born = self.flag_addr(born);
        let born = self.b.ins().load(types::I64, TRUSTED, born, 0);
        let born = if scan { self.b.ins().bor_imm_s(born, 2) } else { born };
        self.b.ins().istore8(TRUSTED, born, state, 0);
        let zero = self.iconst(0);
        for k in 0..room as i32 / 8 {
            self.b.ins().store(TRUSTED, zero, p, 8 * k);
        }
        self.b.ins().jump(cont, &[BlockArg::Value(p)]);
        self.b.switch_to_block(cont);
        self.b.block_params(cont)[0]
    }

    /// Bounds-check an array index (unless `checked` is false: proven in bounds); returns the
    /// address of element `idx` (of `elem_size(el)` bytes) relative to the array header (the
    /// caller adds 8).
    fn arr_addr(&mut self, arr: Value, idx: Value, line: u32, el: &Ty, checked: bool) -> Value {
        if checked && checks_on() {
            let len = self.b.ins().load(types::I64, TRUSTED, arr, 0);
            let bad = self.b.ins().icmp(IntCC::UnsignedGreaterThanOrEqual, idx, len);
            let l = self.iconst(line as i64);
            self.fail_if(bad, "firefly_panic_bounds", &[idx, len, l]);
        }
        let sh = elem_shift(el);
        let off = if sh == 0 { idx } else { self.b.ins().ishl_imm_s(idx, sh) };
        self.b.ins().iadd(arr, off)
    }

    /// Load an array element of type `el` stored in its compact width (see `hir::elem_size`).
    fn load_elem(&mut self, el: &Ty, addr: Value, off: i32) -> Value {
        let ins = self.b.ins();
        match el {
            Ty::Bool => ins.load(types::I8, TRUSTED, addr, off),
            Ty::Sized(Sk::I8) => ins.sload8(types::I64, TRUSTED, addr, off),
            Ty::Sized(Sk::U8) => ins.uload8(types::I64, TRUSTED, addr, off),
            Ty::Sized(Sk::I16) => ins.sload16(types::I64, TRUSTED, addr, off),
            Ty::Sized(Sk::U16) => ins.uload16(types::I64, TRUSTED, addr, off),
            Ty::Sized(Sk::I32) => ins.sload32(TRUSTED, addr, off),
            Ty::Sized(Sk::U32) | Ty::Char => ins.uload32(TRUSTED, addr, off),
            Ty::F32 => {
                let x = ins.load(types::F32, TRUSTED, addr, off);
                self.b.ins().fpromote(types::F64, x)
            }
            _ => self.load_slot(el, addr, off),
        }
    }

    /// Store an array element of type `el` in its compact width.
    fn store_elem(&mut self, v: Value, el: &Ty, addr: Value, off: i32) {
        match elem_size(el) {
            1 if *el == Ty::Bool => {
                self.b.ins().store(TRUSTED, v, addr, off);
            }
            1 => {
                self.b.ins().istore8(TRUSTED, v, addr, off);
            }
            2 => {
                self.b.ins().istore16(TRUSTED, v, addr, off);
            }
            4 if *el == Ty::F32 => {
                let x = self.b.ins().fdemote(types::F32, v);
                self.b.ins().store(TRUSTED, x, addr, off);
            }
            4 => {
                self.b.ins().istore32(TRUSTED, v, addr, off);
            }
            _ => self.store_slot(v, el, addr, off),
        }
    }

    /// `list.push(v)` of a value with several fields: like `list_push`, field by field.
    fn list_push_value(&mut self, l: Value, el: &Ty, vs: &[Value]) {
        let n = self.b.ins().load(types::I64, TRUSTED, l, 0);
        let cap = self.b.ins().load(types::I64, TRUSTED, l, 8);
        let flag = self.sh.multi_flag;
        let a = self.flag_addr(flag);
        let multi = self.b.ins().atomic_load(types::I64, TRUSTED, a);
        let full = self.b.ins().icmp(IntCC::SignedGreaterThanOrEqual, n, cap);
        let full = self.b.ins().uextend(types::I64, full);
        let slow_way = self.b.ins().bor(full, multi);
        let (slow, fast, cont) = (self.b.create_block(), self.b.create_block(), self.b.create_block());
        self.b.ins().brif(slow_way, slow, &[], fast, &[]);
        self.b.set_cold_block(slow);
        self.b.switch_to_block(slow);
        let v = self.boxv(el, vs);
        self.call_rt("firefly_list_push", &[l, v]);
        self.b.ins().jump(cont, &[]);
        self.b.switch_to_block(fast);
        let slot = self.list_addr(l, n, 0, el, false);
        let leaves = self.vl.flat(el);
        for (k, v) in vs.iter().enumerate() {
            self.store_slot(*v, &leaves[k], slot, 8 * k as i32);
        }
        let n1 = self.b.ins().iadd_imm_s(n, 1);
        self.b.ins().store(TRUSTED, n1, l, 0);
        self.b.ins().jump(cont, &[]);
        self.b.switch_to_block(cont);
    }

    /// Bounds-check a list index; returns the address of the element, which is of type `el`.
    fn list_addr(&mut self, l: Value, idx: Value, line: u32, el: &Ty, checked: bool) -> Value {
        if checked && checks_on() {
            let len = self.b.ins().load(types::I64, TRUSTED, l, 0);
            let bad = self.b.ins().icmp(IntCC::UnsignedGreaterThanOrEqual, idx, len);
            let ln = self.iconst(line as i64);
            self.fail_if(bad, "firefly_panic_bounds", &[idx, len, ln]);
        }
        let data = self.b.ins().load(types::I64, TRUSTED, l, 16);
        let off = match self.vl.flat_list(el) {
            true => self.b.ins().imul_imm_s(idx, self.vl.elem_size(el)),
            false => self.b.ins().ishl_imm_s(idx, 3),
        };
        self.b.ins().iadd(data, off)
    }

    fn rt_arg(&mut self, v: Value, ty: &Ty, want: RtTy) -> Value {
        match want {
            RtTy::F64 => v,
            RtTy::I64 => match ty {
                Ty::Float | Ty::F32 => self.b.ins().bitcast(types::I64, MemFlagsData::new(), v),
                Ty::Bool => self.b.ins().uextend(types::I64, v),
                _ => v,
            },
        }
    }

    fn rt_ret(&mut self, v: Value, ret: RtTy, ty: &Ty) -> Value {
        match ret {
            RtTy::F64 => v,
            RtTy::I64 => match ty {
                Ty::Float | Ty::F32 => self.b.ins().bitcast(types::F64, MemFlagsData::new(), v),
                Ty::Bool => self.b.ins().icmp_imm_s(IntCC::NotEqual, v, 0),
                _ => v,
            },
        }
    }

    /// Normalise an i64 to the width/signedness of a sized integer type.
    fn wrap_to(&mut self, ty: &Ty, v: Value) -> Value {
        match ty {
            Ty::Sized(k) => self.wrap_sk(*k, v),
            _ => v,
        }
    }

    fn wrap_sk(&mut self, k: Sk, v: Value) -> Value {
        let b = k.bits();
        if b == 64 {
            v
        } else if k.signed() {
            let l = self.b.ins().ishl_imm_s(v, (64 - b) as i64);
            self.b.ins().sshr_imm_s(l, (64 - b) as i64)
        } else {
            let m = self.iconst((1i64 << b) - 1);
            self.b.ins().band(v, m)
        }
    }

    fn round_f32(&mut self, v: Value) -> Value {
        let d = self.b.ins().fdemote(types::F32, v);
        self.b.ins().fpromote(types::F64, d)
    }

    fn binop(&mut self, op: BinOp, ty: &Ty, a: Value, b: Value, line: u32) -> Value {
        use BinOp::*;
        match ty {
            Ty::Sized(k) if matches!(op, Add | Sub | Mul) || (op == Div && k.signed()) => {
                let code = crate::cgen::overflow_code(op, *k);
                if k.bits() == 64 {
                    if k.signed() {
                        return self.binop(op, &Ty::Int, a, b, line);
                    }
                    let (r, bad) = match op {
                        Add => {
                            let r = self.b.ins().iadd(a, b);
                            (r, self.b.ins().icmp(IntCC::UnsignedLessThan, r, a))
                        }
                        Sub => (self.b.ins().isub(a, b), self.b.ins().icmp(IntCC::UnsignedLessThan, a, b)),
                        _ => {
                            let hi = self.b.ins().umulhi(a, b);
                            (self.b.ins().imul(a, b), self.b.ins().icmp_imm_s(IntCC::NotEqual, hi, 0))
                        }
                    };
                    self.fail_overflow(bad, a, b, code, line);
                    return r;
                }
                let r = match op {
                    Add => self.b.ins().iadd(a, b),
                    Sub => self.b.ins().isub(a, b),
                    Mul => self.b.ins().imul(a, b),
                    _ => self.binop(Div, &Ty::Int, a, b, line),
                };
                let w = self.wrap_to(ty, r);
                let bad = self.b.ins().icmp(IntCC::NotEqual, r, w);
                self.fail_overflow(bad, a, b, code, line);
                w
            }
            Ty::Char | Ty::Sized(_) if ty.is_unsigned() => {
                let r = match op {
                    Add | AddW => self.b.ins().iadd(a, b),
                    Sub | SubW => self.b.ins().isub(a, b),
                    Mul | MulW => self.b.ins().imul(a, b),
                    Div | Rem => {
                        let zero = self.b.ins().icmp_imm_s(IntCC::Equal, b, 0);
                        let l = self.iconst(line as i64);
                        self.fail_if(zero, "firefly_panic_div", &[l]);
                        if op == Rem {
                            self.b.ins().urem(a, b)
                        } else {
                            self.b.ins().udiv(a, b)
                        }
                    }
                    BitAnd => self.b.ins().band(a, b),
                    BitOr => self.b.ins().bor(a, b),
                    BitXor => self.b.ins().bxor(a, b),
                    Shl => {
                        let m = self.b.ins().band_imm_s(b, 63);
                        self.b.ins().ishl(a, m)
                    }
                    Shr => {
                        let m = self.b.ins().band_imm_s(b, 63);
                        self.b.ins().ushr(a, m)
                    }
                    Lt => return self.b.ins().icmp(IntCC::UnsignedLessThan, a, b),
                    Le => return self.b.ins().icmp(IntCC::UnsignedLessThanOrEqual, a, b),
                    Gt => return self.b.ins().icmp(IntCC::UnsignedGreaterThan, a, b),
                    Ge => return self.b.ins().icmp(IntCC::UnsignedGreaterThanOrEqual, a, b),
                    Eq => return self.b.ins().icmp(IntCC::Equal, a, b),
                    Ne => return self.b.ins().icmp(IntCC::NotEqual, a, b),
                    Pow | And | Or => unreachable!(),
                };
                self.wrap_to(ty, r)
            }
            Ty::F32 => {
                let r = match op {
                    Add => self.b.ins().fadd(a, b),
                    Sub => self.b.ins().fsub(a, b),
                    Mul => self.b.ins().fmul(a, b),
                    Div => self.b.ins().fdiv(a, b),
                    Rem => self.call_rt("firefly_fmod", &[a, b]).unwrap(),
                    Pow => self.call_rt("firefly_pow", &[a, b]).unwrap(),
                    Lt => return self.b.ins().fcmp(FloatCC::LessThan, a, b),
                    Le => return self.b.ins().fcmp(FloatCC::LessThanOrEqual, a, b),
                    Gt => return self.b.ins().fcmp(FloatCC::GreaterThan, a, b),
                    Ge => return self.b.ins().fcmp(FloatCC::GreaterThanOrEqual, a, b),
                    Eq => return self.b.ins().fcmp(FloatCC::Equal, a, b),
                    Ne => return self.b.ins().fcmp(FloatCC::NotEqual, a, b),
                    _ => unreachable!(),
                };
                self.round_f32(r)
            }
            Ty::Sized(_) => {
                // signed sized ints: compute in 64 bits (no overflow possible for add/sub/mul of
                // narrow values except via Shl), then wrap
                let r = match op {
                    Add | AddW => self.b.ins().iadd(a, b),
                    Sub | SubW => self.b.ins().isub(a, b),
                    Mul | MulW => self.b.ins().imul(a, b),
                    Div | Rem => {
                        let zero = self.b.ins().icmp_imm_s(IntCC::Equal, b, 0);
                        let l = self.iconst(line as i64);
                        self.fail_if(zero, "firefly_panic_div", &[l]);
                        if op == Rem {
                            self.b.ins().srem(a, b)
                        } else {
                            self.b.ins().sdiv(a, b)
                        }
                    }
                    BitAnd => self.b.ins().band(a, b),
                    BitOr => self.b.ins().bor(a, b),
                    BitXor => self.b.ins().bxor(a, b),
                    Shl => {
                        let m = self.b.ins().band_imm_s(b, 63);
                        self.b.ins().ishl(a, m)
                    }
                    Shr => {
                        let m = self.b.ins().band_imm_s(b, 63);
                        self.b.ins().sshr(a, m)
                    }
                    Lt => return self.b.ins().icmp(IntCC::SignedLessThan, a, b),
                    Le => return self.b.ins().icmp(IntCC::SignedLessThanOrEqual, a, b),
                    Gt => return self.b.ins().icmp(IntCC::SignedGreaterThan, a, b),
                    Ge => return self.b.ins().icmp(IntCC::SignedGreaterThanOrEqual, a, b),
                    Eq => return self.b.ins().icmp(IntCC::Equal, a, b),
                    Ne => return self.b.ins().icmp(IntCC::NotEqual, a, b),
                    Pow | And | Or => unreachable!(),
                };
                self.wrap_to(ty, r)
            }
            Ty::Int => match op {
                AddW => self.b.ins().iadd(a, b),
                SubW => self.b.ins().isub(a, b),
                MulW => self.b.ins().imul(a, b),
                Add => {
                    let (r, bad) = self.b.ins().sadd_overflow(a, b);
                    self.fail_overflow(bad, a, b, 0, line);
                    r
                }
                Sub => {
                    let (r, bad) = self.b.ins().ssub_overflow(a, b);
                    self.fail_overflow(bad, a, b, 1, line);
                    r
                }
                Mul => {
                    let (r, bad) = self.b.ins().smul_overflow(a, b);
                    self.fail_overflow(bad, a, b, 2, line);
                    r
                }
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
                        let least = self.b.ins().icmp_imm_s(IntCC::Equal, a, i64::MIN);
                        let bad = self.b.ins().band(neg1, least);
                        self.fail_overflow(bad, a, b, 3, line);
                        let n = self.b.ins().ineg(a);
                        self.b.ins().select(neg1, n, q)
                    }
                }
                Pow => unreachable!("lowered by the checker"),
                BitAnd => self.b.ins().band(a, b),
                BitOr => self.b.ins().bor(a, b),
                BitXor => self.b.ins().bxor(a, b),
                Shl => self.b.ins().ishl(a, b),
                Shr => self.b.ins().sshr(a, b),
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
                AddW | SubW | MulW | BitAnd | BitOr | BitXor | Shl | Shr => unreachable!(),
                Lt => self.b.ins().fcmp(FloatCC::LessThan, a, b),
                Le => self.b.ins().fcmp(FloatCC::LessThanOrEqual, a, b),
                Gt => self.b.ins().fcmp(FloatCC::GreaterThan, a, b),
                Ge => self.b.ins().fcmp(FloatCC::GreaterThanOrEqual, a, b),
                Eq => self.b.ins().fcmp(FloatCC::Equal, a, b),
                Ne => self.b.ins().fcmp(FloatCC::NotEqual, a, b),
                And | Or => unreachable!(),
            },
            Ty::Bool => match op {
                BitAnd => self.b.ins().band(a, b),
                BitOr => self.b.ins().bor(a, b),
                BitXor => self.b.ins().bxor(a, b),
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
        match crate::cgen::stmt_line(s) {
            Some(l) if l != self.cur_line => {
                let saved = self.cur_line;
                self.set_line(l);
                self.stmt_at(s);
                self.set_line(saved);
            }
            _ => self.stmt_at(s),
        }
    }

    /// Source location of the instructions emitted from here on.
    fn set_line(&mut self, l: u32) {
        self.cur_line = l;
        self.b.set_srcloc(if l == 0 { cranelift_codegen::ir::SourceLoc::default() } else { cranelift_codegen::ir::SourceLoc::new(l) });
    }

    fn stmt_at(&mut self, s: &TStmt) {
        self.open();
        if self.value_stmt(s) {
            return;
        }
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
            TStmt::SetGlobal(g, e) => {
                let v = self.val(e);
                let a = self.global_addr(self.sh.globals[*g]);
                if is_ptr(&e.ty) {
                    self.write_barrier(a);
                }
                self.store_slot(v, &e.ty, a, 0);
            }
            TStmt::SetIndex { arr, idx, op, val, line } => {
                let a = self.val(arr);
                let (idx, checked) = unwrap_in_bounds(idx);
                let i = self.val(idx);
                let v = self.val(val);
                let el = match &arr.ty {
                    Ty::Array(t) => (**t).clone(),
                    t => unreachable!("SetIndex on {t:?}"),
                };
                let addr = self.arr_addr(a, i, *line, &el, checked);
                let nv = match op {
                    None => v,
                    Some(bop) => {
                        let old = self.load_elem(&el, addr, 8);
                        self.binop(*bop, &el, old, v, *line)
                    }
                };
                if is_ptr(&el) {
                    self.barrier_at(addr, 8);
                }
                self.store_elem(nv, &el, addr, 8);
            }
            TStmt::SetField { obj, idx, val } => {
                let o = self.val(obj);
                let v = self.val(val);
                if is_ptr(&val.ty) {
                    self.barrier_at(o, 8 * *idx as i32);
                }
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
                self.safepoint_poll();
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
                self.safepoint_poll();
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
            TStmt::BreakN(n) => {
                let (_, brk) = self.loops[self.loops.len() - 1 - *n];
                self.b.ins().jump(brk, &[]);
                self.term = true;
            }
            TStmt::ContinueN(n) => {
                let (cont, _) = self.loops[self.loops.len() - 1 - *n];
                self.b.ins().jump(cont, &[]);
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
                        self.return_poll();
                        self.b.ins().return_(&[v]);
                    }
                    None => {
                        self.return_poll();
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
            TPat::Bind(id) if self.vvars.contains_key(id) => self.unbox_into(*id, v),
            TPat::Bind(id) => self.b.def_var(self.vars[*id], v),
            TPat::Int(n) => {
                let c = self.b.ins().icmp_imm_s(IntCC::Equal, v, *n);
                self.test(c, fail);
            }
            TPat::Range(lo, hi) => {
                let c1 = self.b.ins().icmp_imm_s(IntCC::SignedGreaterThanOrEqual, v, *lo);
                self.test(c1, fail);
                let c2 = self.b.ins().icmp_imm_s(IntCC::SignedLessThanOrEqual, v, *hi);
                self.test(c2, fail);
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
                let r = self.str_eq(v, l);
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
        if e.line == 0 || e.line == self.cur_line {
            return self.expr_at(e);
        }
        let saved = self.cur_line;
        self.set_line(e.line);
        let r = self.expr_at(e);
        self.set_line(saved);
        r
    }

    fn expr_at(&mut self, e: &TExpr) -> Option<Value> {
        self.open();
        if self.vl.is_value(&e.ty) {
            // a value type wanted as one word: a fresh heap copy (see vlayout.rs)
            let n = self.vl.n(&e.ty);
            let vs = self.vread(e, 0, n);
            return Some(self.boxv(&e.ty, &vs));
        }
        self.expr_word(e)
    }

    /// An expression as one word (value types only reach here from `vread`'s fallback).
    fn expr_word(&mut self, e: &TExpr) -> Option<Value> {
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
                Some(if a.ty.is_floatlike() {
                    self.b.ins().fneg(v)
                } else {
                    let zero = self.iconst(0);
                    self.binop(BinOp::Sub, &a.ty, zero, v, line)
                })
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
            TK::Call(FnRef::Done(_), _) | TK::CallClosure(..) | TK::CallVirtual { .. } => self.call_vals(e).first().copied(),
            TK::Call(FnRef::Pending(..), _) | TK::FuncValue(_) => unreachable!("resolved by the checker"),
            TK::Global(g) => {
                let a = self.global_addr(self.sh.globals[*g]);
                Some(self.load_slot(&e.ty, a, 0))
            }
            TK::ClassAlloc => {
                let (vt_id, nf) = *self.sh.classes.get(&e.ty).expect("class vtable");
                let p = self.alloc(8 * nf as i64, true);
                let gv = self.module.declare_data_in_func(vt_id, self.b.func);
                let addr = self.b.ins().symbol_value(types::I64, gv);
                self.b.ins().store(TRUSTED, addr, p, 0);
                Some(p)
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
                let (i, checked) = unwrap_in_bounds(i);
                let iv = self.val(i);
                let addr = self.arr_addr(av, iv, line, &e.ty, checked);
                Some(self.load_elem(&e.ty, addr, 8))
            }
            TK::ArrLit(xs) if matches!(&e.ty, Ty::Array(t) if self.vl.is_value(t)) => Some(self.value_arr_lit(e, xs)),
            TK::StructNew(fs) if self.vl.has_inline(&e.ty) => Some(self.value_struct_new(e, fs)),
            TK::InBounds(x) => self.expr(x),
            TK::ArrLit(xs) => {
                let n = self.iconst(xs.len() as i64);
                let el = match &e.ty {
                    Ty::Array(t) => (**t).clone(),
                    _ => Ty::Int,
                };
                let flags = self.iconst(arr_flags(&el));
                let l = self.iconst(line as i64);
                let arr = self.call_rt("firefly_arr_new", &[n, flags, l]).unwrap();
                let esz = elem_size(&el) as i32;
                for (k, x) in xs.iter().enumerate() {
                    let v = self.val(x);
                    self.store_elem(v, &el, arr, 8 + esz * k as i32);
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
                if self.vl.is_value(&o.ty) {
                    let (s, _) = self.vl.field(&o.ty, *idx);
                    return self.vread(o, s, 1).first().copied();
                }
                let ov = self.val(o);
                let slot = self.vl.slot(&o.ty, *idx);
                Some(self.load_slot(&e.ty, ov, 8 * slot as i32))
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
            TK::Wrap(a) => {
                let v = self.val(a);
                Some(self.wrap_to(&e.ty, v))
            }
            TK::Conv(a) => {
                let v = self.val(a);
                Some(self.conv(v, &a.ty, &e.ty))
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

    /// numeric conversion `from` -> `to`
    fn conv(&mut self, v: Value, from: &Ty, to: &Ty) -> Value {
        match (from.is_floatlike(), to.is_floatlike()) {
            (false, false) => {
                if *from == Ty::Bool {
                    let w = self.b.ins().uextend(types::I64, v);
                    return self.wrap_to(to, w);
                }
                self.wrap_to(to, v)
            }
            (false, true) => {
                let f = if from.is_unsigned() && matches!(from, Ty::Sized(Sk::U64)) {
                    self.b.ins().fcvt_from_uint(types::F64, v)
                } else {
                    self.b.ins().fcvt_from_sint(types::F64, v)
                };
                if *to == Ty::F32 {
                    self.round_f32(f)
                } else {
                    f
                }
            }
            (true, false) => match to {
                Ty::Sized(Sk::U64) => self.b.ins().fcvt_to_uint_sat(types::I64, v),
                Ty::Sized(k) => {
                    let i = self.b.ins().fcvt_to_sint_sat(types::I64, v);
                    let lo = self.iconst(k.min());
                    let hi = self.iconst(k.max());
                    let a = self.b.ins().smax(i, lo);
                    self.b.ins().smin(a, hi)
                }
                Ty::Char => {
                    let i = self.b.ins().fcvt_to_sint_sat(types::I64, v);
                    let lo = self.iconst(0);
                    let hi = self.iconst(0x10FFFF);
                    let a = self.b.ins().smax(i, lo);
                    self.b.ins().smin(a, hi)
                }
                _ => self.b.ins().fcvt_to_sint_sat(types::I64, v),
            },
            (true, true) => {
                if *to == Ty::F32 && *from != Ty::F32 {
                    self.round_f32(v)
                } else {
                    v
                }
            }
        }
    }

    fn intr(&mut self, i: &Intr, args: &[TExpr], e: &TExpr) -> Option<Value> {
        let line = e.line;
        match i {
            Intr::Print { newline } => {
                // everything is worked out first: a failing argument leaves no half-printed line
                let vs: Vec<Value> = args.iter().map(|a| self.val(a)).collect();
                for (k, (a, v)) in args.iter().zip(vs).enumerate() {
                    if k > 0 {
                        self.call_rt("firefly_print_sp", &[]);
                    }
                    match &a.ty {
                        Ty::Int => self.call_rt("firefly_print_int", &[v]),
                        Ty::Float => self.call_rt("firefly_print_float", &[v]),
                        Ty::F32 => self.call_rt("firefly_print_f32", &[v]),
                        Ty::Char => self.call_rt("firefly_print_char", &[v]),
                        Ty::Sized(Sk::U64) => self.call_rt("firefly_print_uint", &[v]),
                        Ty::Sized(_) => self.call_rt("firefly_print_int", &[v]),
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
            Intr::Asm(_) => unreachable!("inline assembly is rejected before Cranelift code generation"),
            Intr::Extern(xi) => {
                let mut argv: Vec<Value> = args.iter().map(|a| self.val(a)).collect();
                for (k, a) in args.iter().enumerate() {
                    if a.ty == Ty::F32 {
                        argv[k] = self.b.ins().fdemote(types::F32, argv[k]);
                    }
                }
                let id = self.sh.externs[*xi];
                let r = self.fref(id);
                let call = self.b.ins().call(r, &argv);
                let res = self.b.inst_results(call).first().copied();
                match res {
                    Some(v) if e.ty == Ty::F32 => Some(self.b.ins().fpromote(types::F64, v)),
                    r => r,
                }
            }
            Intr::FnAddr(f) => {
                let r = self.fref(self.sh.fids[*f]);
                Some(self.b.ins().func_addr(types::I64, r))
            }
            Intr::Rt("firefly_list_push", _) if self.vl.flat_list(&args[1].ty) => {
                let l = self.val(&args[0]);
                let vs = self.vall(&args[1]);
                self.list_push_value(l, &args[1].ty, &vs);
                None
            }
            Intr::Rt(name, with_line) => {
                let name = &self.vl.list_fn(name, &e.ty);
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
                match *name {
                    "firefly_list_push" => {
                        self.list_push(vals[0], vals[1]);
                        return None;
                    }
                    "firefly_str_byte_at" => return Some(self.byte_at(&vals)),
                    "firefly_str_byte_len" => return Some(self.byte_len(vals[0])),
                    "firefly_str_eq" => return Some(self.str_eq(vals[0], vals[1])),
                    _ => {}
                }
                let r = self.call_rt(name, &vals)?;
                if let Some(flags) = self.vl.boxes_to_values(name, &e.ty) {
                    let flags = self.iconst(flags);
                    return self.call_rt("firefly_list_of_values", &[r, flags]);
                }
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
                Some(if e.ty.is_floatlike() {
                    self.b.ins().fabs(x)
                } else {
                    let r = self.b.ins().iabs(x);
                    self.wrap_to(&e.ty, r)
                })
            }
            Intr::Min | Intr::Max => {
                let a = self.val(&args[0]);
                let b = self.val(&args[1]);
                let t = &e.ty;
                Some(match i {
                    Intr::Min if t.is_floatlike() => self.b.ins().fmin(a, b),
                    Intr::Max if t.is_floatlike() => self.b.ins().fmax(a, b),
                    Intr::Min if t.is_unsigned() => self.b.ins().umin(a, b),
                    Intr::Max if t.is_unsigned() => self.b.ins().umax(a, b),
                    Intr::Min => self.b.ins().smin(a, b),
                    _ => self.b.ins().smax(a, b),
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
                let (i, checked) = unwrap_in_bounds(&args[1]);
                let ix = self.val(i);
                let addr = self.list_addr(l, ix, line, &e.ty, checked);
                Some(self.load_slot(&e.ty, addr, 0))
            }
            Intr::ListSet => {
                let l = self.val(&args[0]);
                let (i, checked) = unwrap_in_bounds(&args[1]);
                let ix = self.val(i);
                let el = &args[2].ty;
                if self.vl.flat_list(el) {
                    let vs = self.vall(&args[2]);
                    let addr = self.list_addr(l, ix, line, el, checked);
                    self.store_leaves(el, &vs, addr);
                    return None;
                }
                let v = self.val(&args[2]);
                let addr = self.list_addr(l, ix, line, el, checked);
                if is_ptr(&args[2].ty) {
                    self.write_barrier(addr);
                }
                self.store_slot(v, &args[2].ty, addr, 0);
                None
            }
            Intr::ArrNew => {
                let n = self.val(&args[0]);
                let flags = self.iconst(match &e.ty {
                    Ty::Array(t) => self.vl.arr_flags(t),
                    _ => 0,
                });
                let l = self.iconst(line as i64);
                self.call_rt("firefly_arr_new", &[n, flags, l])
            }
            Intr::ListNew => {
                let flags = match &e.ty {
                    Ty::List(t) => self.vl.list_flags(t),
                    _ => 0,
                };
                let flags = self.iconst(flags);
                self.call_rt("firefly_list_new", &[flags])
            }
            Intr::MapNew => {
                let (k, v) = match &e.ty {
                    Ty::Map(k, v) => ((**k).clone(), (**v).clone()),
                    t => unreachable!("MapNew of {t:?}"),
                };
                if !args.is_empty() {
                    let (h, eq) = (self.val(&args[0]), self.val(&args[1]));
                    let vp = self.iconst(is_ptr(&v) as i64);
                    return self.call_rt("firefly_map_new_by", &[h, eq, vp]);
                }
                let kind = self.iconst(self.vl.map_kind(&k));
                let kp = self.iconst(is_ptr(&k) as i64);
                let vp = self.iconst(is_ptr(&v) as i64);
                self.call_rt("firefly_map_new", &[kind, kp, vp])
            }
            Intr::EnvLoad(k) => {
                let env = self.val(&args[0]);
                Some(self.load_slot(&e.ty, env, 8 * (1 + *k as i32)))
            }
            Intr::TryMark | Intr::Yield => unreachable!("removed by faults::outline and generators::lower"),
            Intr::ListSort => {
                let l = self.val(&args[0]);
                match crate::hir::sort_kind(&args[0].ty) {
                    Some(k) => {
                        let k = self.iconst(k);
                        let r = self.call_rt("firefly_list_sort", &[l, k])?;
                        Some(self.b.ins().icmp_imm_s(IntCC::NotEqual, r, 0))
                    }
                    None => Some(self.b.ins().iconst(types::I8, 0)),
                }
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
            Intr::ToStr(_) | Intr::EqOp(_) | Intr::HashOp => unreachable!("lowered by the checker"),
        }
    }
}
